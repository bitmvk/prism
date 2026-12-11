@compute @workgroup_size(8, 8)
fn main(@builtin(global_invocation_id) id: vec3u) {
    let dims = textureDimensions(core_out);
    if (id.x >= dims.x || id.y >= dims.y) { return; }
    let px = vec2i(id.xy);
    var acc = vec4f(0.0);
    for (var dy = -p.radius; dy <= p.radius; dy++) {
        acc += core_load(core_input, px + vec2i(0, dy));
    }
    let mean = acc / f32(2 * p.radius + 1);
    let var_i = max(mean.z - mean.x * mean.x, 0.0);
    let cov_ip = mean.w - mean.x * mean.y;
    let a = cov_ip / (var_i + p.eps);
    let b = mean.y - a * mean.x;
    textureStore(core_out, px, vec4f(a, b, 0.0, 0.0));
}
