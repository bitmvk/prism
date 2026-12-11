@compute @workgroup_size(8, 8)
fn main(@builtin(global_invocation_id) id: vec3u) {
    let dims = textureDimensions(core_out);
    if (id.x >= dims.x || id.y >= dims.y) { return; }
    let px = vec2i(id.xy);
    let v = textureLoad(core_input, px, 0).r * p.wb[core_cfa(px)];
    textureStore(core_out, px, vec4f(v, 0.0, 0.0, 1.0));
}
