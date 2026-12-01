// Dual-sigma vertical Gaussian blur completing the 2D Difference-of-Gaussians band-pass.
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
        let s = core_load(tex_tex_h, px + vec2i(0, i));
        let d2 = f32(i * i);
        let wh = exp(-d2 * inv2_hi);
        acc_hi += s.y * wh;
        ws_hi += wh;
        if (abs(i) <= r_lo) {
            let wl = exp(-d2 * inv2_lo);
            acc_lo += s.x * wl;
            ws_lo += wl;
        }
    }
    textureStore(core_out, px, vec4f(acc_lo / ws_lo, acc_hi / ws_hi, 0.0, 1.0));
}
