const MAX_REACH = 48.0;
const SIGMA_SPACE_TEXELS = 1.0;
const SIGMA_RANGE_PERCEPTUAL_RGB = 0.06;

fn perceptual_guide(px: vec2i) -> vec3f {
    let c = clamp(core_load(core_input, px).rgb, vec3f(0.0), vec3f(1.0));
    let inv_gamma = 1.0 / 2.2;
    return pow(c, vec3f(inv_gamma));
}

fn texel_guide(guide: texture_2d<f32>, c: vec2f, texel_px: vec2f) -> vec3f {
    let q = 0.25 * texel_px;
    var g = core_load(guide, vec2i(floor(c))).rgb;
    g += core_load(guide, vec2i(floor(c + vec2f(q.x, 0.0)))).rgb;
    g += core_load(guide, vec2i(floor(c - vec2f(q.x, 0.0)))).rgb;
    g += core_load(guide, vec2i(floor(c + vec2f(0.0, q.y)))).rgb;
    g += core_load(guide, vec2i(floor(c - vec2f(0.0, q.y)))).rgb;
    return g / 5.0;
}

const FEATHER_SIGMA_PER_RADIUS = 0.5;
const FEATHER_CUTOFF_SIGMAS = 3.0;
fn feather_sigma() -> f32 { return max(params.feather * FEATHER_SIGMA_PER_RADIUS, 0.01); }
fn feather_taps() -> i32 { return i32(ceil(feather_sigma() * FEATHER_CUTOFF_SIGMAS)); }
fn feather_passes_run() -> bool { return params.feather != 0.0; }

fn shift_and_contrast(soft: f32) -> f32 {
    let m = pow(clamp(soft, 0.0, 1.0), exp2(-params.shift / 50.0));
    let lo = 0.49 * params.contrast / 100.0;
    return clamp((m - lo) / (1.0 - 2.0 * lo), 0.0, 1.0);
}

fn feather_1d(src: texture_2d<f32>, px: vec2i, dir: vec2i) -> f32 {
    let s = feather_sigma();
    let r = feather_taps();
    let inv_two_sigma2 = 1.0 / (2.0 * s * s);
    var acc = core_load(src, px).r;
    var ws = 1.0;
    for (var i = 1; i <= r; i++) {
        let w = exp(-f32(i * i) * inv_two_sigma2);
        acc += (core_load(src, px + dir * i).r + core_load(src, px - dir * i).r) * w;
        ws += 2.0 * w;
    }
    return acc / ws;
}
