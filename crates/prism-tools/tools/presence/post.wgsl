#include "shared/presence.wgsl"

// Post-effect Presence stage (Vibrance + Saturation) when any spatial effect is active.
@compute @workgroup_size(8, 8)
fn main(@builtin(global_invocation_id) id: vec3u) {
    let dims = textureDimensions(core_out);
    if (id.x >= dims.x || id.y >= dims.y) { return; }
    let px = vec2i(id.xy);
    let c = textureLoad(tex_s3, px, 0);
    textureStore(core_out, px, apply_presence(c, params.presence.vibrance, params.presence.saturation));
}
