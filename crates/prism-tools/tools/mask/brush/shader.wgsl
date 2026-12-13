const DAB_POS_X = 0u;
const DAB_POS_Y = 1u;
const DAB_RADIUS = 2u;
const DAB_HARDNESS = 3u;
const DAB_FLOW = 4u;
const DAB_ERASE = 5u;

fn apply(px: vec4f, ctx: PixelCtx, p: Params) -> f32 {
    var c = core_dab_base();
    for (var i = 0u; i < p.strokes.count; i++) {
        let b = p.strokes.offset + i * p.strokes.stride;
        let diff = ctx.pos - vec2f(core_data_at(b + DAB_POS_X), core_data_at(b + DAB_POS_Y));
        let r = max(core_data_at(b + DAB_RADIUS), 1e-6);
        let dist2 = dot(diff, diff);
        if (dist2 >= r * r) { continue; }
        let d = sqrt(dist2) / r;
        let hardness = core_data_at(b + DAB_HARDNESS);
        let w = clamp(core_data_at(b + DAB_FLOW), 0.0, 1.0) * (1.0 - smoothstep(hardness, 1.0, d));
        if (core_data_at(b + DAB_ERASE) > 0.5) { c = c * (1.0 - w); } else { c = c + (1.0 - c) * w; }
    }
    return c;
}
