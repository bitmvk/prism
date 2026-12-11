use crate::wgsl::assemble::{Bind, Unit};
use crate::wgsl::{PRELUDE, WORKING, core_module};

fn unit(body: &str, g1: Vec<Bind>, g2: Vec<Bind>) -> Unit {
    let src = format!("{PRELUDE}\n{body}");
    let module =
        crate::wgsl::validate(&src).unwrap_or_else(|e| panic!("internal shader invalid:\n{e}"));
    Unit::core(src, module, g1, g2)
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub(crate) enum Internal {
    Resample,
    ResampleWarp,
    WbScale,
    StampToProxy,
    StampFromProxy,
    ProxyDownsample,
    MaskCombine,
    MaskFinish,
    MaskMix,
    RangeSample,
    GuidedInit,
    GuidedBoxH,
    GuidedMomentsV,
    GuidedAbV,
    FilterBlend,
}

impl Internal {
    #[cfg(test)]
    const ALL: [Internal; 15] = [
        Internal::Resample,
        Internal::ResampleWarp,
        Internal::WbScale,
        Internal::StampToProxy,
        Internal::StampFromProxy,
        Internal::ProxyDownsample,
        Internal::MaskCombine,
        Internal::MaskFinish,
        Internal::MaskMix,
        Internal::RangeSample,
        Internal::GuidedInit,
        Internal::GuidedBoxH,
        Internal::GuidedMomentsV,
        Internal::GuidedAbV,
        Internal::FilterBlend,
    ];

    pub(crate) fn unit(self) -> Unit {
        match self {
            Internal::Resample => resample(),
            Internal::ResampleWarp => resample_warp(),
            Internal::WbScale => wb_scale(),
            Internal::StampToProxy => stamp_to_proxy(),
            Internal::StampFromProxy => stamp_from_proxy(),
            Internal::ProxyDownsample => proxy_downsample(),
            Internal::MaskCombine => mask_combine(),
            Internal::MaskFinish => mask_finish(),
            Internal::MaskMix => mask_mix(),
            Internal::RangeSample => range_sample(),
            Internal::GuidedInit => guided_init(),
            Internal::GuidedBoxH => guided_box_h(),
            Internal::GuidedMomentsV => guided_moments_v(),
            Internal::GuidedAbV => guided_ab_v(),
            Internal::FilterBlend => filter_blend(),
        }
    }
}

const WORK_OUT: Bind = Bind::StorageTex(WORKING);
const R32: Bind = Bind::StorageTex(wgpu::TextureFormat::R32Float);

fn resample() -> Unit {
    unit(
        r#"
struct P { source_to_working: mat3x3f, src_px_per_render_px: vec2f, src_size_full_res_px: vec2f }
@group(1) @binding(0) var<uniform> p: P;
@group(2) @binding(0) var core_out: texture_storage_2d<rgba32float, write>;
@compute @workgroup_size(8, 8)
fn main(@builtin(global_invocation_id) id: vec3u) {
    let dims = textureDimensions(core_out);
    if (id.x >= dims.x || id.y >= dims.y) { return; }
    let o = vec2f(id.xy) + vec2f(core_globals.origin);
    let x0 = o * p.src_px_per_render_px;
    let x1 = (o + 1.0) * p.src_px_per_render_px;
    let io = core_globals.input_origin;
    var acc = vec4f(0.0);
    var wsum = 0.0;
    for (var y = i32(floor(x0.y)); y < i32(ceil(x1.y)); y++) {
        let wy = min(f32(y + 1), x1.y) - max(f32(y), x0.y);
        let sy = clamp(y, 0, i32(p.src_size_full_res_px.y) - 1) - io.y;
        for (var x = i32(floor(x0.x)); x < i32(ceil(x1.x)); x++) {
            let wx = min(f32(x + 1), x1.x) - max(f32(x), x0.x);
            let sx = clamp(x, 0, i32(p.src_size_full_res_px.x) - 1) - io.x;
            acc += core_load(core_input, vec2i(sx, sy)) * (wx * wy);
            wsum += wx * wy;
        }
    }
    let c = acc / max(wsum, 1e-8);
    textureStore(core_out, vec2i(id.xy), vec4f(p.source_to_working * c.rgb, c.a));
}
"#,
        vec![Bind::Uniform],
        vec![WORK_OUT],
    )
}

pub const WARP_TABLE: usize = crate::warp::SAMPLES;

fn resample_warp() -> Unit {
    let n = WARP_TABLE;
    unit(
        &format!(
            r#"
const N: u32 = {n}u;
struct P {{ source_to_working: mat3x3f, src_px_per_render_px: vec2f, src_size_full_res_px: vec2f, centre_src_px: vec2f, radius_normalisation_src_px: f32, t: array<vec4f, {n}> }}
@group(1) @binding(0) var<uniform> p: P;
@group(2) @binding(0) var core_out: texture_storage_2d<rgba32float, write>;

struct Ratios {{ k: vec3f, dk: vec3f }}
fn ratios_and_slopes_at_normalised_radius(r: f32) -> Ratios {{
    let x = clamp(r, 0.0, 1.0) * f32(N - 1u);
    let i = min(u32(floor(x)), N - 2u);
    let a = p.t[i].rgb;
    let b = p.t[i + 1u].rgb;
    let slope = select(vec3f(0.0), (b - a) * f32(N - 1u), r < 1.0);
    return Ratios(mix(a, b, x - f32(i)), slope);
}}

fn source_texel_clamped_to_frame(x: i32, y: i32) -> vec4f {{
    let s = vec2i(clamp(x, 0, i32(p.src_size_full_res_px.x) - 1), clamp(y, 0, i32(p.src_size_full_res_px.y) - 1));
    return core_load(core_input, s - core_globals.input_origin);
}}

fn source_px_footprint_through_warp_jacobian(d: vec2f, rho: f32, k: f32, dk: f32) -> vec2f {{
    let len = length(d);
    let u = select(vec2f(1.0, 0.0), d / max(len, 1e-6), len > 1e-6);
    let a = rho * dk;
    let j00 = k + a * u.x * u.x;
    let j11 = k + a * u.y * u.y;
    let j01 = a * u.x * u.y;
    return vec2f(abs(j00) * p.src_px_per_render_px.x + abs(j01) * p.src_px_per_render_px.y, abs(j01) * p.src_px_per_render_px.x + abs(j11) * p.src_px_per_render_px.y);
}}

fn sample_source_over_footprint(q: vec2f, fp: vec2f) -> vec4f {{
    if (max(fp.x, fp.y) <= 1.0) {{
        let t = q - 0.5;
        let i = vec2i(floor(t));
        let f = t - floor(t);
        let wx = core_internal_cubic_w(f.x);
        let wy = core_internal_cubic_w(f.y);
        var acc = vec4f(0.0);
        for (var y = 0; y < 4; y++) {{
            var row = vec4f(0.0);
            for (var x = 0; x < 4; x++) {{
                row += source_texel_clamped_to_frame(i.x + x - 1, i.y + y - 1) * wx[x];
            }}
            acc += row * wy[y];
        }}
        let n0 = source_texel_clamped_to_frame(i.x, i.y);
        let n1 = source_texel_clamped_to_frame(i.x + 1, i.y);
        let n2 = source_texel_clamped_to_frame(i.x, i.y + 1);
        let n3 = source_texel_clamped_to_frame(i.x + 1, i.y + 1);
        return clamp(acc, min(min(n0, n1), min(n2, n3)), max(max(n0, n1), max(n2, n3)));
    }}
    let half = 0.5 * max(fp, vec2f(1.0));
    let x0 = q - half;
    let x1 = q + half;
    var acc = vec4f(0.0);
    var wsum = 0.0;
    for (var y = i32(floor(x0.y)); y < i32(ceil(x1.y)); y++) {{
        let wy = min(f32(y + 1), x1.y) - max(f32(y), x0.y);
        for (var x = i32(floor(x0.x)); x < i32(ceil(x1.x)); x++) {{
            let wx = min(f32(x + 1), x1.x) - max(f32(x), x0.x);
            acc += source_texel_clamped_to_frame(x, y) * (wx * wy);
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
    let q = clamp((o + 0.5) * p.src_px_per_render_px, 0.5 * p.src_px_per_render_px, p.src_size_full_res_px - 0.5 * p.src_px_per_render_px);
    let d = q - p.centre_src_px;
    let rho = length(d) / p.radius_normalisation_src_px;
    let w = ratios_and_slopes_at_normalised_radius(rho);
    let qg = p.centre_src_px + d * w.k.g;
    if (any(qg < vec2f(0.0)) || any(qg > p.src_size_full_res_px)) {{
        textureStore(core_out, vec2i(id.xy), vec4f(1.0));
        return;
    }}
    var c = sample_source_over_footprint(qg, source_px_footprint_through_warp_jacobian(d, rho, w.k.g, w.dk.g));
    if (any(w.k != vec3f(w.k.g)) || any(w.dk != vec3f(w.dk.g))) {{
        c.r = sample_source_over_footprint(p.centre_src_px + d * w.k.r, source_px_footprint_through_warp_jacobian(d, rho, w.k.r, w.dk.r)).r;
        c.b = sample_source_over_footprint(p.centre_src_px + d * w.k.b, source_px_footprint_through_warp_jacobian(d, rho, w.k.b, w.dk.b)).b;
    }}
    textureStore(core_out, vec2i(id.xy), vec4f(p.source_to_working * c.rgb, c.a));
}}
"#
        ),
        vec![Bind::Uniform],
        vec![WORK_OUT],
    )
}

fn wb_scale() -> Unit {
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

fn stamp_to_proxy() -> Unit {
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

fn stamp_from_proxy() -> Unit {
    sample_proxy("rgba32float")
}

fn proxy_downsample() -> Unit {
    sample_proxy("rgba16float")
}

fn sample_proxy(format: &str) -> Unit {
    let body = r#"
struct P { proxy_texel_under_tile_top_left: vec2f, proxy_px_per_output_px: f32 }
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
    let x0 = vec2f(id.xy) * p.proxy_px_per_output_px + p.proxy_texel_under_tile_top_left;
    if (p.proxy_px_per_output_px <= 1.0) {
        textureStore(core_out, vec2i(id.xy), bilinear(x0 + 0.5 * p.proxy_px_per_output_px - 0.5));
        return;
    }
    let x1 = x0 + p.proxy_px_per_output_px;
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

fn mask_combine() -> Unit {
    unit(
        r#"
const SUBTRACT: u32 = 1u;
const INTERSECT: u32 = 2u;
struct P { mode: u32, density: f32, has_layers_before: u32, invert: u32 }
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
    if (p.has_layers_before != 0u) { a = textureLoad(tex_a, px, 0).r; }
    var b = textureLoad(tex_b, px, 0).r;
    if (p.invert != 0u) { b = 1.0 - b; }
    b = clamp(b * p.density, 0.0, 1.0);
    let add = max(a, b);
    var r = add;
    if (p.mode == SUBTRACT) { r = a * (1.0 - b); }
    if (p.mode == INTERSECT) { r = a * b; }
    textureStore(core_out, px, vec4f(r, 0.0, 0.0, 1.0));
}
"#,
        vec![Bind::Uniform],
        vec![Bind::Texture, Bind::Texture, R32],
    )
}

fn mask_finish() -> Unit {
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
    let is_geometry_fill = s.g > 0.5;
    if (is_geometry_fill) { m = 0.0; }
    textureStore(core_out, vec2i(id.xy), vec4f(m, 0.0, 0.0, 1.0));
}
"#,
        vec![Bind::Uniform],
        vec![R32],
    )
}

fn mask_mix() -> Unit {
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

fn range_sample() -> Unit {
    unit(
        r#"
struct P { analysis_px_per_render_px: f32 }
@group(1) @binding(0) var<uniform> p: P;
@group(2) @binding(0) var core_out: texture_storage_2d<r32float, write>;
fn range_safe(v: f32) -> f32 { return select(0.0, clamp(v, 0.0, 1.0), v == v); }
@compute @workgroup_size(8, 8)
fn main(@builtin(global_invocation_id) id: vec3u) {
    let dims = textureDimensions(core_out);
    if (id.x >= dims.x || id.y >= dims.y) { return; }
    let o = vec2f(vec2i(id.xy) + core_globals.origin);
    let x0 = o * p.analysis_px_per_render_px;
    let x1 = (o + 1.0) * p.analysis_px_per_render_px;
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

fn guided_init() -> Unit {
    unit(
        r#"
struct P { analysis_px_per_render_px: f32 }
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
    let gpos = (vec2f(px + core_globals.origin) + 0.5) * p.analysis_px_per_render_px;
    let i0 = vec2i(floor(gpos));
    let m = range_safe(core_load(tex_mask, i0).r);
    textureStore(core_out, px, vec4f(guide, m, guide * guide, guide * m));
}
"#,
        vec![Bind::Uniform],
        vec![Bind::Texture, WORK_OUT],
    )
}

fn guided_box_h() -> Unit {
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

fn guided_moments_v() -> Unit {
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

fn guided_ab_v() -> Unit {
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

fn filter_blend() -> Unit {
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
    textureStore(core_out, px, core_internal_blend(textureLoad(core_input, px, 0), textureLoad(tex_result, px, 0), p.opacity, p.blend));
}
"#,
        vec![Bind::Uniform],
        vec![Bind::Texture, WORK_OUT],
    )
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub(crate) enum EncodeTransfer {
    Linear = 0,
    Gamma = 1,
    Srgb = 2,
    Pq = 3,
    Hlg = 4,
    AtlasTable = 5,
}

impl EncodeTransfer {
    pub(crate) fn code(self) -> u32 {
        self as u32
    }
}

pub fn encode_src() -> String {
    use EncodeTransfer as T;
    let transfer_codes = format!(
        "const TF_LINEAR: u32 = {}u;\nconst TF_GAMMA: u32 = {}u;\nconst TF_SRGB: u32 = {}u;\nconst TF_PQ: u32 = {}u;\nconst TF_HLG: u32 = {}u;\n",
        T::Linear.code(),
        T::Gamma.code(),
        T::Srgb.code(),
        T::Pq.code(),
        T::Hlg.code(),
    );
    format!(
        "{PRELUDE}\n{transfer_codes}{}\n{}",
        core_module("core/srgb.wgsl").expect("core/srgb.wgsl exists"),
        r#"
struct E {
    m: mat3x3f,
    origin: vec2i,
    tf: u32,
    gamma: f32,
    levels_0_for_float_output: f32,
    dither: u32,
    row: u32,
    pq_linear_per_working_one: f32,
    pq_peak_linear: f32,
    framebuffer_origin_px: vec2i,
}
@group(1) @binding(0) var<uniform> e: E;

@vertex
fn vs(@builtin(vertex_index) i: u32) -> @builtin(position) vec4f {
    let uv = vec2f(f32((i << 1u) & 2u), f32(i & 2u));
    return vec4f(uv * 2.0 - 1.0, 0.0, 1.0);
}

fn encode_pq(x: vec3f) -> vec3f {
    let p = pow(max(x, vec3f(0.0)), vec3f(0.1593017578125));
    return pow((0.8359375 + 18.8515625 * p) / (1.0 + 18.6875 * p), vec3f(78.84375));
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
        case TF_LINEAR: { v = clamp(t, vec3f(0.0), vec3f(1.0)); }
        case TF_GAMMA: { v = pow(clamp(t, vec3f(0.0), vec3f(1.0)), vec3f(1.0 / e.gamma)); }
        case TF_SRGB: { v = core_encode_srgb(clamp(t, vec3f(0.0), vec3f(1.0))); }
        case TF_PQ: { v = encode_pq(clamp(t * e.pq_linear_per_working_one, vec3f(0.0), vec3f(e.pq_peak_linear))); }
        case TF_HLG: {
            let hlg_sdr_white_scene_light = 0.26496;
            let s = clamp(t * hlg_sdr_white_scene_light, vec3f(0.0), vec3f(1.0));
            v = vec3f(hlg(s.r), hlg(s.g), hlg(s.b));
        }
        default: {
            let c = clamp(t, vec3f(0.0), vec3f(1.0));
            v = vec3f(core_internal_atlas_row(e.row, c.r).r, core_internal_atlas_row(e.row, c.g).r, core_internal_atlas_row(e.row, c.b).r);
        }
    }
    var out = vec4f(v, clamp(src.a, 0.0, 1.0));
    if (e.levels_0_for_float_output > 0.0) {
        var n = vec4f(0.0);
        if (e.dither != 0u) {
            let q = vec2u(vec2i(pos.xy) + e.framebuffer_origin_px);
            for (var c = 0u; c < 3u; c++) {
                n[c] = dither_noise(q, c * 2u) + dither_noise(q, c * 2u + 1u) - 1.0;
            }
        }
        let levels = e.levels_0_for_float_output;
        out = clamp(floor(out * levels + 0.5 + n) / levels, vec4f(0.0), vec4f(1.0));
    }
    return out;
}
"#
    )
}

#[cfg(test)]
mod tests {
    #[test]
    fn every_core_shader_validates() {
        for shader in super::Internal::ALL {
            shader.unit();
        }
        crate::wgsl::validate(&super::encode_src()).unwrap();
    }
}
