<p align="center"><img src="crates/prism-android/res-src/icon-512.png" width="96" alt="Prism icon"></p>

# Prism

A personal, extensible photo editor (Lightroom-style, non-destructive) written in Rust.
The core has no tools of its own: every tool — exposure, curves, masks, crop, even the
demosaic algorithm — is an extension described as data (a `tool.toml` manifest, WGSL
shaders, an optional `tool.luau` script for its hooks, and an icon), so users can add their own.

## Install (Android)

Download `prism-<version>-arm64-v8a.apk` from the latest [release](../../releases) and open it
on your phone (allow installs from your browser or file manager when asked). Requires a
64-bit Android 8+ phone with Vulkan.

In the app: the Library lists your imported photos; **Add photos** opens a picker of the
phone's albums (with type and date filters) to import photos without changing the originals,
and tapping a photo edits it. The albums list what Android's media library indexes (JPEG, PNG,
HEIC and the raw formats it knows, such as DNG and often CR2, NEF or ARW); other files, such as
raw formats it doesn't index, come in through **Other files…** in the album list, which copies
them into the app. Each edit is saved as it is made (a slider drag once it pauses), so the
library keeps it even if Android closes the app. In the editor, the tool icons along the bottom add or select
tools, the round stack button over the photo's bottom-right corner reorders, hides and removes tools (and
drags adjustments into and out of masks), All lists every tool by category (its pencil lists
the unpinned tools: long-press and drag one onto the row to pin it there, a row icon along
the row to reorder it, or up into the list to unpin it), and the download icon opens
the export panel (JPEG, PNG, WebP, TIFF, JPEG XL, AVIF or, where the phone encodes it, HEIC; size,
colour space, output sharpening and file name), which writes to the "Prism" album or a folder
chosen in Settings. With a panel open, a tap on the photo or around it closes the panel,
as does swiping its header down; otherwise a tap on the photo hides everything but the photo
and a double-tap on it zooms; while hidden, a tap anywhere brings the controls back. The gear on the Library opens Settings.

## Install (iPad)

In SideStore (or AltStore), add this source and install Prism from it; later versions then show up
as updates:

```
https://raw.githubusercontent.com/bitmvk/prism/sidestore/source.json
```

It is signed with your own Apple ID. Requires iPadOS 16 or newer. To install by hand instead, open
`prism-<version>-ipad.ipa` from the [releases](../../releases) in SideStore.

The photo fills the screen between small floating toolbars. Tools are grouped into Crop, Light,
Color, Curve, Detail, Effects and Masks, on the right in landscape and along the bottom in portrait;
tapping an open group closes it, and **All tools** lists everything. The layers button holds the
stack, the history and the scopes. Tap the photo to hide the controls, hold it to see the original.

In the library a tap opens a photo, touch and hold opens its menu, **Select** picks several, and a
pinch resizes the grid. **+** adds photos from Photos or copies files from the Files app into Prism.
Exports go to a "Prism" album or a folder chosen in Settings.

## Workspace

| Crate | What it is |
|---|---|
| `crates/prism-core` | Color management, ICC, parameter schema → WGSL codegen, tool registry (naga-validated), edit record with masked ministacks, tiled GPU executor (wgpu), raw decoding (rawler), export |
| `prism-tools` | Submodule of [bitmvk/prism-tools](https://github.com/bitmvk/prism-tools), where every tool is developed and released: tone, color, curves, HSL, grading, LUT, sharpen, noise reduction, blur, geometry, masks, lens corrections, demosaic |
| `crates/prism-tools` | Bundles the pinned `prism-tools` packages into the app, and installs newer ones from tool sources (`bitmvk/prism-tools` by default) |
| `crates/prism-editor` | The editor app (Rune UI) shared by every platform: library, editor, masks, export, and the API each binary starts it with in its layout (`prism_editor::{Layout, Shell, app}`, with the platform's media through `prism_editor::editor::platform`); `cargo run -p prism-editor --bin prism-phone` runs the phone layout on desktop |
| `crates/prism-android` | The Android app: a thin shell over `prism-editor` (entry point, MediaStore and HEIC bridge, Kotlin activity, manifest and resources) |
| `crates/prism-ipad` | The iPad app: a thin shell over `prism-editor` in its tablet layout (PhotoKit and ImageIO media, Info.plist); `cargo run -p prism-ipad` runs the tablet layout on desktop |
| `crates/prism-ml` | The model store and inference for AI masks and matting (ONNX Runtime and LiteRT), the model catalogue's downloads, and the in-app model bench |
| `crates/prism-luau` | The Luau runtime that tool hooks run in |
| `crates/prism-jxl` | JPEG XL encoding over the vendored libjxl |
| `crates/prism-lint` | The build-time check, run from every crate's build script, that fails the build on any comment |

## Design highlights

- **Single output path**: the screen shows exactly the encoded pixels the export writes.
- **User-ordered stack**; masks are *ministacks* (`out = mix(in, stack(in), mask)`), nestable.
  Rendering into `render::Coverage` gives a mask as it lies on the rendered photo (for overlays). Brush
  strokes stay vectors; painting only rasterizes the new dabs on a cached mask layer.
- **Tools are data**: WGSL for pixel math and Luau for hooks (handles, linked values, probes,
  bakes, migrations); every built-in tool is such a package, as capable as one a user adds.
  A typed parameter schema drives the UI, the sidecar and the shader uniforms.
- **One validated write path**: every value change goes through `Engine::set_param` (or
  `ToolDef::apply_param` for a tool not in the stack yet), which checks it against the schema
  and runs the tool's `on_change` once so linked values follow (Straighten ↔ Geometry › Rotate).
  A hook that changes params (`on_change`, `drag`, `pick`) returns the writes it wants; they pass
  the same check, and the choice and its writes land together or not at all. Values the app computes itself (bake results,
  frozen masks, crop views) go through `ParamSchema::write_result`, which checks the kind and
  runs no hook.
- **Tiling**: renders are split into tiles from the reach each tool's passes declare; tiled output is
  identical to untiled output.

## Build

```sh
git submodule update --init            # the bundled tools, in prism-tools/
cargo test --workspace                 # needs a Vulkan device (lavapipe works)
scripts/build-apk.sh                   # needs ANDROID_HOME (platform, build-tools, NDK) and kotlinc
scripts/build-ipa.sh                   # needs macOS with Xcode; the iPad workflow runs it on GitHub
```

`rust-toolchain.toml` pins the Rust toolchain (and the Android and iOS targets).

`crates/prism-jxl` builds the vendored libjxl with CMake (3.16+; Ninja is used when found) and a
C/C++ compiler; for Android it uses the NDK's CMake toolchain file.

`.cargo/config.toml` builds through `sccache` and links host builds with `clang` and `mold`, so
all three must be on the PATH.

## Licenses

MIT for this project. UI icons from Lucide (ISC); see
`crates/prism-editor/assets/ui/LICENSE.md`. UI framework: [Rune](https://github.com/anomalyco/rune) (MIT). RAW decoding uses rawler
(LGPL-2.1) and Prism reads DNG under Adobe's DNG patent license; see `THIRD_PARTY_NOTICES.md`.
