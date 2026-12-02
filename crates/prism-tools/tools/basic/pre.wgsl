#include "shared/white_balance.wgsl"
#include "shared/exposure.wgsl"
#include "shared/levels.wgsl"
#include "shared/tone.wgsl"

// Pre-effect pixel stage (WB -> Exposure -> Levels -> Tone) when any spatial effect is active.
@compute @workgroup_size(8, 8)
fn main(@builtin(global_invocation_id) id: vec3u) {
    let dims = textureDimensions(core_out);
    if (id.x >= dims.x || id.y >= dims.y) { return; }
    let px = vec2i(id.xy);
    var c = textureLoad(core_input, px, 0);
    c = apply_white_balance(c, params.color.temperature, params.color.tint);
    c = apply_exposure(c, params.light.exposure);
    c = apply_levels(c, params.light.black_point, params.light.white_point);
    c = apply_tone(
        c,
        params.light.contrast,
        params.light.highlights,
        params.light.shadows,
        params.light.whites,
        params.light.blacks,
    );
    textureStore(core_out, px, c);
}
