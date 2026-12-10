fn apply(px: vec4f, ctx: PixelCtx, p: Params) -> vec4f {
    let max_stops_darker = 2.0;
    let half_diagonal_of_unit_frame = 0.70710678;
    let centre_to_corner_01 = distance(ctx.pos / ctx.frame, vec2f(0.5)) / half_diagonal_of_unit_frame;
    let edge = smoothstep(1.0 - p.size / 100.0, 1.0, centre_to_corner_01);
    var subject = 0.0;
    if p.subject != 0u {
        subject = core_sample_frame(blob_subject, ctx.pos, ctx.frame).r;
    }
    let w = edge * (1.0 - subject);
    return vec4f(px.rgb * exp2(-p.amount / 100.0 * max_stops_darker * w), px.a);
}
