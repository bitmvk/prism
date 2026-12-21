@compute @workgroup_size(8, 8)
fn main(@builtin(global_invocation_id) id: vec3u) {
    let dims = textureDimensions(core_out);
    if (id.x >= dims.x || id.y >= dims.y) { return; }
    let px = vec2i(id.xy);
    let half_width = core_source_px(28.0) / 4.0;
    let r = i32(ceil(half_width + 0.5));
    var sum = vec4f(0.0);
    var ws = 0.0;
    for (var i = -r; i <= r; i++) {
        let w = clamp(half_width + 0.5 - f32(abs(i)), 0.0, 1.0);
        sum += core_load(tex_cl_lines, px + vec2i(i, 0)) * w;
        ws += w;
    }
    textureStore(core_out, px, sum / ws);
}
