#include "core/oklab.wgsl"
// Distance in Oklab chroma plane (and a little lightness) from the picked color.
fn apply(px: vec4f, ctx: PixelCtx, p: Params) -> f32 {
    let a = core_to_oklab(px.rgb);
    let b = core_to_oklab(p.color);
    let d = length(vec3f((a.x - b.x) * 0.3, a.yz - b.yz));
    let r = p.tolerance / 100.0 * 0.3;
    return 1.0 - smoothstep(r * 0.5, r, d);
}
