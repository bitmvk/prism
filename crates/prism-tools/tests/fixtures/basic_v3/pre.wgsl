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
    c = apply_white_balance(c, params.white_balance.temperature, params.white_balance.tint);
    c = apply_exposure(c, params.tone.exposure);
    c = apply_levels(c, params.levels.black_point, params.levels.white_point);
    c = apply_tone(
        c,
        params.tone.contrast,
        params.tone.highlights,
        params.tone.shadows,
        params.tone.whites,
        params.tone.blacks,
    );
    textureStore(core_out, px, c);
}
