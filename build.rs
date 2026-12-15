#[cfg(windows)]
#[path = "src/file_types.rs"]
mod file_types;

fn main() {
    println!("cargo:rerun-if-changed=assets/icons");
    println!("cargo:rerun-if-changed=src/file_types.rs");
    #[cfg(windows)]
    if std::env::var("CARGO_CFG_TARGET_OS").as_deref() == Ok("windows") {
        let mut res = winresource::WindowsResource::new();
        res.set("ProductName", "Native3D Viewer")
            .set("FileDescription", "Native3D Viewer")
            .set("OriginalFilename", "native3d-viewer.exe")
            .set_icon("assets/icons/app.ico");
        for (index, ext) in file_types::EXTENSIONS.iter().enumerate() {
            res.set_icon_with_id(&format!("assets/icons/{ext}.ico"), &file_types::icon_id(index).to_string());
        }
        res.compile().expect("Compile Native3D Windows icon resources");
    }
}
