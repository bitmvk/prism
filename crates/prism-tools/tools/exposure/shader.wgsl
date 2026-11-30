fn apply(px: vec4f, ctx: PixelCtx, p: Params) -> vec4f {
    return vec4f(px.rgb * exp2(p.exposure), px.a);
}
