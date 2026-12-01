#include "shared/white_balance.wgsl"

fn apply(px: vec4f, ctx: PixelCtx, p: Params) -> vec4f {
    return apply_white_balance(px, p.temperature, p.tint);
}
