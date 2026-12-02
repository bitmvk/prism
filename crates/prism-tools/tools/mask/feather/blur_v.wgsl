#include "common.wgsl"

@compute @workgroup_size(8, 8)
fn main(@builtin(global_invocation_id) id: vec3u) {
    let dims = textureDimensions(core_out);
    if (id.x >= dims.x || id.y >= dims.y) { return; }
    if (!at_full_size()) {
        // Tiles start at multiples of 8 px, so 1/8 size px line up across tiles.
        let p = (vec2f(id.xy) + 0.5) / 8.0 - 0.5;
        let i = vec2i(floor(p));
        let f = p - floor(p);
        let a = mix(core_load(tex_lo_v, i).r, core_load(tex_lo_v, i + vec2i(1, 0)).r, f.x);
        let b = mix(core_load(tex_lo_v, i + vec2i(0, 1)).r, core_load(tex_lo_v, i + vec2i(1, 1)).r, f.x);
        textureStore(core_out, vec2i(id.xy), vec4f(mix(a, b, f.y), 0.0, 0.0, 1.0));
        return;
    }
    let s = sigma();
    let r = taps(s);
    var acc = 0.0;
    var ws = 0.0;
    for (var i = -r; i <= r; i++) {
        let w = exp(-f32(i * i) / (2.0 * s * s));
        acc += core_load(tex_h, vec2i(id.xy) + vec2i(0, i)).r * w;
        ws += w;
    }
    textureStore(core_out, vec2i(id.xy), vec4f(acc / ws, 0.0, 0.0, 1.0));
}
