#include "core/oklab.wgsl"
#include "core/srgb.wgsl"
// The four channel curves act on sRGB-encoded values in 0..1; values above 1 pass through.
fn channel(v: f32, c: CoreCurve, m: CoreCurve) -> f32 {
    if (v > 1.0 || v < 0.0) { return v; }
    let e = core_encode_srgb(vec3f(v)).x;
    return core_decode_srgb(vec3f(core_curve(c, core_curve(m, e)))).x;
}

// Hue curves are keyed on OKLCH hue in 0..1 turns. A flat curve at 0.5 is the neutral.
fn hue_x(lch: vec3f) -> f32 { return fract(lch.z / 360.0); }

fn apply(px: vec4f, ctx: PixelCtx, p: Params) -> vec4f {
    var lch = core_to_oklch(vec3f(
        channel(px.r, p.red, p.master),
        channel(px.g, p.green, p.master),
        channel(px.b, p.blue, p.master),
    ));

    // Luminance: moves OKLab L only. a/b keep their direction (hue) and magnitude (chroma).
    if (lch.x >= 0.0 && lch.x <= 1.0) {
        lch.x = core_curve(p.luminance, lch.x);
    }

    // Lum vs Sat: chroma multiplier as a function of the (post-Luminance) L.
    let lum_sat = 2.0 * core_curve(p.lum_sat, clamp(lch.x, 0.0, 1.0));

    // All three hue curves read the pixel's own hue, before Hue vs Hue moves it, so editing
    // one tab never retargets another.
    let hx = hue_x(lch);
    let hue_shift = (core_curve(p.hue_hue, hx) - 0.5) * 360.0;
    let hue_sat = 2.0 * core_curve(p.hue_sat, hx);
    let hue_lum = 2.0 * core_curve(p.hue_lum, hx);

    // A near-neutral pixel has no meaningful hue: fade Hue vs Lum out rather than darkening
    // greys with the red segment's value.
    let chroma_weight = clamp(lch.y / 0.02, 0.0, 1.0);

    lch.z = fract((lch.z + hue_shift) / 360.0) * 360.0;
    lch.y = max(lch.y * lum_sat * hue_sat, 0.0);
    lch.x = max(lch.x * mix(1.0, hue_lum, chroma_weight), 0.0);
    return vec4f(core_from_oklch(lch), px.a);
}
