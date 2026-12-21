@group(0) @binding(0) var finer: texture_2d<f32>;
@group(0) @binding(1) var box_of_four: sampler;

struct Corner {
    @builtin(position) position: vec4f,
    @location(0) uv: vec2f,
}

@vertex fn vs(@builtin(vertex_index) i: u32) -> Corner {
    let uv = vec2f(f32((i << 1u) & 2u), f32(i & 2u));
    return Corner(vec4f(uv.x * 2.0 - 1.0, 1.0 - uv.y * 2.0, 0.0, 1.0), uv);
}

@fragment fn fs(c: Corner) -> @location(0) vec4f {
    return textureSampleLevel(finer, box_of_four, c.uv, 0.0);
}
