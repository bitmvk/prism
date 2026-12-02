#include "shared/white_balance.wgsl"
#include "shared/exposure.wgsl"
#include "shared/levels.wgsl"
#include "shared/tone.wgsl"
#include "shared/presence.wgsl"

// Fused per-pixel fast path used whenever Texture, Clarity and Dehaze are all 0.
fn apply(px: vec4f, ctx: PixelCtx, p: Params) -> vec4f {
    var c = apply_white_balance(px, p.color.temperature, p.color.tint);
    c = apply_exposure(c, p.light.exposure);
    c = apply_levels(c, p.light.black_point, p.light.white_point);
    c = apply_tone(
        c,
        p.light.contrast,
        p.light.highlights,
        p.light.shadows,
        p.light.whites,
        p.light.blacks,
    );
    return apply_presence(c, p.color.vibrance, p.color.saturation);
}
