#include "core/srgb.wgsl"
fn apply(px: vec4f, ctx: PixelCtx, p: Params) -> vec4f {
    let t = core_encode_srgb(vec3f(clamp(core_luminance(px.rgb), 0.0, 1.0))).x;
    return vec4f(mix(px.rgb, core_gradient(p.ramp, t), p.amount / 100.0), px.a);
}
