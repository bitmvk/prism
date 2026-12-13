#include "range_safe.wgsl"
fn guided_moments_at(px: vec2i) -> vec4f {
    let guide = range_safe(textureLoad(core_input, px, 0).r);
    let gpos = (vec2f(px + core_globals.origin) + 0.5) * p.analysis_px_per_render_px;
    let m = range_safe(core_load(tex_mask, vec2i(floor(gpos))).r);
    return vec4f(guide, m, guide * guide, guide * m);
}

@compute @workgroup_size(8, 8)
fn main(@builtin(global_invocation_id) id: vec3u) {
    let dims = textureDimensions(core_out);
    if (id.x >= dims.x || id.y >= dims.y) { return; }
    let px = vec2i(id.xy);
    let last = vec2i(textureDimensions(core_input)) - 1;
    var acc = vec4f(0.0);
    for (var dx = -p.radius; dx <= p.radius; dx++) {
        acc += guided_moments_at(clamp(px + vec2i(dx, 0), vec2i(0), last));
    }
    textureStore(core_out, px, acc / f32(2 * p.radius + 1));
}
