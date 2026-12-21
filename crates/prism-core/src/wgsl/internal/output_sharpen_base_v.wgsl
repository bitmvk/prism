#include "output_sharpen_kernel.wgsl"
@compute @workgroup_size(8, 8)
fn main(@builtin(global_invocation_id) id: vec3u) {
    let dims = textureDimensions(core_out);
    if (id.x >= dims.x || id.y >= dims.y) { return; }
    let px = vec2i(id.xy);
    var sum = textureLoad(tex_across, px, 0).r;
    for (var i = 1; i <= blur_reach(); i++) {
        sum += (core_load(tex_across, px - vec2i(0, i)).r + core_load(tex_across, px + vec2i(0, i)).r) * blur_falloff(i);
    }
    let here = light_stops(textureLoad(core_input, px, 0).rgb);
    textureStore(core_out, px, vec4f(here, sum / blur_weights_total(), 0.0, 1.0));
}
