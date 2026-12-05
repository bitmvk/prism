#include "shared/presence.wgsl"

// Fused per-pixel fast path used whenever Texture, Clarity and Dehaze are all 0.
fn apply(px: vec4f, ctx: PixelCtx, p: Params) -> vec4f {
    return apply_presence(px, p.presence.vibrance, p.presence.saturation);
}
