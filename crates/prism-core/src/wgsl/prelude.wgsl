struct PixelCtx {
    pos: vec2f,
    px: vec2i,
    scale: f32,
    frame: vec2f,
}

struct PassCtx {
    px: vec2i,
    size: vec2u,
}

struct CoreDab { pos: vec2f, radius: f32, hardness: f32, flow: f32, erase: f32, grown_from: vec2f }

fn core_px_to_pos(px: vec2f) -> vec2f { return (px + vec2f(core_globals.origin)) / (core_globals.scale * core_globals.long_edge); }
fn core_pos_to_px(pos: vec2f) -> vec2f { return pos * core_globals.scale * core_globals.long_edge - vec2f(core_globals.origin); }
fn core_source_px(v: f32) -> f32 { return v * core_globals.source_scale; }
fn core_frame_size() -> vec2f { return core_globals.frame; }
fn core_px_per_pt() -> f32 { return core_globals.scale * core_globals.long_edge; }
fn core_long_edge() -> f32 { return core_globals.long_edge; }
fn core_origin() -> vec2i { return core_globals.origin; }
fn core_cfa_size() -> vec2u { return core_globals.cfa_size; }
fn core_focal_per_sensor_diagonal() -> f32 { return core_globals.focal_per_sensor_diagonal; }
fn core_probe() -> vec4f { return core_globals.probe; }
fn core_as_shot() -> vec2f { return core_globals.as_shot; }
fn core_probe_len() -> u32 { return core_globals.probe_len; }
fn core_probe_data(i: u32) -> f32 {
    return textureLoad(core_probe_tex, vec2i(i32(i % core_internal_probe_row_floats), i32(i / core_internal_probe_row_floats)), 0).r;
}

fn core_internal_ctx(px: vec2i, frame: vec2f) -> PixelCtx {
    return PixelCtx(core_px_to_pos(vec2f(px) + 0.5), px, core_globals.scale, frame);
}

fn core_to_xyz(rgb: vec3f) -> vec3f { return core_globals.to_xyz * rgb; }
fn core_from_xyz(xyz: vec3f) -> vec3f { return core_globals.from_xyz * xyz; }
fn core_luminance(rgb: vec3f) -> f32 { return core_to_xyz(rgb).y; }

fn core_load(t: texture_2d<f32>, px: vec2i) -> vec4f {
    let d = vec2i(textureDimensions(t));
    return textureLoad(t, clamp(px, vec2i(0), d - 1), 0);
}

fn core_internal_blob_texel(t: texture_2d<f32>, value_of_each_code: texture_2d<f32>, px: vec2i, texels: u32) -> vec4f {
    let v = core_load(t, px);
    if (texels != core_internal_blob_codes) { return v; }
    let code = vec4i(round(v * core_internal_largest_code));
    return vec4f(
        textureLoad(value_of_each_code, vec2i(code.x, 0), 0).r,
        textureLoad(value_of_each_code, vec2i(code.y, 0), 0).r,
        textureLoad(value_of_each_code, vec2i(code.z, 0), 0).r,
        textureLoad(value_of_each_code, vec2i(code.w, 0), 0).r,
    );
}

fn core_sample_frame(t: texture_2d<f32>, pos: vec2f, frame: vec2f) -> vec4f {
    let d = vec2f(textureDimensions(t));
    let p = pos / frame * d - 0.5;
    let i = vec2i(floor(p));
    let f = p - floor(p);
    let a = mix(core_load(t, i), core_load(t, i + vec2i(1, 0)), f.x);
    let b = mix(core_load(t, i + vec2i(0, 1)), core_load(t, i + vec2i(1, 1)), f.x);
    return mix(a, b, f.y);
}

fn core_internal_outside_frame() -> vec4f {
    return vec4f(1.0);
}

fn core_internal_is_outside_frame(c: vec4f) -> bool {
    return c.g > 0.5;
}

fn core_internal_cubic_w(t: f32) -> vec4f {
    let t2 = t * t;
    let t3 = t2 * t;
    return vec4f(-0.5 * t3 + t2 - 0.5 * t, 1.5 * t3 - 2.5 * t2 + 1.0, -1.5 * t3 + 2.0 * t2 + 0.5 * t, 0.5 * t3 - 0.5 * t2);
}

fn core_internal_input_texel(px: vec2i) -> vec4f {
    return core_load(core_input, px - core_globals.input_origin);
}

struct CoreInternalNeighbours { lowest_beside: vec4f, highest_beside: vec4f, lowest: vec4f, highest: vec4f }

fn core_internal_no_neighbours() -> CoreInternalNeighbours {
    let beyond_any_light = vec4f(1e30);
    return CoreInternalNeighbours(beyond_any_light, -beyond_any_light, beyond_any_light, -beyond_any_light);
}

fn core_internal_with_neighbour(n: CoreInternalNeighbours, texel: vec4f, beside: bool) -> CoreInternalNeighbours {
    return CoreInternalNeighbours(
        select(n.lowest_beside, min(n.lowest_beside, texel), beside),
        select(n.highest_beside, max(n.highest_beside, texel), beside),
        min(n.lowest, texel),
        max(n.highest, texel));
}

const core_internal_contrast_that_rings_unseen: f32 = 0.25;
const core_internal_contrast_never_allowed_to_ring: f32 = 0.75;

fn core_internal_without_ringing(filtered: vec4f, n: CoreInternalNeighbours) -> vec4f {
    let darkest_divisor = vec4f(1e-6);
    let contrast = (n.highest - n.lowest) / (abs(n.highest) + abs(n.lowest) + darkest_divisor);
    let held = smoothstep(
        vec4f(core_internal_contrast_that_rings_unseen),
        vec4f(core_internal_contrast_never_allowed_to_ring),
        contrast);
    return mix(filtered, clamp(filtered, n.lowest_beside, n.highest_beside), held);
}

fn core_internal_sample_cubic(at_px: vec2f) -> vec4f {
    let t = at_px - 0.5;
    let first = vec2i(floor(t)) - 1;
    let wx = core_internal_cubic_w(fract(t.x));
    let wy = core_internal_cubic_w(fract(t.y));
    var sum = vec4f(0.0);
    var neighbours = core_internal_no_neighbours();
    for (var y = 0; y < 4; y++) {
        for (var x = 0; x < 4; x++) {
            let texel = core_internal_input_texel(first + vec2i(x, y));
            let beside = (x == 1 || x == 2) && (y == 1 || y == 2);
            sum += texel * (wx[x] * wy[y]);
            neighbours = core_internal_with_neighbour(neighbours, texel, beside);
        }
    }
    return core_internal_without_ringing(sum, neighbours);
}

const core_internal_widening_starts_at_footprint: f32 = 1.1;
const core_internal_cubic_ends_at_footprint: f32 = 1.35;

fn core_internal_share_of_widened_filter(footprint_px: f32) -> f32 {
    return smoothstep(core_internal_widening_starts_at_footprint, core_internal_cubic_ends_at_footprint, footprint_px);
}

struct CoreInternalFootprint { major_axis: vec2f, major_px: f32, minor_px: f32 }

fn core_internal_footprint_of(step_right: vec2f, step_down: vec2f) -> CoreInternalFootprint {
    let xx = step_right.x * step_right.x + step_down.x * step_down.x;
    let yy = step_right.y * step_right.y + step_down.y * step_down.y;
    let xy = step_right.x * step_right.y + step_down.x * step_down.y;
    let mean = 0.5 * (xx + yy);
    let half_difference = 0.5 * (xx - yy);
    let spread = length(vec2f(half_difference, xy));
    var major_axis = vec2f(1.0, 0.0);
    let smallest_spread_with_a_direction = 1e-6 * mean;
    if (spread > smallest_spread_with_a_direction) {
        let along_x = vec2f(spread + half_difference, xy);
        let along_y = vec2f(xy, spread - half_difference);
        major_axis = normalize(select(along_y, along_x, half_difference >= 0.0));
    }
    let major_px = min(sqrt(mean + spread), core_internal_largest_footprint_px);
    let minor_px = min(sqrt(max(mean - spread, 0.0)), major_px);
    return CoreInternalFootprint(major_axis, major_px, minor_px);
}

const core_internal_robidoux_radius: f32 = 2.0;

fn core_internal_robidoux_w(r: f32) -> f32 {
    let b = 0.37822;
    let c = 0.31089;
    if (r >= core_internal_robidoux_radius) { return 0.0; }
    if (r < 1.0) {
        return ((12.0 - 9.0 * b - 6.0 * c) * r + (-18.0 + 12.0 * b + 6.0 * c)) * r * r + (6.0 - 2.0 * b);
    }
    return (((-b - 6.0 * c) * r + (6.0 * b + 30.0 * c)) * r + (-12.0 * b - 48.0 * c)) * r + (8.0 * b + 24.0 * c);
}

fn core_internal_sample_ellipse(at_px: vec2f, footprint: CoreInternalFootprint) -> vec4f {
    let radii = max(vec2f(footprint.major_px, footprint.minor_px), vec2f(1.0));
    let major = footprint.major_axis;
    let minor = vec2f(-major.y, major.x);
    let reach = core_internal_robidoux_radius * sqrt(radii.x * radii.x * major * major + radii.y * radii.y * minor * minor);
    let first = vec2i(ceil(at_px - reach - 0.5));
    let last = vec2i(floor(at_px + reach - 0.5));
    var sum = vec4f(0.0);
    var weights = 0.0;
    var neighbours = core_internal_no_neighbours();
    for (var y = first.y; y <= last.y; y++) {
        for (var x = first.x; x <= last.x; x++) {
            let offset = vec2f(vec2i(x, y)) + 0.5 - at_px;
            let r = length(vec2f(dot(offset, major), dot(offset, minor)) / radii);
            if (r < core_internal_robidoux_radius) {
                let texel = core_internal_input_texel(vec2i(x, y));
                let weight = core_internal_robidoux_w(r);
                sum += texel * weight;
                weights += weight;
                neighbours = core_internal_with_neighbour(neighbours, texel, r <= 1.0);
            }
        }
    }
    return core_internal_without_ringing(sum / weights, neighbours);
}

fn core_internal_sample_input(at_px: vec2f, step_right: vec2f, step_down: vec2f) -> vec4f {
    let footprint = core_internal_footprint_of(step_right, step_down);
    let widened = core_internal_share_of_widened_filter(footprint.major_px);
    if (widened <= 0.0) { return core_internal_sample_cubic(at_px); }
    if (widened >= 1.0) { return core_internal_sample_ellipse(at_px, footprint); }
    return mix(core_internal_sample_cubic(at_px), core_internal_sample_ellipse(at_px, footprint), widened);
}

fn core_internal_atlas_row(row: u32, x: f32) -> vec4f {
    let last = i32(core_internal_atlas_width) - 1;
    let p = clamp(x, 0.0, 1.0) * f32(last);
    let i = i32(floor(p));
    let a = textureLoad(core_atlas, vec2i(i, i32(row)), 0);
    let b = textureLoad(core_atlas, vec2i(min(i + 1, last), i32(row)), 0);
    return mix(a, b, p - floor(p));
}

fn core_curve(c: CoreCurve, x: f32) -> f32 {
    var v = x;
    if (c.periodic != 0u) { v = fract(x); }
    if (c.straight != 0u) { return c.offset + c.slope * clamp(v, 0.0, 1.0); }
    return core_internal_atlas_row(c.row, v).r;
}

fn core_gradient(g: CoreGradient, t: f32) -> vec3f { return core_internal_atlas_row(g.row, t).rgb; }

fn core_internal_lut_encode(c: CoreLutCurve, light: vec3f) -> vec3f {
    let above_black = max(light, vec3f(0.0));
    switch c.shape {
        case core_internal_lut_gamma: { return pow(above_black, vec3f(1.0 / c.gamma)); }
        case core_internal_lut_srgb: {
            return select(1.055 * pow(above_black, vec3f(1.0 / 2.4)) - 0.055, light * 12.92, light <= vec3f(0.0031308));
        }
        case core_internal_lut_log, core_internal_lut_log_with_cube_root_toe: {
            let is_toe = light < vec3f(c.toe_below_light);
            let above_toe = c.per_stop * log2(c.light_gain * max(light, vec3f(c.toe_below_light)) + c.light_lift) + c.code_lift;
            if (c.shape == core_internal_lut_log) { return select(above_toe, c.toe_slope * light + c.toe_lift, is_toe); }
            return select(above_toe, c.toe_slope * pow(max(light + c.toe_lift, vec3f(0.0)), vec3f(1.0 / 3.0)), is_toe);
        }
        default: { return light; }
    }
}

fn core_internal_lut_decode(c: CoreLutCurve, code: vec3f) -> vec3f {
    let above_black = max(code, vec3f(0.0));
    switch c.shape {
        case core_internal_lut_gamma: { return pow(above_black, vec3f(c.gamma)); }
        case core_internal_lut_srgb: {
            return select(pow((above_black + 0.055) / 1.055, vec3f(2.4)), code / 12.92, code <= vec3f(0.04045));
        }
        case core_internal_lut_log, core_internal_lut_log_with_cube_root_toe: {
            let is_toe = code < vec3f(c.toe_below_code);
            let above_toe = (exp2((code - c.code_lift) / c.per_stop) - c.light_lift) / c.light_gain;
            if (c.shape == core_internal_lut_log) { return select(above_toe, (code - c.toe_lift) / c.toe_slope, is_toe); }
            let root = code / c.toe_slope;
            return select(above_toe, root * root * root - c.toe_lift, is_toe);
        }
        default: { return code; }
    }
}

fn core_internal_lut_texel(l: CoreLut3d, at: vec3i) -> vec3f {
    let q = min(at, vec3i(i32(l.size) - 1));
    return textureLoad(core_luts, vec3i(q.xy, i32(l.first_slice) + q.z), 0).rgb;
}

fn core_internal_lut_between_texels(l: CoreLut3d, share_of_domain: vec3f) -> vec3f {
    let p = clamp(share_of_domain, vec3f(0.0), vec3f(1.0)) * f32(l.size - 1u);
    let near = vec3i(floor(p));
    let f = p - floor(p);
    let red_is_largest = f.r >= f.g && f.r >= f.b;
    let green_is_largest = !red_is_largest && f.g >= f.b;
    let largest_axis = select(select(vec3i(0, 0, 1), vec3i(0, 1, 0), green_is_largest), vec3i(1, 0, 0), red_is_largest);
    let blue_is_smallest = f.b <= f.r && f.b <= f.g && largest_axis.z == 0;
    let green_is_smallest = !blue_is_smallest && f.g <= f.r && largest_axis.y == 0;
    let smallest_axis = select(select(vec3i(1, 0, 0), vec3i(0, 1, 0), green_is_smallest), vec3i(0, 0, 1), blue_is_smallest);
    let largest = dot(f, vec3f(largest_axis));
    let smallest = dot(f, vec3f(smallest_axis));
    let middle = f.r + f.g + f.b - largest - smallest;
    return core_internal_lut_texel(l, near) * (1.0 - largest)
        + core_internal_lut_texel(l, near + largest_axis) * (largest - middle)
        + core_internal_lut_texel(l, near + vec3i(1) - smallest_axis) * (middle - smallest)
        + core_internal_lut_texel(l, near + vec3i(1)) * smallest;
}

fn core_internal_no_darker_than(darkest: vec3f, light: vec3f, grey: f32) -> vec3f {
    let color_kept = select(vec3f(1.0), (grey - darkest) / (grey - light), (light < darkest) & (vec3f(grey) > darkest));
    let desaturated = mix(vec3f(grey), light, min(color_kept.r, min(color_kept.g, color_kept.b)));
    return max(desaturated, darkest);
}

fn core_lut3d(l: CoreLut3d, rgb: vec3f) -> vec3f {
    if (l.present == 0u) { return rgb; }
    let light = l.working_to_input * rgb;
    let share_of_brightest = light / l.light_of_domain_max;
    let past_the_domain = max(1.0, max(share_of_brightest.r, max(share_of_brightest.g, share_of_brightest.b)));
    let within = core_internal_no_darker_than(l.light_of_domain_min, light / past_the_domain, core_luminance(rgb) / past_the_domain);
    let code = core_internal_lut_encode(l.input, within);
    let mapped = core_internal_lut_between_texels(l, (code - l.domain_min) / (l.domain_max - l.domain_min));
    return l.output_to_working * core_internal_lut_decode(l.output, mapped) * past_the_domain;
}

fn core_internal_data_at(i: u32) -> f32 { return core_data[i]; }

fn core_dab(r: CoreDataRef, i: u32) -> CoreDab {
    let b = r.offset + i * r.stride;
    return CoreDab(vec2f(core_data[b], core_data[b + 1u]), core_data[b + 2u], core_data[b + 3u], core_data[b + 4u], core_data[b + 5u], vec2f(core_data[b + 6u], core_data[b + 7u]));
}

var<private> core_internal_dab_base_value: f32;
fn core_dab_base() -> f32 { return core_internal_dab_base_value; }

fn core_image_under_dab(i: u32) -> vec4f { return textureLoad(core_internal_image_under_dabs, vec2i(i32(i), 0), 0); }

fn core_hash(pos: vec2f, seed: u32) -> f32 {
    let q = vec2u(vec2i(floor(pos * core_globals.long_edge)) + vec2i(1 << 20));
    var h = q.x * 1664525u + q.y * 22695477u + seed * 2654435761u;
    h ^= h >> 16u; h *= 2246822519u; h ^= h >> 13u; h *= 3266489917u; h ^= h >> 16u;
    return f32(h) / 4294967296.0;
}

fn core_smoothstep_range(x: f32, r: CoreRange) -> f32 {
    let f = max(r.feather, 1e-6);
    return smoothstep(r.lo - f, r.lo, x) * (1.0 - smoothstep(r.hi, r.hi + f, x));
}

fn core_cfa(px: vec2i) -> u32 {
    let q = px + core_globals.origin;
    let s = vec2i(core_globals.cfa_size);
    let c = ((q % s) + s) % s;
    let i = u32(c.y * s.x + c.x);
    return core_globals.cfa[i / 4u][i % 4u];
}

fn core_internal_color_at_luminance(color: vec3f, luminance: f32) -> vec3f {
    let least_luminance_share_of_largest_channel = 1.0 / 32.0;
    let darkest_divisor = 1e-8;
    let largest_channel = max(abs(color.r), max(abs(color.g), abs(color.b)));
    let least_luminance = max(largest_channel * least_luminance_share_of_largest_channel, darkest_divisor);
    let color_luminance = core_luminance(color);
    let grey_added = max(least_luminance - color_luminance, 0.0);
    return (color + grey_added) * (max(luminance, 0.0) / max(color_luminance, least_luminance));
}

fn core_internal_blend(a: vec4f, b: vec4f, opacity: f32, mode: u32) -> vec4f {
    var r = b;
    if (mode == core_internal_blend_luminosity) {
        r = vec4f(core_internal_color_at_luminance(a.rgb, core_luminance(b.rgb)), b.a);
    } else if (mode == core_internal_blend_color) {
        r = vec4f(core_internal_color_at_luminance(b.rgb, core_luminance(a.rgb)), b.a);
    } else if (mode == core_internal_blend_multiply) {
        r = vec4f(a.rgb * b.rgb, b.a);
    }
    return mix(a, r, opacity);
}
