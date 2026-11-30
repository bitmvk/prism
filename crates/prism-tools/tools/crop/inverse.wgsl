fn inverse(out_pos: vec2f, ctx: PixelCtx, p: Params) -> vec2f {
    return out_pos + clamp(p.rect.xy, vec2f(0.0), ctx.frame);
}
