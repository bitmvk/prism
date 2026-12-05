// Dual-sigma horizontal Gaussian blur of log2 luminance around middle gray (0.18).
// Small sigma (1.5 source px) removes pixel-scale noise; large sigma (6.0 source px)
// bounds the band-pass so low frequencies and broad halos stay untouched.
@compute @workgroup_size(8, 8)
fn main(@builtin(global_invocation_id) id: vec3u) {
    let dims = textureDimensions(core_out);
    if (id.x >= dims.x || id.y >= dims.y) { return; }
    let px = vec2i(id.xy);
    let sigma_lo = max(core_source_px(1.5), 0.1);
    let sigma_hi = max(core_source_px(6.0), 0.4);
    let r_lo = min(i32(ceil(sigma_lo * 3.0)), 16);
    let r_hi = min(i32(ceil(sigma_hi * 3.0)), 32);
    let inv2_lo = 1.0 / (2.0 * sigma_lo * sigma_lo);
    let inv2_hi = 1.0 / (2.0 * sigma_hi * sigma_hi);
    var acc_lo = 0.0;
    var ws_lo = 0.0;
    var acc_hi = 0.0;
    var ws_hi = 0.0;
    for (var i = -r_hi; i <= r_hi; i++) {
        let l = max(core_luminance(core_load(tex_s1, px + vec2i(i, 0)).rgb), 1e-6);
        let ev = log2(l / 0.18);
        let d2 = f32(i * i);
        let wh = exp(-d2 * inv2_hi);
        acc_hi += ev * wh;
        ws_hi += wh;
        if (abs(i) <= r_lo) {
            let wl = exp(-d2 * inv2_lo);
            acc_lo += ev * wl;
            ws_lo += wl;
        }
    }
    textureStore(core_out, px, vec4f(acc_lo / ws_lo, acc_hi / ws_hi, 0.0, 1.0));
}
