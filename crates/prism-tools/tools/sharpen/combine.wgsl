// Unsharp mask on luminance.
fn run(ctx: PassCtx, p: Params, blur: texture_2d<f32>) -> vec4f {
    let c = textureLoad(core_input, ctx.px, 0);
    let l = core_luminance(c.rgb);
    let lb = core_luminance(textureLoad(blur, ctx.px, 0).rgb);
    var d = l - lb;
    if (abs(d) < p.threshold / 1000.0) { d = 0.0; }
    let ln = max(l + p.amount / 100.0 * d, 0.0);
    var out = c;
    if (l > 1e-7) { out = vec4f(c.rgb * (ln / l), c.a); }
    return out;
}
