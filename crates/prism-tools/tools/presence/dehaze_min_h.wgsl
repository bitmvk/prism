#include "dehaze_common.wgsl"

// Horizontal 1D min filter of the normalized dark channel (preserves guide in .y).
@compute @workgroup_size(8, 8)
fn main(@builtin(global_invocation_id) id: vec3u) {
    let dims = textureDimensions(core_out);
    if (id.x >= dims.x || id.y >= dims.y) { return; }
    let px = vec2i(id.xy);
    let r = dehaze_min_radius();
    var m = 1.0;
    for (var i = -r; i <= r; i++) {
        m = min(m, core_load(tex_dz_down, px + vec2i(i, 0)).x);
    }
    let guide = core_load(tex_dz_down, px).y;
    textureStore(core_out, px, vec4f(m, guide, 0.0, 1.0));
}
