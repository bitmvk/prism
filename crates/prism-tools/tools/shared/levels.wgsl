// Levels-style input clipping points, in scene-referred working space.
//
// `black_point` maps to 0 and `white_point` maps to 1, linearly in between. Both are
// percentages of the working-space linear 0..1 range (0 % = 0.0, 100 % = 1.0). Values
// below the black point are clipped to 0. Values above the white point are not clamped:
// the tone stage still sees the highlight headroom it needs (and a black-point-only edit
// must not clip highlights that a later Highlights/Whites slider could recover).
//
// Defaults are 0 and 100: an exact no-op. A closed or inverted gap (black >= white) is
// widened so the division stays finite; callers also document this in the tool schema.
fn apply_levels(px: vec4f, black_point: f32, white_point: f32) -> vec4f {
    if (black_point == 0.0 && white_point == 100.0) { return px; }
    let lo = black_point / 100.0;
    let hi = white_point / 100.0;
    let gap = max(hi - lo, 1e-3);
    return vec4f(max((px.rgb - vec3f(lo)) / gap, vec3f(0.0)), px.a);
}
