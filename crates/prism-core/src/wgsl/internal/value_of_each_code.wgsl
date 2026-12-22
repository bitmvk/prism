fn value_of(code: u32) -> f32 {
    return p.value_of_each_code[code / 4u][code % 4u];
}

fn linear_texel_of_codes(texel: vec4f) -> vec4f {
    let code = vec3u(round(texel.rgb * core_internal_largest_code));
    return vec4f(value_of(code.r), value_of(code.g), value_of(code.b), texel.a);
}
