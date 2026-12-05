#include "shared/exposure.wgsl"
#include "shared/levels.wgsl"
#include "shared/tone.wgsl"

// Exposure -> Levels -> Tone, one fusable pixel pass.
fn apply(px: vec4f, ctx: PixelCtx, p: Params) -> vec4f {
    var c = apply_exposure(px, p.tone.exposure);
    c = apply_levels(c, p.levels.black_point, p.levels.white_point);
    return apply_tone(
        c,
        p.tone.contrast,
        p.tone.highlights,
        p.tone.shadows,
        p.tone.whites,
        p.tone.blacks,
    );
}
