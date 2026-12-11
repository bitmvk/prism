@compute @workgroup_size(8, 8)
fn main(@builtin(global_invocation_id) id: vec3u) {
    let dims = textureDimensions(core_out);
    if (id.x >= dims.x || id.y >= dims.y) { return; }
    let px = vec2i(id.xy);
    var m = textureLoad(tex_mask, px, 0).r;
    if (p.invert != 0u) { m = 1.0 - m; }
    m = clamp(m * p.opacity, 0.0, 1.0);
    textureStore(core_out, px, mix(textureLoad(core_input, px, 0), textureLoad(tex_inner, px, 0), m));
}
