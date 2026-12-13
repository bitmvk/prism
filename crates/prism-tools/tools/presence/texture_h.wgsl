#include "texture_common.wgsl"

fn ev_at(px: vec2i) -> f32 {
    let l = max(core_luminance(core_load(tex_s1, px).rgb), 1e-6);
    return log2(l / 0.18);
}

@compute @workgroup_size(8, 8)
fn main(@builtin(global_invocation_id) id: vec3u) {
    let dims = textureDimensions(core_out);
    if (id.x >= dims.x || id.y >= dims.y) { return; }
    let px = vec2i(id.xy);
    let b = texture_bands();
    let ev0 = ev_at(px);
    var acc_lo = ev0;
    var ws_lo = 1.0;
    var acc_hi = ev0;
    var ws_hi = 1.0;
    for (var i = 1; i <= b.r_hi; i++) {
        let pair = ev_at(px + vec2i(i, 0)) + ev_at(px - vec2i(i, 0));
        let d2 = f32(i * i);
        let wh = exp(-d2 * b.inv2_hi);
        acc_hi += pair * wh;
        ws_hi += 2.0 * wh;
        if (i <= b.r_lo) {
            let wl = exp(-d2 * b.inv2_lo);
            acc_lo += pair * wl;
            ws_lo += 2.0 * wl;
        }
    }
    textureStore(core_out, px, vec4f(acc_lo / ws_lo, acc_hi / ws_hi, 0.0, 1.0));
}
