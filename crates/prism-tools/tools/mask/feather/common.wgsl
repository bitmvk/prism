const MAX_TAPS = 64;
fn sigma() -> f32 { return max(params.radius * 0.5, 0.01); }
fn taps(s: f32) -> i32 { return i32(ceil(s * 3.0)); }
fn at_full_size() -> bool { return taps(sigma()) <= MAX_TAPS; }
fn lo_sigma() -> f32 { return sqrt(max(sigma() * sigma() - 16.0, 1.0)) / 8.0; }
