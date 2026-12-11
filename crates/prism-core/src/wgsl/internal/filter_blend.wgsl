@compute @workgroup_size(8, 8)
fn main(@builtin(global_invocation_id) id: vec3u) {
    let dims = textureDimensions(core_out);
    if (id.x >= dims.x || id.y >= dims.y) { return; }
    let px = vec2i(id.xy);
    textureStore(core_out, px, core_internal_blend(textureLoad(core_input, px, 0), textureLoad(tex_result, px, 0), p.opacity, p.blend));
}
