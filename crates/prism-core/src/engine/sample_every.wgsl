@group(0) @binding(0) var source: texture_2d<f32>;
@group(0) @binding(1) var sampled: texture_storage_2d<rgba8unorm, write>;
@group(0) @binding(2) var<uniform> stride_then_whether_texels_hold_light: vec4u;

fn srgb_code(light: vec3f) -> vec3f {
    let lit = clamp(light, vec3f(0.0), vec3f(1.0));
    return select(1.055 * pow(lit, vec3f(1.0 / 2.4)) - 0.055, lit * 12.92, lit <= vec3f(0.0031308));
}

@compute @workgroup_size(8, 8)
fn main(@builtin(global_invocation_id) id: vec3u) {
    let size = textureDimensions(sampled);
    if (id.x >= size.x || id.y >= size.y) { return; }
    let texel = textureLoad(source, vec2i(id.xy * stride_then_whether_texels_hold_light.x), 0).rgb;
    let code = select(texel, srgb_code(texel), stride_then_whether_texels_hold_light.y != 0u);
    textureStore(sampled, vec2i(id.xy), vec4f(code, 1.0));
}
