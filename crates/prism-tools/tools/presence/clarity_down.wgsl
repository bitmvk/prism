#include "shared/clarity.wgsl"

@compute @workgroup_size(8, 8)
fn main(@builtin(global_invocation_id) id: vec3u) {
    let dims = textureDimensions(core_out);
    if (id.x >= dims.x || id.y >= dims.y) { return; }
    textureStore(core_out, vec2i(id.xy), clarity_downsample(tex_s2, dims, id.xy));
}
