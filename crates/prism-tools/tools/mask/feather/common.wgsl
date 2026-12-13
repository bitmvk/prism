const MAX_TAPS = 64;
fn sigma() -> f32 { return max(params.radius * 0.5, 0.01); }
fn taps(s: f32) -> i32 { return i32(ceil(s * 3.0)); }
fn at_full_size() -> bool { return taps(sigma()) <= MAX_TAPS; }
fn lo_sigma() -> f32 { return sqrt(max(sigma() * sigma() - 16.0, 1.0)) / 8.0; }

fn gaussian_1d(src: texture_2d<f32>, px: vec2i, dir: vec2i, s: f32) -> f32 {
    let r = taps(s);
    let inv_two_sigma2 = 1.0 / (2.0 * s * s);
    var acc = core_load(src, px).r;
    var ws = 1.0;
    for (var i = 1; i <= r; i++) {
        let w = exp(-f32(i * i) * inv_two_sigma2);
        acc += (core_load(src, px + dir * i).r + core_load(src, px - dir * i).r) * w;
        ws += 2.0 * w;
    }
    return acc / ws;
}
