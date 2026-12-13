#include "texture_common.wgsl"

fn texture_blur_v(px: vec2i) -> vec2f {
    let b = texture_bands();
    let s0 = core_load(tex_tex_h, px).xy;
    var acc_lo = s0.x;
    var ws_lo = 1.0;
    var acc_hi = s0.y;
    var ws_hi = 1.0;
    for (var i = 1; i <= b.r_hi; i++) {
        let pair = core_load(tex_tex_h, px + vec2i(0, i)).xy + core_load(tex_tex_h, px - vec2i(0, i)).xy;
        let d2 = f32(i * i);
        let wh = exp(-d2 * b.inv2_hi);
        acc_hi += pair.y * wh;
        ws_hi += 2.0 * wh;
        if (i <= b.r_lo) {
            let wl = exp(-d2 * b.inv2_lo);
            acc_lo += pair.x * wl;
            ws_lo += 2.0 * wl;
        }
    }
    return vec2f(acc_lo / ws_lo, acc_hi / ws_hi);
}

@compute @workgroup_size(8, 8)
fn main(@builtin(global_invocation_id) id: vec3u) {
    let dims = textureDimensions(core_out);
    if (id.x >= dims.x || id.y >= dims.y) { return; }
    let px = vec2i(id.xy);
    let c = textureLoad(tex_s1, px, 0);
    let amt = params.presence.texture / 100.0;
    if (amt == 0.0) {
        textureStore(core_out, px, c);
        return;
    }
    let l = max(core_luminance(c.rgb), 1e-6);
    let ev = log2(l / 0.18);
    let mid = 1.0 - smoothstep(1.5, 4.0, abs(ev));
    let blur = texture_blur_v(px);
    let band = blur.x - blur.y;
    let gain = select(amt, amt * 1.2, amt >= 0.0);
    let delta = clamp(gain * band, -2.0, 2.0) * mid;
    textureStore(core_out, px, vec4f(c.rgb * exp2(delta), c.a));
}
