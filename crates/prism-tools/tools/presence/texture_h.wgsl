#include "texture_common.wgsl"

const TEXTURE_ROW = TEXTURE_GROUP_W + 2 * TEXTURE_MAX_R_HI;
var<workgroup> evs: array<f32, 640>;

fn ev_at(px: vec2i) -> f32 {
    let l = max(core_luminance(core_load(tex_s1, px).rgb), 1e-6);
    return log2(l / 0.18);
}

@compute @workgroup_size(16, 8)
fn main(
    @builtin(global_invocation_id) id: vec3u,
    @builtin(local_invocation_id) lid: vec3u,
    @builtin(workgroup_id) group: vec3u,
) {
    let b = texture_bands();
    let local = vec2i(lid.xy);
    texture_share_weights(b, local.y * TEXTURE_GROUP_W + local.x);
    let r = b.r_hi;
    let corner = vec2i(group.xy) * vec2i(TEXTURE_GROUP_W, TEXTURE_GROUP_H) - vec2i(r, 0);
    for (var x = local.x; x < TEXTURE_GROUP_W + 2 * r; x += TEXTURE_GROUP_W) {
        evs[local.y * TEXTURE_ROW + x] = ev_at(corner + vec2i(x, local.y));
    }
    workgroupBarrier();
    let dims = textureDimensions(core_out);
    if (id.x >= dims.x || id.y >= dims.y) { return; }
    let c = local.y * TEXTURE_ROW + local.x + r;
    let ev0 = evs[c];
    var acc_lo = ev0;
    var ws_lo = 1.0;
    var acc_hi = ev0;
    var ws_hi = 1.0;
    for (var i = 1; i <= r; i++) {
        let pair = evs[c + i] + evs[c - i];
        let wl = texture_weight_lo[i];
        let wh = texture_weight_hi[i];
        acc_lo += pair * wl;
        ws_lo += 2.0 * wl;
        acc_hi += pair * wh;
        ws_hi += 2.0 * wh;
    }
    textureStore(core_out, vec2i(id.xy), vec4f(acc_lo / ws_lo, acc_hi / ws_hi, 0.0, 1.0));
}
