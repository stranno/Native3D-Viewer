use crate::model::{Model, Vertex};
use bytemuck::{Pod, Zeroable};
use eframe::{egui, egui_wgpu, wgpu as w};
use glam::{Mat4, Vec3};
use image::RgbaImage;
use std::{collections::HashMap, sync::{mpsc, Arc}};
use w::util::DeviceExt;

const COLOR: w::TextureFormat = w::TextureFormat::Rgba8Unorm;
const DEPTH: w::TextureFormat = w::TextureFormat::Depth32Float;

// 3MF import currently emits opaque vertex colors and zero UVs only.
// Keep every non-constant attribute at its original f32 precision.
#[repr(C)]
#[derive(Clone, Copy, Pod, Zeroable)]
struct Compact3mfVertex {
    p: [f32;3],
    n: [f32;3],
    rgb: [f32;3],
}
impl From<&Vertex> for Compact3mfVertex {
    fn from(v:&Vertex)->Self {
        Self{p:v.p,n:v.n,rgb:[v.color[0],v.color[1],v.color[2]]}
    }
}
fn can_compact_3mf(model:&Model, is_3mf:bool)->bool {
    is_3mf && model.materials.iter().all(|m|m.alpha==0 && m.texture.is_none())
        && model.meshes.iter().all(|m|m.vertices.iter().all(|v|v.uv==[0.;2] && v.color[3]==1.))
}
#[repr(C)]
#[derive(Clone, Copy, Pod, Zeroable)]
struct CameraUniform {
    vp: [[f32; 4]; 4],
    eye: [f32; 4],
    options: [f32; 4],
}
#[repr(C)]
#[derive(Clone, Copy, Pod, Zeroable)]
struct MaterialUniform {
    color: [f32; 4],
    params: [f32; 4],
}
#[derive(Clone, Copy)]
pub struct Camera {
    pub yaw: f32,
    pub pitch: f32,
    pub distance: f32,
    pub lens_zoom: f32,
    pub target: Vec3,
    pub ortho: bool,
}
impl Default for Camera {
    fn default() -> Self {
        Self {
            yaw: 0.65,
            pitch: 0.4,
            distance: 3.3,
            lens_zoom: 1.0,
            target: Vec3::ZERO,
            ortho: false,
        }
    }
}
impl Camera {
    const HOME_DISTANCE: f32 = 3.3;
    const MIN_SCALE: f32 = 0.001;
    const NEAR: f32 = 0.001;
    const FAR: f32 = 1000.0;

    fn direction(&self) -> Vec3 {
        Vec3::new(
            self.yaw.sin() * self.pitch.cos(),
            self.pitch.sin(),
            self.yaw.cos() * self.pitch.cos(),
        )
    }
    pub fn eye(&self) -> Vec3 {
        self.target + self.distance * self.direction()
    }
    // All imported meshes are normalized into a unit bounding sphere.
    // Keep that sphere in front of the camera even when orbiting a panned target.
    fn safe_distance(&self) -> f32 {
        Self::HOME_DISTANCE.max(1.05 - self.target.dot(self.direction()))
    }
    fn view_scale(&self) -> f32 {
        self.distance / self.lens_zoom
    }
    pub fn protect_geometry(&mut self) {
        let scale = self.view_scale().clamp(Self::MIN_SCALE, 250.0);
        self.distance = scale.max(self.safe_distance());
        self.lens_zoom = self.distance / scale;
    }
    pub fn zoom(&mut self, scroll: f32, dolly: bool) {
        let scale = self.view_scale() * (-scroll * 0.0025).exp();
        if dolly {
            // Legacy physical camera movement, useful for inspecting interiors.
            self.distance = scale.clamp(0.025, 250.0);
            self.lens_zoom = 1.0;
        } else {
            let scale = scale.clamp(Self::MIN_SCALE, 250.0);
            self.distance = scale.max(self.safe_distance());
            self.lens_zoom = self.distance / scale;
        }
    }
    pub fn pan(&mut self, dx: f32, dy: f32, viewport_height: f32) {
        let f = self.direction().normalize();
        let right = Vec3::Y.cross(f).normalize();
        let up = f.cross(right);
        let s = self.view_scale() * 0.83 / viewport_height.max(1.);
        self.target += (-right * dx + up * dy) * s;
    }
    fn uniform(&self, aspect: f32, mode: u32, cutoff: f32) -> CameraUniform {
        let eye = self.eye();
        let view = Mat4::look_at_rh(eye, self.target, Vec3::Y);
        let tan_half = (22.5_f32.to_radians()).tan() / self.lens_zoom;
        let half = self.distance * tan_half;
        let proj = if self.ortho {
            Mat4::orthographic_rh(-half * aspect, half * aspect, -half, half, Self::NEAR, Self::FAR)
        } else {
            let fov = if self.lens_zoom == 1.0 { 45_f32.to_radians() } else { 2.0 * tan_half.atan() };
            Mat4::perspective_rh(fov, aspect, Self::NEAR, Self::FAR)
        };
        CameraUniform {
            vp: (proj * view).to_cols_array_2d(),
            eye: eye.extend(1.).to_array(),
            options: [mode as f32, cutoff, 0., 0.],
        }
    }
}
// Keep the fast path (one indexed draw, original vertex/index buffers) for
// ordinary meshes. Only remap indices when a single buffer exceeds the device
// limit. Chunking preserves complete triangles and every vertex attribute.
fn for_each_mesh_batch(
    vertices: &[Vertex],
    indices: &[u32],
    max_buffer_bytes: u64,
    stride: u64,
    mut emit: impl FnMut(&[Vertex], &[u32]),
) -> anyhow::Result<()> {
    if indices.is_empty() { return Ok(()); }
    if indices.len() % 3 != 0 || vertices.is_empty() {
        anyhow::bail!("Invalid triangle mesh");
    }
    if vertices.len() as u64 <= max_buffer_bytes / stride
        && indices.len() as u64 <= (max_buffer_bytes / 4).min(u32::MAX as u64)
    {
        emit(vertices, indices);
        return Ok(());
    }

    // Smaller temporary batches bound the CPU remapping workspace and avoid
    // requiring another large contiguous GPU allocation during the upload.
    let batch_bytes = max_buffer_bytes.min(64 * 1024 * 1024);
    let max_vertices = (batch_bytes / stride).min(u32::MAX as u64) as usize;
    let max_indices = (batch_bytes / 4).min(u32::MAX as u64) as usize;
    if max_vertices < 3 || max_indices < 3 {
        anyhow::bail!("GPU buffer limit ({max_buffer_bytes} bytes) cannot hold one triangle");
    }
    let mut remap = HashMap::<u32, u32>::new();
    let mut batch_vertices = Vec::new();
    let mut batch_indices = Vec::new();
    for tri in indices.chunks_exact(3) {
        // Count distinct new vertices, including degenerate triangles safely.
        let mut missing = 0;
        for (i, &index) in tri.iter().enumerate() {
            if !remap.contains_key(&index) && !tri[..i].contains(&index) {
                missing += 1;
            }
        }
        if batch_indices.len() + 3 > max_indices || batch_vertices.len() + missing > max_vertices {
            emit(&batch_vertices, &batch_indices);
            batch_vertices.clear();
            batch_indices.clear();
            remap.clear();
        }
        for &index in tri {
            let local = if let Some(&local) = remap.get(&index) {
                local
            } else {
                let vertex = vertices.get(index as usize)
                    .ok_or_else(|| anyhow::anyhow!("Invalid mesh index {index}"))?;
                let local = batch_vertices.len() as u32;
                batch_vertices.push(*vertex);
                remap.insert(index, local);
                local
            };
            batch_indices.push(local);
        }
    }
    if !batch_indices.is_empty() { emit(&batch_vertices, &batch_indices); }
    Ok(())
}

struct GpuMesh {
    v: w::Buffer,
    i: w::Buffer,
    count: u32,
    material: usize,
    source_mesh: usize,
    center: Vec3,
}
struct GpuMaterial {
    bind: [w::BindGroup; 2],
    alpha: u32,
}
struct Target {
    _color: w::Texture,
    color: w::TextureView,
    _depth: w::Texture,
    depth: w::TextureView,
    size: [u32; 2],
}
pub struct Gpu {
    pub rs: egui_wgpu::RenderState,
    target: Option<Target>,
    pub id: Option<egui::TextureId>,
    camera: w::Buffer,
    camera_bind: w::BindGroup,
    layout: w::BindGroupLayout,
    opaque: w::RenderPipeline,
    opaque_3mf: w::RenderPipeline,
    compact_3mf: bool,
    blend: w::RenderPipeline,
    samplers: [w::Sampler; 2],
    meshes: Vec<GpuMesh>,
    materials: Vec<GpuMaterial>,
    pub bytes: u64,
}
fn pipeline(
    device: &w::Device,
    layout: &w::PipelineLayout,
    shader: &w::ShaderModule,
    blend: bool,
    compact_3mf: bool,
) -> w::RenderPipeline {
    let full_attrs = w::vertex_attr_array![0=>Float32x3,1=>Float32x3,2=>Float32x2,3=>Float32x4];
    let compact_attrs = w::vertex_attr_array![0=>Float32x3,1=>Float32x3,3=>Float32x3];
    let (attrs,stride,entry)=if compact_3mf {
        (&compact_attrs[..],std::mem::size_of::<Compact3mfVertex>() as u64,"vs_3mf")
    } else {
        (&full_attrs[..],std::mem::size_of::<Vertex>() as u64,"vs_main")
    };
    device.create_render_pipeline(&w::RenderPipelineDescriptor {
        label: Some("model pipeline"),
        layout: Some(layout),
        vertex: w::VertexState {
            module: shader,
            entry_point: Some(entry),
            compilation_options: Default::default(),
            buffers: &[w::VertexBufferLayout {
                array_stride: stride,
                step_mode: w::VertexStepMode::Vertex,
                attributes: attrs,
            }],
        },
        fragment: Some(w::FragmentState {
            module: shader,
            entry_point: Some("fs_main"),
            compilation_options: Default::default(),
            targets: &[Some(w::ColorTargetState {
                format: COLOR,
                blend: if blend {
                    Some(w::BlendState::ALPHA_BLENDING)
                } else {
                    None
                },
                write_mask: w::ColorWrites::ALL,
            })],
        }),
        primitive: w::PrimitiveState {
            cull_mode: None,
            ..Default::default()
        },
        depth_stencil: Some(w::DepthStencilState {
            format: DEPTH,
            depth_write_enabled: !blend,
            depth_compare: w::CompareFunction::LessEqual,
            stencil: Default::default(),
            bias: Default::default(),
        }),
        multisample: Default::default(),
        multiview: None,
        cache: None,
    })
}
fn uniform_binding(binding: u32, visibility: w::ShaderStages) -> w::BindGroupLayoutEntry {
    w::BindGroupLayoutEntry {
        binding,
        visibility,
        ty: w::BindingType::Buffer {
            ty: w::BufferBindingType::Uniform,
            has_dynamic_offset: false,
            min_binding_size: None,
        },
        count: None,
    }
}
fn make_sampler(d: &w::Device, filter: w::FilterMode) -> w::Sampler {
    d.create_sampler(&w::SamplerDescriptor {
        address_mode_u: w::AddressMode::Repeat,
        address_mode_v: w::AddressMode::Repeat,
        mag_filter: filter,
        min_filter: filter,
        mipmap_filter: filter,
        ..Default::default()
    })
}
impl Gpu {
    pub fn new(rs: egui_wgpu::RenderState) -> Self {
        let d = &rs.device;
        let cl = d.create_bind_group_layout(&w::BindGroupLayoutDescriptor {
            label: Some("camera layout"),
            entries: &[uniform_binding(0, w::ShaderStages::VERTEX_FRAGMENT)],
        });
        let layout = d.create_bind_group_layout(&w::BindGroupLayoutDescriptor {
            label: Some("material layout"),
            entries: &[
                w::BindGroupLayoutEntry {
                    binding: 0,
                    visibility: w::ShaderStages::FRAGMENT,
                    ty: w::BindingType::Texture {
                        sample_type: w::TextureSampleType::Float { filterable: true },
                        view_dimension: w::TextureViewDimension::D2,
                        multisampled: false,
                    },
                    count: None,
                },
                w::BindGroupLayoutEntry {
                    binding: 1,
                    visibility: w::ShaderStages::FRAGMENT,
                    ty: w::BindingType::Sampler(w::SamplerBindingType::Filtering),
                    count: None,
                },
                uniform_binding(2, w::ShaderStages::FRAGMENT),
            ],
        });
        let camera = d.create_buffer(&w::BufferDescriptor {
            label: Some("camera"),
            size: std::mem::size_of::<CameraUniform>() as u64,
            usage: w::BufferUsages::UNIFORM | w::BufferUsages::COPY_DST,
            mapped_at_creation: false,
        });
        let camera_bind = d.create_bind_group(&w::BindGroupDescriptor {
            label: None,
            layout: &cl,
            entries: &[w::BindGroupEntry {
                binding: 0,
                resource: camera.as_entire_binding(),
            }],
        });
        let pl = d.create_pipeline_layout(&w::PipelineLayoutDescriptor {
            label: None,
            bind_group_layouts: &[&cl, &layout],
            push_constant_ranges: &[],
        });
        let shader = d.create_shader_module(w::ShaderModuleDescriptor {
            label: Some("viewer WGSL"),
            source: w::ShaderSource::Wgsl(include_str!("viewer.wgsl").into()),
        });
        let opaque = pipeline(d, &pl, &shader, false, false);
        let opaque_3mf = pipeline(d, &pl, &shader, false, true);
        let blend = pipeline(d, &pl, &shader, true, false);
        let samplers = [
            make_sampler(d, w::FilterMode::Linear),
            make_sampler(d, w::FilterMode::Nearest),
        ];
        Self {
            rs,
            target: None,
            id: None,
            camera,
            camera_bind,
            layout,
            opaque,
            opaque_3mf,
            compact_3mf: false,
            blend,
            samplers,
            meshes: vec![],
            materials: vec![],
            bytes: 0,
        }
    }
    pub fn resize(&mut self, requested: [u32; 2]) -> bool {
        let max = self.rs.device.limits().max_texture_dimension_2d;
        let size = requested.map(|v| v.clamp(1, max));
        if self.target.as_ref().is_some_and(|t| t.size == size) {
            return false;
        }
        let d = &self.rs.device;
        let extent = w::Extent3d {
            width: size[0],
            height: size[1],
            depth_or_array_layers: 1,
        };
        let create = |format, usage, view_formats: &[w::TextureFormat]| {
            d.create_texture(&w::TextureDescriptor {
                label: Some("viewport"),
                size: extent,
                mip_level_count: 1,
                sample_count: 1,
                dimension: w::TextureDimension::D2,
                format,
                usage,
                view_formats,
            })
        };
        // The scene shader already writes sRGB-encoded RGB into an Unorm target.
        // egui 0.31 samples a linear value and re-encodes it for presentation.
        // An sRGB sampling view decodes the existing bytes without a copy or pass.
        let color = create(
            COLOR,
            w::TextureUsages::RENDER_ATTACHMENT | w::TextureUsages::TEXTURE_BINDING,
            &[w::TextureFormat::Rgba8UnormSrgb],
        );
        let cv = color.create_view(&Default::default());
        let display_view = color.create_view(&w::TextureViewDescriptor {
            label: Some("viewport sRGB sampling view"),
            format: Some(w::TextureFormat::Rgba8UnormSrgb),
            ..Default::default()
        });
        let depth = create(DEPTH, w::TextureUsages::RENDER_ATTACHMENT, &[]);
        let dv = depth.create_view(&Default::default());
        let mut r = self.rs.renderer.write();
        if let Some(id) = self.id {
            r.update_egui_texture_from_wgpu_texture(d, &display_view, w::FilterMode::Linear, id);
        } else {
            self.id = Some(r.register_native_texture(d, &display_view, w::FilterMode::Linear));
        }
        self.target = Some(Target {
            _color: color,
            color: cv,
            _depth: depth,
            depth: dv,
            size,
        });
        true
    }
    pub fn size(&self) -> [u32; 2] {
        self.target.as_ref().map(|t| t.size).unwrap_or([0, 0])
    }
    pub fn draw_batches(&self) -> usize { self.meshes.len() }
    pub fn vertex_stride(&self) -> usize { if self.compact_3mf { std::mem::size_of::<Compact3mfVertex>() } else { std::mem::size_of::<Vertex>() } }
    pub fn upload(&mut self, model: &Model, is_3mf: bool) -> anyhow::Result<()> {
        let compact_3mf=can_compact_3mf(model,is_3mf);
        let stride=if compact_3mf {std::mem::size_of::<Compact3mfVertex>() as u64} else {std::mem::size_of::<Vertex>() as u64};
        let d = &self.rs.device;
        let q = &self.rs.queue;
        let limits = d.limits();
        let mut bytes = 0u64;
        let mut materials = Vec::new();
        let mut textures: HashMap<usize, w::TextureView> = HashMap::new();
        for mat in &model.materials {
            let key = mat.texture.as_ref().map(|x| Arc::as_ptr(x) as usize).unwrap_or(0);
            let view = textures.entry(key).or_insert_with(|| {
                let white = image::RgbaImage::from_pixel(1, 1, image::Rgba([255; 4]));
                let original = mat.texture.as_deref().unwrap_or(&white);
                let max = limits.max_texture_dimension_2d.min(8192);
                let (ow, oh) = original.dimensions();
                let factor = (max as f32 / ow.max(oh).max(1) as f32).min(1.);
                let base = if factor < 1. {
                    image::imageops::resize(
                        original,
                        (ow as f32 * factor).max(1.) as u32,
                        (oh as f32 * factor).max(1.) as u32,
                        image::imageops::FilterType::Triangle,
                    )
                } else {
                    original.clone()
                };
                let (width, height) = base.dimensions();
                let levels = width.max(height).ilog2() + 1;
                let tex = d.create_texture(&w::TextureDescriptor {
                    label: Some("diffuse texture"),
                    size: w::Extent3d {
                        width,
                        height,
                        depth_or_array_layers: 1,
                    },
                    mip_level_count: levels,
                    sample_count: 1,
                    dimension: w::TextureDimension::D2,
                    format: w::TextureFormat::Rgba8UnormSrgb,
                    usage: w::TextureUsages::TEXTURE_BINDING | w::TextureUsages::COPY_DST,
                    view_formats: &[],
                });
                let mut im = base;
                for level in 0..levels {
                    let (width, height) = im.dimensions();
                    bytes += width as u64 * height as u64 * 4;
                    q.write_texture(
                        w::TexelCopyTextureInfo {
                            texture: &tex,
                            mip_level: level,
                            origin: w::Origin3d::ZERO,
                            aspect: w::TextureAspect::All,
                        },
                        im.as_raw(),
                        w::TexelCopyBufferLayout {
                            offset: 0,
                            bytes_per_row: Some(width * 4),
                            rows_per_image: Some(height),
                        },
                        w::Extent3d {
                            width,
                            height,
                            depth_or_array_layers: 1,
                        },
                    );
                    if level + 1 < levels {
                        im = image::imageops::resize(
                            &im,
                            (width / 2).max(1),
                            (height / 2).max(1),
                            image::imageops::FilterType::Triangle,
                        );
                    }
                }
                tex.create_view(&Default::default())
            });
            let u = MaterialUniform {
                color: mat.color,
                params: [mat.alpha as f32, mat.cutoff, 0., 0.],
            };
            let uniform = d.create_buffer_init(&w::util::BufferInitDescriptor {
                label: None,
                contents: bytemuck::bytes_of(&u),
                usage: w::BufferUsages::UNIFORM,
            });
            let bind = std::array::from_fn(|i| {
                d.create_bind_group(&w::BindGroupDescriptor {
                    label: None,
                    layout: &self.layout,
                    entries: &[
                        w::BindGroupEntry {
                            binding: 0,
                            resource: w::BindingResource::TextureView(view),
                        },
                        w::BindGroupEntry {
                            binding: 1,
                            resource: w::BindingResource::Sampler(&self.samplers[i]),
                        },
                        w::BindGroupEntry {
                            binding: 2,
                            resource: uniform.as_entire_binding(),
                        },
                    ],
                })
            });
            materials.push(GpuMaterial { bind, alpha: mat.alpha });
        }
        let mut meshes = Vec::new();
        for (source_mesh, m) in model.meshes.iter().enumerate() {
            let (mut lo, mut hi) = (Vec3::splat(f32::INFINITY), Vec3::splat(f32::NEG_INFINITY));
            for vert in &m.vertices {
                let p = Vec3::from(vert.p);
                lo = lo.min(p);
                hi = hi.max(p);
            }
            // Every batch of the original mesh uses the same sorting center,
            // material and visibility flag. Stable alpha sorting retains order.
            let center = (lo + hi) * 0.5;
            for_each_mesh_batch(&m.vertices, &m.indices, limits.max_buffer_size, stride, |vertices, indices| {
                let v = if compact_3mf {
                    let packed:Vec<Compact3mfVertex>=vertices.iter().map(Compact3mfVertex::from).collect();
                    d.create_buffer_init(&w::util::BufferInitDescriptor {
                        label: Some(&m.name),
                        contents: bytemuck::cast_slice(&packed),
                        usage: w::BufferUsages::VERTEX,
                    })
                } else {
                    d.create_buffer_init(&w::util::BufferInitDescriptor {
                        label: Some(&m.name),
                        contents: bytemuck::cast_slice(vertices),
                        usage: w::BufferUsages::VERTEX,
                    })
                };
                let i = d.create_buffer_init(&w::util::BufferInitDescriptor {
                    label: None,
                    contents: bytemuck::cast_slice(indices),
                    usage: w::BufferUsages::INDEX,
                });
                bytes += v.size() + i.size();
                meshes.push(GpuMesh {
                    v,
                    i,
                    count: indices.len() as u32,
                    material: m.material,
                    source_mesh,
                    center,
                });
            })?;
        }
        self.meshes = meshes;
        self.materials = materials;
        self.compact_3mf = compact_3mf;
        self.bytes = bytes;
        Ok(())
    }
    fn draw_scene(
        &self,
        enc: &mut w::CommandEncoder,
        color: &w::TextureView,
        depth: &w::TextureView,
        size: [u32; 2],
        viewport: Option<[u32; 4]>,
        cam: &Camera,
        mode: u32,
        cutoff: f32,
        nearest: bool,
        visible: &[bool],
        clear: w::Color,
    ) {
        let q = &self.rs.queue;
        let [_, _, vw, vh] = viewport.unwrap_or([0, 0, size[0], size[1]]);
        let u = cam.uniform(vw as f32 / vh as f32, mode, cutoff);
        q.write_buffer(&self.camera, 0, bytemuck::bytes_of(&u));
        let mut p = enc.begin_render_pass(&w::RenderPassDescriptor {
            label: Some("model pass"),
            color_attachments: &[Some(w::RenderPassColorAttachment {
                view: color,
                resolve_target: None,
                ops: w::Operations {
                    load: w::LoadOp::Clear(clear),
                    store: w::StoreOp::Store,
                },
            })],
            depth_stencil_attachment: Some(w::RenderPassDepthStencilAttachment {
                view: depth,
                depth_ops: Some(w::Operations {
                    load: w::LoadOp::Clear(1.),
                    store: w::StoreOp::Discard,
                }),
                stencil_ops: None,
            }),
            timestamp_writes: None,
            occlusion_query_set: None,
        });
        if let Some([x, y, w, h]) = viewport {
            p.set_viewport(x as f32, y as f32, w as f32, h as f32, 0.0, 1.0);
            p.set_scissor_rect(x, y, w, h);
        }
        p.set_bind_group(0, &self.camera_bind, &[]);
        p.set_pipeline(if self.compact_3mf { &self.opaque_3mf } else { &self.opaque });
        let mut transparent = Vec::new();
        let eye = cam.eye();
        for (i, m) in self.meshes.iter().enumerate() {
            if !visible.get(m.source_mesh).copied().unwrap_or(true) {
                continue;
            }
            let mat = &self.materials[m.material];
            if mat.alpha == 2 {
                transparent.push((i, (m.center - eye).length_squared()));
                continue;
            }
            p.set_bind_group(1, &mat.bind[nearest as usize], &[]);
            p.set_vertex_buffer(0, m.v.slice(..));
            p.set_index_buffer(m.i.slice(..), w::IndexFormat::Uint32);
            p.draw_indexed(0..m.count, 0, 0..1);
        }
        transparent.sort_by(|a, b| b.1.total_cmp(&a.1));
        p.set_pipeline(&self.blend);
        for (i, _) in transparent {
            let m = &self.meshes[i];
            let mat = &self.materials[m.material];
            p.set_bind_group(1, &mat.bind[nearest as usize], &[]);
            p.set_vertex_buffer(0, m.v.slice(..));
            p.set_index_buffer(m.i.slice(..), w::IndexFormat::Uint32);
            p.draw_indexed(0..m.count, 0, 0..1);
        }
    }
    pub fn render(
        &self,
        cam: &Camera,
        mode: u32,
        cutoff: f32,
        nearest: bool,
        visible: &[bool],
        bg: f64,
    ) {
        let Some(t) = &self.target else { return };
        let d = &self.rs.device;
        let q = &self.rs.queue;
        let mut enc = d.create_command_encoder(&w::CommandEncoderDescriptor {
            label: Some("model frame"),
        });
        self.draw_scene(
            &mut enc,
            &t.color,
            &t.depth,
            t.size,
            None,
            cam,
            mode,
            cutoff,
            nearest,
            visible,
            w::Color { r: bg, g: bg, b: bg, a: 1.0 },
        );
        q.submit(Some(enc.finish()));
    }
    pub fn capture_image(
        &self,
        size: [u32; 2],
        source_size: [u32; 2],
        cam: &Camera,
        mode: u32,
        cutoff: f32,
        nearest: bool,
        visible: &[bool],
        bg: f64,
        transparent_background: bool,
    ) -> anyhow::Result<RgbaImage> {
        let d = &self.rs.device;
        let q = &self.rs.queue;
        let max = d.limits().max_texture_dimension_2d;
        if size.iter().any(|&v| v == 0 || v > max) {
            anyhow::bail!("Capture size exceeds GPU texture limit ({max})");
        }
        let viewport = crate::capture::fit_viewport(size, source_size);
        let extent = w::Extent3d {
            width: size[0],
            height: size[1],
            depth_or_array_layers: 1,
        };
        let color = d.create_texture(&w::TextureDescriptor {
            label: Some("capture color"),
            size: extent,
            mip_level_count: 1,
            sample_count: 1,
            dimension: w::TextureDimension::D2,
            format: COLOR,
            usage: w::TextureUsages::RENDER_ATTACHMENT | w::TextureUsages::COPY_SRC,
            view_formats: &[],
        });
        let color_view = color.create_view(&Default::default());
        let depth = d.create_texture(&w::TextureDescriptor {
            label: Some("capture depth"),
            size: extent,
            mip_level_count: 1,
            sample_count: 1,
            dimension: w::TextureDimension::D2,
            format: DEPTH,
            usage: w::TextureUsages::RENDER_ATTACHMENT,
            view_formats: &[],
        });
        let depth_view = depth.create_view(&Default::default());

        let bytes_per_pixel = 4u32;
        let unpadded_bytes_per_row = size[0] * bytes_per_pixel;
        let align = w::COPY_BYTES_PER_ROW_ALIGNMENT;
        let padded_bytes_per_row = unpadded_bytes_per_row.div_ceil(align) * align;
        let output_size = padded_bytes_per_row as u64 * size[1] as u64;
        if output_size > d.limits().max_buffer_size {
            anyhow::bail!("Capture exceeds GPU readback buffer limit");
        }
        let output = d.create_buffer(&w::BufferDescriptor {
            label: Some("capture readback"),
            size: output_size,
            usage: w::BufferUsages::COPY_DST | w::BufferUsages::MAP_READ,
            mapped_at_creation: false,
        });

        let mut enc = d.create_command_encoder(&w::CommandEncoderDescriptor {
            label: Some("capture frame"),
        });
        self.draw_scene(
            &mut enc,
            &color_view,
            &depth_view,
            size,
            Some(viewport),
            cam,
            mode,
            cutoff,
            nearest,
            visible,
            if transparent_background {
                w::Color { r: 0.0, g: 0.0, b: 0.0, a: 0.0 }
            } else {
                w::Color { r: bg, g: bg, b: bg, a: 1.0 }
            },
        );
        enc.copy_texture_to_buffer(
            w::TexelCopyTextureInfo {
                texture: &color,
                mip_level: 0,
                origin: w::Origin3d::ZERO,
                aspect: w::TextureAspect::All,
            },
            w::TexelCopyBufferInfo {
                buffer: &output,
                layout: w::TexelCopyBufferLayout {
                    offset: 0,
                    bytes_per_row: Some(padded_bytes_per_row),
                    rows_per_image: Some(size[1]),
                },
            },
            extent,
        );
        q.submit(Some(enc.finish()));

        let slice = output.slice(..);
        let (tx, rx) = mpsc::channel();
        slice.map_async(w::MapMode::Read, move |result| {
            let _ = tx.send(result);
        });
        let _ = d.poll(w::Maintain::Wait);
        rx.recv().map_err(|_| anyhow::anyhow!("Capture map callback failed"))??;

        let data = slice.get_mapped_range();
        let mut pixels = vec![0u8; (size[0] * size[1] * bytes_per_pixel) as usize];
        for y in 0..size[1] as usize {
            let src_offset = y * padded_bytes_per_row as usize;
            let dst_offset = y * unpadded_bytes_per_row as usize;
            let src = &data[src_offset..src_offset + unpadded_bytes_per_row as usize];
            let dst = &mut pixels[dst_offset..dst_offset + unpadded_bytes_per_row as usize];
            dst.copy_from_slice(src);
        }
        drop(data);
        output.unmap();

        // Straight-alpha source-over blending over transparent black produces
        // associated (premultiplied) RGB in the framebuffer. PNG expects straight alpha.
        if transparent_background {
            crate::capture::unpremultiply_rgba(&mut pixels);
        }
        RgbaImage::from_raw(size[0], size[1], pixels)
            .ok_or_else(|| anyhow::anyhow!("Failed to assemble PNG image"))
    }
}

#[cfg(test)]
mod camera_tests {
    use super::*;

    #[test]
    fn safe_zoom_keeps_eye_fixed_and_reaches_close_details() {
        let mut cam = Camera::default();
        let eye = cam.eye();
        cam.zoom(10000.0, false);
        assert!((cam.view_scale() - Camera::MIN_SCALE).abs() < 1e-6);
        assert!((cam.eye() - eye).length() < 1e-5);
        assert!(cam.lens_zoom > 3000.0);
    }

    #[test]
    fn safe_orbit_keeps_normalized_scene_in_front_after_pan() {
        let mut cam = Camera::default();
        cam.target = Vec3::new(0.0, 0.0, -8.0);
        cam.yaw = 0.0;
        cam.pitch = 0.0;
        cam.protect_geometry();
        let depth = cam.eye().dot(cam.direction()) - 1.0;
        assert!(depth > Camera::NEAR);
        assert!((cam.view_scale() - Camera::HOME_DISTANCE).abs() < 1e-5);
    }

    #[test]
    fn dolly_is_optional_and_safe_mode_recovers() {
        let mut cam = Camera::default();
        cam.zoom(10000.0, true);
        assert_eq!(cam.distance, 0.025);
        assert_eq!(cam.lens_zoom, 1.0);
        cam.protect_geometry();
        assert!(cam.distance >= Camera::HOME_DISTANCE);
        assert!((cam.view_scale() - 0.025).abs() < 1e-6);
    }

    #[test]
    fn default_projection_matches_previous_release() {
        let cam = Camera::default();
        let aspect = 950.0 / 778.0;
        let view = Mat4::look_at_rh(cam.eye(), cam.target, Vec3::Y);
        let old = Mat4::perspective_rh(45_f32.to_radians(), aspect, 0.001, 1000.0) * view;
        assert_eq!(cam.uniform(aspect, 0, 1.0).vp, old.to_cols_array_2d());
    }

    #[test]
    fn close_projection_is_finite_in_both_modes() {
        let mut cam = Camera::default();
        cam.zoom(10000.0, false);
        for ortho in [false, true] {
            cam.ortho = ortho;
            let u = cam.uniform(16.0 / 9.0, 0, 1.0);
            assert!(u.vp.iter().flatten().all(|v| v.is_finite()));
        }
    }
}

#[cfg(test)]
mod mesh_batch_tests {
    use super::*;

    fn vertices(n: usize) -> Vec<Vertex> {
        (0..n).map(|i| Vertex {
            p: [i as f32, 0., 0.], n: [0., 1., 0.],
            uv: [i as f32 * 0.1, 0.5], color: [0.2, 0.4, 0.6, 1.],
        }).collect()
    }

    #[test]
    fn ordinary_mesh_keeps_original_buffers() {
        let v = vertices(5);
        let i = [0, 1, 2, 2, 3, 4];
        let mut calls = 0;
        for_each_mesh_batch(&v, &i, 1024, 48, |bv, bi| {
            calls += 1;
            assert_eq!(bv.as_ptr(), v.as_ptr());
            assert_eq!(bi.as_ptr(), i.as_ptr());
        }).unwrap();
        assert_eq!(calls, 1);
    }

    fn assert_split(v: &[Vertex], i: &[u32], limit: u64) {
        let mut rebuilt = Vec::<u32>::new();
        let mut calls = 0;
        for_each_mesh_batch(v, i, limit, 48, |bv, bi| {
            calls += 1;
            assert!(!bv.is_empty() && !bi.is_empty());
            assert!(std::mem::size_of_val(bv) as u64 <= limit);
            assert!(std::mem::size_of_val(bi) as u64 <= limit);
            assert_eq!(bi.len() % 3, 0);
            for &j in bi {
                let vert = &bv[j as usize];
                let original = vert.p[0] as u32;
                assert_eq!(bytemuck::bytes_of(vert), bytemuck::bytes_of(&v[original as usize]));
                rebuilt.push(original);
            }
        }).unwrap();
        assert!(calls > 1);
        assert_eq!(rebuilt.as_slice(), i);
    }

    #[test]
    fn vertex_limit_preserves_triangles_and_attributes() {
        let v = vertices(8);
        assert_split(&v, &[0, 1, 2, 2, 3, 4, 4, 5, 6, 6, 6, 7], 4 * 48);
    }

    #[test]
    fn index_limit_preserves_repeated_triangles() {
        let v = vertices(3);
        let i = [0, 1, 2].repeat(20);
        assert_split(&v, &i, 3 * 48);
    }

    #[test]
    fn compact_layout_preserves_nonconstant_attributes() {
        let v=Vertex{p:[0.1234,-8.,1.],n:[0.1,0.2,0.3],uv:[0.;2],color:[0.0003035,0.15,0.81,1.]};
        let p=Compact3mfVertex::from(&v);
        assert_eq!(std::mem::size_of::<Compact3mfVertex>(),36);
        assert_eq!(p.p,v.p);assert_eq!(p.n,v.n);assert_eq!(p.rgb,[v.color[0],v.color[1],v.color[2]]);
        let mut model=crate::model::Model{name:"test".into(),meshes:vec![crate::model::Mesh{name:"mesh".into(),vertices:vec![v],indices:vec![0,0,0],material:0}],materials:vec![Default::default()],dimensions:Vec3::ZERO,warnings:vec![]};
        assert!(can_compact_3mf(&model,true));assert!(!can_compact_3mf(&model,false));
        model.meshes[0].vertices[0].uv[0]=0.1;
        assert!(!can_compact_3mf(&model,true));
    }
    #[test]
    fn compact_batch_uses_actual_stride() {
        let v=vertices(4);let i=[0,1,2,1,2,3];let mut calls=0;
        for_each_mesh_batch(&v,&i,144,36,|bv,bi|{calls+=1;assert_eq!(bv.len(),4);assert_eq!(bi,&i[..]);}).unwrap();
        assert_eq!(calls,1);
    }
    #[test]
    fn split_rejects_invalid_index() {
        let v = vertices(5);
        assert!(for_each_mesh_batch(&v, &[0, 1, 99], 3 * 48, 48, |_, _| {}).is_err());
    }
}
