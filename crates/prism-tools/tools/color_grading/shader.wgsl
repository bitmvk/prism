#include "core/oklab.wgsl"
#include "core/srgb.wgsl"
// The fully saturated sRGB colour at a wheel hue: the HSV ramp with its corner every 60 degrees
// rounded (a triangular average over +/-15 degrees). The app draws its colour wheel from the same
// function and prism-tools' v1 migration has a CPU copy, so all three must change together.
fn hue_srgb(hue: f32) -> vec3f {
    // Each channel's distance from its peak (0, 120, 240 degrees) in 60-degree sectors, 0..3.
    // The plain ramp has its corners at distances 1 and 2.
    let away = abs(fract((vec3f(hue) - vec3f(0.0, 120.0, 240.0)) / 360.0 + 0.5) - 0.5) * 6.0;
    let near1 = max(1.0 - abs(away - 1.0) * 4.0, vec3f(0.0));
    let near2 = max(1.0 - abs(away - 2.0) * 4.0, vec3f(0.0));
    let ramp = clamp(2.0 - away, vec3f(0.0), vec3f(1.0));
    return ramp + (near2 * near2 * near2 - near1 * near1 * near1) / 24.0;
}

// A wheel's `hue` is an HSV hue in degrees (0 red, 60 yellow, 120 green, 240 blue), the angle on
// the app's colour wheel. The tint moves OKLab a/b toward the OKLab hue of the wheel's saturated
// colour there; `sat` alone sets the strength.
fn tint(w: CoreWheel) -> vec2f {
    let lab = core_to_oklab(core_from_srgb_linear(core_decode_srgb(hue_srgb(w.hue))));
    return normalize(lab.yz) * w.sat * 0.1;
}

fn apply(px: vec4f, ctx: PixelCtx, p: Params) -> vec4f {
    let s = p.shadows;
    let m = p.midtones;
    let h = p.highlights;
    let g = p.global;
    if (s.sat == 0.0 && m.sat == 0.0 && h.sat == 0.0 && g.sat == 0.0
        && s.lum == 0.0 && m.lum == 0.0 && h.lum == 0.0 && g.lum == 0.0) { return px; }
    var lab = core_to_oklab(px.rgb);
    let t = clamp(lab.x + p.balance / 200.0, 0.0, 1.0);
    let ws = (1.0 - t) * (1.0 - t);
    let wh = t * t;
    let wm = max(1.0 - ws - wh, 0.0);
    lab = vec3f(lab.x, lab.yz + ws * tint(s) + wm * tint(m) + wh * tint(h) + tint(g));
    lab.x = lab.x * (1.0 + 0.5 * (ws * s.lum + wm * m.lum + wh * h.lum + g.lum));
    return vec4f(core_from_oklab(lab), px.a);
}
