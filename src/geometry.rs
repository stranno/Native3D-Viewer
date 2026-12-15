//! Import-time spatial grouping and cache optimization. No triangle simplification.
use crate::model::{Mesh, Model, Vertex};
use glam::{Mat4, Vec3, Vec4};
use std::ops::Range;

pub const BLOCK_TRIANGLES: usize = 65_536;
pub const LARGE_TRIANGLES: usize = 2 * BLOCK_TRIANGLES;

#[derive(Clone, Copy, Debug)]
pub struct Bounds { pub min: Vec3, pub max: Vec3 }
impl Bounds {
    pub fn empty() -> Self { Self { min: Vec3::splat(f32::INFINITY), max: Vec3::splat(f32::NEG_INFINITY) } }
    pub fn add(&mut self, p: Vec3) { self.min = self.min.min(p); self.max = self.max.max(p); }
    pub fn valid(self) -> bool { self.min.is_finite() && self.max.is_finite() && self.min.cmple(self.max).all() }
    pub fn corners(self) -> [Vec3; 8] {
        std::array::from_fn(|i| Vec3::new(if i&1==0 {self.min.x} else {self.max.x}, if i&2==0 {self.min.y} else {self.max.y}, if i&4==0 {self.min.z} else {self.max.z}))
    }
    pub fn from_indices(vertices:&[Vertex], indices:&[u32]) -> Self {
        let mut b=Self::empty(); for &i in indices { b.add(Vec3::from(vertices[i as usize].p)); } b
    }
}
#[derive(Clone, Debug)]
pub struct DrawRange { pub indices: Range<u32>, pub bounds: Bounds }

/// WebGPU clip space: -w<=x,y<=w, 0<=z<=w. An AABB is rejected only
/// if all its corners are outside the SAME plane (with a conservative margin).
/// Planes are precomputed once per frame; no GPU readback or occlusion queries.
pub struct Frustum { planes: [Vec4;6] }
impl Frustum {
    pub fn new(vp:Mat4) -> Self {
        let t=vp.transpose();let r0=t.x_axis;let r1=t.y_axis;let r2=t.z_axis;let r3=t.w_axis;
        Self{planes:[r3+r0,r3-r0,r3+r1,r3-r1,r2,r3-r2]}
    }
    pub fn intersects(&self,b:Bounds)->bool {
        if !b.valid(){return true}
        self.planes.iter().all(|p| {
            let n=p.truncate();
            let support=Vec3::new(if n.x>=0. {b.max.x}else{b.min.x},if n.y>=0. {b.max.y}else{b.min.y},if n.z>=0. {b.max.z}else{b.min.z});
            // Scale tolerance to the magnitude of the plane and operands, so very
            // tight optical zooms or near-plane cases cannot lose edge geometry.
            let tol=1e-5*(n.abs().dot(support.abs())+p.w.abs()+1.0);
            let d=n.dot(support)+p.w;
            !d.is_finite() || d>=-tol
        })
    }
}
fn spread(mut x:u32)->u32 {
    x &= 0x3ff; x=(x|(x<<16))&0x030000ff; x=(x|(x<<8))&0x0300f00f;
    x=(x|(x<<4))&0x030c30c3; (x|(x<<2))&0x09249249
}
fn morton(p:Vec3,b:Bounds)->u32 {
    let t=((p-b.min)/(b.max-b.min).max(Vec3::splat(1e-12))).clamp(Vec3::ZERO,Vec3::ONE)*1023.;
    spread(t.x as u32)|(spread(t.y as u32)<<1)|(spread(t.z as u32)<<2)
}
pub fn eligible(mesh:&Mesh,model:&Model)->bool {
    mesh.indices.len()/3>=LARGE_TRIANGLES && model.materials.get(mesh.material).is_some_and(|m|m.alpha==0)
}
/// The result has one flag per source mesh; the importer worker calls this
/// before GPU upload. Transparent/MASK meshes and synthetic benchmarks bypass it.
pub fn optimize_model(model:&mut Model)->anyhow::Result<Vec<bool>> {
    let flags:Vec<bool>=model.meshes.iter().map(|m|eligible(m,model)).collect();
    for (m,&yes) in model.meshes.iter_mut().zip(&flags) { if yes { optimize_mesh(m)?; } }
    Ok(flags)
}
fn optimize_mesh(m:&mut Mesh)->anyhow::Result<()> {
    if m.indices.len()%3!=0 || m.indices.iter().any(|&i|i as usize>=m.vertices.len()) || m.indices.len()/3>u32::MAX as usize || m.vertices.len()>u32::MAX as usize { anyhow::bail!("Invalid mesh for cache optimization"); }
    let b=Bounds::from_indices(&m.vertices,&m.indices);
    // 64-bit sort key includes original triangle ID for deterministic ties.
    let mut order:Vec<u64>=m.indices.chunks_exact(3).enumerate().map(|(i,t)| {
        let p=(Vec3::from(m.vertices[t[0] as usize].p)+Vec3::from(m.vertices[t[1] as usize].p)+Vec3::from(m.vertices[t[2] as usize].p))/3.;
        ((morton(p,b) as u64)<<32)|i as u64
    }).collect();
    order.sort_unstable();
    let mut sorted=Vec::with_capacity(m.indices.len());
    let mut remap=vec![u32::MAX;m.vertices.len()];
    let mut local_to_global=Vec::new(); let mut local=Vec::new();
    for block in order.chunks(BLOCK_TRIANGLES) {
        local.clear(); local_to_global.clear();
        for &key in block {
            let i=(key as u32 as usize)*3;
            for &v in &m.indices[i..i+3] {
                let slot=&mut remap[v as usize];
                if *slot==u32::MAX { *slot=local_to_global.len() as u32;local_to_global.push(v); }
                local.push(*slot);
            }
        }
        meshopt::optimize::optimize_vertex_cache_in_place(&mut local,local_to_global.len());
        sorted.extend(local.iter().map(|&i|local_to_global[i as usize]));
        for &v in &local_to_global {remap[v as usize]=u32::MAX;}
    }
    drop(order); drop(remap); drop(local_to_global); drop(local);
    m.indices=sorted;
    // First-use ordering improves fetch locality across blocks without changing
    // attributes. Keep unused vertices too (the reported vertex count is stable).
    let mut map=vec![u32::MAX;m.vertices.len()];
    let mut vertices=Vec::with_capacity(m.vertices.len());
    for i in &mut m.indices {
        let old=*i as usize;
        if map[old]==u32::MAX {map[old]=vertices.len() as u32; vertices.push(m.vertices[old]);}
        *i=map[old];
    }
    for (i,&v) in map.iter().enumerate(){if v==u32::MAX{vertices.push(m.vertices[i]);}}
    m.vertices=vertices;
    Ok(())
}

/// Compute draw bounds on actual referenced vertices. Ranges share buffers.
pub fn ranges(vertices:&[Vertex],indices:&[u32],spatial:bool)->Vec<DrawRange>{
    let step=if spatial{BLOCK_TRIANGLES*3}else{indices.len().max(1)};
    indices.chunks(step).enumerate().map(|(i,idx)|DrawRange{indices:(i*step) as u32..(i*step+idx.len()) as u32,bounds:Bounds::from_indices(vertices,idx)}).collect()
}

/// Stable fit proxy, independent of triangle ordering, GPU buffer splitting,
/// and vertex packing. Exact referenced positions for ordinary models; large
/// meshes use tight bounds of occupied spatial cells, never index-order chunks.
/// Cell bounds enclose every referenced vertex, so fitting cannot crop a face.
pub fn fit_points(vertices:&[Vertex],indices:&[u32])->Vec<Vec3>{
    let mut used=vec![false;vertices.len()];
    for &i in indices{used[i as usize]=true;}
    let count=used.iter().filter(|&&b|b).count();
    let positions=||vertices.iter().zip(used.iter()).filter_map(|(v,&b)|b.then_some(Vec3::from(v.p)));
    if count<=300_000{return positions().collect()}
    const N:usize=32;
    let mut whole=Bounds::empty();for p in positions(){whole.add(p);}
    if !whole.valid(){return vec![]}
    let extent=(whole.max-whole.min).max(Vec3::splat(1e-12));
    let mut cells=vec![Bounds::empty();N*N*N];
    for p in positions(){
        let t=((p-whole.min)/extent).clamp(Vec3::ZERO,Vec3::ONE)*(N as f32);
        let x=(t.x as usize).min(N-1);let y=(t.y as usize).min(N-1);let z=(t.z as usize).min(N-1);
        cells[(z*N+y)*N+x].add(p);
    }
    cells.into_iter().filter(|b|b.valid()).flat_map(Bounds::corners).collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    fn v(x:f32,y:f32,z:f32)->Vertex{Vertex{p:[x,y,z],n:[0.,0.,1.],uv:[x,y],color:[x,y,z,1.]}}
    #[test] fn reorder_preserves_all_triangle_corners_and_winding(){
        let mut m=Mesh{name:"fixture".into(),vertices:vec![v(0.,0.,0.),v(1.,0.,0.),v(0.,1.,0.),v(1.,1.,0.),v(9.,9.,9.)],indices:vec![0,1,2,2,1,3,0,1,2],material:0};
        fn triangles(m:&Mesh)->Vec<Vec<u8>>{let mut ts:Vec<_>=m.indices.chunks_exact(3).map(|t|t.iter().flat_map(|&i|bytemuck::bytes_of(&m.vertices[i as usize]).iter().copied()).collect()).collect();ts.sort();ts}
        let before=triangles(&m); optimize_mesh(&mut m).unwrap(); assert_eq!(before,triangles(&m));assert_eq!(m.vertices.len(),5);
    }
    #[test] fn frustum_respects_webgpu_depth_and_edges(){
        let f=Frustum::new(Mat4::IDENTITY);
        let b=|x,y,z|Bounds{min:Vec3::new(x,y,z),max:Vec3::new(x+0.1,y+0.1,z+0.1)};
        assert!(f.intersects(b(0.,0.,0.)));assert!(f.intersects(b(0.99,0.,0.5)));assert!(!f.intersects(b(1.2,0.,0.5)));assert!(!f.intersects(b(0.,0.,-0.2)));assert!(!f.intersects(b(0.,0.,1.2)));
        assert!(f.intersects(Bounds{min:Vec3::splat(-5.),max:Vec3::splat(5.)}));
    }
    #[test] fn fit_ignores_index_order_and_unused_vertices(){
        let vs=[v(0.,0.,0.),v(1.,0.,0.),v(0.,1.,0.),v(2.,2.,0.),v(999.,999.,999.)];
        let a=fit_points(&vs,&[0,1,2,2,1,3]);let b=fit_points(&vs,&[2,1,3,0,1,2]);assert_eq!(a,b);assert_eq!(a.len(),4);
        let rev:Vec<_>=vs.iter().rev().copied().collect();let mut c=fit_points(&rev,&[4,3,2,2,3,1]);c.reverse();assert_eq!(a,c);
    }
    #[test] fn fit_large_proxy_independent_of_order(){
        let vs:Vec<_>=(0..300_003).map(|i|v((i%503) as f32/503.,(i/503) as f32/600.,0.)).collect();
        let a:Vec<u32>=(0..vs.len() as u32).collect();let mut b=a.clone();b.reverse();
        assert_eq!(fit_points(&vs,&a),fit_points(&vs,&b));
    }
    #[test] fn bounds_ignore_unused_vertices(){let vs=[v(0.,0.,0.),v(1.,0.,0.),v(0.,1.,0.),v(99.,99.,99.)];let r=ranges(&vs,&[0,1,2],true);assert_eq!(r[0].bounds.max,Vec3::new(1.,1.,0.));}
}
