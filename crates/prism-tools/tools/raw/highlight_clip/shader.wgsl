fn apply(px: vec4f, ctx: PixelCtx, p: Params) -> vec4f {
    return vec4f(min(px.r, p.threshold), 0.0, 0.0, 1.0);
}
