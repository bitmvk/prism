#include "shared/clarity.wgsl"

@compute @workgroup_size(8, 8)
fn main(@builtin(global_invocation_id) id: vec3u) {
    let dims = textureDimensions(core_out);
    if (id.x >= dims.x || id.y >= dims.y) { return; }
    let px = vec2i(id.xy);
    let c = textureLoad(tex_s2, px, 0);
    textureStore(core_out, px, clarity_combine(c, tex_cl_blur, px, params.presence.clarity));
}
