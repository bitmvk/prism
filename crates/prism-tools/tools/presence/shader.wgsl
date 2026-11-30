fn apply(px: vec4f, ctx: PixelCtx, p: Params) -> vec4f {
    if (p.vibrance == 0.0 && p.saturation == 0.0) { return px; }
    var lch = core_to_oklch(px.rgb);
    let vib = p.vibrance / 100.0 * (1.0 - smoothstep(0.0, 0.2, lch.y));
    lch.y = max(lch.y * (1.0 + p.saturation / 100.0) * (1.0 + vib), 0.0);
    return vec4f(core_from_oklch(lch), px.a);
}
