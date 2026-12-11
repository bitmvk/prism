fn apply(px: vec4f, ctx: PixelCtx, p: Params) -> f32 {
    if (p.bitmap == 0u) { return 0.0; }
    return blob_bitmap_sample(ctx.pos, ctx.frame).r;
}
