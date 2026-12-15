//! Shared dialog extensions and Windows icon resource IDs.
//! Keep the order stable: registered resource IDs depend on it. Append new types.
pub const EXTENSIONS: &[&str] = &[
    "obj", "stl", "gltf", "glb", "fbx", "3ds", "dae", "ply", "off", "3mf", "step", "stp", "x",
    "lwo", "md2", "md3", "md5mesh", "smd", "ase", "ac", "blend", "bvh", "ms3d",
];

pub const fn icon_id(index: usize) -> u16 {
    100 + index as u16
}
