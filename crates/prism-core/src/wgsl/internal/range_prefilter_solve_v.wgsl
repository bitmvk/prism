#include "range_prefilter_box.wgsl"

@compute @workgroup_size(8, 8)
fn main(@builtin(global_invocation_id) id: vec3u) {
    let dims = textureDimensions(core_out);
    if (id.x >= dims.x || id.y >= dims.y) { return; }
    let px = vec2i(id.xy);
    var acc = vec4f(0.0);
    for (var dy = -p.radius; dy <= p.radius; dy++) {
        acc += core_load(core_input, px + vec2i(0, dy));
    }
    let mean = acc / box_taps();
    let spread = max(mean.w - dot(mean.xyz, mean.xyz), 0.0);
    let gain = spread / (spread + p.eps);
    textureStore(core_out, px, vec4f(gain, (1.0 - gain) * mean.xyz));
}
