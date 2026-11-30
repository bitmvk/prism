// Works on log2 luminance around middle gray (0.18) and scales RGB by the luminance ratio.
fn apply(px: vec4f, ctx: PixelCtx, p: Params) -> vec4f {
    let l = core_luminance(px.rgb);
    if (l <= 1e-7) { return px; }
    let ev = log2(l / 0.18);
    var e = ev * (1.0 + p.contrast / 200.0);
    e += p.highlights / 100.0 * smoothstep(0.0, 3.0, ev);
    e += p.shadows / 100.0 * (1.0 - smoothstep(-4.0, 0.0, ev));
    e += p.whites / 100.0 * smoothstep(1.0, 4.0, ev);
    e += p.blacks / 100.0 * (1.0 - smoothstep(-6.0, -2.0, ev));
    return vec4f(px.rgb * exp2(e - ev), px.a);
}
