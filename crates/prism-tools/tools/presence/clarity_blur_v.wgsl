#include "shared/clarity.wgsl"

fn run(ctx: PassCtx, p: Params, h: texture_2d<f32>) -> vec4f {
    let radius = core_source_px(40.0);
    return clarity_blur_1d(h, ctx.px, vec2i(0, 1), radius);
}
