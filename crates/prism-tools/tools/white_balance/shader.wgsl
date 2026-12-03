#include "shared/white_balance.wgsl"

fn apply(px: vec4f, ctx: PixelCtx, p: Params) -> vec4f {
    // 0 = As Shot: the develop's own white balance, unchanged.
    if (p.mode == 0u) { return px; }
    return apply_white_balance(px, p.temperature, p.tint, core_as_shot());
}
