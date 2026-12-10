fn run(ctx: PassCtx, p: Params, soft: texture_2d<f32>) -> f32 {
    var m = clamp(textureLoad(soft, ctx.px, 0).r, 0.0, 1.0);
    m = pow(m, exp2(-p.shift / 50.0));
    let lo = 0.49 * p.contrast / 100.0;
    return clamp((m - lo) / (1.0 - 2.0 * lo), 0.0, 1.0);
}
