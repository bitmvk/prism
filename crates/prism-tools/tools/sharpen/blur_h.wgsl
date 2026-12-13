fn run(ctx: PassCtx, p: Params) -> vec4f {
    let sigma = max(p.radius, 0.3);
    let r = min(i32(ceil(sigma * 3.0)), 24);
    let inv_two_sigma2 = 1.0 / (2.0 * sigma * sigma);
    var acc = core_load(core_input, ctx.px);
    var ws = 1.0;
    for (var i = 1; i <= r; i++) {
        let w = exp(-f32(i * i) * inv_two_sigma2);
        acc += (core_load(core_input, ctx.px + vec2i(i, 0)) + core_load(core_input, ctx.px - vec2i(i, 0))) * w;
        ws += 2.0 * w;
    }
    return acc / ws;
}
