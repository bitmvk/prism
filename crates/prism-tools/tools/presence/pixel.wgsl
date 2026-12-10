#include "shared/presence.wgsl"

fn apply(px: vec4f, ctx: PixelCtx, p: Params) -> vec4f {
    return apply_presence(px, p.presence.vibrance, p.presence.saturation);
}
