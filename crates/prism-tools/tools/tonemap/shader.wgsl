// Extended Reinhard on luminance: maps `white` (linear) to 1.0, preserves hue.
fn apply(px: vec4f, ctx: PixelCtx, p: Params) -> vec4f {
    let l = core_luminance(px.rgb);
    if (l <= 0.0) { return px; }
    let w2 = p.white * p.white;
    let lm = l * (1.0 + l / w2) / (1.0 + l);
    return vec4f(px.rgb * (lm / l), px.a);
}
