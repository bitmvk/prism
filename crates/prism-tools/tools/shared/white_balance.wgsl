#include "core/cct.wgsl"
// Treats the scene light as (temperature, tint) and adapts it to the white the pixels were
// balanced for, `as_shot` (kelvin, tint): the scene light becomes neutral, and the as-shot
// light itself is an exact no-op. Tint is in Lightroom units (3000 × Δuv, positive = a
// greener light, so the image turns magenta).
fn apply_white_balance(px: vec4f, temperature: f32, tint: f32, as_shot: vec2f) -> vec4f {
    if (temperature == as_shot.x && tint == as_shot.y) { return px; }
    let from_white = core_cct_to_xy(temperature, -tint / 0.3);
    let to_white = core_cct_to_xy(as_shot.x, -as_shot.y / 0.3);
    return vec4f(core_adapt(px.rgb, from_white, to_white), px.a);
}
