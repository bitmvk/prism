// Value noise keyed on source pixels, so the grain pattern is identical at every zoom.
fn apply(px: vec4f, ctx: PixelCtx, p: Params) -> vec4f {
    if (p.amount == 0.0) { return px; }
    let cell = (p.size / ctx.scale) / core_globals.long_edge; // grain cell in Pt units
    let g = ctx.pos / cell;
    let i = floor(g);
    let f = smoothstep(vec2f(0.0), vec2f(1.0), g - i);
    let n00 = core_hash((i + 0.5) / core_globals.long_edge, 7u);
    let n10 = core_hash((i + vec2f(1.5, 0.5)) / core_globals.long_edge, 7u);
    let n01 = core_hash((i + vec2f(0.5, 1.5)) / core_globals.long_edge, 7u);
    let n11 = core_hash((i + vec2f(1.5, 1.5)) / core_globals.long_edge, 7u);
    let n = mix(mix(n00, n10, f.x), mix(n01, n11, f.x), f.y) * 2.0 - 1.0;
    let l = core_luminance(px.rgb);
    let mid = 4.0 * clamp(l, 0.0, 1.0) * (1.0 - clamp(l, 0.0, 1.0));
    return vec4f(px.rgb * (1.0 + n * p.amount / 100.0 * 0.4 * (0.3 + 0.7 * mid)), px.a);
}
