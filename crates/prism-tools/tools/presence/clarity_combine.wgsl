#include "shared/clarity.wgsl"

fn run(ctx: PassCtx, p: Params, s2: texture_2d<f32>, blur: texture_2d<f32>) -> vec4f {
    let c = textureLoad(s2, ctx.px, 0);
    return clarity_combine(c, blur, ctx.px, p.presence.clarity);
}
