#include "generated/combine.wgsl"

@compute @workgroup_size(8, 8)
fn main(@builtin(global_invocation_id) id: vec3u) {
    let dims = textureDimensions(core_out);
    if (id.x >= dims.x || id.y >= dims.y) { return; }
    let px = vec2i(id.xy);
    var a = 0.0;
    if (p.has_layers_before != 0u) { a = textureLoad(tex_a, px, 0).r; }
    var b = clamp(textureLoad(tex_b, px, 0).r, 0.0, 1.0);
    if (p.invert != 0u) { b = 1.0 - b; }
    let density = clamp(p.density, 0.0, 1.0);
    let dense = b * density;
    var r = a + dense - a * dense;
    if (p.mode == COMBINE_SUBTRACT) { r = a * (1.0 - dense); }
    if (p.mode == COMBINE_INTERSECT) { r = a * mix(1.0, b, density); }
    textureStore(core_out, px, vec4f(clamp(r, 0.0, 1.0), 0.0, 0.0, 1.0));
}
