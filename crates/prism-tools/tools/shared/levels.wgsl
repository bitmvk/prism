fn apply_levels(px: vec4f, black_point: f32, white_point: f32) -> vec4f {
    if (black_point == 0.0 && white_point == 100.0) { return px; }
    let lo = black_point / 100.0;
    let hi = white_point / 100.0;
    let gap = max(hi - lo, 1e-3);
    return vec4f(max((px.rgb - vec3f(lo)) / gap, vec3f(0.0)), px.a);
}
