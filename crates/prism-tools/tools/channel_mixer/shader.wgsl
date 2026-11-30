fn apply(px: vec4f, ctx: PixelCtx, p: Params) -> vec4f {
    return vec4f(p.matrix * px.rgb, px.a);
}
