fn run(ctx: PassCtx, p: Params, h: texture_2d<f32>) -> vec4f {
    let sigma = max(p.radius, 0.3);
    let r = min(i32(ceil(sigma * 3.0)), 24);
    var acc = vec4f(0.0);
    var ws = 0.0;
    for (var i = -r; i <= r; i++) {
        let w = exp(-f32(i * i) / (2.0 * sigma * sigma));
        acc += core_load(h, ctx.px + vec2i(0, i)) * w;
        ws += w;
    }
    return acc / ws;
}
