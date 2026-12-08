// Lightroom-style geometry: output frame -> input frame. Forward order (input -> output):
//   distortion -> keystone (vertical, horizontal) -> rotate -> aspect -> scale -> offset
//   -> rotate 90° -> flip -> crop
// and this is its exact reverse. Must stay aligned with the CPU maps in
// crates/prism-tools/src/lib.rs (`geometry_inverse` / `geometry_forward`).
//
// The transform runs in centred, isotropic units u = (p - centre) / max(w, h). The frame
// keeps its size: straighten and perspective never shrink it. Uncovered output is filled
// white by the core; Constrain crop avoids it by raising `geometry.scale` (on the CPU).

// Keystone: the image plane is tilted about its centre by up to ±22° pitch (vertical) and
// yaw (horizontal), projected from a camera at the lens focal length (normalised to the
// frame long edge) when known, else 1.0.
const PERSP_MAX_DEG: f32 = 22.0;
const PERSP_FOCAL: f32 = 1.0;
// Radial distortion coefficient at ±100: input = u * (1 + k r²), r = 1 at the corners.
const DISTORT_MAX_K: f32 = 0.25;
// Off-frame sentinel (the core fills it white).
const OUTSIDE: vec2f = vec2f(-1e6, -1e6);

fn rotate90_frame(frame: vec2f, rot90: u32) -> vec2f {
    if ((rot90 & 1u) != 0u) {
        return vec2f(frame.y, frame.x);
    }
    return frame;
}

// Width / height of an aspect preset, oriented: Auto follows the pre-crop frame,
// Landscape is max(r, 1/r), Portrait is min(r, 1/r). 0 = Free (no constraint).
fn target_aspect(aspect: u32, orientation: u32, pre_frame: vec2f) -> f32 {
    if (aspect == 1u) { return 0.0; }
    var r = pre_frame.x / max(pre_frame.y, 1e-6);
    if (aspect == 2u) { r = 1.0; }
    else if (aspect == 3u) { r = 4.0 / 5.0; }
    else if (aspect == 4u) { r = 5.0 / 7.0; }
    else if (aspect == 5u) { r = 3.0 / 4.0; }
    else if (aspect == 6u) { r = 2.0 / 3.0; }
    else if (aspect == 7u) { r = 9.0 / 16.0; }
    var landscape = pre_frame.x >= pre_frame.y;
    if (orientation == 1u) { landscape = true; }
    if (orientation == 2u) { landscape = false; }
    if (landscape) { return max(r, 1.0 / r); }
    return min(r, 1.0 / r);
}

fn effective_crop(rect: vec4f, aspect: u32, orientation: u32, pre_frame: vec2f) -> vec4f {
    let lo = clamp(rect.xy, vec2f(0.0), pre_frame);
    let hi = clamp(rect.zw, lo, pre_frame);
    let size = max(hi - lo, vec2f(1e-4));
    let ar = target_aspect(aspect, orientation, pre_frame);
    if (ar <= 0.0) {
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

// Inverse of the centred transform, in the reverse of its forward order.
fn inv_transform(q: vec2f, in_frame: vec2f, g: Params_geometry) -> vec2f {
    // The visible sliders hold the manual values; Guided Upright's solved offsets are added
    // for rendering only, inside the sliders' ranges.
    let vertical = clamp(g.vertical + g.guide_vertical, -100.0, 100.0);
    let horizontal = clamp(g.horizontal + g.guide_horizontal, -100.0, 100.0);
    let rotate = clamp(g.rotate + g.guide_rotate, -45.0, 45.0);
    // `core_lens_focal()` is a fraction of the sensor diagonal (0 = unknown); the transform works
    // in long-edge units, so scale it by the frame's diagonal / long edge. Matches
    // `lens_focal` in prism-tools, including its clamp.
    let lens = core_lens_focal();
    let focal = select(
        PERSP_FOCAL,
        clamp(lens * length(in_frame) / max(in_frame.x, in_frame.y), 0.05, 50.0),
        lens > 0.0);

    if (g.distortion == 0.0 && vertical == 0.0 && horizontal == 0.0 && rotate == 0.0
        && g.aspect == 0.0 && g.scale == 100.0 && g.offset_x == 0.0 && g.offset_y == 0.0) {
        return q;
    }
    let center = in_frame * 0.5;
    let d = max(in_frame.x, in_frame.y);
    var u = (q - center) / d;

    // Offset, scale.
    u -= vec2f(g.offset_x, g.offset_y) / 200.0;
    u /= max(g.scale / 100.0, 1e-4);

    // Aspect: forward scales (x, y) by (a, 1/a), a = 2^(aspect / 200).
    let a = exp2(g.aspect / 200.0);
    u = vec2f(u.x / a, u.y * a);

    // Rotate (forward turns by +rotate degrees, clockwise on screen).
    if (rotate != 0.0) {
        let r = radians(-rotate);
        let cr = cos(r);
        let sr = sin(r);
        u = vec2f(u.x * cr - u.y * sr, u.x * sr + u.y * cr);
    }

    // Keystone homography.
    if (vertical != 0.0 || horizontal != 0.0) {
        let alpha = radians(vertical / 100.0 * PERSP_MAX_DEG);
        let beta = radians(horizontal / 100.0 * PERSP_MAX_DEG);
        let ca = cos(alpha);
        let sa = sin(alpha);
        let cb = cos(beta);
        let sb = sin(beta);
        let w = 1.0 - (sb / (focal * cb)) * u.x - (sa / (focal * ca * cb)) * u.y;
        if (w <= 1e-5) {
            return OUTSIDE;
        }
        u = vec2f((u.x / cb + (sa * sb / (ca * cb)) * u.y) / w, (u.y / ca) / w);
    }

    // Radial distortion: input = u * (1 + k r²). Positive Distortion (k < 0) corrects
    // barrel; past the radius where the map folds over there is no input.
    if (g.distortion != 0.0) {
        let k = -g.distortion / 100.0 * DISTORT_MAX_K;
        let half_diag2 = dot(in_frame, in_frame) * 0.25 / (d * d);
        let r2 = dot(u, u) / half_diag2;
        if (k < 0.0 && r2 * (-3.0 * k) >= 1.0) {
            return OUTSIDE;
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
