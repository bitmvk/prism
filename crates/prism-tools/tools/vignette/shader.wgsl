// Post-crop vignette: centered on the frame at this point in the stack.
fn apply(px: vec4f, ctx: PixelCtx, p: Params) -> vec4f {
    if (p.amount == 0.0) { return px; }
    let half_frame = ctx.frame * 0.5;
    let aspect = mix(vec2f(1.0), ctx.frame / max(ctx.frame.x, ctx.frame.y), p.roundness / 100.0);
    let d = length((ctx.pos - half_frame) / half_frame * aspect);
    let start = 0.25 + p.midpoint / 100.0;
    let w = smoothstep(start, start + 0.01 + p.feather / 100.0, d);
    return vec4f(px.rgb * exp2(p.amount / 100.0 * 2.0 * w), px.a);
}
