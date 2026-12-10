const MAX_REACH = 48.0;
const SIGMA_SPACE_TEXELS = 1.0;
const SIGMA_RANGE_PERCEPTUAL_RGB = 0.06;

fn guide(px: vec2i) -> vec3f {
    let c = clamp(core_load(core_input, px).rgb, vec3f(0.0), vec3f(1.0));
    let colour_not_luma_so_equal_brightness_hue_edges_count = c;
    let gamma_spreads_shadows_as_the_model_and_eye_see_them = 1.0 / 2.2;
    return pow(colour_not_luma_so_equal_brightness_hue_edges_count, vec3f(gamma_spreads_shadows_as_the_model_and_eye_see_them));
}

fn texel_guide(c: vec2f, texel_px: vec2f) -> vec3f {
    let quarter_texel_so_one_noisy_pixel_does_not_decide = 0.25 * texel_px;
    let q = quarter_texel_so_one_noisy_pixel_does_not_decide;
    var g = guide(vec2i(floor(c)));
    g += guide(vec2i(floor(c + vec2f(q.x, 0.0))));
    g += guide(vec2i(floor(c - vec2f(q.x, 0.0))));
    g += guide(vec2i(floor(c + vec2f(0.0, q.y))));
    g += guide(vec2i(floor(c - vec2f(0.0, q.y))));
    return g / 5.0;
}

const FEATHER_SIGMA_PER_RADIUS = 0.5;
const FEATHER_CUTOFF_SIGMAS = 3.0;
fn feather_sigma() -> f32 { return max(params.feather * FEATHER_SIGMA_PER_RADIUS, 0.01); }
fn feather_taps() -> i32 { return i32(ceil(feather_sigma() * FEATHER_CUTOFF_SIGMAS)); }
