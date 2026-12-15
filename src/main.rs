#![cfg_attr(all(windows, not(debug_assertions)), windows_subsystem = "windows")]
mod capture;
mod gpu;
mod geometry;
mod model;
mod step;
mod three_mf;
mod project_ui;
mod project_content;
mod file_types;
#[cfg(windows)]
mod windows_integration;
use file_types::EXTENSIONS;

use eframe::egui;
use gpu::{Camera, Gpu, ReliefLight};
use serde::{Deserialize, Serialize};
use std::{
    fs,
    path::{Path, PathBuf},
    sync::mpsc::{self, Receiver},
    time::Instant,
};

struct Loaded {
    model: model::Model,
    project: Option<three_mf::Project>,
    optimized: Vec<bool>,
    ms: f64,
}
struct Bench {
    start: Instant,
    last: Instant,
    samples: Vec<(f64, f64)>,
    elapsed: f64,
}
struct Report {
    summary: String,
    csv: String,
}

#[derive(Clone, Serialize, Deserialize)]
#[serde(default)]
struct ViewerSettings {
    window_width: f32,
    window_height: f32,
    mode: u32,
    nearest: bool,
    cutoff: f32,
    bg: f64,
    render_scale: f32,
    ortho: bool,
    spin: bool,
    transparent_capture: bool,
    dolly_zoom: bool,
    optimize_meshes: bool,
    spatial_culling: bool,
    packed_3mf: bool,
    resolve_makerworld_links: bool,
    relief: ReliefLight,
}

impl Default for ViewerSettings {
    fn default() -> Self {
        Self {
            window_width: 1250.0,
            window_height: 800.0,
            mode: 0,
            nearest: false,
            cutoff: 1.0,
            bg: 0.115,
            render_scale: 1.0,
            ortho: false,
            spin: false,
            transparent_capture: true,
            dolly_zoom: false,
            optimize_meshes: false,
            spatial_culling: false,
            packed_3mf: true,
            resolve_makerworld_links: false,
            relief: ReliefLight::default(),
        }
    }
}

fn exe_dir() -> PathBuf {
    std::env::current_exe()
        .ok()
        .and_then(|p| p.parent().map(Path::to_path_buf))
        .or_else(|| std::env::current_dir().ok())
        .unwrap_or_else(|| PathBuf::from("."))
}

fn settings_path() -> PathBuf {
    exe_dir().join("settings.toml")
}

// A multiplier above 1 can make a MASK material effectively invisible (e.g.
// a conventional 0.5 cutoff multiplied by 2 requires fully opaque texels).
// Preserve lower custom thresholds, but migrate unsafe older values to 1.
fn safe_alpha_multiplier(value: f32) -> f32 {
    if !value.is_finite() { 1.0 } else { value.clamp(0.0, 1.0) }
}

fn load_settings() -> ViewerSettings {
    let path = settings_path();
    let mut settings: ViewerSettings = match fs::read_to_string(&path) {
        Ok(text) => toml::from_str(&text).unwrap_or_default(),
        Err(_) => ViewerSettings::default(),
    };
    settings.cutoff = safe_alpha_multiplier(settings.cutoff);
    settings.relief = settings.relief.sanitized();
    if settings.mode > 5 { settings.mode = 0; }
    settings
}

fn save_settings_file(settings: &ViewerSettings) -> anyhow::Result<()> {
    let path = settings_path();
    let text = toml::to_string_pretty(settings)?;
    fs::write(path, text)?;
    Ok(())
}

struct Viewer {
    gpu: Gpu,
    cam: Camera,
    mode: u32,
    nearest: bool,
    cutoff: f32,
    bg: f64,
    dirty: bool,
    spin: bool,
    visible: Vec<bool>,
    names: Vec<(String, usize)>,
    title: String,
    dimensions: [f32; 3],
    triangles: usize,
    vertices: usize,
    warnings: Vec<String>,
    error: Option<String>,
    loading: Option<Receiver<Result<Loaded, String>>>,
    import_ms: f64,
    upload_ms: f64,
    frame_ms: f64,
    cpu_ms: f64,
    last_frame: Instant,
    renders: u64,
    current: Option<PathBuf>,
    bench: Option<Bench>,
    report: Option<Report>,
    render_scale: f32,
    adapter: String,
    settings: ViewerSettings,
    settings_dirty: bool,
    capture_status: Option<String>,
    project: Option<three_mf::Project>,
    project_ui: project_ui::ProjectUi,
    metric_model: bool,
    fit_pending: bool,
    optimized_mesh_count: usize,
    #[cfg(windows)]
    windows_ui: windows_integration::IntegrationUi,
}
impl Viewer {
    fn new(cc: &eframe::CreationContext<'_>, initial: Option<PathBuf>, settings: ViewerSettings) -> Self {
        let rs = cc
            .wgpu_render_state
            .as_ref()
            .expect("wgpu renderer required")
            .clone();
        let info = rs.adapter.get_info();
        let adapter = format!("{} / {:?} / {:?}", info.name, info.backend, info.device_type);
        let cam = Camera {
            ortho: settings.ortho,
            ..Camera::default()
        };
        let mut v = Self {
            gpu: Gpu::new(rs),
            cam,
            mode: settings.mode,
            nearest: settings.nearest,
            cutoff: settings.cutoff,
            bg: settings.bg,
            dirty: true,
            spin: settings.spin,
            visible: vec![],
            names: vec![],
            title: String::new(),
            dimensions: [0.; 3],
            triangles: 0,
            vertices: 0,
            warnings: vec![],
            error: None,
            loading: None,
            import_ms: 0.,
            upload_ms: 0.,
            frame_ms: 0.,
            cpu_ms: 0.,
            last_frame: Instant::now(),
            renders: 0,
            current: None,
            bench: None,
            report: None,
            render_scale: settings.render_scale,
            adapter,
            settings,
            settings_dirty: false,
            capture_status: None,
            project: None,
            project_ui: Default::default(),
            metric_model: false,
            fit_pending: false,
            optimized_mesh_count: 0,
            #[cfg(windows)]
            windows_ui: Default::default(),
        };
        v.gpu.spatial_culling=v.settings.spatial_culling;
        v.gpu.relief=v.settings.relief;
        if let Some(path) = initial {
            v.open(path, &cc.egui_ctx)
        } else {
            v.demo(100, 100, &cc.egui_ctx)
        }
        v
    }
    fn launch(
        &mut self,
        ctx: &egui::Context,
        task: impl FnOnce() -> anyhow::Result<(model::Model, Option<three_mf::Project>)> + Send + 'static,
        optimize: bool,
    ) {
        let (tx, rx) = mpsc::channel();
        self.loading = Some(rx);
        self.error = None;
        self.bench = None;
        self.report = None;
        let ctx = ctx.clone();
        std::thread::spawn(move || {
            let start = Instant::now();
            let result = task()
                .and_then(|(mut model, project)| {
                    let optimized=if optimize {geometry::optimize_model(&mut model)?} else {vec![false;model.meshes.len()]};
                    Ok(Loaded {model,project,optimized,ms:start.elapsed().as_secs_f64()*1000.})
                })
                .map_err(|e| format!("{e:#}"));
            let _ = tx.send(result);
            ctx.request_repaint();
        });
    }
    fn open(&mut self, path: PathBuf, ctx: &egui::Context) {
        self.current = Some(path.clone());
        let optimize=self.settings.optimize_meshes;
        self.launch(ctx, move || {
            match path.extension().and_then(|s|s.to_str()).unwrap_or("").to_ascii_lowercase().as_str() {
                "3mf" => three_mf::load(&path).map(|(model, project)| (model, Some(project))),
                "step" | "stp" => step::load(&path).map(|model| (model, None)),
                _ => model::load(&path).map(|model| (model, None)),
            }
        }, optimize);
    }
    fn demo(&mut self, n: u32, m: u32, ctx: &egui::Context) {
        self.current = None;
        self.launch(ctx, move || Ok((model::torus(n, m), None)), false);
    }
    fn poll_load(&mut self) {
        let result = match &self.loading {
            Some(rx) => match rx.try_recv() {
                Ok(r) => Some(r),
                Err(mpsc::TryRecvError::Disconnected) => {
                    Some(Err("Import thread stopped".into()))
                }
                Err(mpsc::TryRecvError::Empty) => None,
            },
            None => None,
        };
        if let Some(result) = result {
            self.loading = None;
            match result {
                Err(e) => self.error = Some(e),
                Ok(loaded) => {
                    let start = Instant::now();
                    let m = loaded.model;
                    if let Err(e) = self.gpu.upload(&m, loaded.project.is_some(), self.settings.packed_3mf, &loaded.optimized) {
                        self.error = Some(e.to_string());
                        return;
                    }
                    self.optimized_mesh_count=loaded.optimized.iter().filter(|&&b|b).count();
                    self.metric_model = loaded.project.is_some() || m.name.to_ascii_lowercase().ends_with(".step") || m.name.to_ascii_lowercase().ends_with(".stp");
                    self.gpu.set_layer_colors(loaded.project.as_ref().and_then(|p|p.layer_colors.as_ref()));
                    self.project = loaded.project;
                    self.project_ui = Default::default();
                    self.import_ms = loaded.ms;
                    self.upload_ms = start.elapsed().as_secs_f64() * 1000.;
                    self.triangles = m.meshes.iter().map(|x| x.indices.len() / 3).sum();
                    self.vertices = m.meshes.iter().map(|x| x.vertices.len()).sum();
                    self.names = m
                        .meshes
                        .iter()
                        .enumerate()
                        .map(|(i, x)| {
                            (
                                if x.name.is_empty() {
                                    format!("Mesh {i}")
                                } else {
                                    x.name.clone()
                                },
                                x.indices.len() / 3,
                            )
                        })
                        .collect();
                    self.visible = vec![true; self.names.len()];
                    self.dimensions = m.dimensions.to_array();
                    self.title = m.name;
                    self.warnings = m.warnings;
                    self.cam = Camera {
                        ortho: self.settings.ortho,
                        ..Camera::default()
                    };
                    self.fit_pending = true;
                    self.dirty = true;
                }
            }
        }
    }
    fn adjacent(&mut self, delta: isize, ctx: &egui::Context) {
        let Some(current) = self.current.as_ref() else {
            return;
        };
        let Some(dir) = current.parent() else { return };
        let Ok(entries) = std::fs::read_dir(dir) else {
            return;
        };
        let mut files: Vec<_> = entries
            .filter_map(Result::ok)
            .map(|x| x.path())
            .filter(|p| {
                p.is_file()
                    && p.extension()
                        .and_then(|e| e.to_str())
                        .is_some_and(|e| EXTENSIONS.contains(&e.to_lowercase().as_str()))
            })
            .collect();
        files.sort_by_key(|p| p.file_name().unwrap_or_default().to_string_lossy().to_lowercase());
        if let Some(i) = files.iter().position(|p| p == current) {
            let next = (i as isize + delta).rem_euclid(files.len() as isize) as usize;
            self.open(files[next].clone(), ctx);
        }
    }
    fn start_bench(&mut self) {
        if self.triangles == 0 || self.loading.is_some() {
            return;
        }
        let now = Instant::now();
        self.cam = Camera {
            ortho: self.settings.ortho,
            ..Camera::default()
        };
        self.visible.fill(true);
        self.fit_pending = false;
        self.report = None;
        self.bench = Some(Bench {
            start: now,
            last: now,
            samples: vec![],
            elapsed: 0.,
        });
        self.dirty = true;
    }
    fn finish_bench(&mut self) {
        let Some(b) = self.bench.take() else { return };
        if b.samples.is_empty() {
            return;
        }
        let mut times: Vec<f64> = b.samples.iter().map(|s| s.0).collect();
        times.sort_by(f64::total_cmp);
        let avg = times.iter().sum::<f64>() / times.len() as f64;
        let p95 = times[((times.len() - 1) as f64 * 0.95).ceil() as usize];
        let cpu = b.samples.iter().map(|s| s.1).sum::<f64>() / times.len() as f64;
        let size = self.gpu.size();
        let summary = format!(
            "{:.1} FPS | mean {:.2} ms | p95 {:.2} ms | CPU submit {:.2} ms | {} samples",
            1000. / avg,
            avg,
            p95,
            cpu,
            times.len()
        );
        let mut csv = format!(
            "# adapter: {}\n# model: {}\n# viewport: {}x{}\n# triangles: {}\n# vertices: {}\n# mode: {}\n# nearest: {}\n# import_ms: {:.3}\n# upload_cpu_ms: {:.3}\n# asset_gpu_bytes: {}\n# gpu_vertex_stride: {}\n# gpu_draw_batches: {}\n# spatial_batches: {}\n# optimized_meshes: {}\n# spatial_culling: {}\n# ortho: {}\n# {}\nframe,interval_ms,cpu_submit_ms\n",
            self.adapter,
            self.title,
            size[0],
            size[1],
            self.triangles,
            self.vertices,
            self.mode,
            self.nearest,
            self.import_ms,
            self.upload_ms,
            self.gpu.bytes,
            self.gpu.vertex_stride(), self.gpu.draw_batches(), self.gpu.spatial_batches(), self.optimized_mesh_count, self.gpu.spatial_culling, self.cam.ortho,
            summary
        );
        if let Some(header)=csv.find("frame,interval_ms,cpu_submit_ms\n") {
            csv.insert_str(header,&format!("# layer_colors: {}\n",self.gpu.use_layer_colors && matches!(self.mode,0|1|5)));
        }
        if self.mode == 5 {
            let relief = self.gpu.relief;
            if let Some(header) = csv.find("frame,interval_ms,cpu_submit_ms\n") {
                csv.insert_str(header, &format!("# relief_azimuth: {:.1}\n# relief_elevation: {:.1}\n# relief_ambient: {:.3}\n", relief.azimuth, relief.elevation, relief.ambient));
            }
        }
        for (i, (dt, cpu)) in b.samples.iter().enumerate() {
            csv.push_str(&format!("{},{:.4},{:.4}\n", i + 1, dt, cpu));
        }
        self.report = Some(Report { summary, csv });
    }
    fn mark_settings_dirty(&mut self) {
        self.settings_dirty = true;
    }
    fn sync_settings_from_state(&mut self, ctx: &egui::Context) {
        self.settings.mode = self.mode;
        self.settings.nearest = self.nearest;
        self.settings.cutoff = self.cutoff;
        self.settings.bg = self.bg;
        self.settings.render_scale = self.render_scale;
        self.settings.ortho = self.cam.ortho;
        self.settings.spin = self.spin;
        let size = ctx.input(|i| i.screen_rect().size());
        if size.x.is_finite() && size.y.is_finite() && size.x > 100.0 && size.y > 100.0 {
            self.settings.window_width = size.x;
            self.settings.window_height = size.y;
        }
    }
    fn save_settings_if_needed(&mut self, ctx: &egui::Context) {
        self.sync_settings_from_state(ctx);
        if !self.settings_dirty {
            return;
        }
        match save_settings_file(&self.settings) {
            Ok(()) => self.settings_dirty = false,
            Err(e) => self.error = Some(format!("Could not save settings.toml: {e}")),
        }
    }
    fn capture_png(&mut self, size: [u32; 2], label: &str) {
        self.capture_status = None;
        // Snapshot the camera and viewport already displayed, before processing
        // this frame's orbit/auto-rotation. Capture never resets or mutates either.
        let camera = self.cam;
        let source_size = self.gpu.size();
        let result = (|| -> anyhow::Result<PathBuf> {
            let exe = std::env::current_exe()?;
            let dir = exe.parent().ok_or_else(|| anyhow::anyhow!("Executable has no parent directory"))?;
            let image = self.gpu.capture_image(
                size, source_size, &camera, self.mode, self.cutoff,
                self.nearest, &self.visible, self.bg, self.settings.transparent_capture,
            )?;
            capture::save_unique_png(dir, &self.title, label, &image)
        })();
        // Do not count the time spent exporting as camera animation time.
        self.last_frame = Instant::now();
        match result {
            Ok(path) => {
                self.error = None;
                self.capture_status = Some(format!("Saved: {}", path.display()));
            }
            Err(e) => self.error = Some(format!("Capture failed: {e:#}")),
        }
    }
}

impl Drop for Viewer {
    fn drop(&mut self) {
        // update() already saved the real viewport into settings. A new egui
        // context has no real window and must not overwrite those dimensions.
        let _ = save_settings_file(&self.settings);
    }
}

impl eframe::App for Viewer {
    fn update(&mut self, ctx: &egui::Context, _frame: &mut eframe::Frame) {
        self.poll_load();
        if self.loading.is_none() && self.bench.is_none() {
            let dropped = ctx.input(|i| {
                i.raw
                    .dropped_files
                    .iter()
                    .filter_map(|f| f.path.clone())
                    .find(|p| {
                        p.extension()
                            .and_then(|x| x.to_str())
                            .is_some_and(|x| EXTENSIONS.contains(&x.to_lowercase().as_str()))
                    })
            });
            if let Some(p) = dropped {
                self.open(p, ctx);
            }
            if !self.project_ui.open && !ctx.wants_keyboard_input() && ctx.input(|i| i.key_pressed(egui::Key::Home)) {
                self.fit_pending = true;
                self.dirty = true;
            }
            if !self.project_ui.open && !ctx.wants_keyboard_input() && ctx.input(|i| i.key_pressed(egui::Key::ArrowRight)) {
                self.adjacent(1, ctx);
            }
            if !self.project_ui.open && !ctx.wants_keyboard_input() && ctx.input(|i| i.key_pressed(egui::Key::ArrowLeft)) {
                self.adjacent(-1, ctx);
            }
        }
        let locked = self.bench.is_some();
        egui::TopBottomPanel::top("toolbar").show(ctx, |ui| {
            ui.horizontal_wrapped(|ui| {
                ui.add_enabled_ui(!locked && self.loading.is_none(), |ui| {
                    if ui.button("Open...").clicked() {
                        if let Some(p) = rfd::FileDialog::new()
                            .add_filter("3D models", EXTENSIONS)
                            .add_filter("All files", &["*"])
                            .pick_file()
                        {
                            self.open(p, ctx);
                        }
                    }
                    #[cfg(windows)]
                    if ui.button("Windows integration...").clicked() {
                        self.windows_ui.open();
                    }
                    if ui.button("<").on_hover_text("Previous file (Left)").clicked() {
                        self.adjacent(-1, ctx);
                    }
                    if ui.button(">")
                        .on_hover_text("Next file (Right)")
                        .clicked()
                    {
                        self.adjacent(1, ctx);
                    }
                    if ui.button("Reload").clicked() {
                        if let Some(p) = self.current.clone() {
                            self.open(p, ctx);
                        }
                    }
                    if ui.button("Fit / Home").clicked() {
                        self.fit_pending = true;
                        self.dirty = true;
                    }
                    if ui.checkbox(&mut self.cam.ortho, "Ortho").changed() {
                        self.mark_settings_dirty();
                        self.dirty = true;
                    }
                    if ui.checkbox(&mut self.settings.dolly_zoom, "Dolly / cutaway")
                        .on_hover_text("Move the camera physically through geometry. Off: optical close-up without near-plane cuts.")
                        .changed()
                    {
                        if !self.settings.dolly_zoom {
                            self.cam.protect_geometry();
                        }
                        self.mark_settings_dirty();
                        self.dirty = true;
                    }
                    if ui.checkbox(&mut self.spin, "Auto rotate").changed() {
                        self.mark_settings_dirty();
                        self.dirty = true;
                    }
                    ui.separator();
                    let prev = self.mode;
                    egui::ComboBox::from_id_salt("mode")
                        .selected_text([
                            "Lit",
                            "Unlit",
                            "Solid",
                            "Normals",
                            "UV checker",
                            "Relief",
                        ][self.mode as usize])
                        .show_ui(ui, |ui| {
                            for (i, n) in [
                                "Lit",
                                "Unlit",
                                "Solid",
                                "Normals",
                                "UV checker",
                                "Relief",
                            ]
                            .iter()
                            .enumerate()
                            {
                                ui.selectable_value(&mut self.mode, i as u32, *n);
                            }
                        });
                    if prev != self.mode {
                        self.mark_settings_dirty();
                        self.dirty = true;
                    }
                    if ui.checkbox(&mut self.nearest, "Nearest").changed() {
                        self.mark_settings_dirty();
                        self.dirty = true;
                    }
                });
                if self.loading.is_some() {
                    ui.spinner();
                    ui.label("Importing...");
                }
            });
        });
        egui::SidePanel::right("info")
            .default_width(300.)
            .resizable(true)
            .show(ctx, |ui| {
                ui.heading("Native3D / Phase 2");
                ui.label(&self.adapter);
                ui.separator();
                ui.label(&self.title);
                if self.project.is_some() && ui.add_enabled(!locked,egui::Button::new("Project...")).clicked() {
                    self.project_ui.open = true;
                }
                ui.label(format!("Triangles: {}", self.triangles));
                ui.label(format!("Vertices: {}", self.vertices));
                if self.project.is_some() {ui.label(format!("GPU vertex stride: {} bytes", self.gpu.vertex_stride()));}
                ui.label(format!("Draw meshes: {}", self.names.len()));
                let batches = self.gpu.draw_batches();
                if batches != self.names.len() {
                    ui.small(format!("GPU draw blocks: {batches}"));
                }
                ui.label(format!(
                    "Size: {:.3} x {:.3} x {:.3} ({})",
                    self.dimensions[0], self.dimensions[1], self.dimensions[2], if self.metric_model {"mm, Y-up"} else {"source units"}
                ));
                ui.label(format!(
                    "Asset GPU buffers/textures: {:.1} MiB",
                    self.gpu.bytes as f64 / 1048576.
                ));
                ui.label(format!(
                    "Import: {:.1} ms | upload CPU: {:.1} ms",
                    self.import_ms, self.upload_ms
                ));
                let size = self.gpu.size();
                ui.label(format!("Viewport: {} x {} px", size[0], size[1]));
                ui.label(format!("3D submissions: {}", self.renders));
                if self.spin || locked {
                    ui.label(format!(
                        "Frame interval: {:.1} ms | CPU: {:.2} ms",
                        self.frame_ms, self.cpu_ms
                    ));
                } else {
                    ui.small("Idle: 3D rendering only on changes");
                }
                if let Some(e) = &self.error {
                    ui.colored_label(egui::Color32::LIGHT_RED, e);
                }
                if !self.warnings.is_empty() {
                    egui::CollapsingHeader::new(format!("Warnings ({})", self.warnings.len()))
                        .show(ui, |ui| {
                            for w in &self.warnings {
                                ui.label(w);
                            }
                        });
                }
                ui.separator();
                ui.add_enabled_ui(!locked, |ui| {
                    if let Some(project)=&self.project {
                        if let Some(colors)=&project.layer_colors {
                            ui.label("Color source");
                            let before=self.gpu.use_layer_colors;
                            ui.horizontal(|ui|{
                                ui.selectable_value(&mut self.gpu.use_layer_colors,false,"Model");
                                ui.selectable_value(&mut self.gpu.use_layer_colors,true,"Layer colors");
                            });
                            if before!=self.gpu.use_layer_colors {self.dirty=true;}
                            ui.collapsing(format!("{} color bands / {} plate(s)",colors.bands.len(),colors.plate_count),|ui|{
                                for b in &colors.bands {ui.horizontal(|ui|{
                                    let (rect,_)=ui.allocate_exact_size(egui::vec2(16.,16.),egui::Sense::hover());
                                    ui.painter().rect_filled(rect,2.,egui::Color32::from_rgb(b.color[0],b.color[1],b.color[2]));
                                    ui.label(format!("{:.3} mm | filament {} | #{:02X}{:02X}{:02X}",b.start_mm,b.slot,b.color[0],b.color[1],b.color[2]));
                                });}
                                ui.small("Opaque filament colors; boundaries are layer bottoms. No optical mixing.");
                            });
                            if !matches!(self.mode,0|1|5) {ui.small("Layer colors are shown in Lit, Unlit and Relief.");}
                        } else if let Some(note)=&project.layer_color_note {
                            ui.small(note);
                        }
                    }
                    if ui
                        .add(
                            egui::Slider::new(&mut self.render_scale, 0.5..=1.0)
                                .step_by(0.25)
                                .text("Resolution scale"),
                        )
                        .changed()
                    {
                        self.mark_settings_dirty();
                        self.dirty = true;
                    }
                    if ui
                        .add(egui::Slider::new(&mut self.bg, 0.02..=0.85).text("Background"))
                        .changed()
                    {
                        self.mark_settings_dirty();
                        self.dirty = true;
                    }
                    if ui
                        .add(
                            egui::Slider::new(&mut self.cutoff, 0.0..=1.0)
                                .text("Alpha cutoff multiplier"),
                        )
                        .on_hover_text("1.0 uses the original material alpha cutoff. Lower values retain more of the texture mask.")
                        .changed()
                    {
                        self.mark_settings_dirty();
                        self.dirty = true;
                    }
                    if self.cutoff != 1.0 && ui.small_button("Reset alpha cutoff").clicked() {
                        self.cutoff = 1.0;
                        self.mark_settings_dirty();
                        self.dirty = true;
                    }
                    if self.mode == 5 {
                        ui.separator();
                        ui.label("Relief lighting");
                        let mut changed = false;
                        changed |= ui.add(egui::Slider::new(&mut self.settings.relief.azimuth, 0.0..=360.0)
                            .step_by(1.0).suffix("°").text("Direction"))
                            .on_hover_text("0: right, 90: top, 180: left, 270: bottom. Relative to the camera.").changed();
                        changed |= ui.add(egui::Slider::new(&mut self.settings.relief.elevation, 5.0..=75.0)
                            .step_by(1.0).suffix("°").text("Elevation"))
                            .on_hover_text("Lower values give more grazing light and emphasize shallow details.").changed();
                        changed |= ui.add(egui::Slider::new(&mut self.settings.relief.ambient, 0.05..=0.65)
                            .step_by(0.01).text("Ambient fill"))
                            .on_hover_text("Lower values increase contrast; higher values soften the shaded areas.").changed();
                        if ui.small_button("Reset relief light").clicked() {
                            self.settings.relief = ReliefLight::default();
                            changed = true;
                        }
                        if changed {
                            self.gpu.relief = self.settings.relief;
                            self.mark_settings_dirty();
                            self.dirty = true;
                        }
                        ui.small("Directional surface shading; no cast shadows.");
                    }
                    ui.collapsing("Performance", |ui| {
                        if ui.checkbox(&mut self.settings.optimize_meshes, "Optimize large opaque meshes").on_hover_text("Spatial grouping and vertex-cache optimization; applies on open/reload.").changed(){self.mark_settings_dirty();}
                        if ui.checkbox(&mut self.settings.spatial_culling, "Skip off-screen blocks").changed(){self.gpu.spatial_culling=self.settings.spatial_culling;self.mark_settings_dirty();self.dirty=true;}
                        if ui.checkbox(&mut self.settings.packed_3mf, "Compact 3MF vertices (20 B)").on_hover_text("Optional quantized normals and 8-bit palette; applies on open/reload. Falls back to full precision for unsupported data.").changed(){self.mark_settings_dirty();}
                        if ui.button("Recommended defaults").on_hover_text("Compact 20 B on; other optimizations off. Reload to apply.").clicked(){
                            self.settings.optimize_meshes=false;self.settings.spatial_culling=false;self.settings.packed_3mf=true;
                            self.gpu.spatial_culling=false;self.mark_settings_dirty();self.dirty=true;
                        }
                        ui.small("Cache and compact layout: reload to apply. No LOD or decimation.");
                        ui.small(format!("Optimized meshes: {} | spatial blocks: {}",self.optimized_mesh_count,self.gpu.spatial_batches()));
                    });
                    ui.collapsing("Meshes", |ui| {
                        ui.horizontal(|ui| {
                            if ui.button("All").clicked() {
                                self.visible.fill(true);
                                self.fit_pending = true;
                                self.dirty = true;
                            }
                            if ui.button("None").clicked() {
                                self.visible.fill(false);
                                self.fit_pending = true;
                                self.dirty = true;
                            }
                        });
                        egui::ScrollArea::vertical().max_height(180.).show(ui, |ui| {
                            for (i, (n, count)) in self.names.iter().enumerate() {
                                if ui
                                    .checkbox(&mut self.visible[i], format!("{n} ({count})"))
                                    .changed()
                                {
                                    self.fit_pending = true;
                                    self.dirty = true;
                                }
                            }
                        });
                    });
                });
                ui.separator();
                ui.heading("Internal PNG capture");
                ui.small("Renders the current camera and framing off-screen. PNG saved next to the executable; no dialog.");
                ui.add_enabled_ui(!locked && self.loading.is_none() && self.triangles > 0, |ui| {
                    if ui.checkbox(&mut self.settings.transparent_capture, "Transparent background").changed() {
                        self.mark_settings_dirty();
                    }
                    ui.horizontal_wrapped(|ui| {
                        if ui.button("720p").clicked() {
                            self.capture_png([1280, 720], "720p");
                        }
                        if ui.button("1080p").clicked() {
                            self.capture_png([1920, 1080], "1080p");
                        }
                        if ui.button("4K").clicked() {
                            self.capture_png([3840, 2160], "4k");
                        }
                        if ui.button("8K").clicked() {
                            self.capture_png([7680, 4320], "8k");
                        }
                    });
                    ui.small("16:9 output; transparent or background-colored padding preserves the entire view.");
                });
                ui.separator();
                if let Some(status) = &self.capture_status {
                    ui.small(status);
                }
                ui.heading("Benchmark");
                ui.small("2 s warm-up + 10 s measured rotation. Keep the viewport unchanged.");
                ui.add_enabled_ui(!locked && self.loading.is_none(), |ui| {
                    ui.horizontal_wrapped(|ui| {
                        if ui.button("20k").clicked() {
                            self.demo(100, 100, ctx);
                        }
                        if ui.button("200k").clicked() {
                            self.demo(400, 250, ctx);
                        }
                        if ui.button("1M").clicked() {
                            self.demo(1000, 500, ctx);
                        }
                        if ui.button("Run").clicked() {
                            self.start_bench();
                        }
                    });
                });
                if let Some(b) = &self.bench {
                    ui.add(egui::ProgressBar::new((b.elapsed / 12.) as f32).show_percentage());
                    if ui.button("Cancel").clicked() {
                        self.bench = None;
                    }
                }
                if let Some(report) = &self.report {
                    ui.label(&report.summary);
                    if ui.button("Save CSV...").clicked() {
                        if let Some(p) = rfd::FileDialog::new()
                            .set_file_name("native3d-benchmark.csv")
                            .save_file()
                        {
                            if let Err(e) = std::fs::write(p, &report.csv) {
                                self.error = Some(e.to_string());
                            }
                        }
                    }
                }
                ui.separator();
                ui.small("LMB orbit | RMB/MMB pan | wheel optical zoom (Dolly: physical) | Home fit | Left/Right browse");
                ui.small("Static meshes only. No full PBR, bones or animation yet.");
            });
        egui::CentralPanel::default()
            .frame(egui::Frame::NONE)
            .show(ctx, |ui| {
                let (rect, response) = ui.allocate_exact_size(
                    ui.available_size().max(egui::vec2(1., 1.)),
                    egui::Sense::click_and_drag(),
                );
                let px = ctx.pixels_per_point() * self.render_scale;
                let size = [
                    (rect.width() * px).round().max(1.) as u32,
                    (rect.height() * px).round().max(1.) as u32,
                ];
                if self.gpu.resize(size) {
                    self.dirty = true;
                    if self.bench.is_some() {
                        self.bench = None;
                        self.error = Some("Benchmark cancelled: viewport resized".into());
                    }
                }
                if self.bench.is_none() {
                    let delta = ctx.input(|i| i.pointer.delta());
                    if response.dragged_by(egui::PointerButton::Primary) {
                        self.cam.yaw -= delta.x * 0.009;
                        self.cam.pitch = (self.cam.pitch + delta.y * 0.009).clamp(-1.55, 1.55);
                        self.dirty = true;
                    }
                    if response.dragged_by(egui::PointerButton::Secondary)
                        || response.dragged_by(egui::PointerButton::Middle)
                    {
                        self.cam.pan(delta.x, delta.y, rect.height());
                        self.dirty = true;
                    }
                    if response.hovered() {
                        let scroll = ctx.input(|i| i.smooth_scroll_delta.y);
                        if scroll != 0. {
                            self.cam.zoom(scroll, self.settings.dolly_zoom);
                            self.dirty = true;
                        }
                    }
                    if response.double_clicked() {
                        self.fit_pending = true;
                        self.dirty = true;
                    }
                }
                if self.fit_pending && self.bench.is_none() {
                    let [w,h]=self.gpu.size();
                    if w>0 && h>0 {
                        self.gpu.fit(&mut self.cam,&self.visible,w as f32/h as f32);
                        self.fit_pending=false;
                        self.dirty=true;
                    }
                }
                let now = Instant::now();
                if let Some(b) = &mut self.bench {
                    b.elapsed = b.start.elapsed().as_secs_f64();
                    self.cam.yaw = 0.65 + b.elapsed as f32 * 0.7;
                    self.cam.pitch = 0.4;
                    self.dirty = true;
                } else if self.spin {
                    let dt = now.duration_since(self.last_frame).as_secs_f32().min(0.05);
                    self.cam.yaw += dt * 0.7;
                    self.dirty = true;
                }
                if self.dirty {
                    if self.bench.is_none() && !self.settings.dolly_zoom {
                        self.cam.protect_geometry();
                    }
                    let start = Instant::now();
                    self.gpu.render(
                        &self.cam,
                        self.mode,
                        self.cutoff,
                        self.nearest,
                        &self.visible,
                        self.bg,
                    );
                    self.cpu_ms = start.elapsed().as_secs_f64() * 1000.;
                    self.frame_ms = now.duration_since(self.last_frame).as_secs_f64() * 1000.;
                    self.last_frame = now;
                    self.renders += 1;
                    self.dirty = false;
                    if let Some(b) = &mut self.bench {
                        let dt = now.duration_since(b.last).as_secs_f64() * 1000.;
                        b.last = now;
                        if b.elapsed >= 2. && b.elapsed <= 12. {
                            b.samples.push((dt, self.cpu_ms));
                        }
                    }
                }
                if self.bench.as_ref().is_some_and(|b| b.elapsed >= 12.) {
                    self.finish_bench();
                }
                if let Some(id) = self.gpu.id {
                    ui.painter().image(
                        id,
                        rect,
                        egui::Rect::from_min_max(egui::Pos2::ZERO, egui::pos2(1., 1.)),
                        egui::Color32::WHITE,
                    );
                }
            });
        if let Some(project) = &self.project {
            let before = self.settings.resolve_makerworld_links;
            self.project_ui.show(ctx, project, &mut self.settings.resolve_makerworld_links);
            if before != self.settings.resolve_makerworld_links { self.mark_settings_dirty(); ctx.request_repaint(); }
        }
        #[cfg(windows)]
        self.windows_ui.show(ctx);
        self.save_settings_if_needed(ctx);
        if self.spin || self.bench.is_some() {
            ctx.request_repaint();
        }
        if self.loading.is_some() {
            ctx.request_repaint_after(std::time::Duration::from_millis(100));
        }
    }
}
fn app_icon() -> egui::IconData {
    let image = image::load_from_memory_with_format(include_bytes!("../assets/icons/app.png"), image::ImageFormat::Png)
        .expect("valid embedded app icon").to_rgba8();
    let (width, height) = image.dimensions();
    egui::IconData { rgba: image.into_raw(), width, height }
}

fn main() -> eframe::Result<()> {
    let initial = std::env::args_os().nth(1).map(PathBuf::from);
    let settings = load_settings();
    let mut options = eframe::NativeOptions {
        renderer: eframe::Renderer::Wgpu,
        viewport: egui::ViewportBuilder::default()
            // Let the OS choose the maximized work area (including DPI and
            // taskbar); do not combine this with the previous client size.
            .with_icon(app_icon())
            .with_maximized(true)
            .with_min_inner_size([700., 420.]),
        persist_window: false,
        vsync: false,
        ..Default::default()
    };
    options.wgpu_options.present_mode = eframe::wgpu::PresentMode::AutoNoVsync;
    eframe::run_native(
        "Native3D Viewer - experimental",
        options,
        Box::new(move |cc| Ok(Box::new(Viewer::new(cc, initial, settings.clone())))),
    )
}

#[cfg(test)]
mod settings_tests {
    use super::*;

    #[test]
    fn embedded_window_icon_has_transparency() {
        let icon = app_icon();
        assert_eq!((icon.width, icon.height), (128, 128));
        assert_eq!(icon.rgba.len(), 128 * 128 * 4);
        assert!(icon.rgba.chunks_exact(4).any(|px| px[3] == 0));
        assert!(icon.rgba.chunks_exact(4).any(|px| px[3] == 255));
    }

    #[test]
    fn unsafe_alpha_multiplier_is_migrated() {
        assert_eq!(safe_alpha_multiplier(2.0), 1.0);
        assert_eq!(safe_alpha_multiplier(1.0), 1.0);
        assert_eq!(safe_alpha_multiplier(0.75), 0.75);
        assert_eq!(safe_alpha_multiplier(f32::NAN), 1.0);
    }

    #[test]
    fn older_settings_keep_preferences_and_default_to_transparent_capture() {
        let old = r#"window_width = 1400.0
window_height = 900.0
mode = 2
nearest = true
cutoff = 0.75
bg = 0.25
render_scale = 0.5
ortho = true
spin = false
"#;
        let settings: ViewerSettings = toml::from_str(old).unwrap();
        assert_eq!(settings.window_width, 1400.0);
        assert_eq!(settings.mode, 2);
        assert!(settings.ortho && settings.nearest && settings.transparent_capture);
        let roundtrip: ViewerSettings = toml::from_str(&toml::to_string(&settings).unwrap()).unwrap();
        assert!(roundtrip.transparent_capture);
        assert!(!settings.dolly_zoom && !roundtrip.dolly_zoom);
        assert!(!settings.resolve_makerworld_links && !roundtrip.resolve_makerworld_links);
        assert!(!roundtrip.optimize_meshes && !roundtrip.spatial_culling && roundtrip.packed_3mf);
        assert_eq!(roundtrip.relief, ReliefLight::default());
    }

    #[test]
    fn relief_preferences_roundtrip() {
        let settings = ViewerSettings { mode: 5, relief: ReliefLight { azimuth: 270.0, elevation: 12.0, ambient: 0.34 }, ..Default::default() };
        let restored: ViewerSettings = toml::from_str(&toml::to_string_pretty(&settings).unwrap()).unwrap();
        assert_eq!(restored.mode, 5);
        assert_eq!(restored.relief, settings.relief);
    }
}
