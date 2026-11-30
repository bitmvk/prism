// Box-average the input into the quarter-resolution texture.
@compute @workgroup_size(8, 8)
fn main(@builtin(global_invocation_id) id: vec3u) {
    let dims = textureDimensions(core_out);
    if (id.x >= dims.x || id.y >= dims.y) { return; }
    let ratio = vec2f(textureDimensions(core_input)) / vec2f(dims);
    let x0 = vec2i(floor(vec2f(id.xy) * ratio));
    let x1 = max(vec2i(ceil((vec2f(id.xy) + 1.0) * ratio)), x0 + 1);
    var acc = vec4f(0.0);
    var n = 0.0;
    for (var y = x0.y; y < x1.y; y++) {
        for (var x = x0.x; x < x1.x; x++) {
            acc += core_load(core_input, vec2i(x, y));
            n += 1.0;
        }
    }
    textureStore(core_out, vec2i(id.xy), acc / n);
}
