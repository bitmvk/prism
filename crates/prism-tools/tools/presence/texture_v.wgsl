#include "texture_common.wgsl"

var<workgroup> bands_h: array<vec2f, 1152>;

@compute @workgroup_size(16, 8)
fn main(
    @builtin(global_invocation_id) id: vec3u,
    @builtin(local_invocation_id) lid: vec3u,
    @builtin(workgroup_id) group: vec3u,
) {
    let amt = params.presence.texture / 100.0;
    let px = vec2i(id.xy);
    let dims = textureDimensions(core_out);
    let inside = id.x < dims.x && id.y < dims.y;
    if (amt == 0.0) {
        if (inside) { textureStore(core_out, px, textureLoad(tex_s1, px, 0)); }
        return;
    }
    let b = texture_bands();
    let local = vec2i(lid.xy);
    texture_share_weights(b, local.y * TEXTURE_GROUP_W + local.x);
    let r = b.r_hi;
    let corner = vec2i(group.xy) * vec2i(TEXTURE_GROUP_W, TEXTURE_GROUP_H) - vec2i(0, r);
    for (var y = local.y; y < TEXTURE_GROUP_H + 2 * r; y += TEXTURE_GROUP_H) {
        bands_h[y * TEXTURE_GROUP_W + local.x] = core_load(tex_tex_h, corner + vec2i(local.x, y)).xy;
    }
    workgroupBarrier();
    if (!inside) { return; }
    let k = (local.y + r) * TEXTURE_GROUP_W + local.x;
    let s0 = bands_h[k];
    var acc_lo = s0.x;
    var ws_lo = 1.0;
    var acc_hi = s0.y;
    var ws_hi = 1.0;
    for (var i = 1; i <= r; i++) {
        let pair = bands_h[k + i * TEXTURE_GROUP_W] + bands_h[k - i * TEXTURE_GROUP_W];
        let wl = texture_weight_lo[i];
        let wh = texture_weight_hi[i];
        acc_lo += pair.x * wl;
        ws_lo += 2.0 * wl;
        acc_hi += pair.y * wh;
        ws_hi += 2.0 * wh;
    }
    let c = textureLoad(tex_s1, px, 0);
    let l = max(core_luminance(c.rgb), 1e-6);
    let ev = log2(l / 0.18);
    let mid = 1.0 - smoothstep(1.5, 4.0, abs(ev));
    let band = acc_lo / ws_lo - acc_hi / ws_hi;
    let gain = select(amt, amt * 1.2, amt >= 0.0);
    let delta = clamp(gain * band, -2.0, 2.0) * mid;
    textureStore(core_out, px, vec4f(c.rgb * exp2(delta), c.a));
}
