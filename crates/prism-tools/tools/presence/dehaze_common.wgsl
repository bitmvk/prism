#include "core/srgb.wgsl"
// Shared parameters and helpers for the quarter-res dark-channel + fast guided-filter dehaze.
fn dehaze_min_radius() -> i32 {
    return clamp(i32(round(core_source_px(8.0) * 0.25)), 1, 12);
}

fn dehaze_guide_radius() -> i32 {
    return clamp(i32(round(core_source_px(20.0) * 0.25)), 2, 20);
}

// Perceptually encoded luminance guide in [0, 1] so shadow and highlight edges carry
// comparable variance in the guided filter.
fn dehaze_guide(rgb: vec3f) -> f32 {
    let l = clamp(core_luminance(rgb), 0.0, 1.0);
    return core_encode_srgb(vec3f(l)).r;
}

// Separable 1D box mean over [-r, +r] along `dir`.
fn dehaze_box_1d(src: texture_2d<f32>, px: vec2i, dir: vec2i, r: i32) -> vec4f {
    var acc = vec4f(0.0);
    for (var i = -r; i <= r; i++) {
        acc += core_load(src, px + dir * i);
    }
    return acc / f32(2 * r + 1);
}

// Tile-invariant bilinear sample of a quarter-resolution intermediate at full-res `px`.
// Tile origins and sizes are multiples of 8, so the scale ratio is exact 0.25 (power of two),
// avoiding tile-size-dependent rounding in `px -> pos -> uv`.
fn dehaze_sample_quarter(t: texture_2d<f32>, px: vec2i) -> vec4f {
    let p = (vec2f(px) + 0.5) * 0.25 - 0.5;
    let i = vec2i(floor(p));
    let f = p - floor(p);
    let a = mix(core_load(t, i), core_load(t, i + vec2i(1, 0)), f.x);
    let b = mix(core_load(t, i + vec2i(0, 1)), core_load(t, i + vec2i(1, 1)), f.x);
    return mix(a, b, f.y);
}
