const OUTSIDE_THE_INPUT: vec2f = vec2f(OUTSIDE_THE_INPUT_COORDINATE);

fn rotate90_frame(frame: vec2f, rot90: u32) -> vec2f {
    if ((rot90 & 1u) != 0u) {
        return vec2f(frame.y, frame.x);
    }
    return frame;
}

const NO_ASPECT_CONSTRAINT: f32 = 0.0;

fn target_aspect(aspect: u32, orientation: u32, pre_frame: vec2f) -> f32 {
    if (aspect == ASPECT_FREE || aspect == ASPECT_PERSPECTIVE) { return NO_ASPECT_CONSTRAINT; }
    var r = pre_frame.x / max(pre_frame.y, SMALLEST_FRAME_SIDE);
    var presets = PRESET_ASPECT_WIDTH_OVER_HEIGHT;
    if (aspect >= FIRST_PRESET_ASPECT && aspect < FIRST_PRESET_ASPECT + PRESET_ASPECT_WIDTH_OVER_HEIGHT_COUNT) {
        r = presets[aspect - FIRST_PRESET_ASPECT];
    }
    var landscape = pre_frame.x >= pre_frame.y;
    if (orientation == ORIENTATION_LANDSCAPE) { landscape = true; }
    if (orientation == ORIENTATION_PORTRAIT) { landscape = false; }
    if (landscape) { return max(r, 1.0 / r); }
    return min(r, 1.0 / r);
}

fn effective_crop(rect: vec4f, aspect: u32, orientation: u32, pre_frame: vec2f) -> vec4f {
    let lo = clamp(rect.xy, vec2f(0.0), pre_frame);
    let hi = clamp(rect.zw, lo, pre_frame);
    let size = max(hi - lo, vec2f(SMALLEST_CROP_SIDE));
    let ar = target_aspect(aspect, orientation, pre_frame);
    if (ar <= NO_ASPECT_CONSTRAINT) {
        return vec4f(lo, lo + size);
    }
    let cur = size.x / size.y;
    if (abs(cur - ar) <= ASPECT_MATCH_TOLERANCE * max(ar, 1.0)) {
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

fn cross2(a: vec2f, b: vec2f) -> f32 {
    return a.x * b.y - a.y * b.x;
}

fn corners_are_convex(c: Params_crop_corners) -> bool {
    let top = c.top_right - c.top_left;
    let right = c.bottom_right - c.top_right;
    let bottom = c.bottom_left - c.bottom_right;
    let left = c.top_left - c.bottom_left;
    let turns = vec4f(cross2(top, right), cross2(right, bottom), cross2(bottom, left), cross2(left, top));
    return all(turns >= vec4f(SMALLEST_CONVEX_TURN));
}

fn straightened_size(c: Params_crop_corners, crop_size: vec2f) -> vec2f {
    return vec2f(
        max(length((c.top_right - c.top_left) * crop_size), length((c.bottom_right - c.bottom_left) * crop_size)),
        max(length((c.bottom_right - c.top_right) * crop_size), length((c.bottom_left - c.top_left) * crop_size)));
}

fn unit_square_onto_corners(uv: vec2f, c: Params_crop_corners) -> vec2f {
    let right = c.top_right - c.bottom_right;
    let bottom = c.bottom_left - c.bottom_right;
    let skew = c.top_left - c.top_right + c.bottom_right - c.bottom_left;
    let vanishing = vec2f(cross2(skew, bottom), cross2(right, skew)) / cross2(right, bottom);
    let along_u = (c.top_right - c.top_left) * (1.0 + vanishing.x);
    let along_v = (c.bottom_left - c.top_left) * (1.0 + vanishing.y);
    return c.top_left + (along_u * uv.x + along_v * uv.y) / (1.0 + dot(vanishing, uv));
}

fn inv_crop(out_pos: vec2f, crop: vec4f, p: Params) -> vec2f {
    if (p.crop.aspect != ASPECT_PERSPECTIVE || !corners_are_convex(p.crop.corners)) {
        return out_pos + crop.xy;
    }
    let crop_size = crop.zw - crop.xy;
    let uv = out_pos / straightened_size(p.crop.corners, crop_size);
    return crop.xy + unit_square_onto_corners(uv, p.crop.corners) * crop_size;
}

fn inv_rotate90(q: vec2f, frame: vec2f, rot90: u32) -> vec2f {
    let r = rot90 & 3u;
    if (r == 1u) { return vec2f(q.y, frame.y - q.x); }
    if (r == 2u) { return vec2f(frame.x - q.x, frame.y - q.y); }
    if (r == 3u) { return vec2f(frame.x - q.y, q.x); }
    return q;
}

fn inv_transform(q: vec2f, in_frame: vec2f, g: Params_geometry) -> vec2f {
    let vertical = clamp(g.vertical + g.guide_vertical, -VERTICAL_RANGE, VERTICAL_RANGE);
    let horizontal = clamp(g.horizontal + g.guide_horizontal, -HORIZONTAL_RANGE, HORIZONTAL_RANGE);
    let rotate = clamp(g.rotate + g.guide_rotate, -ROTATE_RANGE, ROTATE_RANGE);
    let lens = core_lens_focal();
    let diagonal_per_long_edge = length(in_frame) / max(in_frame.x, in_frame.y);
    let focal_long_edges = select(
        FOCAL_IN_LONG_EDGES_WHEN_THE_LENS_IS_UNKNOWN,
        clamp(lens * diagonal_per_long_edge, FOCAL_MIN, FOCAL_MAX),
        lens > 0.0);

    if (g.distortion == 0.0 && vertical == 0.0 && horizontal == 0.0 && rotate == 0.0
        && g.aspect == 0.0 && g.scale == PERCENT && g.offset_x == 0.0 && g.offset_y == 0.0) {
        return q;
    }
    let center = in_frame * 0.5;
    let d = max(in_frame.x, in_frame.y);
    var u = (q - center) / d;

    u -= vec2f(g.offset_x, g.offset_y) / OFFSET_PERCENT_PER_LONG_EDGE;
    u /= max(g.scale / PERCENT, SMALLEST_SCALE_FRACTION);

    let a = exp2(g.aspect / ASPECT_PERCENT_PER_STOP);
    u = vec2f(u.x / a, u.y * a);

    if (rotate != 0.0) {
        let r = radians(-rotate);
        let cr = cos(r);
        let sr = sin(r);
        u = vec2f(u.x * cr - u.y * sr, u.x * sr + u.y * cr);
    }

    if (vertical != 0.0 || horizontal != 0.0) {
        let alpha = radians(vertical / PERCENT * PERSP_MAX_DEG);
        let beta = radians(horizontal / PERCENT * PERSP_MAX_DEG);
        let ca = cos(alpha);
        let sa = sin(alpha);
        let cb = cos(beta);
        let sb = sin(beta);
        let w = 1.0 - (sb / (focal_long_edges * cb)) * u.x - (sa / (focal_long_edges * ca * cb)) * u.y;
        if (w <= KEYSTONE_HORIZON) {
            return OUTSIDE_THE_INPUT;
        }
        u = vec2f((u.x / cb + (sa * sb / (ca * cb)) * u.y) / w, (u.y / ca) / w);
    }

    if (g.distortion != 0.0) {
        let k = -g.distortion / PERCENT * DISTORT_MAX_K;
        let half_diag2 = dot(in_frame, in_frame) * 0.25 / (d * d);
        let r2_one_at_corners = dot(u, u) / half_diag2;
        let past_fold = k < 0.0 && r2_one_at_corners * (-3.0 * k) >= 1.0;
        if (past_fold) {
            return OUTSIDE_THE_INPUT;
        }
        u *= 1.0 + k * r2_one_at_corners;
    }

    return center + u * d;
}

fn inverse(out_pos: vec2f, ctx: PixelCtx, p: Params) -> vec2f {
    let in_frame = ctx.frame;
    let pre_frame = rotate90_frame(in_frame, p.crop.rotate90);
    let crop = effective_crop(p.crop.rect, p.crop.aspect, p.crop.orientation, pre_frame);

    var q = inv_crop(out_pos, crop, p);
    if (p.crop.flip_h != 0u) { q.x = pre_frame.x - q.x; }
    if (p.crop.flip_v != 0u) { q.y = pre_frame.y - q.y; }
    q = inv_rotate90(q, in_frame, p.crop.rotate90);
    return inv_transform(q, in_frame, p.geometry);
}
