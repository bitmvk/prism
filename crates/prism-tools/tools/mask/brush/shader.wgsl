fn apply(px: vec4f, ctx: PixelCtx, p: Params) -> f32 {
    var c = core_internal_dab_base();
    for (var i = 0u; i < p.strokes.count; i++) {
        let dab = core_dab(p.strokes, i);
        let d = distance(ctx.pos, dab.pos) / max(dab.radius, 1e-6);
        if (d >= 1.0) { continue; }
        let w = clamp(dab.flow, 0.0, 1.0) * (1.0 - smoothstep(dab.hardness, 1.0, d));
        if (dab.erase > 0.5) { c = c * (1.0 - w); } else { c = c + (1.0 - c) * w; }
    }
    return c;
}
