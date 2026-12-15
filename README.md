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

Synthetic fixtures in `examples/` exercise mesh imports, textures, 3MF painting, galleries and STEP tessellation. Actual Windows shell registration and icons in v0.4.11 remain to be tested on a Windows machine. This project is experimental, not a fidelity-certified renderer.

## Upstream projects and references

[egui/eframe](https://github.com/emilk/egui) · [wgpu](https://github.com/gfx-rs/wgpu) · [asset-importer](https://github.com/Latias94/asset-importer) · [Assimp](https://github.com/assimp/assimp) · [3MF specification](https://github.com/3MFConsortium/spec_core) · [Bambu Studio](https://github.com/bambulab/BambuStudio) · [step_link](https://docs.rs/step_link/0.6.0/step_link/) · [meshoptimizer](https://github.com/zeux/meshoptimizer)

Review dependency license notices before distributing compiled releases. See [CHANGELOG.md](CHANGELOG.md) for historical implementation details and changes.
