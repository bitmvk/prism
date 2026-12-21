const darkest_light_told_apart: f32 = 0.0009765625;

fn blur_reach() -> i32 { return i32(ceil(p.sigma_px * 3.0)); }

fn blur_falloff(offset: i32) -> f32 {
    return exp(-f32(offset * offset) / (2.0 * p.sigma_px * p.sigma_px));
}

fn blur_weights_total() -> f32 {
    var total = 1.0;
    for (var i = 1; i <= blur_reach(); i++) { total += 2.0 * blur_falloff(i); }
    return total;
}

fn light_stops(rgb: vec3f) -> f32 {
    return log2(max(core_luminance(rgb), 0.0) + darkest_light_told_apart);
}
