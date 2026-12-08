#include "shared/clarity.wgsl"

fn run(ctx: PassCtx, p: Params, s2: texture_2d<f32>) -> vec4f {
    return clarity_downsample(s2, ctx.size, vec2u(ctx.px));
}
