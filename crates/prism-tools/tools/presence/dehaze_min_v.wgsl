#include "dehaze_common.wgsl"

@compute @workgroup_size(8, 8)
fn main(@builtin(global_invocation_id) id: vec3u) {
    let dims = textureDimensions(core_out);
    if (id.x >= dims.x || id.y >= dims.y) { return; }
    let px = vec2i(id.xy);
    let r = dehaze_min_radius();
    let here = core_load(tex_dz_min_h, px);
    var dark = min(1.0, here.x);
    for (var i = 1; i <= r; i++) {
        dark = min(dark, min(core_load(tex_dz_min_h, px + vec2i(0, i)).x, core_load(tex_dz_min_h, px - vec2i(0, i)).x));
    }
    let g = here.y;
    let s = params.presence.dehaze / 100.0;
    let omega = select(0.85, 0.92 * s, s > 0.0);
    let t_raw = clamp(1.0 - omega * dark, 0.05, 1.0);
    textureStore(core_out, px, vec4f(g, t_raw, g * g, g * t_raw));
}
