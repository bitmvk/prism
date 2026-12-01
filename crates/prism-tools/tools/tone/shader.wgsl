#include "shared/tone.wgsl"

fn apply(px: vec4f, ctx: PixelCtx, p: Params) -> vec4f {
    return apply_tone(px, p.contrast, p.highlights, p.shadows, p.whites, p.blacks);
}
