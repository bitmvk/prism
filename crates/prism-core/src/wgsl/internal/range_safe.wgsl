fn range_safe(v: f32) -> f32 { return select(0.0, clamp(v, 0.0, 1.0), v == v); }
