#include "shared/clarity.wgsl"

fn run(ctx: PassCtx, p: Params, small: texture_2d<f32>) -> vec4f {
    let radius = core_source_px(40.0);
    return clarity_blur_1d(small, ctx.px, vec2i(1, 0), radius);
}
