fn value_of(code: u32) -> f32 {
    return p.value_of_each_code[code / 4u][code % 4u];
}

@compute @workgroup_size(8, 8)
fn main(@builtin(global_invocation_id) id: vec3u) {
    let dims = textureDimensions(core_out);
    if (id.x >= dims.x || id.y >= dims.y) { return; }
    let px = vec2i(id.xy);
    let texel = textureLoad(core_input, px, 0);
    let code = vec3u(round(texel.rgb * core_internal_largest_code));
    let linear = vec3f(value_of(code.r), value_of(code.g), value_of(code.b));
    textureStore(core_out, px, vec4f(linear, texel.a));
}
