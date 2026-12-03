// Treats the scene light as (temperature, tint) and adapts it to the neutral 6500 K default.
fn apply_white_balance(px: vec4f, temperature: f32, tint: f32) -> vec4f {
    if (temperature == 6500.0 && tint == 0.0) { return px; }
    let from_white = core_cct_to_xy(temperature, tint);
    let to_white = core_cct_to_xy(6500.0, 0.0);
    return vec4f(core_adapt(px.rgb, from_white, to_white), px.a);
}
