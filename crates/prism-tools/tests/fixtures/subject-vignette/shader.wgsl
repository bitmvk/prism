// Subject Vignette: up to 2 stops darker towards the corners, except on the subject (the
// baked `subject` blob, 1 on the subject). Before the bake the whole frame is vignetted.
fn apply(px: vec4f, ctx: PixelCtx, p: Params) -> vec4f {
    // 0 at the frame's centre, 1 at its corners.
    let d = distance(ctx.pos / ctx.frame, vec2f(0.5)) / 0.70710678;
    let edge = smoothstep(1.0 - p.size / 100.0, 1.0, d);
    var subject = 0.0;
    if p.subject != 0u {
        subject = core_sample_frame(blob_subject, ctx.pos, ctx.frame).r;
    }
    let w = edge * (1.0 - subject);
    return vec4f(px.rgb * exp2(-p.amount / 100.0 * 2.0 * w), px.a);
}
