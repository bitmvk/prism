// Spotlight: brightens (or darkens) a soft disc, up to ±2 stops at its centre.
fn apply(px: vec4f, ctx: PixelCtx, p: Params) -> vec4f {
    let center = p.center * ctx.frame;
    let radius = p.radius * min(ctx.frame.x, ctx.frame.y);
    let d = distance(ctx.pos, center) / radius;
    // At least a 1% edge, so the smoothstep's edges never meet.
    let inner = 1.0 - max(p.feather, 1.0) / 100.0;
    let w = 1.0 - smoothstep(inner, 1.0, d);
    return vec4f(px.rgb * exp2(p.amount / 100.0 * 2.0 * w), px.a);
}
