#include "core/oklab.wgsl"
fn apply_presence(px: vec4f, vibrance: f32, saturation: f32) -> vec4f {
    if (vibrance == 0.0 && saturation == 0.0) { return px; }
    var lab = core_to_oklab(px.rgb);
    let chroma = length(lab.yz);
    let vib = vibrance / 100.0 * (1.0 - smoothstep(0.0, 0.2, chroma));
    let new_chroma = max(chroma * (1.0 + saturation / 100.0) * (1.0 + vib), 0.0);
    if (chroma > 0.0) { lab = vec3f(lab.x, lab.yz * (new_chroma / chroma)); }
    return vec4f(core_from_oklab(lab), px.a);
}
