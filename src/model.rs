use anyhow::{bail, Context, Result};
use asset_importer::{Scene, postprocess::PostProcessSteps as P, material::TextureType, texture::TextureData};
use bytemuck::{Pod, Zeroable};
use glam::Vec3;
use image::RgbaImage;
use std::{collections::HashMap, path::Path, sync::Arc};

#[repr(C)]
#[derive(Clone, Copy, Pod, Zeroable)]
pub struct Vertex {
    pub p: [f32;3], pub n: [f32;3], pub uv: [f32;2], pub color: [f32;4],
}
#[derive(Clone)]
pub struct Material {
    pub color: [f32;4], pub texture: Option<Arc<RgbaImage>>,
    // 0 opaque, 1 cutout, 2 blend
    pub alpha: u32, pub cutoff: f32, pub uv_channel: usize,
}
impl Default for Material {
    fn default() -> Self { Self { color: [0.72,0.75,0.81,1.0], texture: None, alpha:0, cutoff:0.5, uv_channel:0 } }
}
pub struct Mesh { pub name:String, pub vertices:Vec<Vertex>, pub indices:Vec<u32>, pub material:usize }
pub struct Model { pub name:String, pub meshes:Vec<Mesh>, pub materials:Vec<Material>, pub dimensions:Vec3, pub warnings:Vec<String> }
impl Model {
    pub fn normalize(&mut self) -> Result<()> {
        let mut lo=Vec3::splat(f32::INFINITY); let mut hi=Vec3::splat(f32::NEG_INFINITY);
        for m in &self.meshes { for v in &m.vertices {
            let p=Vec3::from(v.p); if !p.is_finite() { bail!("Non-finite vertex") } lo=lo.min(p); hi=hi.max(p);
        }}
        if !lo.is_finite() || !hi.is_finite() { bail!("No triangle geometry") }
        self.dimensions=hi-lo;
        let radius=self.dimensions.length()*0.5;
        if !radius.is_finite() { bail!("Invalid model bounds") }
        let center=lo+self.dimensions*0.5; let scale=if radius>0.0 { 1.0/radius } else {1.0};
        for m in &mut self.meshes { for v in &mut m.vertices { v.p=((Vec3::from(v.p)-center)*scale).to_array(); } }
        Ok(())
    }
}
fn read_texture(scene:&Scene, base:&Path, name:&str)->Result<RgbaImage> {
    if let Some(t)=scene.embedded_texture_by_name(name)? {
        return match t.data()? {
            TextureData::Compressed(bytes)=>Ok(image::load_from_memory(&bytes)?.to_rgba8()),
            TextureData::Texels(texels)=>RgbaImage::from_raw(t.width() as u32,t.height() as u32,texels.into_iter().flat_map(|x| [x.r,x.g,x.b,x.a]).collect()).context("Invalid embedded texture size"),
        };
    }
    let normalized=name.replace('\\',"/"); let path=Path::new(&normalized);
    let mut candidates=vec![base.join(path)];
    if let Some(file)=path.file_name(){ candidates.push(base.join(file)); }
    for candidate in candidates { if candidate.is_file() { return Ok(image::open(candidate)?.to_rgba8()); } }
    bail!("Texture not found: {name}")
}
pub fn load(path:&Path)->Result<Model> {
    let scene=Scene::from_file_with_flags(path, P::TRIANGULATE | P::GEN_SMOOTH_NORMALS | P::JOIN_IDENTICAL_VERTICES | P::PRE_TRANSFORM_VERTICES | P::IMPROVE_CACHE_LOCALITY | P::FLIP_UVS | P::VALIDATE_DATA_STRUCTURE)
        .with_context(||format!("Importing {}",path.display()))?;
    let base=path.parent().unwrap_or(Path::new("."));
    let mut warnings=Vec::new(); let mut cache:HashMap<String,Option<Arc<RgbaImage>>>=HashMap::new();
    let mut materials=Vec::new();
    for m in scene.materials() {
        let mut mat=Material::default();
        if let Some(c)=m.base_color() { mat.color=[c.r,c.g,c.b,c.a]; }
        else if let Some(c)=m.diffuse_color(){mat.color=[c.r,c.g,c.b,1.0];}
        if let Some(o)=m.opacity(){mat.color[3]=mat.color[3].min(o);}
        if let Some(tex)=m.base_color_texture(0).or_else(||m.texture(TextureType::Diffuse,0)) {
            mat.uv_channel=tex.uv_index as usize;
            mat.texture=cache.entry(tex.path.clone()).or_insert_with(||match read_texture(&scene,base,&tex.path){Ok(i)=>Some(Arc::new(i)),Err(e)=>{warnings.push(e.to_string());None}}).clone();
        }
        let texture_has_alpha=mat.texture.as_ref().is_some_and(|im|im.pixels().any(|p|p[3]<255));
        mat.alpha=if mat.color[3]<0.995 {2} else if texture_has_alpha {1} else {0};
        // glTF alpha mode overrides the fallback heuristic.
        if let Ok(Some(mode))=m.get_string_property_str("$mat.gltf.alphaMode") {
            mat.alpha=match mode.as_str(){"BLEND"=>2,"MASK"=>1,"OPAQUE"=>0,_=>mat.alpha};
        }
        if let Ok(Some(c))=m.get_float_property_str("$mat.gltf.alphaCutoff") {mat.cutoff=c;}
        materials.push(mat);
    }
    if materials.is_empty(){ materials.push(Material::default()); }
    let mut meshes=Vec::new();
    for mesh in scene.meshes() {
        let indices:Vec<u32>=mesh.triangle_indices_iter().collect(); if indices.is_empty(){continue}
        let positions=mesh.vertices_raw(); let normals=mesh.normals_raw();
        let material=mesh.material_index().min(materials.len()-1);
        let uv=mesh.texture_coords_raw(materials[material].uv_channel.min(7)); let colors=mesh.vertex_colors_raw(0);
        if indices.iter().any(|&i| i as usize>=positions.len()){bail!("Invalid mesh index")}
        let vertices=positions.iter().enumerate().map(|(i,p)|{
            let n=normals.get(i).map(|v|[v.x,v.y,v.z]).unwrap_or([0.,1.,0.]);
            let uv=uv.get(i).map(|v|[v.x,v.y]).unwrap_or([0.,0.]);
            let color=colors.get(i).map(|c|[c.r,c.g,c.b,c.a]).unwrap_or([1.;4]);
            Vertex{p:[p.x,p.y,p.z],n,uv,color}
        }).collect();
        meshes.push(Mesh{name:mesh.name().to_string(),vertices,indices,material});
    }
    if meshes.is_empty(){bail!("No triangle meshes found (point clouds and lines are not supported)")}
    let mut model=Model{name:path.file_name().unwrap_or_default().to_string_lossy().into_owned(),meshes,materials,dimensions:Vec3::ZERO,warnings};
    model.normalize()?; Ok(model)
}

// Deterministic indexed stress mesh: 2*n*m triangles, no duplicated triangle vertices.
pub fn torus(n:u32,m:u32)->Model {
    let mut vertices=Vec::with_capacity(((n+1)*(m+1)) as usize); let mut indices=Vec::with_capacity((n*m*6) as usize);
    for i in 0..=n { let u=i as f32/n as f32*std::f32::consts::TAU; let (su,cu)=u.sin_cos();
        for j in 0..=m {let v=j as f32/m as f32*std::f32::consts::TAU; let (sv,cv)=v.sin_cos();
            let r=0.72+0.26*cv;
            vertices.push(Vertex{p:[r*cu,0.26*sv,r*su],n:[cv*cu,sv,cv*su],uv:[i as f32/n as f32*8.,j as f32/m as f32*4.],color:[1.;4]});
        }
    }
    for i in 0..n {for j in 0..m {let a=i*(m+1)+j;let b=a+m+1;indices.extend([a,a+1,b,b,a+1,b+1]);}}
    let checker=RgbaImage::from_fn(256,256,|x,y|image::Rgba(if (x/32+y/32)%2==0 {[205,215,230,255]}else{[68,99,145,255]}));
    let mut model=Model{name:format!("Torus / {} triangles",2*n*m),meshes:vec![Mesh{name:"Torus".into(),vertices,indices,material:0}],materials:vec![Material{color:[1.;4],texture:Some(Arc::new(checker)),..Default::default()}],dimensions:Vec3::ZERO,warnings:vec![]};
    model.normalize().expect("valid torus"); model
}
#[cfg(test)]
mod tests {use super::*; #[test] fn torus_indices(){let m=torus(100,100);let g=&m.meshes[0];assert_eq!(g.indices.len()/3,20000);assert_eq!(g.vertices.len(),10201);assert!(g.indices.iter().all(|i|(*i as usize)<g.vertices.len()));} }

#[cfg(test)]
mod fixtures {
    use super::*;
    fn fixture(name:&str)->Model { load(&Path::new(env!("CARGO_MANIFEST_DIR")).join("examples").join(name)).expect("import fixture") }
    #[test] fn obj_texture() {let m=fixture("textured_quad.obj");assert_eq!(m.meshes.iter().map(|x|x.indices.len()/3).sum::<usize>(),2);assert!(m.materials.iter().any(|x|x.texture.is_some()));}
    #[test] fn glb_embedded_texture() {let m=fixture("textured_quad.glb");assert_eq!(m.meshes.iter().map(|x|x.indices.len()/3).sum::<usize>(),2);assert!(m.materials.iter().any(|x|x.texture.is_some()));}
    #[test] fn stl_mesh() {let m=fixture("tetrahedron.stl");assert_eq!(m.meshes.iter().map(|x|x.indices.len()/3).sum::<usize>(),4);}
    #[test] fn three_ds_mesh() {let m=fixture("quad.3ds");assert_eq!(m.meshes.iter().map(|x|x.indices.len()/3).sum::<usize>(),2);}
}
