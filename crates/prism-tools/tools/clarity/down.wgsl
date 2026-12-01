#include "shared/clarity.wgsl"

// Box-average the input into the quarter-resolution texture.
@compute @workgroup_size(8, 8)
fn main(@builtin(global_invocation_id) id: vec3u) {
    let dims = textureDimensions(core_out);
    if (id.x >= dims.x || id.y >= dims.y) { return; }
    textureStore(core_out, vec2i(id.xy), clarity_downsample(core_input, dims, id.xy));
}
