const PERSP_MAX_DEG: f32 = 22.0;
const UNKNOWN_LENS_FOCAL_LONG_EDGES: f32 = 1.0;
const DISTORT_MAX_K: f32 = 0.25;
const OUTSIDE_NO_INPUT_CORE_FILLS_WHITE: vec2f = vec2f(-1e6, -1e6);

fn rotate90_frame(frame: vec2f, rot90: u32) -> vec2f {
    if ((rot90 & 1u) != 0u) {
        return vec2f(frame.y, frame.x);
    }
    return frame;
}

const ASPECT_FREE: u32 = 1u;
const ORIENTATION_LANDSCAPE: u32 = 1u;
const ORIENTATION_PORTRAIT: u32 = 2u;
const NO_ASPECT_CONSTRAINT: f32 = 0.0;

fn target_aspect(aspect: u32, orientation: u32, pre_frame: vec2f) -> f32 {
    if (aspect == ASPECT_FREE) { return NO_ASPECT_CONSTRAINT; }
    var r = pre_frame.x / max(pre_frame.y, 1e-6);
    if (aspect == 2u) { r = 1.0; }
    else if (aspect == 3u) { r = 4.0 / 5.0; }
    else if (aspect == 4u) { r = 5.0 / 7.0; }
    else if (aspect == 5u) { r = 3.0 / 4.0; }
    else if (aspect == 6u) { r = 2.0 / 3.0; }
    else if (aspect == 7u) { r = 9.0 / 16.0; }
    var landscape = pre_frame.x >= pre_frame.y;
    if (orientation == ORIENTATION_LANDSCAPE) { landscape = true; }
    if (orientation == ORIENTATION_PORTRAIT) { landscape = false; }
    if (landscape) { return max(r, 1.0 / r); }
    return min(r, 1.0 / r);
}

fn effective_crop(rect: vec4f, aspect: u32, orientation: u32, pre_frame: vec2f) -> vec4f {
    let lo = clamp(rect.xy, vec2f(0.0), pre_frame);
    let hi = clamp(rect.zw, lo, pre_frame);
    let size = max(hi - lo, vec2f(1e-4));
    let ar = target_aspect(aspect, orientation, pre_frame);
    if (ar <= NO_ASPECT_CONSTRAINT) {
        return vec4f(lo, lo + size);
    }
    let cur = size.x / size.y;
    if (abs(cur - ar) <= 1e-5 * max(ar, 1.0)) {
        return vec4f(lo, lo + size);
    }
    let center = (lo + hi) * 0.5;
    var fit = size;
    if (cur > ar) {
        fit = vec2f(size.y * ar, size.y);
    } else {
        fit = vec2f(size.x, size.x / ar);
    }
    let half = fit * 0.5;
    return vec4f(center - half, center + half);
}

fn inv_rotate90(q: vec2f, frame: vec2f, rot90: u32) -> vec2f {
    let r = rot90 & 3u;
    if (r == 1u) { return vec2f(q.y, frame.y - q.x); }
    if (r == 2u) { return vec2f(frame.x - q.x, frame.y - q.y); }
    if (r == 3u) { return vec2f(frame.x - q.y, q.x); }
    return q;
}

fn inv_transform(q: vec2f, in_frame: vec2f, g: Params_geometry) -> vec2f {
    let manual_plus_guided_within_slider_range = clamp(g.vertical + g.guide_vertical, -100.0, 100.0);
    let vertical = manual_plus_guided_within_slider_range;
    let horizontal = clamp(g.horizontal + g.guide_horizontal, -100.0, 100.0);
    let rotate = clamp(g.rotate + g.guide_rotate, -45.0, 45.0);
    let lens_focal_of_sensor_diagonal_zero_when_unknown = core_globals.lens_focal;
    let lens = lens_focal_of_sensor_diagonal_zero_when_unknown;
    let diagonal_per_long_edge = length(in_frame) / max(in_frame.x, in_frame.y);
    let focal_long_edges = select(
        UNKNOWN_LENS_FOCAL_LONG_EDGES,
        clamp(lens * diagonal_per_long_edge, 0.05, 50.0),
        lens > 0.0);
    let focal = focal_long_edges;

    if (g.distortion == 0.0 && vertical == 0.0 && horizontal == 0.0 && rotate == 0.0
        && g.aspect == 0.0 && g.scale == 100.0 && g.offset_x == 0.0 && g.offset_y == 0.0) {
        return q;
    }
    let center = in_frame * 0.5;
    let d = max(in_frame.x, in_frame.y);
    let u_centred_isotropic = (q - center) / d;
    var u = u_centred_isotropic;

    u -= vec2f(g.offset_x, g.offset_y) / 200.0;
    u /= max(g.scale / 100.0, 1e-4);

    let forward_scales_x_by_a_and_y_by_1_over_a = exp2(g.aspect / 200.0);
    let a = forward_scales_x_by_a_and_y_by_1_over_a;
    u = vec2f(u.x / a, u.y * a);

    if (rotate != 0.0) {
        let undo_clockwise_forward_turn = radians(-rotate);
        let r = undo_clockwise_forward_turn;
        let cr = cos(r);
        let sr = sin(r);
        u = vec2f(u.x * cr - u.y * sr, u.x * sr + u.y * cr);
    }

    if (vertical != 0.0 || horizontal != 0.0) {
        let alpha = radians(vertical / 100.0 * PERSP_MAX_DEG);
        let beta = radians(horizontal / 100.0 * PERSP_MAX_DEG);
        let ca = cos(alpha);
        let sa = sin(alpha);
        let cb = cos(beta);
        let sb = sin(beta);
        let w = 1.0 - (sb / (focal * cb)) * u.x - (sa / (focal * ca * cb)) * u.y;
        if (w <= 1e-5) {
            return OUTSIDE_NO_INPUT_CORE_FILLS_WHITE;
        }
        u = vec2f((u.x / cb + (sa * sb / (ca * cb)) * u.y) / w, (u.y / ca) / w);
    }

    if (g.distortion != 0.0) {
        let k_negative_corrects_barrel = -g.distortion / 100.0 * DISTORT_MAX_K;
        let k = k_negative_corrects_barrel;
        let half_diag2 = dot(in_frame, in_frame) * 0.25 / (d * d);
        let r2_one_at_corners = dot(u, u) / half_diag2;
        let r2 = r2_one_at_corners;
        let past_the_fold_has_no_input = k < 0.0 && r2 * (-3.0 * k) >= 1.0;
        if (past_the_fold_has_no_input) {
            return OUTSIDE_NO_INPUT_CORE_FILLS_WHITE;
        }
        u *= 1.0 + k * r2;
    }

    return center + u * d;
}

fn inverse(out_pos: vec2f, ctx: PixelCtx, p: Params) -> vec2f {
    let in_frame = ctx.frame;
    let pre_frame = rotate90_frame(in_frame, p.crop.rotate90);
    let crop = effective_crop(p.crop.rect, p.crop.aspect, p.crop.orientation, pre_frame);

    var q = out_pos + crop.xy;
    if (p.crop.flip_h != 0u) { q.x = pre_frame.x - q.x; }
    if (p.crop.flip_v != 0u) { q.y = pre_frame.y - q.y; }
    q = inv_rotate90(q, in_frame, p.crop.rotate90);
    return inv_transform(q, in_frame, p.geometry);
}
