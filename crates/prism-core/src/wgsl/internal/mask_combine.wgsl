#include "generated/combine.wgsl"

@compute @workgroup_size(8, 8)
fn main(@builtin(global_invocation_id) id: vec3u) {
    let dims = textureDimensions(core_out);
    if (id.x >= dims.x || id.y >= dims.y) { return; }
    let px = vec2i(id.xy);
    var a = 0.0;
    if (p.has_layers_before != 0u) { a = textureLoad(tex_a, px, 0).r; }
    var b = textureLoad(tex_b, px, 0).r;
    if (p.invert != 0u) { b = 1.0 - b; }
    b = clamp(b * p.density, 0.0, 1.0);
    let add = max(a, b);
    var r = add;
    if (p.mode == COMBINE_SUBTRACT) { r = a * (1.0 - b); }
    if (p.mode == COMBINE_INTERSECT) { r = a * b; }
    textureStore(core_out, px, vec4f(r, 0.0, 0.0, 1.0));
}
