# Tool shaders, contract version 2

This is the shader side of a Prism tool package: what a tool's WGSL may use, what the app
puts around it and what it refuses. It is for people who write tools. The manifest
(`tool.toml`) is described with the code in `crates/prism-core/src/package.rs`, Luau hooks in
[tool-luau.md](tool-luau.md), and tool sources and packages in [tool-sources-luau.md](../plans/tool-sources-luau.md).

Code: `crates/prism-core/src/wgsl/` (`prelude.wgsl`, `core/*.wgsl`, `assemble.rs`,
`budget.rs`, `mod.rs`) and `crates/prism-core/src/package.rs`. Tests:
`crates/prism-tools/tests/shader_contract.rs`.

## Version

The contract is part of the package format, so it has the package format's version,
`PACKAGE_VERSION` (`crates/prism-core/src/package.rs`, now 2; version 2 added `tool.luau`,
[tool-luau.md](tool-luau.md), and changed nothing for shaders). A tool source's index states
the version each package needs (`requires.package` in `tools.json`), and an app with an older
version lists the package as "Needs a newer Prism" instead of installing it.

The version goes up when a package written for the new app could fail to load or compile on
an older one: a new manifest key, a new prelude function, binding or struct, a new `core/`
module or a new shader form. Checks that only refuse more don't bump it.

## Readable source

**A package ships its shaders as readable WGSL source.** This is a rule of the package
format: anyone can read what a tool does to their photos before installing it. The app reads
only WGSL text. A package holding a compiled shader is refused at install: by extension
(`.spv`, `.spirv`, `.dxil`, `.dxbc`, `.cso`, `.metallib`, `.air`, `.naga`) or by magic
number (SPIR-V, DXBC, Metal libraries). If you write shaders in another language (Slang, WESL),
compile them to WGSL before packaging; the output must meet this contract.

## Files and `#include`

- Every shader file a `tool.toml` names is WGSL in UTF-8.
- `#include "path"` on a line of its own pulls in another file. Paths resolve from the package
  root, never from the including file. `..` is refused. A `// comment` may follow the
  closing quote.
- Each file is included at most once per shader, so two helpers can include the same file.
  An include cycle is an error.
- `#include "core/<name>.wgsl"` pulls in one of the app's modules (below). Your package's
  own files under `core/` are never read.
- A shader file with its includes expanded may be at most 256 KB.

## What the app puts around your code

Every shader the app builds is, in order:

1. **The prelude** (`prelude.wgsl`): group-0 bindings, `PixelCtx`, `PassCtx`, the `Core*`
   structs and the `core_*` functions.
2. **Generated declarations** from your `[[params]]`: a struct `Params` and the bindings
   for it and your blobs.
3. **Your code**, with its includes expanded.
4. **A generated entry point** that calls your function for every output pixel (except for
   a raw pass, which is its own entry point).

Pixel tools next to each other in the stack are fused into one shader: each tool's names
get a `t<i>_` prefix (your code never sees it, except in error messages), and the entry
point calls each tool's `apply` in turn.

### `Params`

`Params` has one field per top-level param, named by its `key`, in declaration order:

| Param kind | WGSL type |
| --- | --- |
| `float` | `f32`, already in render px for `unit = "source_pixels"` |
| `int` | `i32` |
| `bool`, `enum` (option index), `text` (1 when not empty), `blob` (1 when set) | `u32` |
| `range` | `CoreRange { lo, hi, feather: f32 }` |
| `wheel` | `CoreWheel { hue, sat, lum: f32 }` |
| `color` | `vec3f` |
| `point` | `vec2f` |
| `rect` | `vec4f` (min x, min y, max x, max y) |
| `matrix3` | `mat3x3f` |
| `curve` | `CoreCurve`, read with `core_curve` |
| `gradient` | `CoreGradient`, read with `core_gradient` |
| `lut3d` | `CoreLut3d`, read with `core_lut3d` |
| `strokes` | `CoreDataRef`, read with `core_dab` |
| `list` | `CoreDataRef { offset, count, stride: u32 }`: `count` items of `stride` floats from `offset`, read with `core_data_at`; each item's fields flattened in declaration order |
| `struct` | a generated struct `Params_<key>` with the fields' types |

Fields whose names start with `core_` are the app's. A `blob` param `key` is also a texture,
`blob_<key>: texture_2d<f32>`. Until it is set (a tool's first bake) its field is `0u` and
the texture reads 0.

## The shader forms

### Pixel tools (`type = "pixel"`, and a filter's `pixel_wgsl`)

```wgsl
fn apply(px: vec4f, ctx: PixelCtx, p: Params) -> vec4f
```

`px` is the input pixel; return the output. A tool with `output = "mask"` returns `f32`, the
mask value. With `input = "mosaic"` (raw block tools) `px.r` is the sensor value and the
result's `r` is kept.

```wgsl
struct PixelCtx {
    pos: vec2f,    // position in Pt units (fractions of the source's long edge), frame origin
    px: vec2i,     // tile-local render pixel (texture coordinate)
    scale: f32,    // render px per source px
    frame: vec2f,  // the tool's input frame size, Pt units
}
```

The app blends the result with the tool's opacity and blend mode.

### Geometry tools (`type = "geometry"`)

```wgsl
fn inverse(out_pos: vec2f, ctx: PixelCtx, p: Params) -> vec2f
```

Maps a position in the tool's output frame to its input frame (Pt units). The app chains the
geometry tools' inverses and samples the source once.

### Filter and demosaic passes: the `run` form

```wgsl
fn run(ctx: PassCtx, p: Params, <one texture_2d<f32> per entry of `reads`>) -> vec4f
```

The app calls `run` once per pixel of the pass's output and stores the result. Return `f32`
instead of `vec4f` to write `vec4f(v, 0.0, 0.0, 1.0)` (for `r32f` mask passes). The textures
come in the order of the pass's `reads`; name them as you like.

```wgsl
struct PassCtx {
    px: vec2i,     // tile-local output pixel (texture coordinate of the pass's output)
    size: vec2u,   // the output texture's size in px
}
```

The tool's input is always `core_input` (a prelude global). Example, `sharpen/blur_v.wgsl`,
with `reads = ["h"]`:

```wgsl
fn run(ctx: PassCtx, p: Params, h: texture_2d<f32>) -> vec4f {
    let sigma = max(p.radius, 0.3);
    let r = min(i32(ceil(sigma * 3.0)), 24);
    var acc = vec4f(0.0);
    var ws = 0.0;
    for (var i = -r; i <= r; i++) {
        let w = exp(-f32(i * i) / (2.0 * sigma * sigma));
        acc += core_load(h, ctx.px + vec2i(0, i)) * w;
        ws += w;
    }
    return acc / ws;
}
```

### Filter and demosaic passes: the raw form

A pass file that declares a `@compute` entry point is a raw pass. Use it when `run` can't
express the pass, for example a pass that writes nothing for some pixels.

```wgsl
@compute @workgroup_size(8, 8)
fn main(@builtin(global_invocation_id) id: vec3u) {
    let dims = textureDimensions(core_out);
    if (id.x >= dims.x || id.y >= dims.y) { return; }
    // …
    textureStore(core_out, vec2i(id.xy), value);
}
```

The entry point must be named `main`, and a workgroup may have at most 128 invocations. These
names are generated for it:

| Name | What |
| --- | --- |
| `params` | the `Params` uniform |
| `core_out` | the pass's output, `texture_storage_2d<…, write>` in its `writes.format` |
| `core_mask` | the mask so far, when `reads` has `"mask"` (mask modifiers) |
| `tex_<name>` | intermediate `<name>`, when `reads` has it |

## The prelude

Group 0 belongs to the app. Your code may read `core_input: texture_2d<f32>` (the tool's
input, tile-local) and call these functions. Positions (`pos`) are in Pt units, absolute;
pixels (`px`) are tile-local texture coordinates.

**Coordinates and units.** `core_px_to_pos(px: vec2f) -> vec2f`,
`core_pos_to_px(pos: vec2f) -> vec2f`, `core_source_px(v: f32) -> f32` (full-resolution
source px to render px), `core_frame_size() -> vec2f`, `core_px_per_pt() -> f32`,
`core_long_edge() -> f32`, `core_origin() -> vec2i`, `core_cfa_size() -> vec2u`,
`core_lens_focal() -> f32` (0 when unknown), `core_as_shot() -> vec2f` (kelvin, tint).

**Colour** (working space). `core_to_xyz(rgb: vec3f) -> vec3f`,
`core_from_xyz(xyz: vec3f) -> vec3f`, `core_luminance(rgb: vec3f) -> f32`.

**Sampling.** `core_load(t: texture_2d<f32>, px: vec2i) -> vec4f` (clamped to the edge),
`core_sample_frame(t: texture_2d<f32>, pos: vec2f, frame: vec2f) -> vec4f` (bilinear, for a
texture covering the whole frame, such as a blob).

**Param readers.** `core_curve(c: CoreCurve, x: f32) -> f32`,
`core_gradient(g: CoreGradient, t: f32) -> vec3f`, `core_lut3d(l: CoreLut3d, rgb: vec3f) -> vec3f`,
`core_data_at(i: u32) -> f32`, `core_dab(r: CoreDataRef, i: u32) -> CoreDab`,
`core_dab_base() -> f32` (see its comment in the prelude: a brush-like mask tool that calls
it may be handed its dabs a chunk at a time).

**Frame probe** (tools with a Rust probe hook). `core_probe() -> vec4f`,
`core_probe_len() -> u32`, `core_probe_data(i: u32) -> f32`.

**Misc.** `core_hash(pos: vec2f, seed: u32) -> f32` (position-stable noise in [0, 1)),
`core_smoothstep_range(x: f32, r: CoreRange) -> f32`, `core_cfa(px: vec2i) -> u32` (0 R, 1 G,
2 B).

**Opt-in modules.**
- `#include "core/oklab.wgsl"`: `core_to_oklab`, `core_from_oklab`, `core_to_oklch`,
  `core_from_oklch` (all `vec3f -> vec3f`; LCh hue in degrees).
- `#include "core/srgb.wgsl"`: `core_to_srgb_linear`, `core_from_srgb_linear`,
  `core_encode_srgb`, `core_decode_srgb` (all `vec3f -> vec3f`).
- `#include "core/cct.wgsl"`: `core_cct_to_xy(kelvin: f32, tint: f32) -> vec2f`,
  `core_adapt(rgb: vec3f, from_white: vec2f, to_white: vec2f) -> vec3f` (Bradford).

## Rules

The app checks these when it registers a tool, built-in or installed, and an install that
breaks one is refused with the error:

- No `@group`/`@binding` declarations: every binding is generated.
- Module-scope variables are `var<private>` only (no `var<workgroup>`, so no shared memory
  and no atomics).
- No entry points, except a raw pass's `main`.
- No declared name may start with `core_` (the app's namespace), apart from what the `core/`
  modules declare.
- `core_globals` and `core_internal_*` exist in the prelude but are the app's: their layout
  and behaviour change without a version. Read the globals through the `core_*` functions.
- No `enable` or `requires` directives.
- A `run` pass's `run` has the signature above, with one texture per `reads` entry.
- The shader validates with naga (wgpu's own WGSL compiler) with every check on.

## Loop budget

Every loop iteration counts against a budget per invocation (one pixel of one shader): once
it runs out, every loop exits at its next iteration, and the shader finishes with what it has.
The count is shared by all loops and functions of the shader, nested loops included. This is
how the app keeps a shader from running forever; WGSL has no recursion, so loops are the
only way to run unbounded work.

- The budget is **4096** iterations per invocation, for every tool, the built-ins included.
  The built-ins stay far below it (their longest loop is about 150 iterations).
- A tool that needs more declares it in `tool.toml`, up to **65536**:
  ```toml
  loop_budget = 20000
  ```
- Fused pixel tools share one shader, and it gets the sum of their budgets.

The budget bounds the work but doesn't promise that a shader is fast enough. A shader that
keeps the GPU busy too long makes the driver reset it (the device is lost). The app then
skips the instance that was running, keeps it in the edit and shows a notice with Retry;
the tool stays installed and on.

## Errors

Shader errors name your file and line, through `#include`s and the app's generated code:

```
lib/helper.wgsl:3: no definition in scope for identifier: `missing`
  --> lib/helper.wgsl:3: unknown identifier
   | fn helper(c: vec4f) -> vec4f { return c * missing; }
```

In a fused pixel shader, your names carry a `t<i>_` prefix in the message.
