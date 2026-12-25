fn core_smootherstep(edge0: f32, edge1: f32, x: f32) -> f32 {
    if (edge1 <= edge0) { return select(0.0, 1.0, x >= edge1); }
    let t = clamp((x - edge0) / (edge1 - edge0), 0.0, 1.0);
    return t * t * t * (t * (6.0 * t - 15.0) + 10.0);
}

fn core_fade_out(t: f32) -> f32 {
    return 1.0 - core_smootherstep(0.0, 1.0, t);
}
