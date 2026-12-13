struct TextureBands {
    sigma_lo: f32,
    sigma_hi: f32,
    r_lo: i32,
    r_hi: i32,
    inv2_lo: f32,
    inv2_hi: f32,
}

const TEXTURE_MAX_R_LO = 16;
const TEXTURE_MAX_R_HI = 32;
const TEXTURE_GROUP_W = 16;
const TEXTURE_GROUP_H = 8;

fn texture_bands() -> TextureBands {
    let sigma_lo = max(core_source_px(1.5), 0.1);
    let sigma_hi = max(core_source_px(6.0), 0.4);
    return TextureBands(
        sigma_lo,
        sigma_hi,
        min(i32(ceil(sigma_lo * 3.0)), TEXTURE_MAX_R_LO),
        min(i32(ceil(sigma_hi * 3.0)), TEXTURE_MAX_R_HI),
        1.0 / (2.0 * sigma_lo * sigma_lo),
        1.0 / (2.0 * sigma_hi * sigma_hi),
    );
}

var<workgroup> texture_weight_lo: array<f32, 33>;
var<workgroup> texture_weight_hi: array<f32, 33>;

fn texture_share_weights(b: TextureBands, tap: i32) {
    if (tap <= b.r_hi) {
        let d2 = f32(tap * tap);
        texture_weight_hi[tap] = exp(-d2 * b.inv2_hi);
        texture_weight_lo[tap] = select(0.0, exp(-d2 * b.inv2_lo), tap <= b.r_lo);
    }
}
