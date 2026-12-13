fn core_to_srgb_linear(rgb: vec3f) -> vec3f {
    return core_globals.to_srgb_linear * rgb;
}
fn core_from_srgb_linear(rgb: vec3f) -> vec3f {
    return core_globals.from_srgb_linear * rgb;
}

fn core_encode_srgb(x: vec3f) -> vec3f {
    return select(1.055 * pow(max(x, vec3f(0.0)), vec3f(1.0 / 2.4)) - 0.055, x * 12.92, x <= vec3f(0.0031308));
}
fn core_decode_srgb(x: vec3f) -> vec3f {
    return select(pow((max(x, vec3f(0.0)) + 0.055) / 1.055, vec3f(2.4)), x / 12.92, x <= vec3f(0.04045));
}
fn core_encode_srgb_f32(x: f32) -> f32 {
    return select(1.055 * pow(max(x, 0.0), 1.0 / 2.4) - 0.055, x * 12.92, x <= 0.0031308);
}
fn core_decode_srgb_f32(x: f32) -> f32 {
    return select(pow((max(x, 0.0) + 0.055) / 1.055, 2.4), x / 12.92, x <= 0.04045);
}
