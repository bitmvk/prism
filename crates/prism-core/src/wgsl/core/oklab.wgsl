// `#include "core/oklab.wgsl"`: Oklab and its polar form Oklch, from the working space.

// Oklab via XYZ (D65).
fn core_to_oklab(rgb: vec3f) -> vec3f {
    let xyz = core_to_xyz(rgb);
    let lms = xyz * mat3x3f(
        vec3f(0.8189330101, 0.3618667424, -0.1288597137),
        vec3f(0.0329845436, 0.9293118715, 0.0361456387),
        vec3f(0.0482003018, 0.2643662691, 0.6338517070));
    let l = sign(lms) * pow(abs(lms), vec3f(1.0 / 3.0));
    return l * mat3x3f(
        vec3f(0.2104542553, 0.7936177850, -0.0040720468),
        vec3f(1.9779984951, -2.4285922050, 0.4505937099),
        vec3f(0.0259040371, 0.7827717662, -0.8086757660));
}

fn core_from_oklab(lab: vec3f) -> vec3f {
    let l = lab * mat3x3f(
        vec3f(1.0, 0.3963377774, 0.2158037573),
        vec3f(1.0, -0.1055613458, -0.0638541728),
        vec3f(1.0, -0.0894841775, -1.2914855480));
    let lms = l * l * l;
    let xyz = lms * mat3x3f(
        vec3f(1.2270138511, -0.5577999807, 0.2812561490),
        vec3f(-0.0405801784, 1.1122568696, -0.0716766787),
        vec3f(-0.0763812845, -0.4214819784, 1.5861632204));
    return core_from_xyz(xyz);
}

// LCh: L, chroma, hue in degrees 0..360.
fn core_to_oklch(rgb: vec3f) -> vec3f {
    let lab = core_to_oklab(rgb);
    let c = length(lab.yz);
    // atan2(0, 0) is undefined (and NaN on some mobile Vulkan drivers): a neutral has no
    // hue, so pin it to 0 instead of letting NaN propagate through the hue curves.
    var h = 0.0;
    if (c > 1e-8) {
        h = degrees(atan2(lab.z, lab.y));
        if (h < 0.0) { h += 360.0; }
    }
    return vec3f(lab.x, c, h);
}

fn core_from_oklch(lch: vec3f) -> vec3f {
    let h = radians(lch.z);
    return core_from_oklab(vec3f(lch.x, lch.y * cos(h), lch.y * sin(h)));
}
