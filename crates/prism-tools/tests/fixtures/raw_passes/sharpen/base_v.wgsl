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
        sum += core_load(tex_across, px + vec2i(0, i)).r * w;
        ws += w;
    }
    let here = log2(max(core_luminance(textureLoad(core_input, px, 0).rgb), 0.0) + 1.0 / 1024.0);
    textureStore(core_out, px, vec4f(here, sum / ws, 0.0, 1.0));
}
