#include "output_sharpen_kernel.wgsl"
@compute @workgroup_size(8, 8)
fn main(@builtin(global_invocation_id) id: vec3u) {
    let dims = textureDimensions(core_out);
    if (id.x >= dims.x || id.y >= dims.y) { return; }
    let px = vec2i(id.xy);
    var sum = light_stops(textureLoad(core_input, px, 0).rgb);
    for (var i = 1; i <= blur_reach(); i++) {
        let left = light_stops(core_load(core_input, px - vec2i(i, 0)).rgb);
        let right = light_stops(core_load(core_input, px + vec2i(i, 0)).rgb);
        sum += (left + right) * blur_falloff(i);
    }
    textureStore(core_out, px, vec4f(sum / blur_weights_total(), 0.0, 0.0, 1.0));
}
