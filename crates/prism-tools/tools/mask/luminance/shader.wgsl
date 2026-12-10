#include "core/srgb.wgsl"
fn apply(px: vec4f, ctx: PixelCtx, p: Params) -> f32 {
    let l = core_encode_srgb(vec3f(clamp(core_luminance(px.rgb), 0.0, 1.0))).x;
    return core_smoothstep_range(l, p.range);
}
