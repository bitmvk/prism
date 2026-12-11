@vertex
fn vs(@builtin(vertex_index) i: u32) -> @builtin(position) vec4f {
    let uv = vec2f(f32((i << 1u) & 2u), f32(i & 2u));
    return vec4f(uv * 2.0 - 1.0, 0.0, 1.0);
}

@fragment
fn fs(@builtin(position) pos: vec4f) -> @location(0) vec4f {
    let coverage = clamp(core_load(core_input, vec2i(pos.xy) + o.origin).r, 0.0, 1.0);
    return vec4f(o.color, coverage * o.opacity);
}
