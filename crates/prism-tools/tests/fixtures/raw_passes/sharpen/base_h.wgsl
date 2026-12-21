fn level(px: vec2i) -> f32 {
    return log2(max(core_luminance(core_load(core_input, px).rgb), 0.0) + 1.0 / 1024.0);
}

@compute @workgroup_size(8, 8)
fn main(@builtin(global_invocation_id) id: vec3u) {
    let dims = textureDimensions(core_out);
    if (id.x >= dims.x || id.y >= dims.y) { return; }
    let px = vec2i(id.xy);
    let r = i32(ceil(params.radius * 3.0));
    var sum = 0.0;
    var ws = 0.0;
    for (var i = -r; i <= r; i++) {
        let w = exp(-f32(i * i) / (2.0 * params.radius * params.radius));
        sum += level(px + vec2i(i, 0)) * w;
        ws += w;
    }
    textureStore(core_out, px, vec4f(sum / ws, 0.0, 0.0, 1.0));
}
