#include "shared/white_balance.wgsl"
const MODE_AS_SHOT = 0u;

fn apply(px: vec4f, ctx: PixelCtx, p: Params) -> vec4f {
    if (p.mode == MODE_AS_SHOT) { return px; }
    return apply_white_balance(px, p.temperature, p.tint, core_as_shot());
}
