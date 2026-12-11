use crate::edit::Combine;
use crate::geom::Mat3;
use crate::wgsl::assemble::{Bind, ShaderUnit, output_decls};
use crate::wgsl::block::{GpuBlock, UniformArray, WgslEnum, gpu_block, wgsl_consts};
use crate::wgsl::globals::PARAMS_GROUP;
use crate::wgsl::{WORKING, core_module, prelude};

const PARAMS_BINDING: u32 = 0;

pub(crate) trait InternalParams: GpuBlock {
    const SHADER: Internal;
}

macro_rules! internal_params {
    ($($shader:ident => $name:ident { $($field:ident: $ty:ty),* $(,)? })*) => {
        $(
            gpu_block! {
                pub(crate) struct $name as "P" { $($field: $ty),* }
            }
            impl InternalParams for $name {
                const SHADER: Internal = Internal::$shader;
            }
        )*

        #[cfg(test)]
        fn every_params_block_matches_its_shader() {
            $(tests::params_block_matches_its_shader::<$name>();)*
        }
    };
}

internal_params! {
    Resample => ResampleParams {
        source_to_working: Mat3,
        src_px_per_render_px: [f32; 2],
        src_size_full_res_px: [f32; 2],
    }
    ResampleWarp => ResampleWarpParams {
        source_to_working: Mat3,
        src_px_per_render_px: [f32; 2],
        src_size_full_res_px: [f32; 2],
        centre_src_px: [f32; 2],
        radius_normalisation_src_px: f32,
        t: UniformArray<[f32; 4], WARP_TABLE>,
    }
    WbScale => WbScaleParams { wb: [f32; 3] }
    StampToProxy => StampToProxyParams { read_from: [i32; 2], write_to: [i32; 2] }
    StampFromProxy => StampFromProxyParams {
        proxy_texel_under_tile_top_left: [f32; 2],
        proxy_px_per_output_px: f32,
    }
    ProxyDownsample => ProxyDownsampleParams {
        proxy_texel_under_tile_top_left: [f32; 2],
        proxy_px_per_output_px: f32,
    }
    MaskCombine => MaskCombineParams { mode: u32, density: f32, has_layers_before: u32, invert: u32 }
    MaskFinish => MaskFinishParams { invert: u32 }
    MaskMix => MaskMixParams { opacity: f32, invert: u32 }
    RangeSample => RangeSampleParams { analysis_px_per_render_px: f32 }
    GuidedInit => GuidedInitParams { analysis_px_per_render_px: f32 }
    GuidedBoxH => GuidedBoxHParams { radius: i32 }
    GuidedMomentsV => GuidedMomentsVParams { radius: i32, eps: f32 }
    GuidedAbV => GuidedAbVParams { radius: i32 }
    FilterBlend => FilterBlendParams { opacity: f32, blend: u32 }
}

fn unit<P: InternalParams>(body: &str, outputs: &[(&str, Bind)]) -> ShaderUnit {
    let src = format!(
        "{}\n{}{}{body}",
        prelude(),
        P::uniform_decl(PARAMS_GROUP, PARAMS_BINDING, "p"),
        output_decls(outputs)
    );
    let module =
        crate::wgsl::validate(&src).unwrap_or_else(|e| panic!("internal shader invalid:\n{e}"));
    let g2 = outputs.iter().map(|(_, b)| b.clone()).collect();
    ShaderUnit::core(src, module, vec![Bind::RingUniform], g2)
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

    pub(crate) fn unit(self) -> ShaderUnit {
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

fn resample() -> ShaderUnit {
    unit::<ResampleParams>(
        r#"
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
        &[("core_out", WORK_OUT)],
    )
}

pub const WARP_TABLE: usize = crate::warp::SAMPLES;

fn resample_warp() -> ShaderUnit {
    let n = WARP_TABLE;
    unit::<ResampleWarpParams>(
        &format!(
            r#"
const N: u32 = {n}u;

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
        &[("core_out", WORK_OUT)],
    )
}

fn wb_scale() -> ShaderUnit {
    unit::<WbScaleParams>(
        r#"
@compute @workgroup_size(8, 8)
fn main(@builtin(global_invocation_id) id: vec3u) {
    let dims = textureDimensions(core_out);
    if (id.x >= dims.x || id.y >= dims.y) { return; }
    let px = vec2i(id.xy);
    let v = textureLoad(core_input, px, 0).r * p.wb[core_cfa(px)];
    textureStore(core_out, px, vec4f(v, 0.0, 0.0, 1.0));
}
"#,
        &[("core_out", R32)],
    )
}

fn stamp_to_proxy() -> ShaderUnit {
    unit::<StampToProxyParams>(
        r#"
@compute @workgroup_size(8, 8)
fn main(@builtin(global_invocation_id) id: vec3u) {
    if (id.x >= core_globals.render_size.x || id.y >= core_globals.render_size.y) { return; }
    let px = vec2i(id.xy);
    textureStore(core_out, px + p.write_to, core_load(core_input, px + p.read_from));
}
"#,
        &[("core_out", Bind::StorageTex(wgpu::TextureFormat::Rgba16Float))],
    )
}

fn stamp_from_proxy() -> ShaderUnit {
    sample_proxy::<StampFromProxyParams>(wgpu::TextureFormat::Rgba32Float)
}

fn proxy_downsample() -> ShaderUnit {
    sample_proxy::<ProxyDownsampleParams>(wgpu::TextureFormat::Rgba16Float)
}

fn sample_proxy<P: InternalParams>(out: wgpu::TextureFormat) -> ShaderUnit {
    let body = r#"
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
"#;
    unit::<P>(body, &[("core_out", Bind::StorageTex(out))])
}

fn mask_combine() -> ShaderUnit {
    unit::<MaskCombineParams>(
        &format!(
            "{}{}",
            wgsl_consts::<Combine>(),
            r#"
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
    if (p.mode == COMBINE_SUBTRACT) { r = a * (1.0 - b); }
    if (p.mode == COMBINE_INTERSECT) { r = a * b; }
    textureStore(core_out, px, vec4f(r, 0.0, 0.0, 1.0));
}
"#
        ),
        &[("tex_a", Bind::Texture), ("tex_b", Bind::Texture), ("core_out", R32)],
    )
}

fn mask_finish() -> ShaderUnit {
    unit::<MaskFinishParams>(
        r#"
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
        &[("core_out", R32)],
    )
}

fn mask_mix() -> ShaderUnit {
    unit::<MaskMixParams>(
        r#"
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
        &[("tex_inner", Bind::Texture), ("tex_mask", Bind::Texture), ("core_out", WORK_OUT)],
    )
}

fn range_sample() -> ShaderUnit {
    unit::<RangeSampleParams>(
        r#"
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
        &[("core_out", R32)],
    )
}

fn guided_init() -> ShaderUnit {
    unit::<GuidedInitParams>(
        r#"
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
        &[("tex_mask", Bind::Texture), ("core_out", WORK_OUT)],
    )
}

fn guided_box_h() -> ShaderUnit {
    unit::<GuidedBoxHParams>(
        r#"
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
        &[("core_out", WORK_OUT)],
    )
}

fn guided_moments_v() -> ShaderUnit {
    unit::<GuidedMomentsVParams>(
        r#"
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
        &[("core_out", WORK_OUT)],
    )
}

fn guided_ab_v() -> ShaderUnit {
    unit::<GuidedAbVParams>(
        r#"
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
        &[("tex_guide", Bind::Texture), ("core_out", R32)],
    )
}

fn filter_blend() -> ShaderUnit {
    unit::<FilterBlendParams>(
        r#"
@compute @workgroup_size(8, 8)
fn main(@builtin(global_invocation_id) id: vec3u) {
    let dims = textureDimensions(core_out);
    if (id.x >= dims.x || id.y >= dims.y) { return; }
    let px = vec2i(id.xy);
    textureStore(core_out, px, core_internal_blend(textureLoad(core_input, px, 0), textureLoad(tex_result, px, 0), p.opacity, p.blend));
}
"#,
        &[("tex_result", Bind::Texture), ("core_out", WORK_OUT)],
    )
}

impl WgslEnum for Combine {
    const ALL: &'static [Self] = &[Combine::Add, Combine::Subtract, Combine::Intersect];

    fn wgsl_name(self) -> &'static str {
        match self {
            Combine::Add => "COMBINE_ADD",
            Combine::Subtract => "COMBINE_SUBTRACT",
            Combine::Intersect => "COMBINE_INTERSECT",
        }
    }

    fn code(self) -> u32 {
        self as u32
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub(crate) enum EncodeTransfer {
    Linear,
    Gamma,
    Srgb,
    Pq,
    Hlg,
    AtlasTable,
}

impl WgslEnum for EncodeTransfer {
    const ALL: &'static [Self] = &[
        EncodeTransfer::Linear,
        EncodeTransfer::Gamma,
        EncodeTransfer::Srgb,
        EncodeTransfer::Pq,
        EncodeTransfer::Hlg,
        EncodeTransfer::AtlasTable,
    ];

    fn wgsl_name(self) -> &'static str {
        match self {
            EncodeTransfer::Linear => "TF_LINEAR",
            EncodeTransfer::Gamma => "TF_GAMMA",
            EncodeTransfer::Srgb => "TF_SRGB",
            EncodeTransfer::Pq => "TF_PQ",
            EncodeTransfer::Hlg => "TF_HLG",
            EncodeTransfer::AtlasTable => "TF_ATLAS_TABLE",
        }
    }

    fn code(self) -> u32 {
        self as u32
    }
}

gpu_block! {
    pub(crate) struct EncodeParams as "E" {
        m: Mat3,
        origin: [i32; 2],
        tf: u32,
        gamma: f32,
        levels_0_for_float_output: f32,
        dither: u32,
        row: u32,
        pq_linear_per_working_one: f32,
        pq_peak_linear: f32,
        framebuffer_origin_px: [i32; 2],
    }
}

gpu_block! {
    pub(crate) struct MaskOverlayParams as "O" {
        origin: [i32; 2],
        opacity: f32,
        color: [f32; 3],
    }
}

pub fn mask_overlay_src() -> String {
    format!(
        "{}\n{}{}",
        prelude(),
        MaskOverlayParams::uniform_decl(PARAMS_GROUP, PARAMS_BINDING, "o"),
        r#"
@vertex
fn vs(@builtin(vertex_index) i: u32) -> @builtin(position) vec4f {
    let uv = vec2f(f32((i << 1u) & 2u), f32(i & 2u));
    return vec4f(uv * 2.0 - 1.0, 0.0, 1.0);
}

@fragment
fn fs(@builtin(position) pos: vec4f) -> @location(0) vec4f {
    let coverage = clamp(core_load(core_input, vec2i(pos.xy) + o.origin).r, 0.0, 1.0);
    return vec4f(o.color, coverage * o.opacity);
}
"#
    )
}

pub fn encode_src() -> String {
    format!(
        "{}\n{}{}\n{}{}",
        prelude(),
        wgsl_consts::<EncodeTransfer>(),
        core_module("core/srgb.wgsl").expect("core/srgb.wgsl exists"),
        EncodeParams::uniform_decl(PARAMS_GROUP, PARAMS_BINDING, "e"),
        r#"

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

fn encoded(pos: vec4f) -> vec4f {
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
        case TF_ATLAS_TABLE, default: {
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

@fragment
fn fs(@builtin(position) pos: vec4f) -> @location(0) vec4f {
    return encoded(pos);
}

@fragment
fn fs_codes(@builtin(position) pos: vec4f) -> @location(0) vec4u {
    let code = encoded(pos) * e.levels_0_for_float_output + 0.5;
    let magnitude_bits = bitcast<vec4u>(code) & vec4u(0x7fffffffu);
    let not_a_number = magnitude_bits > vec4u(0x7f800000u);
    return vec4u(select(code, vec4f(0.0), not_a_number));
}
"#
    )
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::wgsl::block::assert_matches_naga;

    pub(super) fn params_block_matches_its_shader<P: InternalParams>() {
        assert_matches_naga::<P>(&P::SHADER.unit().src);
    }

    #[test]
    fn every_core_shader_validates() {
        for shader in Internal::ALL {
            shader.unit();
        }
        crate::wgsl::validate(&encode_src()).unwrap();
        crate::wgsl::validate(&mask_overlay_src()).unwrap();
    }

    #[test]
    fn every_internal_params_block_lays_out_as_its_shader_reads_it() {
        every_params_block_matches_its_shader();
    }

    #[test]
    fn encode_params_lay_out_as_the_encode_shader_reads_them() {
        assert_matches_naga::<EncodeParams>(&encode_src());
    }

    #[test]
    fn mask_overlay_params_lay_out_as_the_overlay_shader_reads_them() {
        assert_matches_naga::<MaskOverlayParams>(&mask_overlay_src());
    }
}
