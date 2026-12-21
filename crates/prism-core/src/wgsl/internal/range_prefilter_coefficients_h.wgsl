#include "range_prefilter_box.wgsl"

@compute @workgroup_size(8, 8)
fn main(@builtin(global_invocation_id) id: vec3u) {
    let dims = textureDimensions(core_out);
    if (id.x >= dims.x || id.y >= dims.y) { return; }
    let px = vec2i(id.xy);
    var acc = vec4f(0.0);
    for (var dx = -p.radius; dx <= p.radius; dx++) {
        acc += core_load(core_input, px + vec2i(dx, 0));
    }
    textureStore(core_out, px, acc / box_taps());
}
