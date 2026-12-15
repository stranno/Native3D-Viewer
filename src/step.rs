//! Experimental STEP import using the Rust B-rep reader (no external CAD runtime).
use crate::model::{Material, Mesh, Model, Vertex};
use anyhow::{bail, Context, Result};
use glam::Vec3;
use std::path::Path;

pub(crate) fn linear(c: f32) -> f32 {
    let c = c.clamp(0.0, 1.0);
    if c <= 0.04045 { c / 12.92 } else { ((c + 0.055) / 1.055).powf(2.4) }
}

pub fn load(path: &Path) -> Result<Model> {
    let text = std::fs::read_to_string(path).context("Reading STEP text")?;
    let parsed = step_link::parser::parse_step(&text)
        .map_err(|e| anyhow::anyhow!("STEP reconstruction: {e}"))?;
    let mut warnings = vec!["Experimental STEP tessellation; CAD assemblies and complex surfaces may be incomplete.".into()];
    if parsed.skipped_faces > 0 {
        warnings.push(format!("STEP reader skipped {} unsupported faces", parsed.skipped_faces));
    }
    let unit_mm = (parsed.unit_scale * 1000.0) as f32;
    if !unit_mm.is_finite() || unit_mm <= 0.0 { bail!("Invalid STEP unit scale"); }
    let mut meshes = Vec::new();
    for (i, solid) in parsed.solids.iter().enumerate() {
        let mesh = step_link::mesh::tessellate_with_unit_scale(solid, parsed.unit_scale);
        if mesh.indices.is_empty() {
            warnings.push(format!("STEP solid {} has no tessellated faces", i + 1));
            continue;
        }
        if mesh.indices.len() % 3 != 0 || mesh.indices.iter().any(|&v| v as usize >= mesh.positions.len()) {
            bail!("Invalid STEP tessellation indices");
        }
        let vertices = mesh.positions.iter().enumerate().map(|(j, &p)| {
            let n = mesh.normals.get(j).copied().unwrap_or([0.,0.,1.]);
            let c = mesh.colors.get(j).copied().unwrap_or([0.75,0.78,0.82]);
            // CAD Z-up to viewer Y-up; preserves handedness.
            Vertex { p: [p[0]*unit_mm, p[2]*unit_mm, -p[1]*unit_mm],
                n: [n[0],n[2],-n[1]], uv:[0.;2], color:[linear(c[0]),linear(c[1]),linear(c[2]),1.] }
        }).collect();
        meshes.push(Mesh { name:format!("STEP solid {}", i+1), vertices, indices:mesh.indices, material:0 });
    }
    if meshes.is_empty() { bail!("No supported STEP solids could be tessellated"); }
    let mut model = Model { name:path.file_name().unwrap_or_default().to_string_lossy().into_owned(), meshes,
        materials:vec![Material { color:[1.;4], ..Default::default() }], dimensions:Vec3::ZERO, warnings };
    model.normalize()?;
    Ok(model)
}

#[cfg(test)]
mod tests {
    #[test]
    fn dependency_tessellates_cube() {
        let mesh = step_link::mesh::tessellate(&step_link::brep::Solid::cuboid(1.,1.,1.));
        assert_eq!(mesh.indices.len(),36);
        assert!(mesh.indices.iter().all(|&i| (i as usize)<mesh.positions.len()));
    }
}
