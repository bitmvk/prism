#include "dehaze_common.wgsl"

// Guided filter stage 1 (vertical mean) -> linear coefficients (a, b).
@compute @workgroup_size(8, 8)
fn main(@builtin(global_invocation_id) id: vec3u) {
    let dims = textureDimensions(core_out);
    if (id.x >= dims.x || id.y >= dims.y) { return; }
    let r = dehaze_guide_radius();
    let m = dehaze_box_1d(tex_dz_gf1_h, vec2i(id.xy), vec2i(0, 1), r);
    let var_g = max(m.z - m.x * m.x, 0.0);
    let cov_gp = m.w - m.x * m.y;
    let eps = 1e-3;
    let a = cov_gp / (var_g + eps);
    let b = m.y - a * m.x;
    textureStore(core_out, vec2i(id.xy), vec4f(a, b, 0.0, 1.0));
}
