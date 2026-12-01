#include "shared/exposure.wgsl"

fn apply(px: vec4f, ctx: PixelCtx, p: Params) -> vec4f {
    return apply_exposure(px, p.exposure);
}
