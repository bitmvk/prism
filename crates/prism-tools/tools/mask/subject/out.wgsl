// Shift edge, then edge contrast; both keep 0 and 1 where they are, so the flat inside and
// outside of the selection never change.
fn run(ctx: PassCtx, p: Params, soft: texture_2d<f32>) -> f32 {
    var m = clamp(textureLoad(soft, ctx.px, 0).r, 0.0, 1.0);
    // A gamma across the soft edge: +100 lifts its midpoint to 0.5^(1/4) (grow), -100
    // drops it to 0.5^4 (shrink).
    m = pow(m, exp2(-p.shift / 50.0));
    // Levels around the middle: at 100 the edge is 2 % of its former width.
    let lo = 0.49 * p.contrast / 100.0;
    return clamp((m - lo) / (1.0 - 2.0 * lo), 0.0, 1.0);
}
