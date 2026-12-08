// Prism core prelude: prepended to every shader. Tools may call any `core_*` function except
// `core_internal_*`, which are not part of the tool API, and should read `core_globals`
// through the accessors below rather than its fields, whose layout may change.
// More `core_*` functions come from opt-in modules a shader includes:
//   #include "core/oklab.wgsl"  Oklab / Oklch: core_to_oklab, core_from_oklab, core_to_oklch,
//                               core_from_oklch
//   #include "core/srgb.wgsl"   core_to_srgb_linear, core_from_srgb_linear, core_encode_srgb,
//                               core_decode_srgb
//   #include "core/cct.wgsl"    core_cct_to_xy (kelvin + tint), core_adapt (Bradford)
// Group 0 is owned by the core. Group 1 holds tool params/blobs, group 2 pass I/O.

// Images are tiles: a texture covers `region_size` px starting at `origin` (px at
// `scale`, in the current frame). Texture coordinates (`id.xy`, `PixelCtx.px`) are
// tile-local; positions (`Pt`) are always absolute. Use the core_* helpers to convert.
struct CoreGlobals {
    to_xyz: mat3x3f,      // working → XYZ (D65-relative to the working white)
    from_xyz: mat3x3f,
    frame: vec2f,         // current frame size, Pt units
    scale: f32,           // render px per source px
    long_edge: f32,       // source long edge, full-res px
    origin: vec2i,        // tile origin of this dispatch's full-scale images (px)
    input_origin: vec2i,  // tile origin of core_input (px; differs only for geometry/resampling)
    render_size: vec2u,   // dispatch grid size in px
    region_size: vec2u,   // size of this dispatch's full-scale tile in px
    cfa_size: vec2u,      // raw CFA pattern width, height (up to 8×8)
    source_scale: f32,    // render px per full-resolution source px (= scale / proxy bin)
    probe_len: u32,       // floats of the active tool's probe data (`core_probe_data`)
    cfa: array<vec4u, 16>, // raw CFA colors (0 R, 1 G, 2 B), row-major, 4 per vec4
    probe: vec4f,         // tile-consistent whole-frame probe statistic for the active tool
    // Lens focal length as a fraction of the sensor diagonal; 0 = unknown (tools fall back).
    lens_focal: f32,
    // The source's as-shot white as (kelvin, Lightroom tint), inside White Balance's ranges;
    // (6500, 0) when it has none.
    as_shot: vec2f,
}

@group(0) @binding(0) var<uniform> core_globals: CoreGlobals;
@group(0) @binding(1) var core_input: texture_2d<f32>;
@group(0) @binding(2) var core_atlas: texture_2d<f32>;      // 4096-wide rows: curves, gradients, tables
@group(0) @binding(3) var core_luts: texture_3d<f32>;      // 33³ LUT slots stacked in z
@group(0) @binding(4) var<storage, read> core_data: array<f32>;
@group(0) @binding(5) var core_probe_tex: texture_2d<f32>;   // probe data, 4096 floats per row

struct PixelCtx {
    pos: vec2f,    // Pt units (normalized to the original long edge), frame origin
    px: vec2i,     // tile-local render pixel (texture coordinate)
    scale: f32,    // render px per source px
    frame: vec2f,  // the tool's input frame size, Pt units
}

// What a filter pass written as `fn run(ctx: PassCtx, p: Params, …) -> vec4f` gets for each
// output pixel (docs/formats/tool-shaders.md).
struct PassCtx {
    px: vec2i,     // tile-local output pixel (texture coordinate of the pass's output)
    size: vec2u,   // the output texture's size in px
}

struct CoreRange { lo: f32, hi: f32, feather: f32 }
struct CoreWheel { hue: f32, sat: f32, lum: f32 }
struct CoreCurve { row: u32, periodic: u32 }
struct CoreGradient { row: u32 }
struct CoreLut3d { slot: u32, size: u32, present: u32 }
struct CoreDataRef { offset: u32, count: u32, stride: u32 }
struct CoreDab { pos: vec2f, radius: f32, hardness: f32, flow: f32, erase: f32 }

// ── coordinates & units ─────────────────────────────────────────────
// Tile-local px ↔ absolute Pt position.
fn core_px_to_pos(px: vec2f) -> vec2f { return (px + vec2f(core_globals.origin)) / (core_globals.scale * core_globals.long_edge); }
fn core_pos_to_px(pos: vec2f) -> vec2f { return pos * core_globals.scale * core_globals.long_edge - vec2f(core_globals.origin); }
fn core_source_px(v: f32) -> f32 { return v * core_globals.source_scale; }
fn core_frame_size() -> vec2f { return core_globals.frame; }
// Render px per Pt unit (Pt units are fractions of the source's long edge).
fn core_px_per_pt() -> f32 { return core_globals.scale * core_globals.long_edge; }
// The source's long edge in full-resolution px.
fn core_long_edge() -> f32 { return core_globals.long_edge; }
// Absolute render px of this dispatch's tile-local (0, 0) (full-scale images).
fn core_origin() -> vec2i { return core_globals.origin; }
// Raw CFA pattern width and height (up to 8×8; see `core_cfa`).
fn core_cfa_size() -> vec2u { return core_globals.cfa_size; }
// Lens focal length as a fraction of the sensor diagonal; 0 when unknown.
fn core_lens_focal() -> f32 { return core_globals.lens_focal; }
fn core_probe() -> vec4f { return core_globals.probe; }
// The source's as-shot white (kelvin, Lightroom tint, clamped to White Balance's ranges):
// the scene light its develop made neutral.
// (6500, 0), White Balance's neutral, for sources without one (already balanced pixels).
fn core_as_shot() -> vec2f { return core_globals.as_shot; }
// The active tool's `ProbeValue::data`: `core_probe_len()` floats (0 without data).
fn core_probe_len() -> u32 { return core_globals.probe_len; }
fn core_probe_data(i: u32) -> f32 {
    return textureLoad(core_probe_tex, vec2i(i32(i % 4096u), i32(i / 4096u)), 0).r;
}

fn core_internal_ctx(px: vec2i, frame: vec2f) -> PixelCtx {
    return PixelCtx(core_px_to_pos(vec2f(px) + 0.5), px, core_globals.scale, frame);
}

// ── color (working space aware) ─────────────────────────────────────
fn core_to_xyz(rgb: vec3f) -> vec3f { return core_globals.to_xyz * rgb; }
fn core_from_xyz(xyz: vec3f) -> vec3f { return core_globals.from_xyz * xyz; }
fn core_luminance(rgb: vec3f) -> f32 { return core_to_xyz(rgb).y; }

// ── sampling ────────────────────────────────────────────────────────
fn core_load(t: texture_2d<f32>, px: vec2i) -> vec4f {
    let d = vec2i(textureDimensions(t));
    return textureLoad(t, clamp(px, vec2i(0), d - 1), 0);
}

// Bilinear sample at `pos` (Pt units) of a texture covering a whole frame of size `frame`
// (blobs such as baked masks).
fn core_sample_frame(t: texture_2d<f32>, pos: vec2f, frame: vec2f) -> vec4f {
    let d = vec2f(textureDimensions(t));
    let p = pos / frame * d - 0.5;
    let i = vec2i(floor(p));
    let f = p - floor(p);
    let a = mix(core_load(t, i), core_load(t, i + vec2i(1, 0)), f.x);
    let b = mix(core_load(t, i + vec2i(0, 1)), core_load(t, i + vec2i(1, 1)), f.x);
    return mix(a, b, f.y);
}

fn core_internal_cubic_w(t: f32) -> vec4f {
    let t2 = t * t;
    let t3 = t2 * t;
    return vec4f(-0.5 * t3 + t2 - 0.5 * t, 1.5 * t3 - 2.5 * t2 + 1.0, -1.5 * t3 + 2.0 * t2 + 0.5 * t, 0.5 * t3 - 0.5 * t2);
}

// Catmull-Rom sample at texel coordinate `p` (texel centers are integers).
fn core_internal_sample_bicubic_texel(t: texture_2d<f32>, p: vec2f) -> vec4f {
    let i = vec2i(floor(p));
    let f = p - floor(p);
    let wx = core_internal_cubic_w(f.x);
    let wy = core_internal_cubic_w(f.y);
    var acc = vec4f(0.0);
    for (var y = 0; y < 4; y++) {
        var row = vec4f(0.0);
        for (var x = 0; x < 4; x++) {
            row += core_load(t, i + vec2i(x - 1, y - 1)) * wx[x];
        }
        acc += row * wy[y];
    }
    return acc;
}

fn core_internal_atlas_row(row: u32, x: f32) -> vec4f {
    let p = clamp(x, 0.0, 1.0) * 4095.0;
    let i = i32(floor(p));
    let a = textureLoad(core_atlas, vec2i(i, i32(row)), 0);
    let b = textureLoad(core_atlas, vec2i(min(i + 1, 4095), i32(row)), 0);
    return mix(a, b, p - floor(p));
}

fn core_curve(c: CoreCurve, x: f32) -> f32 {
    var v = x;
    if (c.periodic != 0u) { v = fract(x); }
    return core_internal_atlas_row(c.row, v).r;
}

fn core_gradient(g: CoreGradient, t: f32) -> vec3f { return core_internal_atlas_row(g.row, t).rgb; }

fn core_lut3d(l: CoreLut3d, rgb: vec3f) -> vec3f {
    if (l.present == 0u) { return rgb; }
    let n = f32(l.size - 1u);
    let p = clamp(rgb, vec3f(0.0), vec3f(1.0)) * n;
    let i = vec3i(floor(p));
    let f = p - floor(p);
    let z0 = i32(l.slot * l.size);
    let m = i32(l.size) - 1;
    var acc = vec3f(0.0);
    for (var k = 0; k < 8; k++) {
        let o = vec3i(k & 1, (k >> 1) & 1, (k >> 2) & 1);
        let q = min(i + o, vec3i(m));
        let w = select(1.0 - f.x, f.x, o.x == 1) * select(1.0 - f.y, f.y, o.y == 1) * select(1.0 - f.z, f.z, o.z == 1);
        acc += textureLoad(core_luts, vec3i(q.x, q.y, z0 + q.z), 0).rgb * w;
    }
    return acc;
}

fn core_data_at(i: u32) -> f32 { return core_data[i]; }

fn core_dab(r: CoreDataRef, i: u32) -> CoreDab {
    let b = r.offset + i * r.stride;
    return CoreDab(vec2f(core_data[b], core_data[b + 1u]), core_data[b + 2u], core_data[b + 3u], core_data[b + 4u], core_data[b + 5u]);
}

// The mask value to start folding dabs from. A Pixel mask tool with one Strokes param that
// calls this promises that its result is its dabs applied in order, starting from this
// value, that a dab only changes pixels closer than its radius, and that nothing else in
// the image affects it (`px` is 0). The core may then hand it only some of the dabs at a
// time, with the result of the earlier ones here. 0 without earlier dabs.
var<private> core_internal_dab_base_value: f32;
fn core_dab_base() -> f32 { return core_internal_dab_base_value; }

// ── misc ────────────────────────────────────────────────────────────
// Position-stable noise in [0,1): keyed on source pixels, so grain matches at any zoom.
fn core_hash(pos: vec2f, seed: u32) -> f32 {
    let q = vec2u(vec2i(floor(pos * core_globals.long_edge)) + vec2i(1 << 20));
    var h = q.x * 1664525u + q.y * 22695477u + seed * 2654435761u;
    h ^= h >> 16u; h *= 2246822519u; h ^= h >> 13u; h *= 3266489917u; h ^= h >> 16u;
    return f32(h) / 4294967296.0;
}

fn core_smoothstep_range(x: f32, r: CoreRange) -> f32 {
    let f = max(r.feather, 1e-6);
    return smoothstep(r.lo - f, r.lo, x) * (1.0 - smoothstep(r.hi, r.hi + f, x));
}

// CFA color (0 R, 1 G, 2 B) of the photosite at tile-local `px`.
fn core_cfa(px: vec2i) -> u32 {
    let q = px + core_globals.origin;
    let s = vec2i(core_globals.cfa_size);
    let c = ((q % s) + s) % s;
    let i = u32(c.y * s.x + c.x);
    return core_globals.cfa[i / 4u][i % 4u];
}

// Blend modes: 0 normal, 1 luminosity, 2 color, 3 multiply.
fn core_internal_blend(a: vec4f, b: vec4f, opacity: f32, mode: u32) -> vec4f {
    var r = b;
    if (mode == 1u) {
        let la = max(core_luminance(a.rgb), 1e-8);
        r = vec4f(a.rgb * (core_luminance(b.rgb) / la), b.a);
    } else if (mode == 2u) {
        let lb = max(core_luminance(b.rgb), 1e-8);
        r = vec4f(b.rgb * (core_luminance(a.rgb) / lb), b.a);
    } else if (mode == 3u) {
        r = vec4f(a.rgb * b.rgb, b.a);
    }
    return mix(a, r, opacity);
}
