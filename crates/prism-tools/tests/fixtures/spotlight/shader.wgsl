fn apply(px: vec4f, ctx: PixelCtx, p: Params) -> vec4f {
    let max_stops = 2.0;
    let min_feather_percent = 1.0;
    let center = p.center * ctx.frame;
    let radius = p.radius * min(ctx.frame.x, ctx.frame.y);
    let d_in_radii = distance(ctx.pos, center) / radius;
    let inner = 1.0 - max(p.feather, min_feather_percent) / 100.0;
    let w = 1.0 - smoothstep(inner, 1.0, d_in_radii);
    return vec4f(px.rgb * exp2(p.amount / 100.0 * max_stops * w), px.a);
}
