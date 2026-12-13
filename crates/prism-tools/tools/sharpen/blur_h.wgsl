fn run(ctx: PassCtx, p: Params) -> f32 {
    let sigma = max(p.radius, 0.3);
    let r = min(i32(ceil(sigma * 3.0)), 24);
    let inv_two_sigma2 = 1.0 / (2.0 * sigma * sigma);
    var acc = core_load(core_input, ctx.px).rgb;
    var ws = 1.0;
    for (var i = 1; i <= r; i++) {
        let w = exp(-f32(i * i) * inv_two_sigma2);
        acc += (core_load(core_input, ctx.px + vec2i(i, 0)).rgb + core_load(core_input, ctx.px - vec2i(i, 0)).rgb) * w;
        ws += 2.0 * w;
    }
    return core_luminance(acc / ws);
}
