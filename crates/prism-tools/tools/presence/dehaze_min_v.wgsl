#include "dehaze_common.wgsl"

// Vertical 1D min filter -> raw transmission t = 1 - omega * dark, packed with guide for
// the guided filter: (g, t, g*g, g*t).
@compute @workgroup_size(8, 8)
fn main(@builtin(global_invocation_id) id: vec3u) {
    let dims = textureDimensions(core_out);
    if (id.x >= dims.x || id.y >= dims.y) { return; }
    let px = vec2i(id.xy);
    let r = dehaze_min_radius();
    var dark = 1.0;
    for (var i = -r; i <= r; i++) {
        dark = min(dark, core_load(tex_dz_min_h, px + vec2i(0, i)).x);
    }
    let g = core_load(tex_dz_min_h, px).y;
    let s = params.presence.dehaze / 100.0;
    let omega = select(0.85, 0.92 * s, s > 0.0);
    let t_raw = clamp(1.0 - omega * dark, 0.05, 1.0);
    textureStore(core_out, px, vec4f(g, t_raw, g * g, g * t_raw));
}
