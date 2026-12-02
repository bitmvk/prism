#include "shared/exposure.wgsl"
#include "shared/levels.wgsl"
#include "shared/tone.wgsl"
#include "shared/presence.wgsl"

// Fused per-pixel fast path used whenever Texture, Clarity and Dehaze are all 0.
fn apply(px: vec4f, ctx: PixelCtx, p: Params) -> vec4f {
    var c = apply_exposure(px, p.tone.exposure);
    c = apply_levels(c, p.levels.black_point, p.levels.white_point);
    c = apply_tone(
        c,
        p.tone.contrast,
        p.tone.highlights,
        p.tone.shadows,
        p.tone.whites,
        p.tone.blacks,
    );
    return apply_presence(c, p.presence.vibrance, p.presence.saturation);
}
