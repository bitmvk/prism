fn is_outside(px: vec2i) -> bool {
    return any(px < vec2i(0)) || any(px >= vec2i(textureDimensions(tex_across)));
}

fn across_at(px: vec2i) -> vec4f {
    if (is_outside(px)) { return vec4f(0.0); }
    return textureLoad(tex_across, px, 0);
}

@compute @workgroup_size(8, 8)
fn main(@builtin(global_invocation_id) id: vec3u) {
    let dims = textureDimensions(core_out);
    if (id.x >= dims.x || id.y >= dims.y) { return; }
    let px = vec2i(id.xy);
    var sum = vec4f(0.0);
    for (var k = -p.taps_per_side; k <= p.taps_per_side; k++) {
        sum += across_at(px + vec2i(0, k * p.step_px));
    }
    textureStore(core_out, px, sum);
}
