#include "dehaze_common.wgsl"

@compute @workgroup_size(8, 8)
fn main(@builtin(global_invocation_id) id: vec3u) {
    let dims = textureDimensions(core_out);
    if (id.x >= dims.x || id.y >= dims.y) { return; }
    let px = vec2i(id.xy);
    let r = dehaze_min_radius();
    let here = core_load(tex_dz_down, px);
    var m = min(1.0, here.x);
    for (var i = 1; i <= r; i++) {
        m = min(m, min(core_load(tex_dz_down, px + vec2i(i, 0)).x, core_load(tex_dz_down, px - vec2i(i, 0)).x));
    }
    let guide = here.y;
    textureStore(core_out, px, vec4f(m, guide, 0.0, 1.0));
}
