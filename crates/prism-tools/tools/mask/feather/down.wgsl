#include "common.wgsl"

@compute @workgroup_size(8, 8)
fn main(@builtin(global_invocation_id) id: vec3u) {
    let dims = textureDimensions(core_out);
    if (id.x >= dims.x || id.y >= dims.y || at_full_size()) { return; }
    var acc = 0.0;
    for (var y = 0; y < 8; y++) {
        for (var x = 0; x < 8; x++) {
            acc += core_load(core_mask, vec2i(id.xy) * 8 + vec2i(x, y)).r;
        }
    }
    textureStore(core_out, vec2i(id.xy), vec4f(acc / 64.0, 0.0, 0.0, 1.0));
}
