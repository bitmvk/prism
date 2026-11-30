// Full effect on the start side, fading to none at the end line.
fn apply(px: vec4f, ctx: PixelCtx, p: Params) -> f32 {
    let d = p.end - p.start;
    let t = dot(ctx.pos - p.start, d) / max(dot(d, d), 1e-10);
    return 1.0 - smoothstep(0.0, 1.0, t);
}
