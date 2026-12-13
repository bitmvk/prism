struct TextureBands {
    sigma_lo: f32,
    sigma_hi: f32,
    r_lo: i32,
    r_hi: i32,
    inv2_lo: f32,
    inv2_hi: f32,
}

fn texture_bands() -> TextureBands {
    let sigma_lo = max(core_source_px(1.5), 0.1);
    let sigma_hi = max(core_source_px(6.0), 0.4);
    return TextureBands(
        sigma_lo,
        sigma_hi,
        min(i32(ceil(sigma_lo * 3.0)), 16),
        min(i32(ceil(sigma_hi * 3.0)), 32),
        1.0 / (2.0 * sigma_lo * sigma_lo),
        1.0 / (2.0 * sigma_hi * sigma_hi),
    );
}
