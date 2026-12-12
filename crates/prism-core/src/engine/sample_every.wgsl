@group(0) @binding(0) var source: texture_2d<f32>;
@group(0) @binding(1) var sampled: texture_storage_2d<rgba8unorm, write>;
@group(0) @binding(2) var<uniform> stride: vec4u;

@compute @workgroup_size(8, 8)
fn main(@builtin(global_invocation_id) id: vec3u) {
    let size = textureDimensions(sampled);
    if (id.x >= size.x || id.y >= size.y) { return; }
    let texel = textureLoad(source, vec2i(id.xy * stride.x), 0);
    textureStore(sampled, vec2i(id.xy), vec4f(texel.rgb, 1.0));
}
