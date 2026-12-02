// Gaussian of sigma = radius / 2, cut off at 3 sigma. Up to MAX_TAPS px from the center it
// runs at full resolution; a wider one runs on a 1/8 size mask (down, lo_h, lo_v), which is
// smooth enough at that width to be interpolated back.
const MAX_TAPS = 64;
fn sigma() -> f32 { return max(params.radius * 0.5, 0.01); }
fn taps(s: f32) -> i32 { return i32(ceil(s * 3.0)); }
fn at_full_size() -> bool { return taps(sigma()) <= MAX_TAPS; }
// Sigma in 1/8 size px, without the blur of the 8 px average (variance 63/12) and of the
// interpolation (variance 64/6 on average).
fn lo_sigma() -> f32 { return sqrt(max(sigma() * sigma() - 16.0, 1.0)) / 8.0; }
