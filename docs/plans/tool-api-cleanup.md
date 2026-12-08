# Tool API Cleanup Proposal

Review of Prism's tool package API before third-party tool sources and Luau hooks (`docs/plans/tool-sources-luau.md`) turn the manifest grammar, parameter schema, WGSL prelude, and callback signatures into a public contract.

All usage counts below are measured across the **24 built-in packages** under `crates/prism-tools/tools/*/tool.toml` (plus `core.bitmap_mask` in `crates/prism-core/src/registry.rs:386-410`), `crates/prism-core/src/`, `crates/prism-tools/src/`, and `crates/prism-editor/src/`.

---

## 1. Manifest (`tool.toml` / `crates/prism-core/src/package.rs`)

### Inventory

**Top-level `Manifest` fields (`package.rs:28-64`):**

| Field | Built-ins | Notes |
|---|---:|---|
| `id`, `version`, `name`, `icon`, `input`, `output`, `placement`, `kind` | 24 / 24 | Required. `input`: 20 `rgb`, 4 `mosaic`. `output`: 17 `image`, 7 `mask`. `placement`: 12 `middle`, 7 `early`, 5 `late`. |
| `category` | 24 / 24 | Optional in Rust (`Option<Category>`), set on all 24 built-ins (`color`: 6, `masking`: 7, `light`: 4, `detail`: 3, `effects`: 2, `geometry`: 1, `optics`: 1). |
| `params` | 22 / 24 | Omitted only by the 2 demosaic tools. |
| `identity_at_default` | 12 / 24 | Purely declarative no-op fast path. |
| `advisories` | 3 / 24 | `presence`, `vignette`, `white_balance`. |
| `halo` | 3 / 24 | `demosaic/bilinear` (`2`), `demosaic/mhc` (`2`), `sharpen` (`{ param = "radius", factor = 3.0, add = 2 }`). |
| `icon_from` | 1 / 24 | `mask/brush` (`"mode"`). |
| `gesture` | **0 / 24** | Defaults `true`; never set to `false` by any built-in (tested in `prism-editor/src/photo_adjust_tests.rs:347`). |

**`KindManifest` variants (`package.rs:84-118`):**

| Variant | Built-ins | Subfield usage |
|---|---:|---|
| `pixel` | 17 | `wgsl` (17), `reads_image = true` (2: `mask/color`, `mask/luminance`). |
| `filter` | 3 | `passes` (3: `presence`, `sharpen`, `mask/subject`), `pixel_wgsl` + `pixel_when_default` (1: `presence`). |
| `demosaic` | 2 | `passes` (2), `patterns` (1: `demosaic/mhc` = `[[2, 2]]`). |
| `mask_modifier` | 1 | `passes` (1: `mask/feather`). |
| `geometry` | 1 | `map = "analytic"` (1: `geometry`), `map = "displacement"` (**0**), `field_param` (**0**), `changes_frame = true` (1). |

**Pass graph (`PassManifest`, `WriteManifest`, `TexRef`, `TexFormat` — `package.rs:128-165`, `tool.rs:132-186`):**
- 30 passes total across 6 graph tools.
- `when`: 18 passes; `fallback`: 5 passes; `writes.scale != 1.0`: 13 passes.
- `writes.format`: `rgba32f` (16), `r32f` (9), `rgba16f` (5), **`reduction` (0)**.
- `reads`: intermediate (26), `"input"` (7), `"mask"` (2), **`"param:<key>"` (0)**.

**Notable redundancies and inconsistencies:**
1. **`TexRef::Param` (`"param:<key>"` in `reads`) is a dead no-op.** `tool_decls()` (`wgsl/mod.rs:200-207`) unconditionally binds every `Blob` param in `@group(1)` as `blob_<key>`. `pass_unit` (`wgsl/assemble.rs:216-223`) only validates the name, and `exec.rs:1462` does nothing (`TexRef::Input | TexRef::Param(_) => {}`). `mask/subject/tool.toml:25` reads `blob_bitmap` without listing `"param:bitmap"`.
2. **`"input"` in `reads` is also a no-op at bind time.** `core_input` is always bound in `@group(0) @binding(1)` (`prelude.wgsl:31`); `assemble.rs:215` and `exec.rs:1462` both ignore `TexRef::Input` in `reads`. (`"input"` *is* meaningful in `fallback`, where `exec.rs:1404` aliases it.)
3. **`TexFormat::Reduction` has 0 uses and conflicts with tiling.** A reduction storage buffer (`exec.rs:1441-1457`) is allocated per tile, so any tool using it produces tile-inconsistent statistics. Whole-frame stats were later solved by `FrameProbe` (`tool.rs:391-405`).
4. **`GeometryMap::Displacement` has 0 uses and is half-wired.** `exec.rs:821` falls back to reading the whole input frame, and `engine.rs:2906` cannot include displacement tools in `output_map`.
5. **`MaskModifier` duplicates `Filter`.** `ToolKind::graph()` (`tool.rs:116-122`) and `package.rs:360-367` treat `Filter` and `MaskModifier` identically. The only difference is `registry.rs:256,299,355`, which lets `MaskModifier` read `mask` while requiring `output = "mask"`. Meanwhile `mask/subject` is `type = "filter"` with `output = "mask"` (a mask source).

### Concrete Proposals

#### M1. Remove dead manifest/graph features: `TexFormat::Reduction`, `TexRef::Param`, `GeometryMap::Displacement`
- Remove `TexFormat::Reduction` (`tool.rs:183-185`, `assemble.rs:40,237-241,253-255`, `exec.rs:1441-1457`, `registry.rs:375`).
- Remove `TexRef::Param` (`tool.rs:165`, `package.rs:160-161`, `assemble.rs:216-223`, `exec.rs:1422-1427,1462`, `registry.rs:320-325`).
- Remove `MapManifest::Displacement`, `field_param`, and `GeometryMap::Displacement` (`package.rs:114,124,384-390`, `tool.rs:201`, `assemble.rs:158-162`, `registry.rs:239-248`, `exec.rs:821-823`). Simplify `Geometry`:

```toml
# Before
[kind]
type = "geometry"
map = "analytic"
inverse_wgsl = "inverse.wgsl"
changes_frame = true

# After
[kind]
type = "geometry"
wgsl = "inverse.wgsl"
changes_frame = true
```

- **Cost:**
  - Built-ins changed: 1 (`geometry/tool.toml`: drop `map = "analytic"`, rename `inverse_wgsl` → `wgsl`).
  - Saved-edit migration: None.
  - Engine/editor impact: Pure deletion in `prism-core` (~70 lines); no editor changes.
  - Luau impact: None (displacement had no Luau hooks anyway).

#### M2. Replace `type = "mask_modifier"` with `input = "mask"`
Add `InputKind::Mask` (`input = "mask"`) and drop `ToolKind::MaskModifier` / `KindManifest::MaskModifier`. A tool's role in a mask stack becomes completely orthogonal:
- `input = "rgb", output = "mask"` → mask source (`mask/linear`, `mask/subject`, etc.)
- `input = "mask", output = "mask"` → mask modifier (`mask/feather`, and now even simple `type = "pixel"` mask modifiers like threshold/curve become possible without boilerplate passes).

```toml
# Before (mask/feather/tool.toml)
input = "rgb"
output = "mask"
[kind]
type = "mask_modifier"

# After
input = "mask"
output = "mask"
[kind]
type = "filter"
```

- **Cost:**
  - Built-ins changed: 1 (`mask/feather/tool.toml`).
  - Saved-edit migration: None.
  - Engine/editor impact: Small refactor in `registry.rs`, `engine.rs`, `exec.rs`, `tool_panel.rs` (replace `matches!(d.kind, ToolKind::MaskModifier(_))` with `d.input == InputKind::Mask`).
  - Luau impact: None; simplifies the public `kind.type` set from 5 to 4 (`pixel`, `filter`, `geometry`, `demosaic`).

#### M3. Default `input`, `output`, and `placement` in `tool.toml`
Give `Manifest` (`package.rs:33-35`) serde defaults: `input = "rgb"`, `output = "image"`, `placement = "middle"`. Most third-party tools are middle-of-stack RGB image tools and shouldn't repeat 3 boilerplate lines.
- **Cost:**
  - Built-ins changed: 0 (existing explicit fields remain valid; optionally trim them).
  - Saved-edit migration: None.
  - Engine/editor/Luau impact: 3 `#[serde(default = ...)]` attributes in `package.rs`.

#### M4. Make `reads = ["input"]` optional (or remove `"input"` from `reads`)
Since `core_input` is always bound at `@group(0) @binding(1)` (`prelude.wgsl:31`), passes don't need to declare `"input"` in `reads`. Keep `"input"` valid in `fallback` (`exec.rs:1404`), and keep `"mask"` in `reads` (or bind `core_mask` unconditionally in group 0/2 for `input = "mask"` tools so `reads` only ever lists intermediates).
- **Cost:**
  - Built-ins changed: 0 if `"input"` remains accepted as a no-op; 5 manifests (`sharpen`, `presence`, `mask/subject`, `demosaic/bilinear`, `demosaic/mhc`) if removed.
  - Saved-edit migration: None.
  - Engine/editor/Luau impact: Minimal (`assemble.rs`, `registry.rs`).

#### M5. Add `[luau]` / package format version field to `Manifest`
`docs/plans/tool-sources-luau.md:265` specifies `[luau] api = 1` in `tool.toml`, and `requires.package` in `tools.json` (`line 74`), but `Manifest` (`package.rs:28-64`) does not yet have a `luau` table or `#[serde(deny_unknown_fields)]`. Adding `#[serde(deny_unknown_fields)]` (after adding any planned `[luau]` section) catches typos in third-party manifests instead of silently ignoring them.
- **Cost:**
  - Built-ins changed: 0.
  - Saved-edit migration: None.
  - Engine/editor/Luau impact: Prevents silent manifest bugs in third-party zips.

---

## 2. Parameters (`crates/prism-core/src/params.rs`, `wgsl/mod.rs`, `prism-editor/src/tool_panel.rs`)

### Inventory

`ParamKind` (`params.rs:275-358`) actually has **20 variants** (not 18):

| `ParamKind` | Built-in uses | Built-ins using it | Mobile UI (`tool_panel.rs`) |
|---|---:|---|---|
| `Float` | 54 | 19 tools | Slider (`line 370`) |
| `Curve` | 9 | `tone_curve` (all 9) | Curve editor (`line 477`) |
| `Bool` | 8 | `geometry` (5), `raw/vignette` (3) | Toggle (`line 413`) |
| `Struct` | 7 | `geometry` (3), `tone` (2), `presence` (1), `hsl` (1) | Group / tabs (`line 497`) |
| `Enum` | 6 | `geometry` (3), `mask/brush` (1), `mask/subject` (1), `white_balance` (1) | Segments / pills (`line 425-469`) |
| `Point` | 5 | `geometry` (2), `mask/linear` (2), `mask/radial` (1) | On-canvas handle (`line 484`) |
| `Wheel` | 4 | `color_grading` (all 4) | Color wheel (`line 474`) |
| `List` | 2 | `hsl:bands` (`default_len = 8`), `geometry:geometry.guides` (`hidden`, `default_len = 0`) | Band group / list (`line 510`) |
| `Angle` | 1 | `mask/radial:angle` | Slider `-180..180°` (`line 389`) |
| `Blob` | 1 (+1 core) | `mask/subject:bitmap` (+ `core.bitmap_mask`) | Not editable (`line 558`) |
| `Color` | 1 | `mask/color:color` (`picker = true`) | Color picker (`line 480`) |
| `Gradient` | 1 | `gradient_map:ramp` | **Not editable** (`line 558`) |
| `Lut3d` | 1 | `lut:lut` | **Not editable** (`line 558`) |
| `Matrix3` | 1 | `channel_mixer:matrix` | 3×3 matrix (`line 494`) |
| `Range` | 1 | `mask/luminance:range` | Range slider (`line 470`) |
| `Rect` | 1 | `geometry:crop.rect` | On-canvas handle (`line 484`) |
| `Strokes` | 1 | `mask/brush:strokes` | Canvas stroke (`line 558`) |
| `Text` | 1 | `mask/subject:model` (`hidden`) | Not editable (`line 558`) |
| **`Int`** | **0** | None (unit tests only) | Slider step 1 (`line 401`) |
| **`Path`** | **0** | None | **Not editable** (`line 558`) |

**`ParamSpec` fields (`params.rs:25-40`) & `Unit` (`params.rs:12-22`):**
- `ParamSpec::group`: **0 built-in uses, 0 reads anywhere in `prism-core` or `prism-editor`**. Dead field (replaced by `Struct`).
- `ParamSpec::hidden`: 9 uses (`geometry`: 5, `mask/subject`: 3, `white_balance`: 1).
- `ParamSpec::gesture`: 0 built-ins set `false` (implemented in `photo_adjust.rs:99`).
- `ParamKind::Float::soft`: **0 built-in uses, 0 reads in `prism-editor`** (`tool_panel.rs:370-374` ignores it with `..`). Dead field.
- `Unit`: `None` (default), `Percent` (5), `SourcePixels` (4), `Degrees` (3), `Kelvin` (1), `Stops` (1). All 6 are used.

**Notable inconsistencies:**
1. **`ParamKind::Angle` is a redundant alias for `Float`.** It has no `ParamValue::Angle` (`params.rs:412,441` use `ParamValue::Float`), compiles to WGSL `f32` (`wgsl/mod.rs:100`), renders the exact same `-180..180°` slider as `Float { unit = "degrees" }` (`tool_panel.rs:389-400`), and is accidentally missed by `photo_adjust.rs:103` (which only matches `ParamKind::Float`). Meanwhile `geometry` already uses `Float { unit = "degrees" }` 3 times.
2. **Eyedropper opt-in is inconsistent.** `Color` has `picker: bool` (`params.rs:313`, `eyedropper.rs:114`), whereas `Range` hardcodes `tool.0 == LUMINANCE_RANGE` (`eyedropper.rs:115`). Third-party range masks cannot opt into the eyedropper.
3. **HSL list item labels are hardcoded in the editor.** `tool_panel.rs:540-553` has `if label == "Bands" && n == 8 { BANDS[i] }` to label `hsl:bands` items `"Red".."Magenta"`.
4. **Enum representation mismatch with the Luau plan.** `docs/plans/tool-sources-luau.md:219` states *"an enum is its option's id string"*, but `ParamKind::Enum` (`params.rs:293-302`) only has display labels (`options: Vec<String>`, e.g. `"As Shot"`, `"90°"`, `"4:5"`) and stores integer indices (`ParamValue::Enum(usize)`). There is no option ID.

### Concrete Proposals

#### P1. Remove dead fields `ParamSpec::group` and `ParamKind::Float::soft`
Neither is set by any built-in or read by any code in `prism-core` or `prism-editor`.
- **Cost:**
  - Built-ins changed: 0.
  - Saved-edit migration: None (schema-only fields).
  - Engine/editor impact: Delete 2 fields and their initializers in tests (~15 sites).
  - Luau impact: Smaller, cleaner schema.

#### P2. Remove `ParamKind::Angle`
Replace `mask/radial`'s `angle` with `Float`:

```toml
# Before (mask/radial/tool.toml)
kind = { angle = { default = 0.0 } }

# After
kind = { float = { default = 0.0, min = -180.0, max = 180.0, unit = "degrees" } }
```

- **Cost:**
  - Built-ins changed: 1 (`mask/radial/tool.toml`).
  - Saved-edit migration: **None** — `Angle` already serialized as `ParamValue::Float`.
  - Engine/editor impact: Remove `ParamKind::Angle` from `params.rs`, `wgsl/mod.rs`, `tool_panel.rs`, and tests; `mask/radial`'s angle now also works in `photo_adjust.rs`.
  - Luau impact: Removes one kind from the Luau value spec.

#### P3. Remove `ParamKind::Path` (and `BezierPath`, `PathPoint`, `core_path_point`)
0 uses anywhere, uneditable in UI (`tool_panel.rs:558`), dead flattening/serialization code (`params.rs:209-250`, `wgsl/mod.rs:406-411`, `prelude.wgsl:334-337`). Adding a param kind later is a backwards-compatible addition; shipping an unimplemented, untested one in API 1 locks in its wire format (`BezierPath`) and WGSL layout (`CoreDataRef` stride 2) before any real tool validates it.
- **Cost:**
  - Built-ins changed: 0.
  - Saved-edit migration: None.
  - Engine/editor impact: Pure deletion (~75 lines across `params.rs`, `wgsl/mod.rs`, `prelude.wgsl`, `tool_panel.rs`).
  - Luau impact: Avoids exposing an unusable type in API 1.

#### P4. Add `picker: bool` to `ParamKind::Range` (matching `ParamKind::Color`)
Replace the hardcoded `tool.0 == LUMINANCE_RANGE` check in `prism-editor/src/eyedropper.rs:115` with `ParamKind::Range { picker, .. } => *picker`.
- **Cost:**
  - Built-ins changed: 1 (`mask/luminance/tool.toml`: add `picker = true`).
  - Saved-edit migration: None.
  - Engine/editor impact: 3 lines in `params.rs` and `eyedropper.rs`.
  - Luau impact: Third-party range masks get eyedropper support declaratively.

#### P5. Resolve `ParamKind::Enum` in Luau (indices vs option IDs vs display labels)
Before Luau API 1 ships, pick one:
- **Option A (simplest):** Luau reads/writes 0-based integer indices (matching `ParamValue::Enum(usize)` and WGSL `u32`). Zero schema change.
- **Option B (ergonomic, matches `tool-sources-luau.md:219`):** Allow `options` entries to be either `"Label"` or `{ key = "as_shot", label = "As Shot" }` (defaulting `key` to snake_case of `label`), and pass `key` to Luau.

(Listed in Open Questions.)

#### P6. What about merging `Range`, `Wheel`, `Point`, `Rect`, `Matrix3` into `Struct`?
We checked whether any of these can be replaced by `Struct`:
- **`Range`, `Wheel`, `Matrix3`**: Each has a dedicated custom mobile widget (`widgets::range`, `widgets::wheel`, `widgets::matrix3` in `tool_panel.rs:472,475,495`). Turning them into plain `Struct`s would either lose their custom UI or force UI-hint metadata onto `Struct` (re-inventing the same enum in disguise). **Leave alone.**
- **`Point`, `Rect`**: Directly map to WGSL `vec2f` / `vec4f` (`wgsl/mod.rs:115-116`) and drive canvas target discovery (`widgets/canvas.rs:68-74`, `tool_panel.rs:613,625`). Replacing them with `Struct { x, y }` would waste 16-byte uniform struct alignment (`wgsl/mod.rs:37`) and break `vec2f`/`vec4f` ergonomics in WGSL. **Leave alone.**
- **`Gradient`, `Lut3d`**: Both have dedicated GPU atlas/3D-texture plumbing (`core_atlas`, `core_luts`) and 1 built-in each. **Leave alone** (just note they are not yet editable on mobile).
- **`Int`**: 0 built-in uses, but trivial (`i32` + slider in `tool_panel.rs:401-412`) and genuinely useful for third-party tools (posterize levels, iterations, seed). **Leave alone.**

---

## 3. WGSL Prelude (`crates/prism-core/src/wgsl/prelude.wgsl`) & Shader Contract

### Inventory

`prelude.wgsl` is 375 lines and defines **50 `core_*` functions** plus `CoreGlobals`, `PixelCtx`, 7 `Core*` param structs, and 6 `@group(0)` bindings.

**Usage breakdown of all 50 `core_*` functions:**

| Category | Count | Functions (built-in shader file count) |
|---|---:|---|
| **Used by built-in tools** | 25 | `core_load` (18), `core_luminance` (9), `core_source_px` (5), `core_encode_srgb` (5), `core_decode_srgb` (3), `core_to_oklch` (3), `core_from_oklch` (3), `core_probe` (3), `core_from_srgb_linear` (2), `core_to_oklab` (2), `core_cfa` (2), `core_px_to_pos` (1), `core_pos_to_px` (1), `core_frame_size` (1), `core_as_shot` (1), `core_probe_data` (1), `core_to_srgb_linear` (1), `core_from_oklab` (1), `core_cct_to_xy` (1), `core_adapt` (1), `core_sample_frame` (1), `core_curve` (1), `core_gradient` (1), `core_lut3d` (1), `core_data_at` (1), `core_dab` (1), `core_hash` (1), `core_smoothstep_range` (1), `core_internal_dab_base` (1) — *(29 total; 4 of those are also called by core)* |
| **Core/prelude-only (0 tool calls)** | 12 | `core_ctx` (`assemble.rs`), `core_blend` (`assemble.rs`, `internal.rs`), `core_encode_pq` (`internal.rs`), `core_cubic_w` (`internal.rs`, prelude), `core_sample_bicubic_texel` (`assemble.rs`, prelude), `core_atlas_row` (`internal.rs`, prelude), `core_to_xyz` (prelude), `core_from_xyz` (prelude), `core_planck_xy` (prelude), `core_xy_to_uv` (prelude), `core_uv_to_xy` (prelude), `core_xy_to_xyz` (prelude) |
| **Completely unused (0 tool, 0 core, 0 prelude)** | **9** | `core_to_hsv`, `core_from_hsv`, `core_decode_pq`, `core_log2_safe`, `core_sample`, `core_sample_bicubic_frame`, `core_sample_bicubic`, `core_path_point`, `core_probe_len` *(called only in its own doc comment)* |

*(29 + 12 + 9 = 50.)*

**Contract leaks found by grep:**
1. **`core_internal_dab_base()` violates the prelude's own rule.** `prelude.wgsl:1-2` states *"Tools may call any `core_*` function except `core_internal_*`, which are not part of the tool API."* Yet `mask/brush/shader.wgsl:2` calls `core_internal_dab_base()`, and `tool.rs:676` detects incremental dab rasterization via `wgsl.contains("core_internal_dab_base()")`.
2. **5 built-in shaders bypass helpers and read `core_globals.*` directly:**
   - `geometry/inverse.wgsl:87`: `core_globals.lens_focal` (no helper exists)
   - `grain/shader.wgsl:4,8-11`: `core_globals.long_edge` (no helper exists)
   - `mask/subject/refine.wgsl:14`: `core_globals.scale * core_globals.long_edge` (no helper for px-per-Pt)
   - `raw/vignette/shader.wgsl:36`: `core_globals.origin` (no helper exists)
   - `demosaic/bilinear/main.wgsl:8`: `core_globals.cfa_size` (no helper exists)

### Concrete Proposals

#### W1. Remove the 9 completely unused `core_*` functions from `prelude.wgsl`
Drop `core_to_hsv`, `core_from_hsv`, `core_decode_pq`, `core_log2_safe`, `core_sample`, `core_sample_bicubic_frame`, `core_sample_bicubic`, `core_path_point`, and `core_probe_len` (unless `core_probe_len` is kept alongside `core_probe_data`).
- **Cost:**
  - Built-ins changed: 0.
  - Saved-edit migration: None.
  - Engine/editor/Luau impact: ~85 lines removed from `prelude.wgsl`; faster naga parse/validate on every shader.

#### W2. Hide internal-only prelude helpers under `core_internal_*` (or move to `internal.rs` / `assemble.rs`)
`core_encode_pq` is only used by `internal.rs` (display output); `core_blend`, `core_ctx`, `core_sample_bicubic_texel` are only used by `assemble.rs`/`internal.rs`; `core_planck_xy`, `core_xy_to_uv`, `core_uv_to_xy`, `core_xy_to_xyz`, `core_cubic_w`, `core_atlas_row` are private implementation details of other prelude functions.
- Move `core_encode_pq` into `internal.rs`.
- Prefix internal plumbing (`core_internal_blend`, `core_internal_ctx`, `core_internal_atlas_row`, `core_internal_cubic_w`, `core_internal_sample_bicubic_texel`) so the public `core_*` namespace only contains functions tools are meant to call.
- **Cost:**
  - Built-ins changed: 0.
  - Saved-edit migration: None.
  - Engine/editor impact: Small rename in `prelude.wgsl`, `internal.rs`, `assemble.rs`.
  - Luau impact: None; makes the public WGSL reference much cleaner.

#### W3. Move specialized color-science helpers to opt-in `#include "core/..."` modules
Today every shader (including 5-line pixel shaders) compiles Oklab, Oklch, Planckian locus, Bradford adaptation, and sRGB conversion matrices. Extending `expand_wgsl` (`package.rs:195-249`) to resolve `#include "core/..."` from embedded core snippets lets the always-prepended prelude shrink to ~110 lines (globals, `PixelCtx`, `Core*` param structs, coordinates, `core_load`/`core_sample_frame`, `core_luminance`, `core_to_xyz`/`core_from_xyz`, param accessors, `core_hash`, `core_smoothstep_range`, `core_cfa`).

Suggested opt-in modules:
- `#include "core/oklab.wgsl"`: `core_to_oklab`, `core_from_oklab`, `core_to_oklch`, `core_from_oklch` (used by 5 shaders: `color_grading`, `mask/color`, `hsl`, `shared/presence`, `tone_curve`).
- `#include "core/srgb.wgsl"`: `core_to_srgb_linear`, `core_from_srgb_linear`, `core_encode_srgb`, `core_decode_srgb` (used by 6 shaders: `color_grading`, `gradient_map`, `lut`, `mask/luminance`, `tone_curve`, `shared/tone`).
- `#include "core/cct.wgsl"`: `core_cct_to_xy`, `core_adapt` + their Planck/uv helpers (used by 1 shader: `shared/white_balance.wgsl`).

```wgsl
// Before (hsl/shader.wgsl — everything implicitly in scope)
fn apply(px: vec4f, ctx: PixelCtx, p: Params) -> vec4f {
    var lch = core_to_oklch(px.rgb);

// After
#include "core/oklab.wgsl"
fn apply(px: vec4f, ctx: PixelCtx, p: Params) -> vec4f {
    var lch = core_to_oklch(px.rgb);
```

- **Cost:**
  - Built-ins changed: 10 WGSL files add 1 `#include "core/..."` line each.
  - Saved-edit migration: None.
  - Engine/editor impact: ~20 lines in `package.rs` (`expand_wgsl` checks `core/` prefix against a static table before calling `text(name)`).
  - Luau impact: None; establishes a scalable mechanism for future WGSL stdlib additions without bloating every shader.

#### W4. Replace direct `core_globals.*` reads with accessor functions
Add `core_px_per_pt() -> f32` (`core_globals.scale * core_globals.long_edge`), `core_long_edge() -> f32`, `core_origin() -> vec2i`, `core_cfa_size() -> vec2u`, and `core_lens_focal() -> f32`, and update the 5 built-in shaders (`geometry/inverse.wgsl:87`, `grain/shader.wgsl:4,8-11`, `mask/subject/refine.wgsl:14`, `raw/vignette/shader.wgsl:36`, `demosaic/bilinear/main.wgsl:8`). That way `CoreGlobals` field layout can evolve without breaking third-party shaders.
- **Cost:**
  - Built-ins changed: 5 WGSL files (1–4 lines each).
  - Saved-edit migration: None.
  - Engine/editor/Luau impact: 5 one-line functions in `prelude.wgsl`.

#### W5. Promote `core_internal_dab_base()` to a public `core_dab_base()` (or manifest flag)
Rename `core_internal_dab_base()` → `core_dab_base()` (and document it as the public incremental-dab contract for `Strokes` mask tools), or replace the `wgsl.contains(...)` sniff in `tool.rs:676` with an explicit `incremental_dabs = true` field on `KindManifest::Pixel`.
- **Cost:**
  - Built-ins changed: 1 (`mask/brush/shader.wgsl:2`, plus `tool.toml` if a flag is used).
  - Saved-edit migration: None.
  - Engine/editor/Luau impact: 3 lines in `prelude.wgsl`, `assemble.rs`, `tool.rs`.

---

## 4. Callbacks / Hooks & `Ctx` (`crates/prism-core/src/tool.rs`, `crates/prism-tools/src/lib.rs`)

### Inventory

**All 15 `Callbacks` fields (`tool.rs:522-564`):**

| Callback | Built-ins | Tools using it | Luau API 1 (`tool-sources-luau.md:198-214`) |
|---|---:|---|---|
| `halo` | 6 | 3 declarative (`demosaic/*`, `sharpen`) + 3 Rust (`presence`, `mask/feather`, `mask/subject`) | `halo(p, ctx) -> int` |
| `migrate` | 6 | `white_balance`, `color_grading`, `tone_curve`, `geometry`, `raw/vignette`, `mask/brush` | `migrate(from, p) -> p` |
| `handles` | 3 | `geometry`, `mask/linear`, `mask/radial` | `handles(p, ctx) -> {handle}` |
| `drag` | 3 | `geometry`, `mask/linear`, `mask/radial` | `drag(p, ctx, id, pt)` |
| `on_change` | 2 | `white_balance`, `geometry` | `on_change(p, ctx, path)` |
| `frame_probe` | 2 | `presence`, `raw/vignette` | Rust-only |
| `identity` | 2 | `raw/vignette`, `mask/subject` | `identity(p) -> bool` |
| `inverse` | 1 | `geometry` | `inverse(p, ctx, pt) -> pt` |
| `forward` | 1 | `geometry` | `forward(p, ctx, pt) -> pt` |
| `bounds` | 1 | `geometry` | `bounds(p, ctx, rect) -> rect` |
| `stroke` | 1 | `mask/brush` | `stroke(p, ctx, ev)` |
| `bake` | 1 | `mask/subject` | `bake(input, p, ctx) -> {name = blob}` |
| `bake_size` | 1 | `mask/subject` | `bake_size(p) -> int` |
| `lens_warp` | 1 | `raw/vignette` | Rust-only |
| **`input_roi`** | **0** | None | Listed as `roi(p, ctx, rect) -> rect` |

**Supporting types (`tool.rs:206-365`):**
- `Ctx` (8 fields): `scale`, `source_size`, `frame`, `as_shot` (exposed to Luau API 1); `lens`, `shading`, `lens_warp`, `data` (Rust-only).
- `HandleShape` (`tool.rs:303-310`): `Point` (used by 3), `Line` (1: `mask/linear`), `Ellipse` (1: `mask/radial`), `Rect` (1: `geometry`), **`Circle` (0)**, **`Path` (0)**.
- `StrokeEvent` (`tool.rs:334-340`): `phase`, `at`, `pressure` (used by `mask/brush`); **`tilt` (0)**, **`pointer` (0)** (`masks.rs:2206` hardcodes `PointerKind::Touch`).
- `Callbacks::Debug` (`tool.rs:566-582`): silently omits `input_roi`, `forward`, `drag`, `stroke`, `migrate`.

**Rust ↔ Luau mismatches (`tool.rs` vs `docs/plans/tool-sources-luau.md`):**
1. `Callbacks::input_roi` (`tool.rs:526`) vs Luau `hooks.roi` (`tool-sources-luau.md:201`).
2. `Handle.shape` (`HandleShape`, `tool.rs:315`) vs Luau `{ id, at, kind = "point" }` (`tool-sources-luau.md:178`).
3. `BakeSizeFn = Fn(&Params, &ToolData) -> u32` (`tool.rs:503`) takes `&ToolData` instead of `&Ctx`, while Luau `bake_size(p)` (`tool-sources-luau.md:210`) takes no context at all.
4. `IdentityFn = Fn(&Params) -> bool` (`tool.rs:514`) takes no `&Ctx`, unlike `halo`/`handles`/`on_change`. (Fine, because identity must be photo-independent; worth documenting explicitly.)
5. `BakeFn` takes `BakeCtx { input, working, ctx, params }` (`tool.rs:349-355`), while Luau takes `(input, p, ctx)`.

### Concrete Proposals

#### C1. Remove `Callbacks::input_roi` (and omit `roi` from Luau API 1)
0 built-in uses, and `halo` covers all current spatial filters. Adding `input_roi` later when a heal/clone tool actually exists is backwards-compatible (`tool-sources-luau.md:268`).
- **Cost:**
  - Built-ins changed: 0.
  - Saved-edit migration: None.
  - Engine/editor impact: Delete `RoiFn`, `Callbacks::input_roi`, and the 12-line branch in `exec.rs:790-802` (`PxRect` stays if used elsewhere; check before removing).
  - Luau impact: One fewer hook to bind, document, and test in API 1.

#### C2. Drop unused `HandleShape::Circle` and `HandleShape::Path`
`Circle(r)` is just `Ellipse { rx: r, ry: r, angle: 0.0 }`, and `Path(Vec<Pt>)` has 0 uses (paired with dead `ParamKind::Path`). Also align the Luau handle table field name with Rust (`shape` instead of `kind`, or rename Rust's `shape` → `kind` before Luau ships).
- **Cost:**
  - Built-ins changed: 0.
  - Saved-edit migration: None.
  - Engine/editor impact: Remove 2 enum variants in `tool.rs` and any match arms in `prism-editor`.
  - Luau impact: Smaller, consistent handle schema (`point`, `line`, `ellipse`, `rect`).

#### C3. Give `bake_size` `&Ctx` instead of `&ToolData`
Change `BakeSizeFn` (`tool.rs:503`) from `Fn(&Params, &ToolData) -> u32` to `Fn(&Params, &Ctx) -> u32`, and match Luau's `bake_size(p, ctx) -> integer`. Every other read-only hook (`halo`, `handles`, `inverse`, `forward`, `bounds`) already takes `(&Params, &Ctx)`, and `ctx.tool_data()` gives Rust built-ins the exact same `ToolData` while letting Luau tools inspect `ctx.source_size`.
- **Cost:**
  - Built-ins changed: 1 (`crates/prism-tools/src/ai_mask.rs:231`: `data.get` → `ctx.tool_data()`).
  - Saved-edit migration: None.
  - Engine/editor impact: 1 call site in `engine.rs:2732`.
  - Luau impact: Uniform `(p, ctx)` signature across all read-only hooks.

#### C4. Consider removing `StrokeEvent::tilt` and `pointer` (or keeping them omitted in Luau API 1)
`masks.rs:2206` always passes `PointerKind::Touch` and `tilt: None`; `mask/brush` never reads them (`lib.rs:2039-2061`). Either drop them from Rust `StrokeEvent` until stylus support lands, or keep them Rust-only and leave Luau API 1 at `{ phase, at, pressure }` (as already planned in `tool-sources-luau.md:206`).
- **Cost:**
  - Built-ins changed: 0.
  - Saved-edit migration: None.
  - Engine/editor impact: 2 fields in `tool.rs:338-339` and `masks.rs:2206`.
  - Luau impact: None.

#### C5. Keep geometry callbacks (`inverse`, `forward`, `bounds`) flat — don't invent a wrapper trait
In `Callbacks`, `inverse`, `forward`, and `bounds` are 3 optional closures (`tool.rs:528-532`). `forward` is already optional (the core falls back to numerical `solve_inverse` at `engine.rs:2850`), and `bounds` is only required when `changes_frame = true` (`registry.rs:249-251`). Merging them into a single `GeometryHooks` struct in Rust would only add indirection while Luau still wants flat `hooks.inverse`, `hooks.forward`, `hooks.bounds`. **Leave flat.** (Do fix `Callbacks::Debug` at `tool.rs:566-582` to print all fields.)

---

## 5. Priority

### Do before outside sources ship
These freeze into `tools.json`, `tool.toml`, WGSL, or Luau API 1 once third-party packages exist:

1. **M1 — Remove `TexFormat::Reduction`, `TexRef::Param`, `GeometryMap::Displacement`:** dead, partially broken/untested surface that would be a liability if external tools started depending on it.
2. **P1 & P2 & P3 — Remove `ParamSpec::group`, `Float::soft`, `ParamKind::Angle`, `ParamKind::Path`:** zero-migration removals of dead or duplicate schema items before external `tool.toml` files use them.
3. **P5 — Decide `ParamKind::Enum` representation in Luau:** `tool-sources-luau.md:219` assumes option IDs that don't exist in `ParamKind::Enum` yet; must be resolved before Luau API 1 ships.
4. **W1 & W2 — Remove the 9 unused `core_*` functions and hide internal-only helpers:** shrinks and stabilizes the public WGSL prelude before external shaders call them.
5. **W4 & W5 — Add `core_*` accessors for `CoreGlobals` fields and promote `core_internal_dab_base()`:** stops shaders from depending on internal struct layout or `core_internal_*` names.
6. **C1, C2, C3 — Remove `input_roi`, drop `HandleShape::{Circle, Path}`, unify `bake_size(p, ctx)` and handle field naming (`shape` vs `kind`):** aligns Rust and Luau API 1 before the first external `tool.luau` is written.
7. **M2 — Replace `type = "mask_modifier"` with `input = "mask"`:** cleaner, more orthogonal manifest grammar (4 tool kinds instead of 5) that is much harder to change after external mask tools publish.
8. **M5 — Add `#[serde(deny_unknown_fields)]` and `[luau]` to `Manifest`:** prevents third-party manifests with typos from silently loading and breaking later.

### Nice to have
Safe to do alongside or shortly after, with low migration cost:

- **W3 — Opt-in `#include "core/..."` for Oklab, sRGB, CCT:** cuts per-shader WGSL compile size and establishes the stdlib pattern; easy to do before external tools depend on implicit Oklab/CCT globals (if done *after*, old prelude functions would have to stay deprecated).
- **M3 — Default `input = "rgb"`, `output = "image"`, `placement = "middle"`:** backwards-compatible ergonomic win for third-party manifests.
- **M4 — Make `reads = ["input"]` optional:** backwards-compatible if `"input"` stays accepted, or minor cleanup if dropped.
- **P4 — Add `picker: bool` to `ParamKind::Range`:** removes the `LUMINANCE_RANGE` editor hardcode so third-party range masks get eyedropper support.
- **C4 — Trim unused `StrokeEvent::{tilt, pointer}` and fix `Callbacks::Debug`:** minor internal hygiene.

### Leave alone
Look tempting to simplify, but earn their keep:

- **`identity_at_default` alongside `Callbacks::identity`:** 12 built-ins get a zero-cost declarative no-op check without invoking a hook on every render, while `raw/vignette` and `mask/subject` still have a dynamic escape hatch.
- **`ParamKind::{Range, Wheel, Matrix3, Point, Rect, Gradient, Lut3d, Int}`:** `Range`/`Wheel`/`Matrix3` drive dedicated custom widgets; `Point`/`Rect` map directly to WGSL `vec2f`/`vec4f` and canvas handles; `Gradient`/`Lut3d` back GPU atlases; `Int` is already wired in UI/WGSL and useful for third-party tools.
- **Flat `inverse` / `forward` / `bounds` callbacks (C5):** `forward` is already optional via numerical fallback, and flat hooks map 1:1 to Luau without wrapper boilerplate.
- **`Manifest::gesture` / `ParamSpec::gesture`:** 1 default-true bool each; zero built-ins opt out today, but third-party tools with non-slider-friendly params will want the opt-out that `photo_adjust.rs` already implements.
- **`ToolKind::Demosaic`:** carries CFA `patterns` and raw-block selection semantics (`engine.rs:748-776`) that don't belong on generic `Filter`.
- **HSL `list_item_names` hack (`tool_panel.rs:540-553`):** ugly, but only affects one built-in; wait until a second fixed-label `List` tool exists before designing a general `item_labels` schema field.

---

## 6. Open Questions for the Owner

1. **Enum values in Luau (P5):** Should Luau see 0-based integer indices (matching `ParamValue::Enum(usize)` and WGSL `u32`), or should `ParamKind::Enum` gain optional stable option keys (`{ key = "as_shot", label = "As Shot" }`) so Luau scripts use strings without breaking when a display label changes?
2. **Opt-in WGSL stdlib (W3):** Do you want Oklab/Oklch, sRGB matrices, and CCT/Bradford moved to `#include "core/oklab.wgsl"` etc. now (before external shaders rely on them being implicitly in scope), or keep Oklab/sRGB in the default prelude and only drop the 9 dead functions (W1)?
3. **Mask modifiers (M2):** Are you happy replacing `type = "mask_modifier"` with `input = "mask", output = "mask"` (making `type = "pixel"` mask modifiers possible too), or do you prefer keeping `mask_modifier` as an explicit kind?
4. **Handle table naming (C2):** Should both Rust and Luau call the handle geometry field `shape` (matching `HandleShape` in `tool.rs:315`), or rename Rust's `shape` to `kind` (matching `tool-sources-luau.md:178`)?
5. **Uneditable mobile param kinds (`Gradient`, `Lut3d`):** Both are marked non-editable in `tool_panel.rs:558`. Should third-party tools be allowed to declare them in API 1 as-is, or should they stay undocumented/internal until mobile UI editors exist for them?

## 7. Decisions (Vivek, 2026-12-08)

The "Do before outside sources ship" list in section 5 is accepted. The answers to the open questions:

1. **Enums (P5):** options gain stable ids (`{ key = "as_shot", label = "As Shot" }`). Luau sees the key.
2. **Opt-in stdlib (W3):** yes, now. Oklab/Oklch, sRGB and CCT/Bradford move to `#include "core/…"`.
3. **Mask modifiers (M2):** yes. `type = "mask_modifier"` becomes `input = "mask"`.
4. **Handle field (C2):** `shape`, in both Rust and Luau.
5. **`Gradient` and `Lut3d`:** allowed for outside tools in API 1. Their phone editors are the next piece of work after this cleanup.

Decided with `docs/research/tool-shader-language.md`:

6. **Filter passes:** the simpler pass form without boilerplate is in API 1.
7. **Loop budget:** one fixed app-wide budget, applied to every tool including built-ins. A tool can opt in to declaring its own budget in the manifest, up to a cap.
8. **No-code recipe or node layer:** not now.
9. **Imports:** keep `#include` for API 1. WESL is revisited once it reaches 1.0.
10. **GPU lost while a tool ran:** skip that instance, the way a missing tool is skipped, and show a notice with a Retry option. The tool stays on.
11. **Readable source:** packages ship readable WGSL source; this is a stated rule of the package format.

12. **Nice to have (M3, M4, P4, C4):** all four are in the same cleanup.

## 8. Done (2026-12-08)

Everything in section 5 is in, with the nice-to-haves (M3, M4, P4, C4, W3). Where the code
differed from the proposal:

- **M2:** mask modifiers are `input = "mask"` *filter* tools. A `pixel` mask modifier is
  refused for now: the engine runs modifiers through the pass graph only.
- **M4:** `"input"` is refused in `reads` (it was a no-op); it stays valid as a `fallback`.
  The five built-ins that listed it no longer do.
- **M3:** the built-ins drop the lines that equal the defaults.
- **M5:** `deny_unknown_fields` covers the manifest, `[kind]`, passes, writes, `halo`,
  `[[params]]` and every param kind. There's no `[luau]` table yet: it comes with the Luau
  runtime, which bumps `PACKAGE_VERSION`.
- **P5:** saved edits still store an enum's index; the key is for Luau. Keys must be
  `[a-z0-9_]` and unique within the enum.
- **W1:** `core_probe_len` stays. It goes with `core_probe_data` (a tool can't read the data
  without its length), and a test and `ProbeValue`'s docs use it.
- **W2:** besides the listed helpers, the CCT module's private helpers are
  `core_internal_planck_xy`, `_xy_to_uv`, `_uv_to_xy` and `_xy_to_xyz`.
- **W3:** the sRGB module is used by `presence/dehaze_common.wgsl`, not `shared/tone.wgsl`.
- **C3:** `bake_size` runs before the bake's render, so its `ctx` is the whole source at
  scale 1, not the tool's place in the stack.
- **C4:** `tilt` and `pointer` are gone from `StrokeEvent`, and `PointerKind` with them.

## 9. Shader safety (2026-12-08)

Decisions 6, 7, 9, 10 and 11, with the "keep WGSL" plan of
[tool-shader-language.md](../research/tool-shader-language.md). The contract is written up
for authors in [tool-shaders.md](../formats/tool-shaders.md).

- **Contract version:** the shader contract is versioned with the package format
  (`PACKAGE_VERSION`, still 1), not with a number of its own: shaders only ship inside
  packages, and the index already carries `requires.package`.
- **Pass form (6):** a pass may be `fn run(ctx: PassCtx, p: Params, <one texture per
  read>) -> vec4f` (or `-> f32`), and the app generates the entry point, the bounds check and
  the store. Params and inputs are arguments, so the pass declares what it uses; `params`,
  `tex_<name>` and `core_out` don't exist in this form. A pass with a `@compute` entry point
  is the raw form, which keeps working. Sharpen, Presence's clarity passes, Subject's `out`
  and the bilinear demosaic use the `run` form.
- **Loop budget (7):** a naga IR pass (`wgsl/budget.rs`) adds a per-invocation counter to
  every loop; shaders reach wgpu as naga IR (`ShaderSource::Naga`, wgpu's `naga-ir`
  feature). 4096 iterations by default, for every tool; `loop_budget` in `tool.toml` up to
  65536. The built-ins peak around 150.
- **`#include` (9):** kept. Expansion and assembly keep a source map (line markers), so
  errors name the author's file and line.
- **GPU loss (10):** the engine tracks the dispatches the GPU hasn't finished; after a loss
  the instances of the oldest one are skipped (`Skip::GpuLost`), preferring tools from other
  sources than the built-ins when a fused dispatch ran several. The photo reopens with the
  instance's notice and a Retry button.
- **Readable source (11):** stated in the package format (tool-sources-luau.md, section 3,
  and tool-shaders.md); `verify` refuses compiled shaders.
- **Install checks:** `Registry::check`, which `verify` runs, checks each shader against the
  contract (no bindings, `var<private>` only, no extra entry points, no `core_*`
  declarations, no `core_globals`/`core_internal_*`, no `enable`/`requires`, at most 256 KB
  expanded) and applies the budget pass.

