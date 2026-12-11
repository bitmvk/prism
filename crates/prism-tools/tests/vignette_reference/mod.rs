pub fn falloff_at(k: [f32; 3], r: f32) -> f32 {
    let r2 = r * r;
    1.0 + r2 * (k[0] + r2 * (k[1] + r2 * k[2]))
}
