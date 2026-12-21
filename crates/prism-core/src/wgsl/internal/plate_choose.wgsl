const NOTHING_SELECTED: f32 = 1e-6;

@compute @workgroup_size(8, 8)
fn main(@builtin(global_invocation_id) id: vec3u) {
    let dims = textureDimensions(core_out);
    if (id.x >= dims.x || id.y >= dims.y) { return; }
    let px = vec2i(id.xy);
    let photo = textureLoad(core_input, px, 0);
    let alpha = clamp(textureLoad(tex_matte, px, 0).r, 0.0, 1.0);
    var fore_selected = textureLoad(tex_selects_fore, px, 0).r;
    var back_selected = textureLoad(tex_selects_back, px, 0).r;
    if (p.invert != 0u) {
        fore_selected = 1.0 - fore_selected;
        back_selected = 1.0 - back_selected;
    }
    let fore_light = alpha * fore_selected;
    let back_light = (1.0 - alpha) * back_selected;
    let selected = fore_light + back_light;
    if (selected <= NOTHING_SELECTED) {
        textureStore(core_out, px, photo);
        return;
    }
    let fore_off_the_photo = textureLoad(tex_fore, px, 0).rgb - photo.rgb;
    let back_off_the_photo = textureLoad(tex_back, px, 0).rgb - photo.rgb;
    let off = (fore_light * fore_off_the_photo + back_light * back_off_the_photo) / selected;
    textureStore(core_out, px, vec4f(photo.rgb + off, photo.a));
}
