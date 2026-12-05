#include "dehaze_common.wgsl"

// Guided filter stage 1 (horizontal mean of g, t, g*g, g*t).
@compute @workgroup_size(8, 8)
fn main(@builtin(global_invocation_id) id: vec3u) {
    let dims = textureDimensions(core_out);
    if (id.x >= dims.x || id.y >= dims.y) { return; }
    let r = dehaze_guide_radius();
    textureStore(core_out, vec2i(id.xy), dehaze_box_1d(tex_dz_gf_in, vec2i(id.xy), vec2i(1, 0), r));
}
