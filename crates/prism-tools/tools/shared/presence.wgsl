#include "core/oklab.wgsl"
fn apply_presence(px: vec4f, vibrance: f32, saturation: f32) -> vec4f {
    if (vibrance == 0.0 && saturation == 0.0) { return px; }
    var lch = core_to_oklch(px.rgb);
    let vib = vibrance / 100.0 * (1.0 - smoothstep(0.0, 0.2, lch.y));
    lch.y = max(lch.y * (1.0 + saturation / 100.0) * (1.0 + vib), 0.0);
    return vec4f(core_from_oklch(lch), px.a);
}
