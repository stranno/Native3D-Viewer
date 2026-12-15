# Native3D Viewer


**A lightweight native desktop viewer for static 3D models.** Built in Rust with egui/eframe, wgpu, Assimp and dedicated 3MF and STEP importers. Inspired by [Online3DViewer](https://github.com/kovacsv/Online3DViewer); independent implementation, not a port or fork.

Current experimental version: **0.4.11** · [Full changelog](CHANGELOG.md)

## Features

- Native GPU rendering with orbit, pan, optical zoom, orthographic/perspective projection, fit to visible geometry and auto-rotation. No browser, WebView, local web server or JavaScript runtime.
- Lit, Unlit, Solid, Normals, UV checker and adjustable directional Relief lighting. Nearest or linear texture filtering, alpha mask/blend, background control and mesh visibility.
- Dedicated streaming 3MF import, including Bambu Studio / OrcaSlicer filament assignments, painted geometry, opaque filament changes by height (HueForge), units and build transforms. Crease-aware normals keep planar caps flat while smoothing curves.
- Read-only 3MF Project inspector with author photos, profile information, original image extraction and full-resolution clipboard copy. Optional MakerWorld source link resolution; no automatic network requests by default and no persistent lookup cache.
- Internal PNG captures at 720p, 1080p, 4K and 8K, with optional transparency, matching the current view and color source.
- Indexed meshes, optional 20-byte compact 3MF GPU vertices, optional spatial optimization and culling. No general decimation or LOD; compact normals and palette have limited precision. Renders the 3D scene on demand when idle.
- Procedural 20k/200k/1M triangle benchmarks and CSV export for imported models.
- Portable `settings.toml` beside the executable. Optional per-user Windows file registration, with embedded app and file-type icons.

## File formats

| Format | Import path |
| --- | --- |
| 3MF | Native ZIP/XML streaming reader (standard materials, Bambu/Orca painting and supported layer colors) |
| STEP / STP | Native Rust `step_link` B-rep tessellation |
| OBJ, STL, GLTF, GLB, FBX, 3DS | Assimp static triangle meshes |
| DAE, PLY, OFF, X, LWO, MD2, MD3, MD5MESH, SMD, ASE, AC, BLEND, BVH, MS3D | Additional Assimp dialog extensions; support depends on file contents and importer |

Not a slicer, CAD editor, animation player or export/conversion tool. Point clouds, lines, authored animation and complete PBR are not supported. Assimp pre-transforms geometry. STEP support is experimental (complex surfaces and assemblies can be incomplete); import is tessellated, not exact CAD measurement. Some textures and unusual 3MF extensions are unsupported. 3MF safety limits: 1 GiB per model XML part, 2 GiB cumulative, 256 MiB per metadata entry and 12 million rendered triangles before optimization. Large files may still exceed available memory. Layer colors apply only to supported fixed-height, global filament schedules (up to 64 bands, compatible plates, no mixed painting, adaptive layers or rafts); they do not simulate optical mixing or execute G-code.

## Controls

| Input | Action |
| --- | --- |
| Open / drag and drop / file path argument | Load a model |
| Left mouse | Orbit |
| Middle or right mouse | Pan |
| Wheel | Zoom; optional Dolly / cutaway for physical camera movement |
| Home / double-click / Fit | Fit visible model geometry |
| Left / right arrow | Previous / next model in folder |
| Reload | Reimport with current performance preferences |

**Color source** appears for compatible layer-color projects. Switch between Model and Layer colors independently of lighting. Use **Project...** to view 3MF metadata and pictures. Use **Performance > Recommended defaults** for compact 3MF on, spatial optimization/culling off; reload when required. PNG captures are saved beside the executable without overwriting existing files.

## Windows integration (optional)

Native3D runs without installation. It does not register file types on startup. To enable Explorer integration:

1. Place the executable in a stable directory and open **Windows integration...** in the toolbar.
2. Select the file types you want to register, then click **Register selected file types**. This changes only Native3D's per-user registration and does not take over other programs' defaults.
3. Click **Open Windows default apps** and choose Native3D Viewer for the desired extensions. Alternatively, use the Windows **Open with** menu. When Windows selects the Native3D file-type ProgID, its extension-specific icon is available and double-click opens the model in a new Native3D window.
4. If you move the executable, register again from its new location. **Remove Native3D registration...** removes its own registration for the current user; Windows may ask you to select another default app afterwards.

Icons are embedded in the EXE, including multiple resolutions. Existing thumbnail providers remain untouched; Windows may display thumbnails instead of icons or temporarily retain cached icons. No administrator permissions, resident service, Explorer DLL or new cache files are intended. Windows registration is the only optional registry state; the viewer's preferences remain in `settings.toml`.

## Performance and benchmarking

On the reference Ryzen 5 5500U / Vega 8 system (Vulkan), user measurements from previous versions:

| Test | Result |
| --- | --- |
| 1M triangle torus, 1620 × 995, v0.4.8 Relief | 203.42 FPS average |
| Demon Slayer 3MF, 6.98M triangles, 1620 × 995, v0.4.3 compact only | 80.01 FPS, 176.29 MiB estimated GPU assets |
| Separate 3MF with ~500 MB decompressed model XML, v0.4.6 → v0.4.7 | Peak working set 4,201.2 → 1,126.6 MiB (−73.2%) |

These are historical single-machine observations, not v0.4.11 benchmark results or guarantees. The memory test uses a different model from Demon Slayer. FPS depends on shading, camera, viewport, driver and scene structure.

To reproduce: choose a benchmark model or open a file; keep viewport size, render scale, projection, shading and texture filtering identical; click **Run** (2 seconds warm-up, 10 seconds measured rotation), then **Save CSV**. FPS reflects application render-update cadence, not GPU timestamp measurements. CPU submit time is not GPU execution time. Asset bytes exclude framebuffer, uniforms and driver/UI overhead. Test idle with auto-rotate disabled and observe 3D submissions.

## Build and test

Windows x64: Rust stable MSVC, Visual Studio 2022 Build Tools (Desktop C++ / Windows SDK), CMake, Git and a current GPU driver. Run `build-windows.cmd`, or:

```powershell
cargo test --release
cargo build --release
.\target\release\native3d-viewer.exe
```

GitHub Actions runs tests and builds on pushes to `main` or `master` and uploads `Native3D-Windows-x64`. Download the portable artifact and keep any supplied runtime DLLs next to the executable. The Windows SDK resource compiler embeds the checked-in icons; Python is not required. The optional `tools/generate_icons.py` regenerates icons from the SVG designs using Pillow and CairoSVG.

Synthetic fixtures in `examples/` exercise mesh imports, textures, 3MF painting, galleries and STEP tessellation. Per-user file registration and extension-specific icons have been tested on Windows 11; if a generic executable association was previously selected, reselect Native3D through Windows default apps to use its file-type ProgID. This project is experimental, not a fidelity-certified renderer.

## Upstream projects and references

[egui/eframe](https://github.com/emilk/egui) · [wgpu](https://github.com/gfx-rs/wgpu) · [asset-importer](https://github.com/Latias94/asset-importer) · [Assimp](https://github.com/assimp/assimp) · [3MF specification](https://github.com/3MFConsortium/spec_core) · [Bambu Studio](https://github.com/bambulab/BambuStudio) · [step_link](https://docs.rs/step_link/0.6.0/step_link/) · [meshoptimizer](https://github.com/zeux/meshoptimizer)

## License and third-party acknowledgements

**Project license:** MIT is the proposed license for Native3D's original source code and project-owned assets. The maintainer must confirm the choice and add the standard MIT license to the root `LICENSE` file before treating the project as MIT-licensed. This README is not itself a license grant. Third-party components retain their own licenses and copyright notices.

### Main dependencies

The following is an overview of upstream licensing, based on the v0.4.11 manifest and the published package/source documentation. Version ranges may resolve to different releases. `OR` denotes a choice of licenses; `AND` denotes cumulative terms.

| Component | Upstream license(s) | Purpose |
| --- | --- | --- |
| [egui / eframe](https://docs.rs/crate/eframe/0.31.1) | MIT OR Apache-2.0 (code) | Native UI |
| [wgpu](https://github.com/gfx-rs/wgpu) | MIT OR Apache-2.0 | GPU rendering |
| [asset-importer](https://docs.rs/crate/asset-importer/0.8.0) / [asset-importer-sys](https://docs.rs/crate/asset-importer-sys/0.8.0) | MIT OR Apache-2.0 | Rust bindings |
| [Assimp](https://github.com/assimp/assimp/blob/v6.0.5/LICENSE) | BSD-3-Clause; bundled components have additional notices | Native model import (statically linked) |
| [step_link](https://docs.rs/crate/step_link/0.6.0) | MIT OR Apache-2.0 | STEP parsing and tessellation |
| [meshopt](https://docs.rs/crate/meshopt/0.6.2) / [meshoptimizer](https://github.com/zeux/meshoptimizer/blob/master/LICENSE.md) | MIT OR Apache-2.0 (Rust bindings); MIT (native library) | Mesh optimization |
| [bytemuck](https://docs.rs/crate/bytemuck/1.22.0), [glam](https://docs.rs/crate/glam/0.29.0) | MIT OR Apache-2.0; bytemuck also offers Zlib | Buffer layouts and mathematics |
| [image](https://github.com/image-rs/image) | MIT OR Apache-2.0 | Image decoding and PNG output |
| [rfd](https://github.com/PolyMeilex/rfd), [zip](https://docs.rs/crate/zip/2.4.2), [quick-xml](https://docs.rs/crate/quick-xml/0.37.5), [html-escape](https://docs.rs/crate/html-escape/0.2.13) | MIT | File dialogs, archives, XML and HTML entities |
| [roxmltree](https://docs.rs/crate/roxmltree/0.20.0) | MIT OR Apache-2.0 | Metadata XML |
| [anyhow](https://docs.rs/anyhow), [serde](https://serde.rs/), [serde_json](https://docs.rs/serde_json), [toml](https://docs.rs/toml) | MIT OR Apache-2.0 | Errors, serialization and configuration |
| [arboard](https://github.com/1Password/arboard), [ureq](https://docs.rs/crate/ureq/2.12.1) | MIT OR Apache-2.0 | Clipboard and optional HTTPS lookup |
| [winreg](https://docs.rs/crate/winreg/0.55.0), [winresource](https://docs.rs/crate/winresource/0.1.30) | MIT | Windows registry and build-time resource embedding |

**Embedded fonts:** The enabled `default_fonts` feature brings in [epaint_default_fonts 0.31.1](https://docs.rs/crate/epaint_default_fonts/0.31.1/source/Cargo.toml.orig), which declares `(MIT OR Apache-2.0) AND OFL-1.1 AND Ubuntu-font-1.0`. Retain the individual font notices, including the Hack/Bitstream Vera notices, Noto Emoji's SIL Open Font License, the Ubuntu Font Licence and the emoji icon font's license. These fonts are not relicensed by the project's own license.

### Credits and interoperability

- [Online3DViewer](https://github.com/kovacsv/Online3DViewer) by Viktor Kovacs (MIT) inspired the project. Native3D is a native Rust implementation, not a fork or a packaged copy of that web application.
- [Bambu Studio](https://github.com/bambulab/BambuStudio) and [OrcaSlicer](https://github.com/OrcaSlicer/OrcaSlicer) (AGPL-3.0) are references for 3MF project interoperability, painted geometry and layer-color behavior. Neither is declared as a build or runtime dependency. File-format interoperability and optional MakerWorld API requests do not by themselves relicense this viewer. Any copied or adapted implementation code, if identified in a provenance review, must be handled under its applicable upstream terms before adopting MIT for the whole project-owned source.
- Bambu Lab, Bambu Studio, OrcaSlicer, MakerWorld and other product names identify compatible formats or services; no affiliation or endorsement is implied. Imported models, project photos and other user content retain their respective rights and licenses.

### Redistribution checklist

This table is an attribution overview, **not** a complete third-party license bundle or a certification of the Windows executable. Before distributing public binary releases:

1. Confirm the project's source and asset provenance, add the chosen root `LICENSE`, and set the matching `license` field in `Cargo.toml` (e.g. `MIT`).
2. Retain the exact `Cargo.lock` from the release build and review its resolved dependency graph for the Windows x64 target and enabled features. A lockfile was not available in the reviewed source snapshot.
3. Generate and ship a complete `THIRD_PARTY_LICENSES` report containing applicable license texts, copyright and NOTICE material, not just license identifiers or upstream links. [cargo-about](https://github.com/EmbarkStudios/cargo-about) can help with Rust dependencies. Review additional terms of the resolved TLS/crypto stack, codecs, native components and any distributed runtime DLLs separately.
4. Include the notices for statically linked Assimp and meshoptimizer (and their compiled third-party code), the embedded fonts and any other bundled assets; verify that the notice report covers them even when a Cargo crate's metadata does not. Check any source-availability obligations of the resolved dependencies.
5. Update the release workflow to package the project's license and the complete third-party notices alongside the executable, README and CHANGELOG. The current workflow does not yet do this.

See [CHANGELOG.md](CHANGELOG.md) for historical implementation details and changes.
