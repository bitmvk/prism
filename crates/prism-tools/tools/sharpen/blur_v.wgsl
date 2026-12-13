fn vertical_blur(h: texture_2d<f32>, px: vec2i, radius: f32) -> vec4f {
    let sigma = max(radius, 0.3);
    let r = min(i32(ceil(sigma * 3.0)), 24);
    let inv_two_sigma2 = 1.0 / (2.0 * sigma * sigma);
    var acc = core_load(h, px);
    var ws = 1.0;
    for (var i = 1; i <= r; i++) {
        let w = exp(-f32(i * i) * inv_two_sigma2);
        acc += (core_load(h, px + vec2i(0, i)) + core_load(h, px - vec2i(0, i))) * w;
        ws += 2.0 * w;
    }
    return acc / ws;
}

fn run(ctx: PassCtx, p: Params, h: texture_2d<f32>) -> vec4f {
    let c = textureLoad(core_input, ctx.px, 0);
    let l = core_luminance(c.rgb);
    let lb = core_luminance(vertical_blur(h, ctx.px, p.radius).rgb);
    var d = l - lb;
    if (abs(d) < p.threshold / 1000.0) { d = 0.0; }
    let ln = max(l + p.amount / 100.0 * d, 0.0);
    var out = c;
    if (l > 1e-7) { out = vec4f(c.rgb * (ln / l), c.a); }
    return out;
}
