//! Core-owned shaders: source resampling, demosaic, mask combine/mix, filter blending
//! and the output encode. These are not tools; tools never see them.

use crate::wgsl::assemble::{Bind, Unit};
use crate::wgsl::{PRELUDE, WORKING};

fn unit(body: &str, g1: Vec<Bind>, g2: Vec<Bind>) -> Unit {
    let src = format!("{PRELUDE}\n{body}");
    let module =
        crate::wgsl::validate(&src).unwrap_or_else(|e| panic!("internal shader invalid:\n{e}"));
    let workgroup = module.entry_points[0].workgroup_size;
    Unit {
        src,
        g1,
        g2,
        entry: "main".into(),
        workgroup,
    }
}

const WORK_OUT: Bind = Bind::StorageTex(WORKING);
const R32: Bind = Bind::StorageTex(wgpu::TextureFormat::R32Float);

/// Area-average downscale + color matrix (source primaries → working space).
pub fn resample() -> Unit {
    unit(
        r#"
// `inv` = source px per render px; `src_size` = full source size. The input is a tile
// of the source starting at `input_origin` (full-res px); the output tile starts at
// `origin` (render px). Boxes beyond the source edge replicate the edge.
struct P { m: mat3x3f, inv: vec2f, src_size: vec2f }
@group(1) @binding(0) var<uniform> p: P;
@group(2) @binding(0) var core_out: texture_storage_2d<rgba32float, write>;
@compute @workgroup_size(8, 8)
fn main(@builtin(global_invocation_id) id: vec3u) {
    let dims = textureDimensions(core_out);
    if (id.x >= dims.x || id.y >= dims.y) { return; }
    let o = vec2f(id.xy) + vec2f(core_globals.origin);
    let x0 = o * p.inv;
    let x1 = (o + 1.0) * p.inv;
    let io = core_globals.input_origin;
    var acc = vec4f(0.0);
    var wsum = 0.0;
    for (var y = i32(floor(x0.y)); y < i32(ceil(x1.y)); y++) {
        let wy = min(f32(y + 1), x1.y) - max(f32(y), x0.y);
        let sy = clamp(y, 0, i32(p.src_size.y) - 1) - io.y;
        for (var x = i32(floor(x0.x)); x < i32(ceil(x1.x)); x++) {
            let wx = min(f32(x + 1), x1.x) - max(f32(x), x0.x);
            let sx = clamp(x, 0, i32(p.src_size.x) - 1) - io.x;
            acc += core_load(core_input, vec2i(sx, sy)) * (wx * wy);
            wsum += wx * wy;
        }
    }
    let c = acc / max(wsum, 1e-8);
    textureStore(core_out, vec2i(id.xy), vec4f(p.m * c.rgb, c.a));
}
"#,
        vec![Bind::Uniform],
        vec![WORK_OUT],
    )
}

/// Samples in the lens-warp table of [`resample_warp`] (`crate::warp::table`).
pub const WARP_TABLE: usize = crate::warp::SAMPLES;

/// [`resample`] through a per-plane radial lens warp (`crate::io::LensWarp`): each output
/// pixel reads red, green and blue where the lens put them. `centre` and `radius` are the
/// warp's centre and radius normalisation in source px, `t[i].rgb` the planes' captured /
/// corrected radius ratios at radius `i / (N - 1)`. Pixels whose green plane falls outside
/// the source are opaque white (as Geometry leaves them); red and blue repeat the edge.
/// Downscales average a box of `inv` source px around each plane's position; 1:1 and
/// upscales use Catmull-Rom.
pub fn resample_warp() -> Unit {
    let n = WARP_TABLE;
    unit(
        &format!(
            r#"
const N: u32 = {n}u;
struct P {{ m: mat3x3f, inv: vec2f, src_size: vec2f, centre: vec2f, radius: f32, t: array<vec4f, {n}> }}
@group(1) @binding(0) var<uniform> p: P;
@group(2) @binding(0) var core_out: texture_storage_2d<rgba32float, write>;

fn ratios(r: f32) -> vec3f {{
    let x = clamp(r, 0.0, 1.0) * f32(N - 1u);
    let i = min(u32(floor(x)), N - 2u);
    return mix(p.t[i].rgb, p.t[i + 1u].rgb, x - f32(i));
}}

// Source px (x, y), clamped to the source frame, from the input tile.
fn texel(x: i32, y: i32) -> vec4f {{
    let s = vec2i(clamp(x, 0, i32(p.src_size.x) - 1), clamp(y, 0, i32(p.src_size.y) - 1));
    return core_load(core_input, s - core_globals.input_origin);
}}

// The source around continuous source position `q` (px).
fn sample_at(q: vec2f) -> vec4f {{
    if (max(p.inv.x, p.inv.y) <= 1.0) {{
        let t = q - 0.5;
        let i = vec2i(floor(t));
        let f = t - floor(t);
        let wx = core_cubic_w(f.x);
        let wy = core_cubic_w(f.y);
        var acc = vec4f(0.0);
        for (var y = 0; y < 4; y++) {{
            var row = vec4f(0.0);
            for (var x = 0; x < 4; x++) {{
                row += texel(i.x + x - 1, i.y + y - 1) * wx[x];
            }}
            acc += row * wy[y];
        }}
        return acc;
    }}
    let x0 = q - 0.5 * p.inv;
    let x1 = q + 0.5 * p.inv;
    var acc = vec4f(0.0);
    var wsum = 0.0;
    for (var y = i32(floor(x0.y)); y < i32(ceil(x1.y)); y++) {{
        let wy = min(f32(y + 1), x1.y) - max(f32(y), x0.y);
        for (var x = i32(floor(x0.x)); x < i32(ceil(x1.x)); x++) {{
            let wx = min(f32(x + 1), x1.x) - max(f32(x), x0.x);
            acc += texel(x, y) * (wx * wy);
            wsum += wx * wy;
        }}
    }}
    return acc / max(wsum, 1e-8);
}}

@compute @workgroup_size(8, 8)
fn main(@builtin(global_invocation_id) id: vec3u) {{
    let dims = textureDimensions(core_out);
    if (id.x >= dims.x || id.y >= dims.y) {{ return; }}
    let o = vec2f(id.xy) + vec2f(core_globals.origin);
    let q = (o + 0.5) * p.inv;
    let d = q - p.centre;
    let k = ratios(length(d) / p.radius);
    let qg = p.centre + d * k.g;
    if (any(qg < vec2f(0.0)) || any(qg > p.src_size)) {{
        textureStore(core_out, vec2i(id.xy), vec4f(1.0));
        return;
    }}
    let g = sample_at(qg);
    var c = g;
    if (k.r != k.g || k.b != k.g) {{
        c.r = sample_at(p.centre + d * k.r).r;
        c.b = sample_at(p.centre + d * k.b).b;
    }}
    textureStore(core_out, vec2i(id.xy), vec4f(p.m * c.rgb, c.a));
}}
"#
        ),
        vec![Bind::Uniform],
        vec![WORK_OUT],
    )
}

/// Multiplies each photosite by its color's as-shot white balance (before demosaic).
pub fn wb_scale() -> Unit {
    unit(
        r#"
struct P { wb: vec3f }
@group(1) @binding(0) var<uniform> p: P;
@group(2) @binding(0) var core_out: texture_storage_2d<r32float, write>;
@compute @workgroup_size(8, 8)
fn main(@builtin(global_invocation_id) id: vec3u) {
    let dims = textureDimensions(core_out);
    if (id.x >= dims.x || id.y >= dims.y) { return; }
    let px = vec2i(id.xy);
    let v = textureLoad(core_input, px, 0).r * p.wb[core_cfa(px)];
    textureStore(core_out, px, vec4f(v, 0.0, 0.0, 1.0));
}
"#,
        vec![Bind::Uniform],
        vec![Bind::StorageTex(wgpu::TextureFormat::R32Float)],
    )
}

/// Copies a working tile into the full-frame preview proxy (`rgba16float`) at `offset`
/// (absolute proxy px). Used to build the proxy from developed tiles without ever
/// materializing a full-resolution working image.
pub fn stamp_to_proxy() -> Unit {
    unit(
        r#"
struct P { offset: vec2i }
@group(1) @binding(0) var<uniform> p: P;
@group(2) @binding(0) var core_out: texture_storage_2d<rgba16float, write>;
@compute @workgroup_size(8, 8)
fn main(@builtin(global_invocation_id) id: vec3u) {
    if (id.x >= core_globals.render_size.x || id.y >= core_globals.render_size.y) { return; }
    let px = vec2i(id.xy);
    textureStore(core_out, px + p.offset, core_load(core_input, px));
}
"#,
        vec![Bind::Uniform],
        vec![Bind::StorageTex(wgpu::TextureFormat::Rgba16Float)],
    )
}

/// Samples a sub-region of the full-frame preview proxy into an `rgba32float` working tile.
/// `offset` is the proxy texel under the tile's top-left output pixel (fractional when the
/// proxy is finer than the output); `stride` is proxy px per output px. See
/// [`sample_proxy`] for the filter. `texel + offset` is the absolute proxy coordinate of the
/// tile.
pub fn stamp_from_proxy() -> Unit {
    sample_proxy("rgba32float")
}

/// Derives a coarser preview proxy (`rgba16float`) from a finer one of the same content,
/// with the same filter as [`stamp_from_proxy`]: no develop of the source.
pub fn proxy_downsample() -> Unit {
    sample_proxy("rgba16float")
}

/// The proxy sampler, writing `format`. Above a stride of 1 (sampling down) each output
/// pixel is the exact area average of the proxy texels its footprint covers, like
/// [`resample`] from the source: the taps follow the footprint, so a stride just above 1
/// mixes at most two texels per axis (as sharp as bilinear, and equal to it at 1) and a
/// large stride averages every texel under it instead of aliasing. At or below 1 (sampling
/// up) it is bilinear.
fn sample_proxy(format: &str) -> Unit {
    let body = r#"
struct P { offset: vec2f, stride: f32 }
@group(1) @binding(0) var<uniform> p: P;
@group(2) @binding(0) var core_out: texture_storage_2d<FORMAT, write>;
fn bilinear(pos: vec2f) -> vec4f {
    let i = vec2i(floor(pos));
    let f = pos - floor(pos);
    let a = mix(core_load(core_input, i), core_load(core_input, i + vec2i(1, 0)), f.x);
    let b = mix(core_load(core_input, i + vec2i(0, 1)), core_load(core_input, i + vec2i(1, 1)), f.x);
    return mix(a, b, f.y);
}
@compute @workgroup_size(8, 8)
fn main(@builtin(global_invocation_id) id: vec3u) {
    if (id.x >= core_globals.render_size.x || id.y >= core_globals.render_size.y) { return; }
    // The output pixel's footprint in proxy texel edges (texel i covers [i, i + 1]).
    let x0 = vec2f(id.xy) * p.stride + p.offset;
    if (p.stride <= 1.0) {
        textureStore(core_out, vec2i(id.xy), bilinear(x0 + 0.5 * p.stride - 0.5));
        return;
    }
    let x1 = x0 + p.stride;
    var acc = vec4f(0.0);
    var wsum = 0.0;
    for (var y = i32(floor(x0.y)); y < i32(ceil(x1.y)); y++) {
        let wy = min(f32(y + 1), x1.y) - max(f32(y), x0.y);
        for (var x = i32(floor(x0.x)); x < i32(ceil(x1.x)); x++) {
            let wx = min(f32(x + 1), x1.x) - max(f32(x), x0.x);
            acc += core_load(core_input, vec2i(x, y)) * (wx * wy);
            wsum += wx * wy;
        }
    }
    textureStore(core_out, vec2i(id.xy), acc / max(wsum, 1e-8));
}
"#
    .replace("FORMAT", format);
    let out = match format {
        "rgba16float" => wgpu::TextureFormat::Rgba16Float,
        _ => wgpu::TextureFormat::Rgba32Float,
    };
    unit(&body, vec![Bind::Uniform], vec![Bind::StorageTex(out)])
}

/// acc ∘ layer → acc, Photoshop-style: 0 add = max(a, b), 1 subtract = a·(1 − b),
/// 2 intersect = a·b. The layer is inverted before density; without `has_a` a = 0.
pub fn mask_combine() -> Unit {
    unit(
        r#"
struct P { mode: u32, density: f32, has_a: u32, invert: u32 }
@group(1) @binding(0) var<uniform> p: P;
@group(2) @binding(0) var tex_a: texture_2d<f32>;
@group(2) @binding(1) var tex_b: texture_2d<f32>;
@group(2) @binding(2) var core_out: texture_storage_2d<r32float, write>;
@compute @workgroup_size(8, 8)
fn main(@builtin(global_invocation_id) id: vec3u) {
    let dims = textureDimensions(core_out);
    if (id.x >= dims.x || id.y >= dims.y) { return; }
    let px = vec2i(id.xy);
    var a = 0.0;
    if (p.has_a != 0u) { a = textureLoad(tex_a, px, 0).r; }
    var b = textureLoad(tex_b, px, 0).r;
    if (p.invert != 0u) { b = 1.0 - b; }
    b = clamp(b * p.density, 0.0, 1.0);
    var r = max(a, b);
    if (p.mode == 1u) { r = a * (1.0 - b); }
    if (p.mode == 2u) { r = a * b; }
    textureStore(core_out, px, vec4f(r, 0.0, 0.0, 1.0));
}
"#,
        vec![Bind::Uniform],
        vec![Bind::Texture, Bind::Texture, R32],
    )
}

/// A mask tile as `Engine::render_mask` returns it, cut to the requested tile. The input is
/// the combined mask (r), possibly after a geometry resample, which fills what no input
/// covers with opaque white: only those pixels have g, and they are not masked.
pub fn mask_finish() -> Unit {
    unit(
        r#"
struct P { invert: u32 }
@group(1) @binding(0) var<uniform> p: P;
@group(2) @binding(0) var core_out: texture_storage_2d<r32float, write>;
@compute @workgroup_size(8, 8)
fn main(@builtin(global_invocation_id) id: vec3u) {
    let dims = textureDimensions(core_out);
    if (id.x >= dims.x || id.y >= dims.y) { return; }
    let s = core_load(core_input, vec2i(id.xy) + core_globals.origin - core_globals.input_origin);
    var m = clamp(s.r, 0.0, 1.0);
    if (p.invert != 0u) { m = 1.0 - m; }
    if (s.g > 0.5) { m = 0.0; }
    textureStore(core_out, vec2i(id.xy), vec4f(m, 0.0, 0.0, 1.0));
}
"#,
        vec![Bind::Uniform],
        vec![R32],
    )
}

/// Ministack result: mix(input, inner, mask * opacity).
pub fn mask_mix() -> Unit {
    unit(
        r#"
struct P { opacity: f32, invert: u32 }
@group(1) @binding(0) var<uniform> p: P;
@group(2) @binding(0) var tex_inner: texture_2d<f32>;
@group(2) @binding(1) var tex_mask: texture_2d<f32>;
@group(2) @binding(2) var core_out: texture_storage_2d<rgba32float, write>;
@compute @workgroup_size(8, 8)
fn main(@builtin(global_invocation_id) id: vec3u) {
    let dims = textureDimensions(core_out);
    if (id.x >= dims.x || id.y >= dims.y) { return; }
    let px = vec2i(id.xy);
    var m = textureLoad(tex_mask, px, 0).r;
    if (p.invert != 0u) { m = 1.0 - m; }
    m = clamp(m * p.opacity, 0.0, 1.0);
    textureStore(core_out, px, mix(textureLoad(core_input, px, 0), textureLoad(tex_inner, px, 0), m));
}
"#,
        vec![Bind::Uniform],
        vec![Bind::Texture, Bind::Texture, WORK_OUT],
    )
}

/// Samples a whole-frame analysis mask (`core_input`, `r32float`) into a render tile
/// (`core_out`, `r32float`) at `ratio = analysis_scale / render_scale` (>= ~1).
/// Exact 1:1 texel lookup when `ratio == 1`, area-average box filter when downsampling.
pub fn range_sample() -> Unit {
    unit(
        r#"
struct P { ratio: f32 }
@group(1) @binding(0) var<uniform> p: P;
@group(2) @binding(0) var core_out: texture_storage_2d<r32float, write>;
fn range_safe(v: f32) -> f32 { return select(0.0, clamp(v, 0.0, 1.0), v == v); }
@compute @workgroup_size(8, 8)
fn main(@builtin(global_invocation_id) id: vec3u) {
    let dims = textureDimensions(core_out);
    if (id.x >= dims.x || id.y >= dims.y) { return; }
    let o = vec2f(vec2i(id.xy) + core_globals.origin);
    let x0 = o * p.ratio;
    let x1 = (o + 1.0) * p.ratio;
    var acc = 0.0;
    var wsum = 0.0;
    for (var y = i32(floor(x0.y)); y < i32(ceil(x1.y)); y++) {
        let wy = min(f32(y + 1), x1.y) - max(f32(y), x0.y);
        for (var x = i32(floor(x0.x)); x < i32(ceil(x1.x)); x++) {
            let wx = min(f32(x + 1), x1.x) - max(f32(x), x0.x);
            acc += range_safe(core_load(core_input, vec2i(x, y)).r) * (wx * wy);
            wsum += wx * wy;
        }
    }
    textureStore(core_out, vec2i(id.xy), vec4f(acc / max(wsum, 1e-8), 0.0, 0.0, 1.0));
}
"#,
        vec![Bind::Uniform],
        vec![R32],
    )
}

/// Guided filter pass 0: packs `(I, p, I*I, I*p)` per render pixel. `I` is the range
/// tool's continuous response at render scale (`core_input`, the same `apply` evaluated
/// on the render-scale stack-below image), so colour edges are visible to the filter even
/// when luminance is flat. `p` is the analysis mask (`tex_mask`) sampled nearest: the
/// selection is a hard decision on the analysis grid, and the filter (not a blur) moves
/// its edge onto the full-resolution response edge.
pub fn guided_init() -> Unit {
    unit(
        r#"
struct P { ratio: f32 }
@group(1) @binding(0) var<uniform> p: P;
@group(2) @binding(0) var tex_mask: texture_2d<f32>;
@group(2) @binding(1) var core_out: texture_storage_2d<rgba32float, write>;
fn range_safe(v: f32) -> f32 { return select(0.0, clamp(v, 0.0, 1.0), v == v); }
@compute @workgroup_size(8, 8)
fn main(@builtin(global_invocation_id) id: vec3u) {
    let dims = textureDimensions(core_out);
    if (id.x >= dims.x || id.y >= dims.y) { return; }
    let px = vec2i(id.xy);
    let guide = range_safe(textureLoad(core_input, px, 0).r);
    let gpos = (vec2f(px + core_globals.origin) + 0.5) * p.ratio;
    let i0 = vec2i(floor(gpos));
    let m = range_safe(core_load(tex_mask, i0).r);
    textureStore(core_out, px, vec4f(guide, m, guide * guide, guide * m));
}
"#,
        vec![Bind::Uniform],
        vec![Bind::Texture, WORK_OUT],
    )
}

/// Guided filter, horizontal box mean of a packed `rgba32float` (moments, then `(a, b)`),
/// over radius `p.radius`.
pub fn guided_box_h() -> Unit {
    unit(
        r#"
struct P { radius: i32 }
@group(1) @binding(0) var<uniform> p: P;
@group(2) @binding(0) var core_out: texture_storage_2d<rgba32float, write>;
@compute @workgroup_size(8, 8)
fn main(@builtin(global_invocation_id) id: vec3u) {
    let dims = textureDimensions(core_out);
    if (id.x >= dims.x || id.y >= dims.y) { return; }
    let px = vec2i(id.xy);
    var acc = vec4f(0.0);
    for (var dx = -p.radius; dx <= p.radius; dx++) {
        acc += core_load(core_input, px + vec2i(dx, 0));
    }
    textureStore(core_out, px, acc / f32(2 * p.radius + 1));
}
"#,
        vec![Bind::Uniform],
        vec![WORK_OUT],
    )
}

/// Guided filter, vertical box mean of the H-blurred moments, then the linear
/// coefficients `(a, b)` of `q = a*I + b`.
pub fn guided_moments_v() -> Unit {
    unit(
        r#"
struct P { radius: i32, eps: f32 }
@group(1) @binding(0) var<uniform> p: P;
@group(2) @binding(0) var core_out: texture_storage_2d<rgba32float, write>;
@compute @workgroup_size(8, 8)
fn main(@builtin(global_invocation_id) id: vec3u) {
    let dims = textureDimensions(core_out);
    if (id.x >= dims.x || id.y >= dims.y) { return; }
    let px = vec2i(id.xy);
    var acc = vec4f(0.0);
    for (var dy = -p.radius; dy <= p.radius; dy++) {
        acc += core_load(core_input, px + vec2i(0, dy));
    }
    let mean = acc / f32(2 * p.radius + 1);
    let var_i = max(mean.z - mean.x * mean.x, 0.0);
    let cov_ip = mean.w - mean.x * mean.y;
    let a = cov_ip / (var_i + p.eps);
    let b = mean.y - a * mean.x;
    textureStore(core_out, px, vec4f(a, b, 0.0, 0.0));
}
"#,
        vec![Bind::Uniform],
        vec![WORK_OUT],
    )
}

/// Guided filter final pass: vertical box mean of the H-blurred `(a, b)`, applied to the
/// render-scale response guide (`tex_guide`, same tool evaluated at render scale).
pub fn guided_ab_v() -> Unit {
    unit(
        r#"
struct P { radius: i32 }
@group(1) @binding(0) var<uniform> p: P;
@group(2) @binding(0) var tex_guide: texture_2d<f32>;
@group(2) @binding(1) var core_out: texture_storage_2d<r32float, write>;
fn range_safe(v: f32) -> f32 { return select(0.0, clamp(v, 0.0, 1.0), v == v); }
@compute @workgroup_size(8, 8)
fn main(@builtin(global_invocation_id) id: vec3u) {
    let dims = textureDimensions(core_out);
    if (id.x >= dims.x || id.y >= dims.y) { return; }
    let px = vec2i(id.xy);
    var acc = vec2f(0.0);
    for (var dy = -p.radius; dy <= p.radius; dy++) {
        acc += core_load(core_input, px + vec2i(0, dy)).xy;
    }
    let mean_ab = acc / f32(2 * p.radius + 1);
    let guide = range_safe(textureLoad(tex_guide, px, 0).r);
    let q = range_safe(mean_ab.x * guide + mean_ab.y);
    textureStore(core_out, px, vec4f(q, 0.0, 0.0, 1.0));
}
"#,
        vec![Bind::Uniform],
        vec![Bind::Texture, R32],
    )
}

/// Applies a Filter tool's result with the instance's opacity and blend mode.
pub fn filter_blend() -> Unit {
    unit(
        r#"
struct P { opacity: f32, blend: u32 }
@group(1) @binding(0) var<uniform> p: P;
@group(2) @binding(0) var tex_result: texture_2d<f32>;
@group(2) @binding(1) var core_out: texture_storage_2d<rgba32float, write>;
@compute @workgroup_size(8, 8)
fn main(@builtin(global_invocation_id) id: vec3u) {
    let dims = textureDimensions(core_out);
    if (id.x >= dims.x || id.y >= dims.y) { return; }
    let px = vec2i(id.xy);
    textureStore(core_out, px, core_blend(textureLoad(core_input, px, 0), textureLoad(tex_result, px, 0), p.opacity, p.blend));
}
"#,
        vec![Bind::Uniform],
        vec![Bind::Texture, WORK_OUT],
    )
}

/// Output encode (render pipeline, any color-renderable target format):
/// working → target matrix, clip, transfer, quantize (+TPDF dither).
pub fn encode_src() -> String {
    format!(
        "{PRELUDE}\n{}",
        r#"
struct E {
    m: mat3x3f,
    origin: vec2i,
    tf: u32,         // 0 linear, 1 gamma, 2 srgb, 3 pq, 4 hlg, 5 atlas table
    gamma: f32,
    levels: f32,     // 0 = float output
    dither: u32,
    row: u32,
    pq_scale: f32,   // SDR white / 10000
    pq_peak: f32,    // peak / 10000
    abs_origin: vec2i, // absolute output px of framebuffer (0,0): keeps dither identical across tiles
}
@group(1) @binding(0) var<uniform> e: E;

@vertex
fn vs(@builtin(vertex_index) i: u32) -> @builtin(position) vec4f {
    let uv = vec2f(f32((i << 1u) & 2u), f32(i & 2u));
    return vec4f(uv * 2.0 - 1.0, 0.0, 1.0);
}

fn hlg(x: f32) -> f32 {
    if (x <= 1.0 / 12.0) { return sqrt(3.0 * x); }
    return 0.17883277 * log(12.0 * x - 0.28466892) + 0.55991073;
}

fn dither_noise(p: vec2u, seed: u32) -> f32 {
    var h = p.x * 1664525u + p.y * 22695477u + seed * 2654435761u;
    h ^= h >> 16u; h *= 2246822519u; h ^= h >> 13u; h *= 3266489917u; h ^= h >> 16u;
    return f32(h) / 4294967296.0;
}

@fragment
fn fs(@builtin(position) pos: vec4f) -> @location(0) vec4f {
    let px = vec2i(pos.xy) + e.origin;
    let src = core_load(core_input, px);
    let t = e.m * src.rgb;
    var v: vec3f;
    switch e.tf {
        case 0u: { v = clamp(t, vec3f(0.0), vec3f(1.0)); }
        case 1u: { v = pow(clamp(t, vec3f(0.0), vec3f(1.0)), vec3f(1.0 / e.gamma)); }
        case 2u: { v = core_encode_srgb(clamp(t, vec3f(0.0), vec3f(1.0))); }
        case 3u: { v = core_encode_pq(clamp(t * e.pq_scale, vec3f(0.0), vec3f(e.pq_peak))); }
        case 4u: {
            let s = clamp(t * 0.26496, vec3f(0.0), vec3f(1.0));
            v = vec3f(hlg(s.r), hlg(s.g), hlg(s.b));
        }
        default: {
            let c = clamp(t, vec3f(0.0), vec3f(1.0));
            v = vec3f(core_atlas_row(e.row, c.r).r, core_atlas_row(e.row, c.g).r, core_atlas_row(e.row, c.b).r);
        }
    }
    var out = vec4f(v, clamp(src.a, 0.0, 1.0));
    if (e.levels > 0.0) {
        var n = vec4f(0.0);
        if (e.dither != 0u) {
            let q = vec2u(vec2i(pos.xy) + e.abs_origin);
            for (var c = 0u; c < 3u; c++) {
                n[c] = dither_noise(q, c * 2u) + dither_noise(q, c * 2u + 1u) - 1.0;
            }
        }
        out = clamp(floor(out * e.levels + 0.5 + n) / e.levels, vec4f(0.0), vec4f(1.0));
    }
    return out;
}
"#
    )
}
