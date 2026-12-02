#include "common.wgsl"

@compute @workgroup_size(8, 8)
fn main(@builtin(global_invocation_id) id: vec3u) {
    let dims = textureDimensions(core_out);
    if (id.x >= dims.x || id.y >= dims.y || at_full_size()) { return; }
    let s = lo_sigma();
    let r = taps(s);
    var acc = 0.0;
    var ws = 0.0;
    for (var i = -r; i <= r; i++) {
        let w = exp(-f32(i * i) / (2.0 * s * s));
        acc += core_load(tex_lo_h, vec2i(id.xy) + vec2i(0, i)).r * w;
        ws += w;
    }
    textureStore(core_out, vec2i(id.xy), vec4f(acc / ws, 0.0, 0.0, 1.0));
}
