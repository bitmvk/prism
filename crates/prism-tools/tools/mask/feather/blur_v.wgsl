#include "common.wgsl"

@compute @workgroup_size(8, 8)
fn main(@builtin(global_invocation_id) id: vec3u) {
    let dims = textureDimensions(core_out);
    if (id.x >= dims.x || id.y >= dims.y) { return; }
    if (!at_full_size()) {
        let p = (vec2f(id.xy) + 0.5) / 8.0 - 0.5;
        let i = vec2i(floor(p));
        let f = p - floor(p);
        let a = mix(core_load(tex_lo_v, i).r, core_load(tex_lo_v, i + vec2i(1, 0)).r, f.x);
        let b = mix(core_load(tex_lo_v, i + vec2i(0, 1)).r, core_load(tex_lo_v, i + vec2i(1, 1)).r, f.x);
        textureStore(core_out, vec2i(id.xy), vec4f(mix(a, b, f.y), 0.0, 0.0, 1.0));
        return;
    }
    let px = vec2i(id.xy);
    textureStore(core_out, px, vec4f(gaussian_1d(tex_h, px, vec2i(0, 1), sigma()), 0.0, 0.0, 1.0));
}
