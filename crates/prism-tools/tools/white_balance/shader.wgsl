// Treats the scene light as (temperature, tint) and adapts it to the neutral default.
fn apply(px: vec4f, ctx: PixelCtx, p: Params) -> vec4f {
    let from_white = core_cct_to_xy(p.temperature, p.tint);
    let to_white = core_cct_to_xy(6500.0, 0.0);
    return vec4f(core_adapt(px.rgb, from_white, to_white), px.a);
}
