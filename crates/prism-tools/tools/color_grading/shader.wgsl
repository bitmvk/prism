#include "core/oklab.wgsl"
#include "core/srgb.wgsl"
fn hue_srgb(hue: f32) -> vec3f {
    let away = abs(fract((vec3f(hue) - vec3f(0.0, 120.0, 240.0)) / 360.0 + 0.5) - 0.5) * 6.0;
    let near1 = max(1.0 - abs(away - 1.0) * 4.0, vec3f(0.0));
    let near2 = max(1.0 - abs(away - 2.0) * 4.0, vec3f(0.0));
    let ramp = clamp(2.0 - away, vec3f(0.0), vec3f(1.0));
    return ramp + (near2 * near2 * near2 - near1 * near1 * near1) / 24.0;
}

fn tint(w: CoreWheel) -> vec2f {
    if (w.sat == 0.0) { return vec2f(0.0); }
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
