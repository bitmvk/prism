#include "generated/plate_side.wgsl"

const NO_SHARE_NEARBY: f32 = 1e-6;

fn mean_or_the_photo(gathered: vec4f, photo: vec3f) -> vec3f {
    if (gathered.a <= NO_SHARE_NEARBY) { return photo; }
    return gathered.rgb / gathered.a;
}

@compute @workgroup_size(8, 8)
fn main(@builtin(global_invocation_id) id: vec3u) {
    let dims = textureDimensions(core_out);
    if (id.x >= dims.x || id.y >= dims.y) { return; }
    let px = vec2i(id.xy);
    let photo = textureLoad(core_input, px, 0);
    let alpha = clamp(textureLoad(tex_matte, px, 0).r, 0.0, 1.0);
    let fore_off_the_photo = mean_or_the_photo(textureLoad(tex_fore, px, 0), photo.rgb) - photo.rgb;
    let back_off_the_photo = mean_or_the_photo(textureLoad(tex_back, px, 0), photo.rgb) - photo.rgb;
    let mixed = alpha * (1.0 - alpha);
    let fore_share = alpha;
    let back_share = 1.0 - alpha;
    var off = fore_off_the_photo * (1.0 - fore_share * fore_share) - mixed * back_off_the_photo;
    if (p.side == PLATE_BACK) {
        off = back_off_the_photo * (1.0 - back_share * back_share) - mixed * fore_off_the_photo;
    }
    textureStore(core_out, px, vec4f(photo.rgb + off, photo.a));
}
