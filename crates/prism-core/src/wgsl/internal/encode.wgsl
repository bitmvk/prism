#include "generated/encode_transfer.wgsl"
#include "core/srgb.wgsl"
#include "core/oklab.wgsl"

@vertex
fn vs(@builtin(vertex_index) i: u32) -> @builtin(position) vec4f {
    let uv = vec2f(f32((i << 1u) & 2u), f32(i & 2u));
    return vec4f(uv * 2.0 - 1.0, 0.0, 1.0);
}

fn encode_pq(x: vec3f) -> vec3f {
    let p = pow(max(x, vec3f(0.0)), vec3f(0.1593017578125));
    return pow((0.8359375 + 18.8515625 * p) / (1.0 + 18.6875 * p), vec3f(78.84375));
}

const rec2020_luminance: vec3f = vec3f(0.2627, 0.6780, 0.0593);
const hlg_reference_screen_gamma: f32 = 1.2;

fn hlg_scene_light(shown_on_the_reference_screen: vec3f) -> vec3f {
    let shown = shown_on_the_reference_screen;
    let luminance = max(dot(shown, rec2020_luminance), smallest_divisor);
    return shown * pow(luminance, 1.0 / hlg_reference_screen_gamma - 1.0);
}

fn hlg(x: f32) -> f32 {
    if (x <= 1.0 / 12.0) { return sqrt(3.0 * x); }
    return 0.17883277 * log(12.0 * x - 0.28466892) + 0.55991073;
}

fn dither_noise(p: vec2u, seed: u32) -> f32 {
    var h = p.x * 1664525u + p.y * 22695477u + seed * 2654435761u;
    h ^= h >> 16u; h *= 2246822519u; h ^= h >> 13u; h *= 3266489917u; h ^= h >> 16u;
    return f32(h) / 4294967296.0;
}

const largest_encoded_light: f32 = 1e6;
const smallest_divisor: f32 = 1e-9;
const rounding_error_in_levels: f32 = 1.0 / 128.0;
const scene_hue_restored: f32 = 0.75;
const lightness_kept_past_the_peak: f32 = 0.5;

fn output_to_oklab(rgb: vec3f) -> vec3f { return core_internal_lms_to_oklab(e.output_to_oklab_lms * rgb); }
fn oklab_to_output(lab: vec3f) -> vec3f { return e.oklab_lms_to_output * core_internal_oklab_to_lms(lab); }

fn shoulder(excess: vec3f, headroom: f32) -> vec3f {
    return headroom * excess / max(headroom + excess, vec3f(smallest_divisor));
}

fn turned_to_hue_of(hue: vec3f, lab: vec3f, share: f32) -> vec3f {
    let chroma = length(lab.yz);
    let direction = mix(lab.yz * length(hue.yz), hue.yz * chroma, share);
    let length_of_direction = length(direction);
    if (length_of_direction <= smallest_divisor) { return lab; }
    return vec3f(lab.x, direction * (chroma / length_of_direction));
}

fn scene_curve(light: vec3f) -> vec3f {
    let lit = max(light, vec3f(0.0));
    let powered = pow(min(lit, vec3f(1.0)), vec3f(e.scene_curve_power));
    let up_to_diffuse_white = e.scene_curve_ceiling * powered / (e.scene_curve_half_ceiling_power + powered);
    let past_diffuse_white = e.scene_curve_slope_at_diffuse_white * max(lit - 1.0, vec3f(0.0));
    return up_to_diffuse_white + shoulder(past_diffuse_white, max(e.peak - e.scene_diffuse_white, 0.0));
}

fn scene_rendered(working: vec3f) -> vec3f {
    let curved = e.inset_to_output * scene_curve(e.working_to_inset * working);
    let scene_hue = output_to_oklab(e.working_to_output * working);
    return oklab_to_output(turned_to_hue_of(scene_hue, output_to_oklab(curved), scene_hue_restored));
}

fn is_displayable(rgb: vec3f) -> bool {
    return min(rgb.r, min(rgb.g, rgb.b)) >= 0.0 && max(rgb.r, max(rgb.g, rgb.b)) <= e.peak;
}

fn lightened_by_light_past_the_peak(rgb: vec3f, overshoot: f32) -> vec3f {
    let white_lightness = pow(e.peak, 1.0 / 3.0);
    let lightness = min(output_to_oklab(rgb).x, white_lightness);
    let lightness_lost = lightness * (pow(overshoot, 1.0 / 3.0) - 1.0) * lightness_kept_past_the_peak;
    let lightened = lightness + shoulder(vec3f(lightness_lost), white_lightness - lightness).x;
    let grey = lightness * lightness * lightness;
    let lightened_grey = lightened * lightened * lightened;
    let white_share = (lightened_grey - grey) / max(e.peak - grey, smallest_divisor);
    return mix(rgb, vec3f(e.peak), clamp(white_share, 0.0, 1.0));
}

fn desaturated_until_displayable(lab: vec3f) -> vec3f {
    let rgb = oklab_to_output(lab);
    let grey = clamp(lab.x * lab.x * lab.x, 0.0, e.peak);
    let lowest = min(rgb.r, min(rgb.g, rgb.b));
    let highest = max(rgb.r, max(rgb.g, rgb.b));
    var saturation = 1.0;
    if (lowest < 0.0) { saturation = min(saturation, grey / max(grey - lowest, smallest_divisor)); }
    if (highest > e.peak) { saturation = min(saturation, (e.peak - grey) / max(highest - grey, smallest_divisor)); }
    return mix(vec3f(grey), rgb, saturation);
}

fn mapped_into_gamut(rgb: vec3f) -> vec3f {
    if (is_displayable(rgb)) { return rgb; }
    let overshoot = max(max(rgb.r, max(rgb.g, rgb.b)) / e.peak, 1.0);
    let clipped = clamp(rgb / overshoot, vec3f(0.0), vec3f(e.peak));
    let lightened = output_to_oklab(lightened_by_light_past_the_peak(clipped, overshoot));
    return desaturated_until_displayable(turned_to_hue_of(output_to_oklab(rgb), lightened, 1.0));
}

fn displayed(unbounded: vec3f) -> vec3f {
    let working = clamp(unbounded, vec3f(-largest_encoded_light), vec3f(largest_encoded_light));
    var rgb = e.working_to_output * working;
    if (e.light_is_scene_referred != 0u) { rgb = scene_rendered(working); }
    return clamp(mapped_into_gamut(rgb), vec3f(0.0), vec3f(e.peak));
}

fn encoded(pos: vec4f) -> vec4f {
    let px = vec2i(pos.xy) + e.origin;
    let src = core_load(core_input, px);
    let signal = displayed(src.rgb) * e.signal_per_working_one;
    var v: vec3f;
    switch e.tf {
        case TF_LINEAR: { v = signal; }
        case TF_GAMMA: { v = pow(signal, vec3f(1.0 / e.gamma)); }
        case TF_SRGB: { v = core_encode_srgb(signal); }
        case TF_PQ: { v = encode_pq(signal); }
        case TF_HLG: {
            let scene = hlg_scene_light(signal);
            v = min(vec3f(hlg(scene.r), hlg(scene.g), hlg(scene.b)), vec3f(1.0));
        }
        case TF_ATLAS_TABLE, default: {
            v = vec3f(core_internal_atlas_row(e.row, signal.r).r, core_internal_atlas_row(e.row, signal.g).r, core_internal_atlas_row(e.row, signal.b).r);
        }
    }
    var out = vec4f(v, clamp(src.a, 0.0, 1.0));
    if (e.levels_0_for_float_output > 0.0) {
        let levels = e.levels_0_for_float_output;
        var n = vec4f(0.0);
        if (e.dither != 0u) {
            let q = vec2u(vec2i(pos.xy) + e.framebuffer_origin_px);
            for (var c = 0u; c < 3u; c++) {
                let levels_from_an_end = levels * min(out[c], 1.0 - out[c]);
                if (levels_from_an_end < rounding_error_in_levels) { continue; }
                let near_end = levels_from_an_end < 1.0;
                let uniform = dither_noise(q, c * 2u) - 0.5;
                let triangular = dither_noise(q, c * 2u) + dither_noise(q, c * 2u + 1u) - 1.0;
                n[c] = select(triangular, uniform, near_end);
            }
        }
        out = clamp(floor(out * levels + 0.5 + n) / levels, vec4f(0.0), vec4f(1.0));
    }
    return out;
}

@fragment
fn fs(@builtin(position) pos: vec4f) -> @location(0) vec4f {
    return encoded(pos);
}

@fragment
fn fs_codes(@builtin(position) pos: vec4f) -> @location(0) vec4u {
    let code = encoded(pos) * e.levels_0_for_float_output + 0.5;
    let magnitude_bits = bitcast<vec4u>(code) & vec4u(0x7fffffffu);
    let not_a_number = magnitude_bits > vec4u(0x7f800000u);
    return vec4u(select(code, vec4f(0.0), not_a_number));
}
