// Joint bilateral upsampling (Kopf et al. 2007) of the model's low-resolution mask, with
// the photo as the guide: each pixel averages the nearby mask texels, weighted by distance
// and by how alike the photo is at the pixel and at each texel. A pixel on one side of an
// edge in the photo takes its value from texels on that side, so the mask's edge lands on
// the photo's edge instead of staying a blurred step a texel or two wide.

// Furthest a texel center may be from the pixel, in render px. The halo callback in
// src/ai_mask.rs reserves this (plus the guide's spread) around each tile.
const MAX_REACH = 48.0;
// Spatial falloff, in mask texels.
const SIGMA_SPACE = 1.0;
// Range falloff, as a distance between guide colours (perceptual RGB 0..1).
const SIGMA_RANGE = 0.06;

// The guide: the photo's colour, perceptual (gamma 1/2.2), which spreads shadow detail the
// way the model and the eye see it. Colour rather than luma, so a subject as bright as
// its background but a different hue still has an edge.
fn guide(px: vec2i) -> vec3f {
    let c = clamp(core_load(core_input, px).rgb, vec3f(0.0), vec3f(1.0));
    return pow(c, vec3f(1.0 / 2.2));
}

// The guide around a texel center (tile px), averaged over 5 points a quarter texel apart
// so a single noisy pixel does not decide the texel.
fn texel_guide(c: vec2f, texel_px: vec2f) -> vec3f {
    let q = 0.25 * texel_px;
    var g = guide(vec2i(floor(c)));
    g += guide(vec2i(floor(c + vec2f(q.x, 0.0))));
    g += guide(vec2i(floor(c - vec2f(q.x, 0.0))));
    g += guide(vec2i(floor(c + vec2f(0.0, q.y))));
    g += guide(vec2i(floor(c - vec2f(0.0, q.y))));
    return g / 5.0;
}

// Feather: a Gaussian of sigma = radius / 2 (render px), cut off at 3 sigma.
fn feather_sigma() -> f32 { return max(params.feather * 0.5, 0.01); }
fn feather_taps() -> i32 { return i32(ceil(feather_sigma() * 3.0)); }
