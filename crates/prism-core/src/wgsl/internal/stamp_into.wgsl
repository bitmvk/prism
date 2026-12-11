@compute @workgroup_size(8, 8)
fn main(@builtin(global_invocation_id) id: vec3u) {
    if (id.x >= core_globals.render_size.x || id.y >= core_globals.render_size.y) { return; }
    let px = vec2i(id.xy);
    textureStore(core_out, px + p.write_to, core_load(core_input, px + p.read_from));
}
