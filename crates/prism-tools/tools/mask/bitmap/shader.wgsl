fn apply(px: vec4f, ctx: PixelCtx, p: Params) -> f32 {
    if (p.bitmap == 0u) { return 0.0; }
    return core_sample_frame(blob_bitmap, ctx.pos, ctx.frame).r;
}
