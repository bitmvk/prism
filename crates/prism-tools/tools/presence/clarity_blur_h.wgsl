#include "shared/clarity.wgsl"

@compute @workgroup_size(8, 8)
fn main(@builtin(global_invocation_id) id: vec3u) {
    let dims = textureDimensions(core_out);
    if (id.x >= dims.x || id.y >= dims.y) { return; }
    let radius = core_source_px(40.0);
    textureStore(core_out, vec2i(id.xy), clarity_blur_1d(tex_cl_small, vec2i(id.xy), vec2i(1, 0), radius));
}
