@compute @workgroup_size(8, 8)
fn main(@builtin(global_invocation_id) id: vec3u) {
    let dims = textureDimensions(core_out);
    if (id.x >= dims.x || id.y >= dims.y) { return; }
    let s = core_load(core_input, vec2i(id.xy) + core_globals.origin - core_globals.input_origin);
    var m = clamp(s.r, 0.0, 1.0);
    if (p.invert != 0u) { m = 1.0 - m; }
    let is_geometry_fill = s.g > 0.5;
    if (is_geometry_fill) { m = 0.0; }
    textureStore(core_out, vec2i(id.xy), vec4f(m, 0.0, 0.0, 1.0));
}
