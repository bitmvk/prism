#include "range_safe.wgsl"
@compute @workgroup_size(8, 8)
fn main(@builtin(global_invocation_id) id: vec3u) {
    let dims = textureDimensions(core_out);
    if (id.x >= dims.x || id.y >= dims.y) { return; }
    let px = vec2i(id.xy);
    var acc = vec2f(0.0);
    for (var dy = -p.radius; dy <= p.radius; dy++) {
        acc += core_load(core_input, px + vec2i(0, dy)).xy;
    }
    let mean_ab = acc / f32(2 * p.radius + 1);
    let guide = range_safe(textureLoad(tex_guide, px, 0).r);
    let q = range_safe(mean_ab.x * guide + mean_ab.y);
    textureStore(core_out, px, vec4f(q, 0.0, 0.0, 1.0));
}
