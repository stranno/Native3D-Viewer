//! Explicit, per-user shell registration. Never change UserChoice, extension
//! defaults, existing third-party ProgIDs, or thumbnail/preview handlers.
use crate::file_types::{icon_id, EXTENSIONS};
use eframe::egui;
use std::{ffi::c_void, io, path::Path};
use winreg::{enums::{HKEY_CURRENT_USER, KEY_READ, KEY_SET_VALUE}, RegKey};

const APP_NAME: &str = "Native3D Viewer";
const CLASSES: &str = r"Software\Classes";
const CAPABILITIES: &str = r"Software\Native3DViewer\Capabilities";
const REGISTERED: &str = r"Software\RegisteredApplications";

fn prog_id(ext: &str) -> String { format!("Native3DViewer.{ext}") }
fn class_path(ext: &str) -> String { format!(r"{CLASSES}\{}", prog_id(ext)) }
fn open_with_path(ext: &str) -> String { format!(r"{CLASSES}\.{ext}\OpenWithProgids") }
fn command(exe: &str) -> String { format!(r#""{exe}" "%1""#) }
fn icon_location(exe: &str, id: u16) -> String { format!(r#""{exe}",-{id}"#) }
fn exe_string(path: &Path) -> io::Result<&str> {
    path.to_str().filter(|s| !s.contains('"')).ok_or_else(||
        io::Error::new(io::ErrorKind::InvalidInput, "Executable path cannot be represented in the registry"))
}
fn ignore_missing(result: io::Result<()>) -> io::Result<()> {
    match result { Err(e) if e.kind() == io::ErrorKind::NotFound => Ok(()), other => other }
}
fn delete_value(root: &RegKey, path: &str, name: &str) -> io::Result<()> {
    match root.open_subkey_with_flags(path, KEY_SET_VALUE) {
        Ok(key) => ignore_missing(key.delete_value(name)),
        Err(e) if e.kind() == io::ErrorKind::NotFound => Ok(()),
        Err(e) => Err(e),
    }
}
fn remove_type(root: &RegKey, ext: &str) -> io::Result<()> {
    delete_value(root, &open_with_path(ext), &prog_id(ext))?;
    delete_value(root, &format!(r"{CAPABILITIES}\FileAssociations"), &format!(".{ext}"))?;
    ignore_missing(root.delete_subkey_all(class_path(ext)))
}

fn apply(root: &RegKey, exe: &str, selected: &[bool]) -> io::Result<()> {
    if selected.len() != EXTENSIONS.len() || !selected.iter().any(|&v| v) {
        return Err(io::Error::new(io::ErrorKind::InvalidInput, "Select at least one file type"));
    }
    let (caps, _) = root.create_subkey(CAPABILITIES)?;
    caps.set_value("ApplicationName", &APP_NAME)?;
    caps.set_value("ApplicationDescription", &"Native, portable 3D model viewer")?;
    caps.set_value("ApplicationIcon", &icon_location(exe, 1))?;
    let (associations, _) = caps.create_subkey("FileAssociations")?;
    for (i, &ext) in EXTENSIONS.iter().enumerate() {
        if !selected[i] { continue; }
        let id = prog_id(ext);
        let (key, _) = root.create_subkey(class_path(ext))?;
        key.set_value("", &format!("{} 3D model", ext.to_ascii_uppercase()))?;
        key.create_subkey("DefaultIcon")?.0.set_value("", &icon_location(exe, icon_id(i)))?;
        key.create_subkey("shell")?.0.set_value("", &"open")?;
        key.create_subkey(r"shell\open\command")?.0.set_value("", &command(exe))?;
        // Microsoft permits either REG_NONE or an empty REG_SZ for OpenWithProgids.
        root.create_subkey(open_with_path(ext))?.0.set_value(&id, &"")?;
        associations.set_value(format!(".{ext}"), &id)?;
    }
    for (i, &ext) in EXTENSIONS.iter().enumerate() {
        if !selected[i] { remove_type(root, ext)?; }
    }
    root.create_subkey(REGISTERED)?.0.set_value(APP_NAME, &CAPABILITIES)?;
    Ok(())
}
fn remove_all(root: &RegKey) -> io::Result<()> {
    for &ext in EXTENSIONS { remove_type(root, ext)?; }
    delete_value(root, REGISTERED, APP_NAME)?;
    ignore_missing(root.delete_subkey_all(CAPABILITIES))
}

// Read the actual registry, not a second settings/cache file. Missing values
// mean unregistered; stale paths or partial registrations can be repaired.
fn registration(root: &RegKey, exe: &str) -> io::Result<(Vec<bool>, bool)> {
    let key = match root.open_subkey_with_flags(format!(r"{CAPABILITIES}\FileAssociations"), KEY_READ) {
        Ok(key) => Some(key),
        Err(e) if e.kind() == io::ErrorKind::NotFound => None,
        Err(e) => return Err(e),
    };
    let app_registered = root.open_subkey(REGISTERED).ok()
        .and_then(|k| k.get_value::<String, _>(APP_NAME).ok()).as_deref() == Some(CAPABILITIES);
    let expected = command(exe);
    let mut stale = false;
    let selected = EXTENSIONS.iter().map(|&ext| {
        let id = prog_id(ext);
        let listed = key.as_ref().and_then(|k| k.get_value::<String, _>(format!(".{ext}")).ok()).as_ref() == Some(&id);
        let cmd = root.open_subkey(format!(r"{}\shell\open\command", class_path(ext))).ok()
            .and_then(|k| k.get_value::<String, _>("").ok());
        let open_with = root.open_subkey(open_with_path(ext)).ok()
            .is_some_and(|k| k.get_raw_value(&id).is_ok());
        if listed || cmd.is_some() || open_with {
            stale |= !app_registered || !listed || !open_with || cmd.as_ref() != Some(&expected);
            true
        } else { false }
    }).collect();
    Ok((selected, stale))
}

#[link(name = "shell32")]
extern "system" {
    fn SHChangeNotify(event: i32, flags: u32, item1: *const c_void, item2: *const c_void);
    fn ShellExecuteW(hwnd: *mut c_void, operation: *const u16, file: *const u16,
        parameters: *const u16, directory: *const u16, show_cmd: i32) -> isize;
}
fn notify_shell() {
    // SHCNE_ASSOCCHANGED, SHCNF_IDLIST. Let the Shell refresh its own icons.
    unsafe { SHChangeNotify(0x0800_0000, 0, std::ptr::null(), std::ptr::null()); }
}
fn default_apps(registered: bool) -> io::Result<()> {
    let uri = if registered { "ms-settings:defaultapps?registeredAppUser=Native3D%20Viewer" }
        else { "ms-settings:defaultapps" };
    let uri: Vec<u16> = uri.encode_utf16().chain(Some(0)).collect();
    let verb: Vec<u16> = "open".encode_utf16().chain(Some(0)).collect();
    let result = unsafe { ShellExecuteW(std::ptr::null_mut(), verb.as_ptr(), uri.as_ptr(),
        std::ptr::null(), std::ptr::null(), 1) };
    if result > 32 { Ok(()) } else {
        Err(io::Error::other(format!("Windows could not open Default apps (ShellExecuteW: {result})")))
    }
}

pub struct IntegrationUi {
    open: bool,
    selected: Vec<bool>,
    registered: Vec<bool>,
    stale: bool,
    status: String,
    confirm_remove: bool,
}
impl Default for IntegrationUi {
    fn default() -> Self {
        Self { open: false, selected: vec![false; EXTENSIONS.len()],
            registered: vec![false; EXTENSIONS.len()], stale: false, status: String::new(), confirm_remove: false }
    }
}
impl IntegrationUi {
    fn refresh(&mut self, reset_selection: bool) -> io::Result<()> {
        let exe = std::env::current_exe()?;
        (self.registered, self.stale) = registration(&RegKey::predef(HKEY_CURRENT_USER), exe_string(&exe)?)?;
        if reset_selection {
            self.selected = if self.registered.iter().any(|&b| b) { self.registered.clone() }
                else { EXTENSIONS.iter().map(|e| matches!(*e, "3mf"|"stl"|"obj"|"ply"|"gltf"|"glb"|"fbx"|"step"|"stp"|"3ds")).collect() };
        }
        Ok(())
    }
    pub fn open(&mut self) {
        if self.open { return; }
        self.open = true;
        self.confirm_remove = false;
        self.status.clear();
        if let Err(e) = self.refresh(true) { self.status = format!("Could not read registration: {e}"); }
    }
    fn change(&mut self, remove: bool) {
        let root = RegKey::predef(HKEY_CURRENT_USER);
        let result = if remove { remove_all(&root) } else {
            std::env::current_exe().and_then(|exe| apply(&root, exe_string(&exe)?, &self.selected))
        };
        notify_shell(); // even a partial write can change association metadata
        self.status = match result {
            Ok(()) if remove => "Native3D registration removed. Windows may ask you to select another default app.".into(),
            Ok(()) => "Registered selected types. Choose Native3D in Windows Default apps if desired.".into(),
            Err(e) => format!("Registration change incomplete: {e}. Retry to repair or remove it."),
        };
        self.confirm_remove = false;
        if let Err(e) = self.refresh(false) { self.status.push_str(&format!(" Refresh failed: {e}")); }
    }
    pub fn show(&mut self, ctx: &egui::Context) {
        if !self.open { return; }
        let mut open = self.open;
        egui::Window::new("Windows integration").open(&mut open).default_width(430.).show(ctx, |ui| {
            ui.label("File associations (current Windows user)");
            ui.small("Register Native3D as an available viewer. Windows controls default apps; no existing default is changed automatically.");
            let count = self.registered.iter().filter(|&&b| b).count();
            ui.label(format!("Registered file types: {count}"));
            if self.stale { ui.label("Registration is incomplete or points to a different executable. Register again to repair it."); }
            if let Ok(exe) = std::env::current_exe() { ui.small(exe.display().to_string()); }
            ui.separator();
            ui.horizontal(|ui| {
                if ui.small_button("Select all").clicked() { self.selected.fill(true); }
                if ui.small_button("Select none").clicked() { self.selected.fill(false); }
                if ui.small_button("Refresh").clicked() {
                    if let Err(e) = self.refresh(true) { self.status = format!("Refresh failed: {e}"); }
                    else { self.status.clear(); }
                }
            });
            egui::Grid::new("native3d_file_types").num_columns(3).spacing([12., 3.]).show(ui, |ui| {
                for (i, ext) in EXTENSIONS.iter().enumerate() {
                    ui.checkbox(&mut self.selected[i], format!(".{ext}"));
                    if i % 3 == 2 { ui.end_row(); }
                }
            });
            ui.small("Applying replaces Native3D's registered selection, not other apps' associations. Register again after moving the executable.");
            if ui.add_enabled(self.selected.iter().any(|&b| b), egui::Button::new("Register selected file types")).clicked() { self.change(false); }
            if ui.button("Open Windows default apps").clicked() {
                if let Err(e) = default_apps(count > 0) { self.status = e.to_string(); }
            }
            ui.separator();
            if ui.button("Remove Native3D registration...").clicked() { self.confirm_remove = true; }
            if self.confirm_remove {
                ui.small("Remove all Native3D registrations for this user, including those from another copy? Windows may need a new default app selection.");
                ui.horizontal(|ui| {
                    if ui.button("Remove registration").clicked() { self.change(true); }
                    if ui.button("Cancel").clicked() { self.confirm_remove = false; }
                });
            }
            if !self.status.is_empty() { ui.separator(); ui.label(&self.status); }
            ui.small("No thumbnail or preview providers are installed. Windows may continue to show existing thumbnails or cached icons.");
        });
        self.open = open;
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    // The test uses an isolated subkey, never the real Classes or
    // RegisteredApplications keys. It exercises the Windows registry API in CI.
    #[test]
    fn registration_roundtrip_in_isolated_key() {
        let parent = RegKey::predef(HKEY_CURRENT_USER);
        let unique = format!(r"Software\Native3DViewerTest-{}-{}", std::process::id(),
            std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).unwrap().as_nanos());
        struct Cleanup<'a> { parent: &'a RegKey, path: String }
        impl Drop for Cleanup<'_> {
            fn drop(&mut self) { let _ = self.parent.delete_subkey_all(&self.path); }
        }
        let _cleanup = Cleanup { parent: &parent, path: unique.clone() };
        let (root, _) = parent.create_subkey(&unique).unwrap();
        let other = root.create_subkey(r"Software\Classes\.stl").unwrap().0;
        other.set_value("", &"OtherViewer.STL").unwrap();
        let foreign = other.create_subkey("OpenWithProgids").unwrap().0;
        foreign.set_value("OtherViewer.STL", &"").unwrap();
        let thumb = other.create_subkey(r"shellex\{e357fccd-a995-4576-b01f-234630154e96}").unwrap().0;
        thumb.set_value("", &"Existing thumbnail provider").unwrap();
        let stl = EXTENSIONS.iter().position(|&e| e == "stl").unwrap();
        let obj = EXTENSIONS.iter().position(|&e| e == "obj").unwrap();
        let exe = r"C:\Models and CAD\native3d-viewer.exe";
        let mut selected = vec![false; EXTENSIONS.len()];
        selected[stl] = true;
        selected[obj] = true;
        apply(&root, exe, &selected).unwrap();
        assert_eq!(registration(&root, exe).unwrap(), (selected.clone(), false));
        assert!(registration(&root, r"D:\Moved\native3d-viewer.exe").unwrap().1);
        let key = root.open_subkey(format!(r"{}\DefaultIcon", class_path("stl"))).unwrap();
        assert_eq!(key.get_value::<String, _>("").unwrap(), icon_location(exe, icon_id(stl)));
        drop(key);
        selected[obj] = false;
        apply(&root, exe, &selected).unwrap();
        assert_eq!(registration(&root, exe).unwrap(), (selected, false));
        remove_all(&root).unwrap();
        assert_eq!(registration(&root, exe).unwrap(), (vec![false; EXTENSIONS.len()], false));
        assert_eq!(other.get_value::<String, _>("").unwrap(), "OtherViewer.STL");
        assert!(foreign.get_raw_value("OtherViewer.STL").is_ok());
        assert_eq!(thumb.get_value::<String, _>("").unwrap(), "Existing thumbnail provider");
        assert!(root.open_subkey(CAPABILITIES).is_err());
        remove_all(&root).unwrap(); // idempotent
    }

    #[test]
    fn quoted_commands_and_resource_ids() {
        let exe = r"C:\My Models\Native3D Viewer\native3d-viewer.exe";
        assert_eq!(command(exe), r#""C:\My Models\Native3D Viewer\native3d-viewer.exe" "%1""#);
        assert_eq!(icon_location(exe, 100), r#""C:\My Models\Native3D Viewer\native3d-viewer.exe",-100"#);
        assert_eq!(open_with_path("stl"), r"Software\Classes\.stl\OpenWithProgids");
        assert_eq!(class_path("3mf"), r"Software\Classes\Native3DViewer.3mf");
        let ids: std::collections::HashSet<_> = (0..EXTENSIONS.len()).map(icon_id).collect();
        assert_eq!(ids.len(), EXTENSIONS.len());
        assert!(!ids.contains(&1));
    }
}
