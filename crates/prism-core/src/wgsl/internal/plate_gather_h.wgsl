#include "generated/plate_side.wgsl"

fn is_outside(px: vec2i) -> bool {
    return any(px < vec2i(0)) || any(px >= vec2i(textureDimensions(core_input)));
}

fn light_of_the_side_at(px: vec2i) -> vec4f {
    if (is_outside(px)) { return vec4f(0.0); }
    var share = clamp(textureLoad(tex_matte, px, 0).r, 0.0, 1.0);
    if (p.side == PLATE_BACK) { share = 1.0 - share; }
    return vec4f(textureLoad(tex_estimate, px, 0).rgb * share, share);
}

@compute @workgroup_size(8, 8)
fn main(@builtin(global_invocation_id) id: vec3u) {
    let dims = textureDimensions(core_out);
    if (id.x >= dims.x || id.y >= dims.y) { return; }
    let px = vec2i(id.xy);
    var sum = vec4f(0.0);
    for (var k = -p.taps_per_side; k <= p.taps_per_side; k++) {
        sum += light_of_the_side_at(px + vec2i(k * p.step_px, 0));
    }
    textureStore(core_out, px, sum);
}
