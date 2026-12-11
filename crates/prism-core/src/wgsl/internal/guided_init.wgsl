#include "range_safe.wgsl"
@compute @workgroup_size(8, 8)
fn main(@builtin(global_invocation_id) id: vec3u) {
    let dims = textureDimensions(core_out);
    if (id.x >= dims.x || id.y >= dims.y) { return; }
    let px = vec2i(id.xy);
    let guide = range_safe(textureLoad(core_input, px, 0).r);
    let gpos = (vec2f(px + core_globals.origin) + 0.5) * p.analysis_px_per_render_px;
    let i0 = vec2i(floor(gpos));
    let m = range_safe(core_load(tex_mask, i0).r);
    textureStore(core_out, px, vec4f(guide, m, guide * guide, guide * m));
}
