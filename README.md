# Native3D Viewer — Phase 2 (v0.4.10 experimental)

Independent native Rust prototype inspired by Online3DViewer, not a literal port or fork. The program uses egui/eframe 0.31.1, wgpu 24 and Assimp through asset-importer 0.8.0. No JavaScript, WebView2, HTTP server or browser. Assimp is C/C++ and built from source with static linking requested.

**Status: source prototype, not compiled or executed by the authoring environment.** No binary, performance result or confirmed format compatibility is claimed. Rust/Cargo and dependency downloads were unavailable here. CI and local builds are provided for validation. The included test cases have not run. No Cargo.lock was generated; commit it after the first successful build to lock transitive dependencies.


## v0.4.2 — 3MF geometry and memory optimization

- Reuse matching 3MF vertices across original faces and painted subdivisions. Position, normal and RGB must match exactly (apart from equivalent signed zero); there is no distance tolerance or color quantization. The weld cache is bounded at 524,288 entries per mesh to limit temporary CPU memory; a reset can leave some distant duplicates intact. No welding is performed across build instances. Hard normal/color boundaries remain distinct.
- Collapse a paint subtree only when every leaf has the same filament state and its original face has identical corner normals and base colors. Mixed paint regions and varying-normal faces keep their subdivisions. Flat normals are evaluated without redundant barycentric interpolation. Floating-point rounding and triangle-edge rasterization may differ slightly; no general mesh decimation or topology repair is performed. Zero/invalid-normal source triangles are counted but retained to preserve source bounds. Existing paint limits still apply to the decoded triangle count before optimization.
- Reuse the paint decoder workspace, remove per-branch heap allocations, and use an exact 256-entry sRGB-to-linear lookup table for 3MF palette colors. This is import-time work only.
- Opaque untextured 3MF meshes with zero UV and unit vertex alpha use a 36-byte GPU vertex instead of 48 bytes: full f32 XYZ, normal and RGB, with constant UV/alpha reconstructed by a dedicated vertex entry point. The fragment shader and original OBJ/GLB/STL/STEP/benchmark vertex path are unchanged. Future 3MF meshes with nonconstant UV or alpha or textures fall back to the full layout. Buffer batching uses the actual GPU stride. This reduces GPU vertex storage by 25% even when welding finds no duplicates; index storage is unchanged. CPU import vertices retain the full layout.
- Project Overview shows decoded and rendered triangle counts, removed redundant paint triangles, indexed vertices and reused corners. The info panel shows GPU vertex stride for 3MF. Vertex counts are imported mesh counts; batch boundaries can duplicate some vertices in the actual GPU buffers. No new dependencies, settings changes, or changes to the capture workflow.
- Tests cover mixed/uniform paint subtrees, cache eviction and preservation of hard seams, the complete 3MF builder on a planar painted face, compact vertex layout, and batching with the actual stride. Independent Python simulations checked 5,000 randomized paint trees for exact oriented area per color and 50,000 corner references for attribute preservation. These are algorithm checks, not measurements of the Rust executable. The actual user model was not supplied; no real speedup is claimed. Rust build, GPU validation and profiling remain to be done in CI/on target hardware.

## v0.4.1 — Alpha cutoff and large meshes

- The alpha cutoff multiplier now ranges from 0 to 1. The default 1 uses the original material cutoff. Older settings above 1 are automatically clamped to 1 when loaded; a reset button restores the material default. An old multiplier of 2 could discard nearly every filtered texel of an alpha-masked texture (a 0.5 material cutoff becomes 1). This affects legacy textured OBJ/GLB assets even though the importer and shader did not change in v0.4.0.
- Meshes exceeding the per-buffer GPU limit are uploaded in indexed batches. Each batch fits the device limit and is capped at 64 MiB per vertex or index buffer when splitting is necessary. Triangle order, position, normal, UV, vertex color and material are retained; all batches share the source mesh's visibility and transparency sort center. Normal meshes retain the original one-draw upload path. The GPU draw-batch count is shown when different from the source mesh count.
- This removes the previous rejection based on the size of one mesh buffer, not the total available GPU/system memory limit. Oversized projects can still exhaust memory or hit importer-specific safety limits. The benchmark, shaders, CAD tessellation, 3MF painting and PNG capture resolution are unchanged.
- Unit tests cover forced vertex/index-buffer splits, original attribute and triangle preservation, the unsplit path and legacy alpha preferences. Tests still require execution by CI or a local Rust toolchain.


## New in v0.3.2

- Default wheel zoom now narrows the perspective field of view (or orthographic extent) when approaching the model instead of pushing the camera into its geometry. Zooming out beyond the home distance still moves the camera away. The camera stays in front of the normalized model, including after panning/orbiting. Minimum view scale is 0.001, approximately 3300x relative to the default target-plane magnification. This is a practical finite zoom limit; geometry outside the image is still normally clipped at the viewport edges.
- Optional **Dolly / cutaway** restores physical camera movement for inspecting interiors, where near-plane clipping is expected. Turning it off restores safe camera placement while preserving target-plane scale, not necessarily perspective. The preference is saved as `dolly_zoom` in `settings.toml` (default false for existing settings).
- Panning scales with optical magnification. PNG captures inherit the active projection and zoom. Home/fit and benchmarks continue to use the original default camera framing. No new render passes, shaders or dependencies. GPU behavior has not been tested in the authoring environment.

## New in v0.3.1

- Fix washed-out viewport colors caused by interpreting already sRGB-encoded scene pixels as linear values in egui 0.31.1. The viewport uses an `Rgba8Unorm` render attachment and an `Rgba8UnormSrgb` sampling view of the same texture. Both initial registration and resizing use the sRGB view. No additional framebuffer, render pass, dependency or CPU readback is introduced.
- PNG capture, scene lighting, camera, settings, and benchmark code are unchanged. The viewport and PNG should now have matching color response, with possible minor differences due to resolution, filtering, dithering and background compositing. Runtime GPU validation of this fix is pending.

## New in v0.3

- Internal PNG capture from the current orbit, pan, zoom and projection, with the current shading, textures and mesh visibility. Capture does not reset the camera. The benchmark still resets its own view as before.
- Fixed 16:9 presets: 1280×720, 1920×1080, 3840×2160 and 7680×4320. When the live viewport has a different aspect ratio, it is fitted inside the output without stretching or cropping. Any unused margins have the selected background (or transparency).
- A **Transparent background** checkbox, enabled by default, affects only exported PNGs. The viewport background remains unchanged. The capture render clears to transparent black and converts blended RGB to straight alpha for PNG. Existing approximate mesh transparency sorting remains unchanged.
- One click saves directly beside `native3d-viewer.exe`, with no dialog. Example: `capture-car-4k-001.png`, `capture-car-4k-002.png`. Existing files are never overwritten, even if another instance is running. Write errors are shown in the viewer; there is no fallback to another folder.
- The portable `settings.toml` from v0.2 is still used. Older configuration files load without losing preferences; `transparent_capture = true` is the default for the new field. Window dimensions are no longer overwritten with a dummy egui context on shutdown.
- Captures are rendered at their own resolution, independently of the preview resolution scale. PNG encoding and GPU readback are synchronous, so the UI may briefly pause (especially at 8K). At 8K each RGBA/depth/readback allocation is about 127 MiB; available GPU/system memory and device limits determine whether it works. No GPU capture tests have run in the authoring environment.

## Windows x64 build

Install Rust stable (MSVC toolchain), Visual Studio 2022 Build Tools with Desktop development with C++ / Windows SDK, CMake on PATH, Git, and an up-to-date GPU driver. Use a developer command prompt if necessary. Internet is required for the initial build, not for running the viewer. Run `build-windows.cmd`, or:

```powershell
cargo test --release
cargo build --release
.\target\release\native3d-viewer.exe
```

If a model or shader causes a startup problem, launch a debug build (`cargo run`) from a console to read diagnostics. For the first build it is advisable to run `cargo check` as well. If Assimp is built dynamically despite the static option, retain any accompanying DLLs; the workflow copies DLLs from the output directory.

### GitHub Actions

Extract this archive into the root of a new repository (including the hidden `.github` directory). Push to `main` or `master` or trigger **Windows native viewer** manually under Actions. The job runs tests, builds the release, and uploads an artifact named `Native3D-Windows-x64`. The CI job has not been run here. On a successful first run, download the artifact and retain the generated `Cargo.lock` locally / in your repository after building.

## Controls

- Open or drop a model onto the window; pass a path as the first command-line argument for shell associations (registration is not provided yet).
- Left mouse: orbit; middle/right mouse: pan; wheel: zoom; Home/double-click: fit.
- Left/right arrow or toolbar buttons: previous/next model in the folder; Reload reimports model.
- Lit, Unlit, Solid, Normals and UV checker modes; Nearest for pixel art; Ortho for orthographic camera.
- Mesh visibility checkboxes, triangle/vertex counts, raw bounding dimensions (source units, not necessarily mm), missing texture warnings, background and alpha cutoff multiplier.
- Geometry is normalized only for display. Assimp pre-transforms geometry, so original node hierarchy, instances and animation are not preserved. Counts are post-import triangle/vertex counts, not necessarily original authored counts.

## Benchmark

1. Open the viewer and choose **20k**, **200k** or **1M** in Benchmark. Wait until the mesh has loaded. The synthetic torus has exactly the displayed number of indexed triangles. You can also use any imported model.
2. Select Lit mode, disable Nearest, set resolution scale 100%, keep the same window and display scaling on both PCs. Click **Run**. The camera resets and rotates continuously for 2 seconds of warm-up and 10 seconds of timed sampling. Do not resize or interact with the window.
3. Click Save CSV. The file contains adapter/backend, model counts, viewport size, import and CPU upload times, geometry/texture byte estimate, frame intervals and CPU submission times.
4. Repeat with the same model at 50% scale. Resolution sensitivity helps distinguish pixel/fragment cost from geometry or CPU cost, but does not conclusively identify bottlenecks. Compare the 5500U/Vega 8 and 8845HS using identical settings.
5. For idle test turn off Auto rotate, stop touching the window and observe the 3D submissions counter. It should remain unchanged when viewport and camera are unchanged. Windows Task Manager can provide process CPU, memory and GPU utilization. No idle CPU or memory claim is made here.

FPS is **application render-update cadence**, including event scheduling and possible compositor throttling. AutoNoVsync is requested, but actual presentation may still be limited by driver/compositor. CPU submission time measures command creation/submission, **not GPU execution time**. No GPU timestamp queries or full VRAM accounting are implemented. Asset bytes exclude framebuffer, uniforms, driver overhead and UI. Upload CPU time includes texture mip generation and command submission, not completion of GPU work. No comparison to Online3DViewer can be claimed until identical models, resolutions, shading and presentation settings are tested on actual hardware. The synthetic torus has a single draw mesh and is not representative of a scene with thousands of materials.

## Technical design

- Assimp importer runs on a separate thread. A successful import is uploaded once to device-local buffers; source CPU mesh data is released afterwards.
- Indexed triangle drawing and texture caching. CPU-generated mipmaps. Textures larger than device max or 8192 are downsampled proportionally. Nearest and linear sampler choices.
- Offscreen RGBA and depth target, composited via egui's native wgpu texture path. There is no GPU-to-CPU readback during ordinary viewing (only for PNG capture), nor per-frame mesh reupload. When static, 3D scene is not redrawn unless state or viewport changes. GUI may still repaint independently.
- Diffuse/base-color, per-vertex color and external/embedded textures. Alpha mask and approximate alpha blend; transparent meshes sorted by bounds center (not per triangle). Alpha cutoff inferred for legacy textures, glTF mode read when available. No complete PBR, normal/specular maps, HDRI, MSAA, separate opacity maps, UV transforms, sampler wrap modes, animation, full CAD/BIM coverage or 3D model export yet. Mipmap filtering may alter thin alpha masks. Some unusual texture formats or paths may fail. Geometry can be rendered two-sided; back-face culling is not enabled. Assimp pretransform can merge meshes and duplicates instances. This is a static preview, not a fidelity-certified renderer.
- OBJ, STL, GLTF/GLB, FBX and 3DS are target formats. Additional extensions offered in the dialog rely on Assimp and have not been tested. Point clouds and lines are not supported.
- Model fixtures in `examples/` are generated synthetic files: external PNG + OBJ/MTL, GLB embedded texture, binary STL and simple 3DS. Rust unit tests verify import and basic geometry and texture availability, not actual GPU pixels. No FBX sample is included.

## References / upstreams

- Online3DViewer: https://github.com/kovacsv/Online3DViewer (inspiration; no source files copied)
- eframe/egui/wgpu: https://github.com/emilk/egui and https://github.com/gfx-rs/wgpu
- asset-importer/Assimp: https://github.com/Latias94/asset-importer and https://github.com/assimp/assimp

Review dependency license notices before distributing compiled releases. This experiment is provided as source for testing.

## v0.4.0 — experimental 3MF and STEP support

Native3D remains a viewer, not a slicer. Open `.3mf`, `.step` and `.stp` normally, through drag-and-drop or folder navigation. Import runs on the existing background loader. The viewport renderer, WGSL, GPU resource upload, captures and benchmark are unchanged from v0.3.2.

### 3MF

A dedicated ZIP/XML reader resolves the main model relationship, build items, nested component references (including external *package parts*, never network URLs), instance transforms, units, base materials and color groups. Bambu Studio/Orca project metadata supplies filament RGB colors and object/part extruder assignments. The triangle paint decoder reads full-face states and recursively subdivided face states from `paint_color` (also recognizes `mmu_segmentation`); color boundaries become geometry at import time, using indexed vertices wherever possible. Source Z-up positions become viewer Y-up and dimensions are displayed in millimeters. Color inputs are converted from sRGB to linear for the existing shader. Select Unlit for unshaded colors.

Select **Project...** in the info panel to inspect the saved model/profile title, description, author pictures, filament slots, plates, raw print settings (with a text filter), object settings and saved slicing statistics if present. No profile is applied to a printer; no G-code is executed, no slicing or automatic network fetch occurs. All build items are displayed at saved transforms (not a slicer-style per-plate workspace). The project stays read-only.

Limitations: support is experimental, not a full implementation of all 3MF extensions. Texture2D, composite/mixed materials, alpha/translucency, ColorMix, support/seam painting, negative volumes/boolean subtraction, separate plate switching, project-specific layer rules, Prusa profile/palette files and G-code-only archives are not implemented. Missing paint palettes and invalid paint streams produce warnings with a base-color fallback. Known slicer-only modifier volumes are excluded rather than evaluated. Multi-file packages with mixed units and unfamiliar Bambu variants need validation. Very large XML and painted geometry have explicit limits (1 GiB per model entry, 2 GiB total model XML, 256 MiB per metadata entry, 12 million rendered triangles). No archive contents are extracted automatically to disk; author photos can be explicitly saved from the gallery. The reported 3MF triangle count can grow with paint subdivision. The project window reports both source and rendered counts.

### STEP

Uses `step_link = 0.6.0` (MIT OR Apache-2.0), a pure Rust B-rep parser/tessellator, without Bevy, OpenCascade, WebView or extra CAD DLLs. Uses the library's nominal 0.01 mm curve deflection, imports mesh normals and available face/solid colors, and converts units to mm and Z-up to Y-up. CAD assembly transforms, unusual surfaces, holes and complex topology may be incomplete; warnings are shown for unsupported faces reported by the reader. No exact CAD measurement or editing is provided. Some tessellator diagnostics may only be logged by the dependency. For parts that do not open correctly, compare with the original CAD model. STEP files are imported as static triangle meshes; there is no continuous tessellation during navigation.

### Test files / CI

- `examples/painted_project.3mf`: synthetic 10 mm tetrahedron, internal component file, 2 filaments, one fully painted triangle, one subdivided triangle. Expected: 4 original triangles, 2 paint-coded triangles, 5 rendered triangles, red and blue, one plate and sample profile. Includes a synthetic thumbnail.
- `examples/standard_materials.3mf`: ordinary 3MF with base material colors and centimeter units; expected 10 mm dimensions and 4 triangles.
- `examples/cube_10mm.step`: synthetic planar B-rep cube for manual import testing; expected 10 mm per axis and 12 triangles.
- Rust unit tests include the 3MF fixtures, paint decoding and transform handling, and STEP library cube tessellation. Existing GitHub Actions executes these alongside existing tests. No Rust toolchain/dependency network was available in the authoring environment; compilation, actual imports and GPU behavior are not locally verified.

References for format behavior (no upstream slicer source files included):
- 3MF Core: https://github.com/3MFConsortium/spec_core
- Bambu Studio format and painting representation: https://github.com/bambulab/BambuStudio (Format/bbs_3mf.cpp and TriangleSelector.cpp)
- STEP reader API: https://docs.rs/step_link/0.6.0/step_link/

## v0.4.3 — Large mesh performance and visible-object fit (historical defaults and Fit superseded by v0.4.4)

- **Fit / Home**, Home key and viewport double-click now fit the visible geometry, preserving the current orbit angles and perspective/orthographic mode. Opening a model and changing mesh visibility also fit automatically. If every mesh is hidden, the camera is left unchanged. Fit uses actual referenced vertices for small batches and conservative bounds of 8,192-triangle groups for larger batches; the limiting projected dimension targets 90% of the viewport, with at least 5% margin on each side. Bounds may be slightly loose for irregular models. The existing extreme-zoom safety limit still applies.
- Large imported opaque meshes (at least 131,072 triangles) are grouped by spatial Morton order, optimized per 65,536-triangle block with meshoptimizer, then reordered for vertex fetch locality. This runs on the importer thread. No triangle simplification, position changes, material changes or LOD. MASK and BLEND meshes and the procedural benchmark bypass this optimization. Reordering can change which face wins in coincident, equal-depth opaque geometry; disable optimization and reload if needed.
- Spatial draw blocks share GPU buffers. A conservative WebGPU clip-space AABB test skips only entire blocks proven outside the frustum; neighboring visible blocks are combined into a single draw. Capture uses the same camera and frustum. `GPU draw blocks` is the maximum block count, not the actual number of submitted draw calls. The original size-limit batching still applies.
- Under **Performance**, `Optimize large opaque meshes` and `Skip off-screen blocks` default to on. The first takes effect on the next Open/Reload; the second is immediate. `Compact 3MF vertices (20 B)` is optional and defaults to off. Reload the model to apply. Compatible opaque 3MF vertices use f32 XYZ, octahedral SNORM16 normals and the original sRGB8 palette (decoded before interpolation). Normal quantization is lossy; positions and triangle topology are unchanged. Non-palette colors or unsupported normals fall back to 36-byte vertices. Zero normals use the spare palette byte as a flag. All preferences are portable in settings.toml.
- Benchmark Run still resets to the legacy camera and all meshes visible, preserving comparability with earlier runs. CSV adds vertex stride, draw blocks, spatial blocks, optimized mesh count, culling and projection. Use the same viewport, render mode, projection and texture filtering for comparison; to isolate the compact layout, compare with/without it at the same resolution after Reload. The procedural torus remains on the original mesh path.
- New dependency: `meshopt` 0.6.2 (Rust bindings to meshoptimizer, MIT, built through the existing C/C++ toolchain). No intended additional runtime DLL. See https://github.com/gwihlidal/meshopt-rs and https://github.com/zeux/meshoptimizer; include dependency notices when publishing. No change to Project UI, 3MF paint decoding, STEP parsing, captures or normal full-precision shading.
- Regression tests cover camera fit, empty visibility, spatial frustum bounds, topology/attribute preservation, packed palette and old settings. The authoring environment does not have Rust/Cargo; Windows compilation and GPU measurements remain to be verified in CI and on actual hardware. Import-time sorting and remapping can add latency and peak CPU RAM; the packed path may or may not improve FPS depending on hardware.

## v0.4.4 — Recommended performance defaults, stable Fit and author galleries

- Fresh settings default to Compact 3MF vertices (20 B) on, Optimize large opaque meshes off and Skip off-screen blocks off. Existing explicit settings are preserved; use **Performance → Recommended defaults** and Reload to apply the recommended preset. The two experimental optimizations remain available. No change to GPU pipelines, shaders, topology or benchmark camera.
- Fit uses referenced vertex positions for meshes up to 300,000 referenced vertices, and conservative occupied-cell bounds (32³ grid) for larger meshes. This proxy is generated once per original mesh, independent of vertex/index reordering, packing or buffer chunking. The existing camera-space 90% fit and visibility behavior are retained. The proxy consumes some additional CPU memory; large meshes can still have slightly conservative margins.
- Project Overview shows separate galleries of embedded author pictures from `Auxiliaries/Model Pictures/` and `Auxiliaries/Profile Pictures/`, cover first when specified, otherwise deterministic filename order. Generated plate/pick/top images, `.thumbnails`, assembly guides and other auxiliary images are not gallery photos. No images are downloaded. Click a thumbnail to select it; click the main image or Enlarge to open a resizable larger view. Decode is deferred until Project is opened. Pictures larger than the device limit or 4096 px per side are resized for the large preview; unreadable images or files over 32 MiB/32 MP are reported unavailable. Originals are never modified.
- Model and profile descriptions are presented as native text with paragraph spacing, numbered/bulleted lists, line breaks and decoded HTML entities, including numeric Unicode references and extra escaping. This is a safe text presentation, not an HTML browser: CSS, inline images, scripts and arbitrary web content are not executed or loaded. Font glyph coverage depends on egui fonts.
- A project title opens the default browser only on click when a stored HTTP(S) source URL or recognizable MakerWorld numeric/DSM ID is available. Opaque cloud identifiers that would need a server lookup are not resolved automatically; projects without a known URL keep a plain title. No WebView or background network lookup.
- Added `html-escape` 0.2.13 (MIT) for Unicode/HTML entity decoding and `examples/project_gallery.3mf`, a synthetic fixture with 3 model pictures, 2 profile pictures, generated previews, double-escaped HTML and a dummy explicit URL. Added unit tests for gallery filtering, entity decoding, links, fitting and settings. Windows compilation and visual behavior still require CI/real-device validation.

## v0.4.5 — Directional relief inspection

- New **Relief** shading mode keeps original textures, material/vertex colors and alpha, including packed 20-byte 3MF vertices. The existing Lit, Unlit, Solid, Normals and UV checker modes keep their original formulas and indices.
- Camera-relative directional light: azimuth 0° right, 90° up, 180° left, 270° down; elevation 5–75° above the image plane. Low elevation emphasizes changes in surface orientation. Ambient fill adjusts contrast without tinting the material. Defaults: upper-left (135°), elevation 25°, ambient 0.18. A small neutral sheen can reveal dark surface details; this is not physical material simulation.
- Controls appear only in Relief and update the viewport immediately, without reimporting. Light parameters persist in the existing portable settings.toml and apply equally to perspective, orthographic and internal PNG capture. Older settings retain their existing render mode and get the new light defaults.
- This is directional surface shading, not actual cast shadows, ambient occlusion, PBR, or artificial displacement. It cannot reveal relief absent from mesh geometry/normals. No new dependencies, framebuffer, depth pass or mesh format changes. The additional fragment branch and uniform layout still need GPU validation and profiling. Benchmarks in Relief include light parameters in CSV comments.
- Unit tests cover settings roundtrip, camera-relative directions and uniform layout. Rust compilation and visual testing remain pending.

## v0.4.6 — Larger 3MF entries and offline source links

- Increase the uncompressed model-part limit from 256 MiB to 1 GiB and aggregate model XML limit from 512 MiB to 2 GiB. Metadata keeps its separate 256 MiB limit. Check entry size before allocation and bound actual decompression. The existing 12-million rendered-triangle limit remains. Large XML is still parsed into a DOM; peak CPU RAM can be several times the XML size, and the change does not guarantee every large model can load.
- Check model ID aliases independently and recognize numeric DSM references in embedded MakerWorld model cover paths, including DesignRegion. Preserve explicit HTTP(S) source links; opaque IDs remain unresolved rather than contacting Bambu services. A plain title explains the missing public URL on hover.
- No new dependencies, no renderer or Relief changes. Added limit and metadata regression tests. Compilation and real-file validation pending.

## v0.4.7 — Streaming 3MF import and picture actions

- Geometry model parts now use `quick-xml` 0.37.5 and a 128 KiB buffered reader directly over the decompressed ZIP entry. No full model XML byte vector or DOM is retained. The same intermediate objects, materials, transforms, paint decoding, mesh builder and GPU buffers are used. Metadata/configuration XML still uses roxmltree. The 1 GiB per-part, 2 GiB cumulative and 12-million rendered-triangle limits remain; large geometry still requires RAM for parsed and rendered meshes. Actual memory savings and import times require measurement on real models.
- Project Overview shows uncompressed model XML size and elapsed read/parse time (including ZIP decompression and traversal of model parts). This is a subset of the overall import time, not GPU upload time.
- In a gallery's enlarged view, right-click the image for **Save image as...** or **Copy image**. Saving writes the exact embedded original bytes in its original format, with a filename suggestion and a save dialog. Copy decodes the original at its original resolution to RGBA and sends pixels to the OS clipboard, independently of the preview texture. The existing 32 MiB embedded-image and 32 megapixel decode limits still apply. Animated images are copied as a static decoded frame; saving preserves the original file.
- When the original URL cannot be determined from metadata, a clearly labeled **Search MakerWorld** link opens a title search only when clicked. It is not a resolved model link; the title remains plain. Recognized DSM-form DesignerId values are considered, but arbitrary cloud IDs are not treated as public IDs. No automatic network lookup.
- Added quick-xml and direct `arboard` 3 with image-data support (native clipboard). No shader, camera or render pipeline changes. Added tests for streaming parser equivalence to the previous DOM reader on fixture parts, XML truncation/limits, namespace attributes, original photo bytes and search URL encoding. Rust compilation, Windows clipboard behavior and real-world performance remain pending CI/device verification.


## v0.4.8 — Maximized startup and crease-aware 3MF normals

- Start with a native maximized window on every launch, using the OS work area rather than a saved client size. The window remains resizable/restorable and is not fullscreen. Older window dimensions in settings.toml are retained for compatibility but no longer control startup.
- Generate 3MF corner normals with angle-weighted groups separated at approximately 30-degree changes in source face orientation. Previously, normals from all faces sharing a vertex were averaged before testing the angle, allowing perpendicular walls to tilt planar cap normals. The new groups use fixed reference directions; grouping is a heuristic, not a reconstruction of authored smoothing groups. Smooth low-angle curves retain interpolation; sharp edges and coplanar caps separated from their walls retain their own normals. Degenerate faces retain zero normals.
- Apply corrected normals before paint subdivision and exact vertex welding, so Lit, Relief, Solid, Normals and PNG captures use the same result. Unlit, original positions and colors are unchanged. Uniform-paint simplification and vertex sharing may produce different imported counts. Extra normal-group storage and processing may change peak RAM, import time and GPU vertex counts; GPU stride, shader and draw pipeline are unchanged. Assimp/STEP normals are untouched.
- Added regression tests for a painted extruded planar cap and gently curved normals. No new dependencies. Rust compilation, actual Windows window placement, image fidelity on the reported model and performance measurements still require validation.


## v0.4.10 — Opaque filament colors by print height

- Reads `Metadata/custom_gcode_per_layer.xml` from Bambu Studio / OrcaSlicer projects, including unsliced HueForge files. Explicit event colors take precedence over the current filament slot palette.
- Converts each change's first-layer top Z into the corresponding layer-bottom threshold using the first and regular layer heights. Thresholds use the same physical build-space transform and normalization as the model (3MF Z becomes viewer Y).
- Automatically enables **Layer colors** for compatible projects; use **Color source > Model** to restore the original colors. The collapsible band list displays millimeter boundaries, slots and RGB values. Lit, Unlit and Relief, including PNG captures, use the same palette; diagnostic modes remain unchanged.
- Uses interpolated fragment height, a 1 KiB uniform palette and a binary search. No extra triangles, vertex attributes, textures, render passes or dependencies. The regular fragment path does not search the palette when disabled; benchmark CSVs record whether layer colors are active.
- Initial scope: fixed-height, global filament changes with a common initial filament and identical schedules across all populated plates. Up to 64 color bands. Painted/mixed-material projects, different per-plate schedules, variable layer-height/range metadata and rafts are not recolored. Unsupported metadata never prevents viewing the original mesh. Raw G-code is not interpreted and no optical transmission or color mixing is simulated.
- Adds regression tests for two-plate schedules, event-color precedence, first-layer and exact boundary handling, and invalid or ambiguous schedules.

## v0.4.9 — MakerWorld public model ID resolution

- Downloaded MakerWorld 3MF projects can store an opaque `DesignModelId` rather than the public numerical ID. The supplied cup project stores `US3adc3cfb0272d6`; its public ID was supplied as `2543472`. The ID is not derivable from the numeric print-profile or author IDs. Do not guess it from cover filenames or DSM-shaped references. Preserve explicit HTTP(S) source links and explicit public MakerWorld IDs.
- In Project Overview, **Resolve MakerWorld link** performs an HTTPS GET to Bambu Lab's model-resolution endpoint `/v1/design-service/model/{stored_id}`, using the fixed international or Chinese host. The request sends the stored model identifier, not the 3MF or user credentials. Parse the positive top-level `id` and construct `https://makerworld.com/es/models/{id}` (Chinese projects use the regional site). No title-based guessing. Search remains an explicitly labeled fallback.
- By default no automatic request is made. The optional checkbox in Project enables resolution when Project is opened, persisted in `settings.toml` as `resolve_makerworld_links`. Network operations run on a worker thread, with timeouts, disabled redirects, bounded response size and visible errors/retry. Successful resolutions are cached in memory for the process; failures are not cached. No file modifications, cloud login, analytics, or remote image loading.
- Add ureq 2.12.1 with TLS for the optional lookup. Regression tests use the supplied cup metadata and a simulated response containing the user-supplied public ID, plus malformed responses and regional/unsafe identifiers. The actual endpoint response and Rust compilation were not verified in the authoring environment. No renderer, geometry, gallery or capture changes.
