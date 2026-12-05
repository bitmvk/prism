#include "dehaze_common.wgsl"

// Guided filter stage 2 (vertical mean of linear coefficients a, b).
@compute @workgroup_size(8, 8)
fn main(@builtin(global_invocation_id) id: vec3u) {
    let dims = textureDimensions(core_out);
    if (id.x >= dims.x || id.y >= dims.y) { return; }
    let r = dehaze_guide_radius();
    textureStore(core_out, vec2i(id.xy), dehaze_box_1d(tex_dz_ab_h, vec2i(id.xy), vec2i(0, 1), r));
}
