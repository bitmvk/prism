@compute @workgroup_size(8, 8)
fn main(@builtin(global_invocation_id) id: vec3u) {
    let dims = textureDimensions(core_out);
    if (id.x >= dims.x || id.y >= dims.y) { return; }
    var m = clamp(textureLoad(tex_soft, vec2i(id.xy), 0).r, 0.0, 1.0);
    m = pow(m, exp2(-params.shift / 50.0));
    let lo = 0.49 * params.contrast / 100.0;
    m = clamp((m - lo) / (1.0 - 2.0 * lo), 0.0, 1.0);
    textureStore(core_out, vec2i(id.xy), vec4f(m, 0.0, 0.0, 1.0));
}
