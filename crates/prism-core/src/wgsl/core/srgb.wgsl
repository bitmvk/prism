// `#include "core/srgb.wgsl"`: linear sRGB / Rec.709 primaries and the sRGB transfer curve.

// Working space ↔ linear sRGB / Rec.709 (D65), for tools with sRGB conventions (.cube LUTs).
fn core_to_srgb_linear(rgb: vec3f) -> vec3f {
    return core_to_xyz(rgb) * mat3x3f(
        vec3f(3.2404542, -1.5371385, -0.4985314),
        vec3f(-0.9692660, 1.8760108, 0.0415560),
        vec3f(0.0556434, -0.2040259, 1.0572252));
}
fn core_from_srgb_linear(rgb: vec3f) -> vec3f {
    return core_from_xyz(rgb * mat3x3f(
        vec3f(0.4124564, 0.3575761, 0.1804375),
        vec3f(0.2126729, 0.7151522, 0.0721750),
        vec3f(0.0193339, 0.1191920, 0.9503041)));
}

// The sRGB transfer curve (encode: linear → display values).
fn core_encode_srgb(x: vec3f) -> vec3f {
    return select(1.055 * pow(max(x, vec3f(0.0)), vec3f(1.0 / 2.4)) - 0.055, x * 12.92, x <= vec3f(0.0031308));
}
fn core_decode_srgb(x: vec3f) -> vec3f {
    return select(pow((max(x, vec3f(0.0)) + 0.055) / 1.055, vec3f(2.4)), x / 12.92, x <= vec3f(0.04045));
}
