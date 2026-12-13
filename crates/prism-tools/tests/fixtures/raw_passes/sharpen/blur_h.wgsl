@compute @workgroup_size(8, 8)
fn main(@builtin(global_invocation_id) id: vec3u) {
    let dims = textureDimensions(core_out);
    if (id.x >= dims.x || id.y >= dims.y) { return; }
    let sigma = max(params.radius, 0.3);
    let r = min(i32(ceil(sigma * 3.0)), 24);
    var acc = vec3f(0.0);
    var ws = 0.0;
    for (var i = -r; i <= r; i++) {
        let w = exp(-f32(i * i) / (2.0 * sigma * sigma));
        acc += core_load(core_input, vec2i(id.xy) + vec2i(i, 0)).rgb * w;
        ws += w;
    }
    textureStore(core_out, vec2i(id.xy), vec4f(core_luminance(acc / ws), 0.0, 0.0, 1.0));
}
