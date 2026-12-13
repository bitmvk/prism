#include "common.wgsl"

@compute @workgroup_size(8, 8)
fn main(@builtin(global_invocation_id) id: vec3u) {
    let dims = textureDimensions(core_out);
    if (id.x >= dims.x || id.y >= dims.y) { return; }
    let px = vec2i(id.xy);
    let soft = feather_1d(tex_feather_h, px, vec2i(0, 1));
    textureStore(core_out, px, vec4f(shift_and_contrast(soft), 0.0, 0.0, 1.0));
}
