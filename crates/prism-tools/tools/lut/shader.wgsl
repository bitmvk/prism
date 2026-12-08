#include "core/srgb.wgsl"
// The LUT is applied to sRGB values (Rec.709 primaries, sRGB curve): the usual .cube convention.
fn apply(px: vec4f, ctx: PixelCtx, p: Params) -> vec4f {
    if (p.lut.present == 0u) { return px; }
    let e = core_encode_srgb(clamp(core_to_srgb_linear(px.rgb), vec3f(0.0), vec3f(1.0)));
    let r = core_from_srgb_linear(core_decode_srgb(core_lut3d(p.lut, e)));
    return vec4f(mix(px.rgb, r, p.amount / 100.0), px.a);
}
