#include "common.wgsl"

@compute @workgroup_size(8, 8)
fn main(@builtin(global_invocation_id) id: vec3u) {
    let dims = textureDimensions(core_out);
    if (id.x >= dims.x || id.y >= dims.y || at_full_size()) { return; }
    let px = vec2i(id.xy);
    textureStore(core_out, px, vec4f(gaussian_1d(tex_lo_h, px, vec2i(0, 1), lo_sigma()), 0.0, 0.0, 1.0));
}
