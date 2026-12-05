#include "dehaze_common.wgsl"

// Quarter-res downsample: min normalized dark channel and mean perceptual luminance guide.
@compute @workgroup_size(8, 8)
fn main(@builtin(global_invocation_id) id: vec3u) {
    let dims = textureDimensions(core_out);
    if (id.x >= dims.x || id.y >= dims.y) { return; }
    let air = max(core_probe().rgb, vec3f(1e-4));
    let ratio = vec2f(textureDimensions(core_input)) / vec2f(dims);
    let x0 = vec2i(floor(vec2f(id.xy) * ratio));
    let x1 = max(vec2i(ceil((vec2f(id.xy) + 1.0) * ratio)), x0 + 1);
    var dark_min = 1.0;
    var guide_acc = 0.0;
    var n = 0.0;
    for (var y = x0.y; y < x1.y; y++) {
        for (var x = x0.x; x < x1.x; x++) {
            let rgb = core_load(core_input, vec2i(x, y)).rgb;
            let norm = rgb / air;
            let d = clamp(min(norm.r, min(norm.g, norm.b)), 0.0, 1.0);
            dark_min = min(dark_min, d);
            guide_acc += dehaze_guide(rgb);
            n += 1.0;
        }
    }
    textureStore(core_out, vec2i(id.xy), vec4f(dark_min, guide_acc / n, 0.0, 1.0));
}
