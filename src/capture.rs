//! Capture-only helpers: preserve framing and write unique portable PNGs.
use image::{codecs::png::PngEncoder, ExtendedColorType, ImageEncoder, RgbaImage};
use std::{
    fs::{self, OpenOptions},
    io::{BufWriter, ErrorKind, Write},
    path::{Path, PathBuf},
};

/// Fit the complete source viewport inside the output without stretching or cropping.
/// Any remainder is cleared by the same render pass as the scene.
pub fn fit_viewport(output: [u32; 2], source: [u32; 2]) -> [u32; 4] {
    let [ow, oh] = output;
    let [sw, sh] = source;
    if sw == 0 || sh == 0 {
        return [0, 0, ow, oh];
    }
    let (w, h) = if u64::from(ow) * u64::from(sh) <= u64::from(oh) * u64::from(sw) {
        (ow, ((u64::from(ow) * u64::from(sh) / u64::from(sw)) as u32).max(1))
    } else {
        (((u64::from(oh) * u64::from(sw) / u64::from(sh)) as u32).max(1), oh)
    };
    [(ow - w) / 2, (oh - h) / 2, w, h]
}

/// Convert associated RGBA8 to PNG's straight (unassociated) alpha.
/// The render target stores display-encoded RGB, so operate in that same space.
pub fn unpremultiply_rgba(pixels: &mut [u8]) {
    for px in pixels.chunks_exact_mut(4) {
        let a = u32::from(px[3]);
        if a == 0 {
            px[..3].fill(0);
        } else if a < 255 {
            for c in &mut px[..3] {
                *c = ((u32::from(*c) * 255 + a / 2) / a).min(255) as u8;
            }
        }
    }
}

fn safe_stem(title: &str) -> String {
    let stem = title.rsplit_once('.').filter(|(s, _)| !s.is_empty())
        .map_or(title, |(s, _)| s);
    // Limit the filename in UTF-8 bytes (also safe for Windows UTF-16 limits).
    let mut name = String::new();
    for c in stem.chars() {
        let c = if c.is_control() || matches!(c, '<' | '>' | ':' | '"' | '/' | '\\' | '|' | '?' | '*') {
            '_'
        } else { c };
        if name.len() + c.len_utf8() > 100 { break; }
        name.push(c);
    }
    let name = name.trim_matches(|c: char| c.is_whitespace() || c == '.');
    if name.is_empty() { "native3d".into() } else { name.into() }
}

/// create_new guarantees that an existing file is never silently overwritten,
/// including when two viewer processes are capturing at the same time.
pub fn save_unique_png(dir: &Path, title: &str, label: &str, image: &RgbaImage) -> anyhow::Result<PathBuf> {
    let stem = safe_stem(title);
    for index in 1u32..=999_999 {
        let path = dir.join(format!("capture-{stem}-{label}-{index:03}.png"));
        let file = match OpenOptions::new().write(true).create_new(true).open(&path) {
            Ok(file) => file,
            Err(e) if e.kind() == ErrorKind::AlreadyExists => continue,
            Err(e) => return Err(e.into()),
        };
        let result = (|| -> anyhow::Result<()> {
            let mut writer = BufWriter::new(file);
            PngEncoder::new(&mut writer).write_image(
                image.as_raw(), image.width(), image.height(), ExtendedColorType::Rgba8,
            )?;
            writer.flush()?;
            Ok(())
        })();
        if let Err(e) = result {
            let _ = fs::remove_file(&path);
            return Err(e);
        }
        return Ok(path);
    }
    anyhow::bail!("No free capture filename found")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn fit_preserves_wide_and_tall_views() {
        assert_eq!(fit_viewport([1920,1080], [1600,900]), [0,0,1920,1080]);
        assert_eq!(fit_viewport([1920,1080], [1000,1000]), [420,0,1080,1080]);
        assert_eq!(fit_viewport([1920,1080], [2000,1000]), [0,60,1920,960]);
        assert_eq!(fit_viewport([7680,4320], [600,1200]), [2760,0,2160,4320]);
    }

    #[test]
    fn converts_premultiplied_alpha_for_png() {
        let mut pixels = [0,0,0,0, 100,50,25,128, 9,20,30,255, 255,2,4,0];
        unpremultiply_rgba(&mut pixels);
        assert_eq!(pixels, [0,0,0,0, 199,100,50,128, 9,20,30,255, 0,0,0,0]);
    }

    #[test]
    fn filename_is_safe() {
        assert_eq!(safe_stem("vehicle.fbx"), "vehicle");
        assert_eq!(safe_stem("Torus / 20000 triangles"), "Torus _ 20000 triangles");
        assert_eq!(safe_stem("..."), "native3d");
        assert!(safe_stem(&"é".repeat(200)).len() <= 100);
    }

    #[test]
    fn saves_unique_png_without_overwriting() {
        let dir = std::env::temp_dir().join(format!("native3d-capture-test-{}-{}",
            std::process::id(), std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).unwrap().as_nanos()));
        fs::create_dir(&dir).unwrap();
        let image = RgbaImage::from_pixel(2, 1, image::Rgba([100, 50, 25, 128]));
        let first = save_unique_png(&dir, "car.obj", "720p", &image).unwrap();
        let second = save_unique_png(&dir, "car.obj", "720p", &image).unwrap();
        assert_eq!(first.file_name().unwrap().to_str().unwrap(), "capture-car-720p-001.png");
        assert_eq!(second.file_name().unwrap().to_str().unwrap(), "capture-car-720p-002.png");
        assert_eq!(image::open(&first).unwrap().to_rgba8(), image);
        assert_eq!(image::open(&second).unwrap().to_rgba8(), image);
        fs::remove_dir_all(dir).unwrap();
    }
}
