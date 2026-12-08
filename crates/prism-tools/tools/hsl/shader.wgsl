#include "core/oklab.wgsl"
// Band centers in Oklch hue degrees.
const CENTERS = array<f32, 8>(25.0, 55.0, 100.0, 140.0, 195.0, 255.0, 295.0, 340.0);

fn hue_dist(a: f32, b: f32) -> f32 {
    let d = abs(a - b) % 360.0;
    return min(d, 360.0 - d);
}

fn apply(px: vec4f, ctx: PixelCtx, p: Params) -> vec4f {
    var lch = core_to_oklch(px.rgb);
    var hue = 0.0;
    var sat = 0.0;
    var lum = 0.0;
    var wsum = 0.0;
    for (var i = 0u; i < min(p.bands.count, 8u); i++) {
        let w = max(0.0, 1.0 - hue_dist(lch.z, CENTERS[i]) / 50.0);
        let base = p.bands.offset + i * p.bands.stride;
        hue += w * core_data_at(base);
        sat += w * core_data_at(base + 1u);
        lum += w * core_data_at(base + 2u);
        wsum += w;
    }
    if (wsum <= 0.0 || (hue == 0.0 && sat == 0.0 && lum == 0.0)) { return px; }
    let k = 1.0 / wsum;
    let chroma_w = clamp(lch.y / 0.1, 0.0, 1.0);
    lch.z = lch.z + hue * k * 0.3;
    lch.y = max(lch.y * (1.0 + sat * k / 100.0), 0.0);
    lch.x = lch.x * (1.0 + lum * k / 100.0 * 0.3 * chroma_w);
    return vec4f(core_from_oklch(lch), px.a);
}
