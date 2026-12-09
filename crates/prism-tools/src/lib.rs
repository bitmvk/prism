//! Built-in tools: the basic set every editor has. Each tool is a package folder under
//! `tools/` (manifest + WGSL + icon, and `tool.luau` for its CPU hooks), embedded at compile
//! time. The Crop & Rotate view's helpers here (`geometry_crop_view` and friends) share
//! Geometry's maps with its `tool.luau`.

use prism_core::geom::{Pt, Rect};
use prism_core::io::LensWarp;
use prism_core::params::ParamValue;
use prism_core::registry::{Extension, RegisterError, Registry};
use prism_core::tool::{Ctx, ToolDef};
use prism_core::Params;
use std::sync::Arc;

pub mod ai_mask;
#[cfg(test)]
mod conformance;
pub mod installed;
pub mod lensfun;
pub mod matting;
#[cfg(test)]
mod reference;
pub mod sources;
pub mod vignette_correction;
/// The Luau hook runtime the installed packages' hooks run on ([`attach_hooks`]), for the app
/// to show their errors ([`prism_luau::take_errors`]).
pub use prism_luau as luau;

/// Shared WGSL snippets included by multiple built-in tools (`#include "shared/..."`). They
/// keep Presence's spatial (filter-pass) and fused (pixel-pass) paths on the exact same math.
const SHARED_WGSL: &[(&str, &[u8])] = &[
    (
        "shared/exposure.wgsl",
        include_bytes!("../tools/shared/exposure.wgsl"),
    ),
    (
        "shared/white_balance.wgsl",
        include_bytes!("../tools/shared/white_balance.wgsl"),
    ),
    (
        "shared/tone.wgsl",
        include_bytes!("../tools/shared/tone.wgsl"),
    ),
    (
        "shared/levels.wgsl",
        include_bytes!("../tools/shared/levels.wgsl"),
    ),
    (
        "shared/presence.wgsl",
        include_bytes!("../tools/shared/presence.wgsl"),
    ),
    (
        "shared/clarity.wgsl",
        include_bytes!("../tools/shared/clarity.wgsl"),
    ),
];

macro_rules! package {
    ($dir:literal, [$($file:literal),* $(,)?]) => {{
        let files: &[(&str, &[u8])] = &[$(($file, include_bytes!(concat!("../tools/", $dir, "/", $file)))),*];
        ToolDef::from_files(&|n| {
            files
                .iter()
                .chain(SHARED_WGSL.iter())
                .find(|(f, _)| *f == n)
                .map(|(_, b)| b.to_vec())
        })
        .unwrap_or_else(|e| panic!("built-in package {}: {e}", $dir))
    }};
}

/// Every built-in package, without callbacks attached.
fn packages() -> Vec<ToolDef> {
    vec![
        package!("tone", ["tool.toml", "icon.svg", "shader.wgsl"]),
        package!(
            "presence",
            [
                "tool.toml",
                "tool.luau",
                "icon.svg",
                "pixel.wgsl",
                "post.wgsl",
                "dehaze_common.wgsl",
                "dehaze_down.wgsl",
                "dehaze_min_h.wgsl",
                "dehaze_min_v.wgsl",
                "dehaze_gf1_h.wgsl",
                "dehaze_gf1_v.wgsl",
                "dehaze_gf2_h.wgsl",
                "dehaze_gf2_v.wgsl",
                "dehaze_apply.wgsl",
                "texture_h.wgsl",
                "texture_v.wgsl",
                "texture_combine.wgsl",
                "clarity_down.wgsl",
                "clarity_blur_h.wgsl",
                "clarity_blur_v.wgsl",
                "clarity_combine.wgsl",
            ]
        ),
        package!("white_balance", ["tool.toml", "tool.luau", "shader.wgsl", "icon.svg"]),
        package!("tone_curve", ["tool.toml", "tool.luau", "shader.wgsl", "icon.svg"]),
        package!("hsl", ["tool.toml", "shader.wgsl", "icon.svg"]),
        package!("color_grading", ["tool.toml", "tool.luau", "shader.wgsl", "icon.svg"]),
        package!("channel_mixer", ["tool.toml", "shader.wgsl", "icon.svg"]),
        package!("lut", ["tool.toml", "shader.wgsl", "icon.svg"]),
        package!("gradient_map", ["tool.toml", "shader.wgsl", "icon.svg"]),
        package!("vignette", ["tool.toml", "shader.wgsl", "icon.svg"]),
        package!("grain", ["tool.toml", "shader.wgsl", "icon.svg"]),
        package!(
            "sharpen",
            [
                "tool.toml",
                "blur_h.wgsl",
                "blur_v.wgsl",
                "combine.wgsl",
                "icon.svg"
            ]
        ),
        package!("geometry", ["tool.toml", "tool.luau", "inverse.wgsl", "icon.svg"]),
        package!("mask/linear", ["tool.toml", "tool.luau", "shader.wgsl", "icon.svg"]),
        package!("mask/radial", ["tool.toml", "tool.luau", "shader.wgsl", "icon.svg"]),
        package!("mask/brush", ["tool.toml", "tool.luau", "shader.wgsl", "icon.svg", "eraser.svg"]),
        package!("mask/luminance", ["tool.toml", "shader.wgsl", "icon.svg"]),
        package!("mask/color", ["tool.toml", "shader.wgsl", "icon.svg"]),
        package!("mask/bitmap", ["tool.toml", "shader.wgsl", "icon.svg"]),
        package!(
            "mask/subject",
            [
                "tool.toml",
                "tool.luau",
                "common.wgsl",
                "refine.wgsl",
                "feather_h.wgsl",
                "feather_v.wgsl",
                "out.wgsl",
                "icon.svg"
            ]
        ),
        package!(
            "mask/feather",
            [
                "tool.toml",
                "tool.luau",
                "common.wgsl",
                "down.wgsl",
                "lo_h.wgsl",
                "lo_v.wgsl",
                "blur_h.wgsl",
                "blur_v.wgsl",
                "icon.svg"
            ]
        ),
        package!(
            "raw/highlight_clip",
            ["tool.toml", "shader.wgsl", "icon.svg"]
        ),
        package!("raw/vignette", ["tool.toml", "tool.luau", "shader.wgsl", "icon.svg"]),
        package!("demosaic/bilinear", ["tool.toml", "main.wgsl", "icon.svg"]),
        package!("demosaic/mhc", ["tool.toml", "main.wgsl", "icon.svg"]),
    ]
}

// ── geometry (matches tools/geometry/inverse.wgsl) ──────────────────
//
// Two levels share one instance. `crop.*` is "Crop & Rotate"; `geometry.*` is the full
// transform the renderer reads. Level-1 controls write the level-2 values they stand for
// through `geometry_on_change`: Straighten *is* `geometry.rotate`, and Constrain crop keeps
// `geometry.scale` at the smallest zoom that leaves no uncovered (white) output.

const PERSP_MAX_DEG: f32 = 22.0;
/// Perspective focal length in frame-long-edge units when the lens is unknown (the historic
/// fixed value).
const PERSP_FOCAL: f32 = 1.0;
/// Lens focal limits, kept in sync with `prism-core`'s globals and `inverse.wgsl`.
const FILM_DIAGONAL_MM: f32 = 43.266_615;
const LENS_FOCAL_MAX: f32 = 1000.0;
const FOCAL_RANGE: (f32, f32) = (0.05, 50.0);
const DISTORT_MAX_K: f32 = 0.25;
/// Where a position with no input maps (the core fills it white).
const OUTSIDE: Pt = Pt { x: -1e6, y: -1e6 };
/// `crop.aspect` index of Free.
const ASPECT_FREE: usize = 1;
/// `geometry.scale` range, in percent (keep in sync with tool.toml).
const SCALE_RANGE: (f32, f32) = (50.0, 400.0);
/// Keep in sync with the visible slider ranges in tool.toml.
const VERTICAL_RANGE: (f32, f32) = (-100.0, 100.0);
const HORIZONTAL_RANGE: (f32, f32) = (-100.0, 100.0);
const ROTATE_RANGE: (f32, f32) = (-45.0, 45.0);
/// The most guides Guided Upright accepts, hidden ones included (the app's Add guide is
/// disabled at this many, shown or not). `on_change` cannot shorten the list it was called
/// for (the core restores the changed value), so the solver reads only the first
/// `GUIDE_MAX` ([`stored_guides`]) and the app (`instance_guides`, the guide canvas) uses
/// this same constant, never showing or adding a guide the solver ignores.
pub const GUIDE_MAX: usize = 4;

#[derive(Clone, Copy, Debug)]
struct GeomParams {
    crop_rect: Rect,
    crop_aspect: usize,
    orientation: usize,
    rotate90: usize,
    flip_h: bool,
    flip_v: bool,
    distortion: f32,
    /// The visible sliders' manual values; the render uses these plus the matching
    /// `guide_*` solution ([`Self::total_vertical`] and friends).
    vertical: f32,
    horizontal: f32,
    rotate: f32,
    aspect: f32,
    scale: f32,
    offset_x: f32,
    offset_y: f32,
    /// Guided Upright: solved offsets added to the manual sliders for rendering only.
    guide_vertical: f32,
    guide_horizontal: f32,
    guide_rotate: f32,
    /// Keystone focal length in long-edge units ([`lens_focal`]). Not a saved param: the
    /// source's lens metadata supplies it, so nothing photo-derived lives in `Params`.
    focal: f32,
}

impl GeomParams {
    /// The values the maps need for `p` on the photo `ctx` describes.
    fn new(p: &Params, ctx: &Ctx) -> Self {
        Self::with_focal(p, lens_focal(ctx, [ctx.frame.width(), ctx.frame.height()]))
    }

    /// For callers that only read the parameters, not the keystone maps.
    fn from_params(p: &Params) -> Self {
        Self::with_focal(p, PERSP_FOCAL)
    }

    fn with_focal(p: &Params, focal: f32) -> Self {
        let f = |k: &str, d: f32| p.get_at_as(k).unwrap_or(d);
        Self {
            crop_rect: p
                .get_at_as("crop.rect")
                .unwrap_or_else(|| Rect::new(Pt::new(0.0, 0.0), Pt::new(100.0, 100.0))),
            crop_aspect: p.get_at_as("crop.aspect").unwrap_or(0),
            orientation: p.get_at_as("crop.orientation").unwrap_or(0),
            rotate90: p.get_at_as("crop.rotate90").unwrap_or(0),
            flip_h: p.get_at_as("crop.flip_h").unwrap_or(false),
            flip_v: p.get_at_as("crop.flip_v").unwrap_or(false),
            distortion: f("geometry.distortion", 0.0),
            vertical: f("geometry.vertical", 0.0),
            horizontal: f("geometry.horizontal", 0.0),
            rotate: f("geometry.rotate", 0.0),
            aspect: f("geometry.aspect", 0.0),
            scale: f("geometry.scale", 100.0),
            offset_x: f("geometry.offset_x", 0.0),
            offset_y: f("geometry.offset_y", 0.0),
            guide_vertical: f("geometry.guide_vertical", 0.0),
            guide_horizontal: f("geometry.guide_horizontal", 0.0),
            guide_rotate: f("geometry.guide_rotate", 0.0),
            focal,
        }
    }

    /// The render values: user sliders plus the Guided Upright solution, kept inside the
    /// sliders' ranges.
    fn total_vertical(&self) -> f32 {
        (self.vertical + self.guide_vertical).clamp(VERTICAL_RANGE.0, VERTICAL_RANGE.1)
    }

    fn total_horizontal(&self) -> f32 {
        (self.horizontal + self.guide_horizontal).clamp(HORIZONTAL_RANGE.0, HORIZONTAL_RANGE.1)
    }

    fn total_rotate(&self) -> f32 {
        (self.rotate + self.guide_rotate).clamp(ROTATE_RANGE.0, ROTATE_RANGE.1)
    }

    /// Every transform slider except Scale is at its default. Scale alone still moves pixels,
    /// so the maps use [`Self::transform_is_identity`]; fitting only cares whether any warp
    /// is active and can therefore ignore Scale.
    fn warp_is_identity(&self) -> bool {
        self.distortion == 0.0
            && self.total_vertical() == 0.0
            && self.total_horizontal() == 0.0
            && self.total_rotate() == 0.0
            && self.aspect == 0.0
            && self.offset_x == 0.0
            && self.offset_y == 0.0
    }

    fn transform_is_identity(&self) -> bool {
        self.warp_is_identity() && self.scale == 100.0
    }

    /// The frame the crop rect lives in: the input frame, turned by `rotate90`.
    fn pre_crop_frame(&self, in_frame: [f32; 2]) -> [f32; 2] {
        if (self.rotate90 & 1) != 0 {
            [in_frame[1], in_frame[0]]
        } else {
            in_frame
        }
    }
}

/// The keystone focal length in frame-long-edge units, from the source's lens metadata, or
/// [`PERSP_FOCAL`] when the file lacks a focal length or crop factor. The core hands the
/// shader the same value as `core_globals.lens_focal` (focal / sensor diagonal), which
/// `inverse.wgsl` turns into long-edge units exactly like this. Assumes the geometry input
/// frame has the sensor's aspect (the full photo, not an earlier crop).
fn lens_focal(ctx: &Ctx, in_frame: [f32; 2]) -> f32 {
    let Some(lens) = &ctx.lens else {
        return PERSP_FOCAL;
    };
    let (Some(mm), Some(crop)) = (lens.focal_length, lens.crop_factor) else {
        return PERSP_FOCAL;
    };
    if !(mm > 0.0 && crop > 0.0 && mm.is_finite() && crop.is_finite()) {
        return PERSP_FOCAL;
    }
    // 43.27 mm is the 35 mm film diagonal; divided by the crop factor it is the sensor's.
    let of_diagonal = (mm / (FILM_DIAGONAL_MM / crop)).min(LENS_FOCAL_MAX);
    let (w, h) = (in_frame[0], in_frame[1]);
    let focal = of_diagonal * w.hypot(h) / w.max(h).max(1e-6);
    if focal.is_finite() {
        focal.clamp(FOCAL_RANGE.0, FOCAL_RANGE.1)
    } else {
        PERSP_FOCAL
    }
}

/// Width / height of the aspect preset (None = Free): the label's ratio `r` turned to
/// `max(r, 1/r)` for Landscape or `min(r, 1/r)` for Portrait; Auto follows `pre_frame`.
pub fn geometry_target_aspect(
    aspect: usize,
    orientation: usize,
    pre_frame: [f32; 2],
) -> Option<f32> {
    if aspect == ASPECT_FREE {
        return None;
    }
    let r = match aspect {
        2 => 1.0,
        3 => 4.0 / 5.0,
        4 => 5.0 / 7.0,
        5 => 3.0 / 4.0,
        6 => 2.0 / 3.0,
        7 => 9.0 / 16.0,
        _ => pre_frame[0] / pre_frame[1].max(1e-6),
    };
    let landscape = match orientation {
        1 => true,
        2 => false,
        _ => pre_frame[0] >= pre_frame[1],
    };
    Some(if landscape {
        r.max(1.0 / r)
    } else {
        r.min(1.0 / r)
    })
}

/// The pre-crop frame dimensions (the input `frame` turned by `crop.rotate90`).
pub fn geometry_pre_crop_frame(p: &Params, frame: Rect) -> [f32; 2] {
    GeomParams::from_params(p).pre_crop_frame([frame.width(), frame.height()])
}

fn target_aspect(aspect: usize, orientation: usize, pre_frame: [f32; 2]) -> Option<f32> {
    geometry_target_aspect(aspect, orientation, pre_frame)
}

fn effective_crop(g: &GeomParams, pre_frame: [f32; 2]) -> Rect {
    // Defence in depth: the write path rejects non-finite values, but a hand-built or
    // migrated record must not panic in `clamp`. Treat a bad bound as "uncropped" on its
    // side.
    let finite_or = |v: f32, fallback: f32| if v.is_finite() { v } else { fallback };
    let lo = Pt::new(
        finite_or(g.crop_rect.min.x, 0.0).clamp(0.0, pre_frame[0]),
        finite_or(g.crop_rect.min.y, 0.0).clamp(0.0, pre_frame[1]),
    );
    let hi = Pt::new(
        finite_or(g.crop_rect.max.x, pre_frame[0]).clamp(lo.x, pre_frame[0]),
        finite_or(g.crop_rect.max.y, pre_frame[1]).clamp(lo.y, pre_frame[1]),
    );
    let size = [(hi.x - lo.x).max(1e-4), (hi.y - lo.y).max(1e-4)];
    let Some(ar) = target_aspect(g.crop_aspect, g.orientation, pre_frame) else {
        return Rect::new(lo, Pt::new(lo.x + size[0], lo.y + size[1]));
    };
    let cur = size[0] / size[1];
    if (cur - ar).abs() <= 1e-5 * ar.max(1.0) {
        return Rect::new(lo, Pt::new(lo.x + size[0], lo.y + size[1]));
    }
    let center = [(lo.x + hi.x) * 0.5, (lo.y + hi.y) * 0.5];
    let fit = if cur > ar {
        [size[1] * ar, size[1]]
    } else {
        [size[0], size[0] / ar]
    };
    Rect::new(
        Pt::new(center[0] - fit[0] * 0.5, center[1] - fit[1] * 0.5),
        Pt::new(center[0] + fit[0] * 0.5, center[1] + fit[1] * 0.5),
    )
}

fn fwd_rotate90(p: Pt, frame: [f32; 2], rot90: usize) -> Pt {
    match rot90 & 3 {
        1 => Pt::new(frame[1] - p.y, p.x),
        2 => Pt::new(frame[0] - p.x, frame[1] - p.y),
        3 => Pt::new(p.y, frame[0] - p.x),
        _ => p,
    }
}

fn inv_rotate90(q: Pt, frame: [f32; 2], rot90: usize) -> Pt {
    match rot90 & 3 {
        1 => Pt::new(q.y, frame[1] - q.x),
        2 => Pt::new(frame[0] - q.x, frame[1] - q.y),
        3 => Pt::new(frame[0] - q.y, q.x),
        _ => q,
    }
}

/// Centred isotropic units: `(u, centre, d)` with `u = (p - centre) / d`, `d = max(w, h)`.
fn centred(p: Pt, in_frame: [f32; 2]) -> ([f32; 2], [f32; 2], f32) {
    let c = [in_frame[0] * 0.5, in_frame[1] * 0.5];
    let d = in_frame[0].max(in_frame[1]);
    ([(p.x - c[0]) / d, (p.y - c[1]) / d], c, d)
}

/// Distortion coefficient `k` and the squared half-diagonal (r = 1 at the corners).
fn distortion_k(g: &GeomParams, in_frame: [f32; 2], d: f32) -> (f32, f32) {
    let k = -g.distortion / 100.0 * DISTORT_MAX_K;
    let half_diag2 = (in_frame[0] * in_frame[0] + in_frame[1] * in_frame[1]) * 0.25 / (d * d);
    (k, half_diag2)
}

/// Input → output of the centred transform: distortion, keystone, rotate, aspect, scale,
/// offset. Only the tests' Rust reference maps forward; the app's helpers only invert.
#[cfg(test)]
fn fwd_transform(p: Pt, in_frame: [f32; 2], g: &GeomParams) -> Pt {
    if g.transform_is_identity() {
        return p;
    }
    let ([mut ux, mut uy], c, d) = centred(p, in_frame);

    if g.distortion != 0.0 {
        // Solve r_o (1 + k r_o²) = r_i (normalised radii) on the monotone branch.
        let (k, half_diag2) = distortion_k(g, in_frame, d);
        let ri = ((ux * ux + uy * uy) / half_diag2).sqrt();
        if ri > 0.0 {
            let r_max = if k < 0.0 {
                (1.0 / (-3.0 * k)).sqrt()
            } else {
                f32::INFINITY
            };
            if k < 0.0 && ri >= r_max * (1.0 + k * r_max * r_max) {
                return OUTSIDE;
            }
            let mut r = ri.min(r_max);
            for _ in 0..32 {
                let f = r * (1.0 + k * r * r) - ri;
                let df = 1.0 + 3.0 * k * r * r;
                let next = (r - f / df.max(1e-6)).clamp(0.0, r_max);
                if (next - r).abs() <= 1e-7 * r.max(1.0) {
                    r = next;
                    break;
                }
                r = next;
            }
            let s = r / ri;
            ux *= s;
            uy *= s;
        }
    }

    let vertical = g.total_vertical();
    let horizontal = g.total_horizontal();
    if vertical != 0.0 || horizontal != 0.0 {
        let focal = g.focal;
        let (sa, ca) = (vertical / 100.0 * PERSP_MAX_DEG).to_radians().sin_cos();
        let (sb, cb) = (horizontal / 100.0 * PERSP_MAX_DEG).to_radians().sin_cos();
        let w = 1.0 + (sb * ux + sa * cb * uy) / focal;
        if w <= 1e-5 {
            return OUTSIDE;
        }
        (ux, uy) = ((cb * ux - sa * sb * uy) / w, (ca * uy) / w);
    }

    let rotate = g.total_rotate();
    if rotate != 0.0 {
        let (sr, cr) = rotate.to_radians().sin_cos();
        (ux, uy) = (ux * cr - uy * sr, ux * sr + uy * cr);
    }

    let a = (g.aspect / 200.0).exp2();
    let sc = (g.scale / 100.0).max(1e-4);
    ux = ux * a * sc + g.offset_x / 200.0;
    uy = uy / a * sc + g.offset_y / 200.0;

    Pt::new(c[0] + ux * d, c[1] + uy * d)
}

/// Output → input of the centred transform: the exact reverse of [`fwd_transform`].
fn inv_transform(q: Pt, in_frame: [f32; 2], g: &GeomParams) -> Pt {
    if g.transform_is_identity() {
        return q;
    }
    match inv_to_distortion(q, in_frame, g) {
        Some(u) => undistort(u, in_frame, g),
        None => OUTSIDE,
    }
}

/// The first inverse stages (offset, scale, aspect, rotate, keystone): output position →
/// centred units `u` just before distortion is undone, or `None` past the keystone horizon.
/// Every stage here is affine or a homography, so a straight output edge stays straight.
fn inv_to_distortion(q: Pt, in_frame: [f32; 2], g: &GeomParams) -> Option<[f32; 2]> {
    let ([mut ux, mut uy], _, _) = centred(q, in_frame);

    let sc = (g.scale / 100.0).max(1e-4);
    ux = (ux - g.offset_x / 200.0) / sc;
    uy = (uy - g.offset_y / 200.0) / sc;

    let a = (g.aspect / 200.0).exp2();
    ux /= a;
    uy *= a;

    let rotate = g.total_rotate();
    if rotate != 0.0 {
        let (sr, cr) = (-rotate).to_radians().sin_cos();
        (ux, uy) = (ux * cr - uy * sr, ux * sr + uy * cr);
    }

    let vertical = g.total_vertical();
    let horizontal = g.total_horizontal();
    if vertical != 0.0 || horizontal != 0.0 {
        let focal = g.focal;
        let (sa, ca) = (vertical / 100.0 * PERSP_MAX_DEG).to_radians().sin_cos();
        let (sb, cb) = (horizontal / 100.0 * PERSP_MAX_DEG).to_radians().sin_cos();
        let w = 1.0 - (sb / (focal * cb)) * ux - (sa / (focal * ca * cb)) * uy;
        if w <= 1e-5 {
            return None;
        }
        (ux, uy) = ((ux / cb + (sa * sb / (ca * cb)) * uy) / w, (uy / ca) / w);
    }
    Some([ux, uy])
}

/// The last inverse stage: undo distortion for centred `u` and return the input position.
fn undistort([mut ux, mut uy]: [f32; 2], in_frame: [f32; 2], g: &GeomParams) -> Pt {
    let c = [in_frame[0] * 0.5, in_frame[1] * 0.5];
    let d = in_frame[0].max(in_frame[1]);
    if g.distortion != 0.0 {
        let (k, half_diag2) = distortion_k(g, in_frame, d);
        let r2 = (ux * ux + uy * uy) / half_diag2;
        if k < 0.0 && r2 * (-3.0 * k) >= 1.0 {
            return OUTSIDE;
        }
        let s = 1.0 + k * r2;
        ux *= s;
        uy *= s;
    }
    Pt::new(c[0] + ux * d, c[1] + uy * d)
}

/// Output → input for already-parsed geometry values. Shared by the renderer callback and
/// the crop-coverage test so Constrain crop checks exactly what the shader will read.
fn inverse_geom(g: &GeomParams, in_frame: [f32; 2], out_pos: Pt) -> Pt {
    inv_transform(uncrop(g, in_frame, out_pos), in_frame, g)
}

/// Output → the position the centred transform produced: undoes crop, flips and rotate90.
fn uncrop(g: &GeomParams, in_frame: [f32; 2], out_pos: Pt) -> Pt {
    let pre_frame = g.pre_crop_frame(in_frame);
    let crop = effective_crop(g, pre_frame);
    let mut q = Pt::new(out_pos.x + crop.min.x, out_pos.y + crop.min.y);
    if g.flip_h {
        q.x = pre_frame[0] - q.x;
    }
    if g.flip_v {
        q.y = pre_frame[1] - q.y;
    }
    inv_rotate90(q, in_frame, g.rotate90)
}

/// Whether every sampled border point of the cropped output maps back inside the input.
/// Samples the effective crop (after aspect/orientation), not the whole frame: Constrain
/// only has to keep the pixels the output actually shows free of white. With a lens warp
/// (`lens`, the develop's correction) the input's blank edges, where the lens captured
/// nothing, count as outside too.
fn covers_crop(g: &GeomParams, in_frame: [f32; 2], lens: Option<&LensWarp>) -> bool {
    // 32 steps per edge plus the corners. Under positive distortion an edge can bulge past
    // the input mid-way between sparse samples; 8 steps missed a ~4 px white sliver at 4000 px.
    const N: usize = 32;
    let crop = effective_crop(g, g.pre_crop_frame(in_frame));
    let (w, h) = (crop.width(), crop.height());
    let tol = 1e-5 * in_frame[0].max(in_frame[1]);
    let inside = |q: Pt| {
        q.x >= -tol
            && q.y >= -tol
            && q.x <= in_frame[0] + tol
            && q.y <= in_frame[1] + tol
            && lens.is_none_or(|w| w.covers(in_frame, [q.x, q.y]))
    };
    let corners = [
        Pt::new(0.0, 0.0),
        Pt::new(w, 0.0),
        Pt::new(w, h),
        Pt::new(0.0, h),
    ];
    let mapped = |p: Pt| inside(inverse_geom(g, in_frame, p));
    // Without distortion the map is affine or a homography: straight edges stay straight, so
    // the four mapped corners bound the whole mapped crop. This is the common drag (rotate,
    // keystone, scale) and 8x cheaper than the dense border walk. A lens warp's blank
    // edges are curved, so it always takes the walk.
    if g.distortion == 0.0 && lens.is_none() {
        return corners.iter().all(|&p| mapped(p));
    }
    (0..4).all(|e| {
        let (a, b) = (corners[e], corners[(e + 1) % 4]);
        let uniform = (0..=N).all(|i| {
            let t = i as f32 / N as f32;
            let p = Pt::new(a.x + t * (b.x - a.x), a.y + t * (b.y - a.y));
            mapped(p)
        });
        uniform && axis_crossings_inside(g, in_frame, a, b, &inside)
    })
}

/// Distortion bows an edge most where it crosses the distortion axes (`u_x = 0`, `u_y = 0`),
/// which can fall between uniform samples. Up to the distortion stage the edge `a → b` is a
/// straight segment in `u`, so its crossings are exact and cheap to find.
fn axis_crossings_inside(
    g: &GeomParams,
    in_frame: [f32; 2],
    a: Pt,
    b: Pt,
    inside: &impl Fn(Pt) -> bool,
) -> bool {
    let u = |p: Pt| inv_to_distortion(uncrop(g, in_frame, p), in_frame, g);
    // An endpoint past the keystone horizon already failed the uniform samples.
    let (Some(ua), Some(ub)) = (u(a), u(b)) else {
        return true;
    };
    (0..2).all(|axis| {
        let (p, q) = (ua[axis], ub[axis]);
        if (p > 0.0) == (q > 0.0) || p == q {
            return true;
        }
        let t = p / (p - q);
        let cross = [ua[0] + t * (ub[0] - ua[0]), ua[1] + t * (ub[1] - ua[1])];
        inside(undistort(cross, in_frame, g))
    })
}

/// Constrain crop state: `geometry.constrain` (default true).
pub fn geometry_constrain(p: &Params) -> bool {
    p.get_at_as::<bool>("geometry.constrain").unwrap_or(true)
}

/// Whether Constrain crop can fill the effective crop at the maximum Scale (400 %). The app
/// disables the toggle while this is false, so the user cannot turn on a setting that would
/// leave white in the output.
pub fn geometry_can_constrain(p: &Params, ctx: &Ctx) -> bool {
    let mut g = GeomParams::new(p, ctx);
    g.scale = SCALE_RANGE.1;
    let in_frame = [ctx.frame.width(), ctx.frame.height()];
    covers_crop(&g, in_frame, ctx.lens_warp.as_deref())
}

/// Sets one field of a top-level struct parameter. The geometry schema is two levels deep
/// (`crop.*`, `geometry.*`), and the write path keeps nested traversal private to the core.
fn set_struct_field(p: &mut Params, group: &str, key: &str, v: ParamValue) -> bool {
    if let Some(ParamValue::Struct(m)) = p.0.get_mut(group) {
        m.insert(key.to_string(), v);
        true
    } else {
        false
    }
}

fn default_crop_rect() -> Rect {
    Rect::new(Pt::new(0.0, 0.0), Pt::new(100.0, 100.0))
}

/// `p` with its crop undone (full rect, Free aspect) but every transform kept, and Constrain
/// crop's Scale taken out: what the Crop & Rotate view shows under the crop box (the box is
/// [`geometry_crop_view`]'s). `None` if `p` is not a geometry instance.
pub fn geometry_uncropped(p: &Params) -> Option<Params> {
    let mut out = without_constrain_scale(p);
    if !set_struct_field(
        &mut out,
        "crop",
        "rect",
        ParamValue::Rect(default_crop_rect()),
    ) || !set_struct_field(&mut out, "crop", "aspect", ParamValue::Enum(ASPECT_FREE))
    {
        return None;
    }
    Some(out)
}

/// `p` at Scale 100 % when Constrain crop put it above that (else unchanged).
fn without_constrain_scale(p: &Params) -> Params {
    let mut out = p.clone();
    if geometry_constrain(p) && GeomParams::from_params(p).scale > 100.0 {
        set_struct_field(&mut out, "geometry", "scale", ParamValue::Float(100.0));
        set_struct_field(&mut out, "geometry", "scale_manual", ParamValue::Bool(false));
    }
    out
}

/// `p` as the Crop & Rotate view edits it (`frame` is the tool's input frame). Constrain crop
/// keeps the crop covered by zooming the photo (Scale) under a fixed crop rect; the crop
/// view shows the same picture the other way round, as Lightroom's Constrain to image does:
/// the photo at 100 % ([`geometry_uncropped`]) under the box shrunk about Scale's pivot.
/// Writing that box back as `crop.rect` puts Scale back to 100 % (`on_change`), so the edit
/// shows exactly what the box framed (unless a large Offset pushed the box off the frame,
/// see below). Unchanged when Constrain
/// is off or Scale is at most 100 %; `None` if `p` is not a geometry instance.
pub fn geometry_crop_view(p: &Params, frame: Rect) -> Option<Params> {
    let g = GeomParams::from_params(p);
    let mut out = without_constrain_scale(p);
    let Some(ParamValue::Struct(_)) = p.get_at("crop") else {
        return None;
    };
    if !geometry_constrain(p) || g.scale <= 100.0 {
        return Some(out);
    }
    let in_frame = [frame.width(), frame.height()];
    let pre = g.pre_crop_frame(in_frame);
    let crop = effective_crop(&g, pre);
    // Scale multiplies the centred units before Offset is added (`fwd_transform`), so its
    // pivot is the input frame's centre moved by Offset, carried into the pre-crop frame
    // like any output point (rotate 90°, then the flips).
    let d = in_frame[0].max(in_frame[1]);
    let pivot = Pt::new(
        in_frame[0] * 0.5 + g.offset_x / 200.0 * d,
        in_frame[1] * 0.5 + g.offset_y / 200.0 * d,
    );
    let mut q = fwd_rotate90(pivot, in_frame, g.rotate90);
    if g.flip_h {
        q.x = pre[0] - q.x;
    }
    if g.flip_v {
        q.y = pre[1] - q.y;
    }
    let k = 100.0 / g.scale;
    let at = |x: Pt| Pt::new(q.x + (x.x - q.x) * k, q.y + (x.y - q.y) * k);
    let (lo, hi) = (at(crop.min), at(crop.max));
    // A large Offset can put the pivot outside the frame on the short side, and the box
    // with it: it is moved back inside (it is smaller than the frame), so the commit
    // frames a slightly different picture and refits Scale. Only there.
    let shift = |lo: f32, hi: f32, max: f32| {
        if lo < 0.0 {
            -lo
        } else if hi > max {
            max - hi
        } else {
            0.0
        }
    };
    let (dx, dy) = (shift(lo.x, hi.x, pre[0]), shift(lo.y, hi.y, pre[1]));
    set_struct_field(
        &mut out,
        "crop",
        "rect",
        ParamValue::Rect(Rect::new(
            Pt::new(lo.x + dx, lo.y + dy),
            Pt::new(hi.x + dx, hi.y + dy),
        )),
    );
    Some(out)
}

/// Whether the photo covers `p`'s effective crop at `p`'s Scale (the test Constrain crop
/// fits Scale with). Leaving Crop & Rotate with an uncovered box switches Constrain off.
pub fn geometry_crop_covered(p: &Params, ctx: &Ctx) -> bool {
    covers_crop(
        &GeomParams::new(p, ctx),
        [ctx.frame.width(), ctx.frame.height()],
        ctx.lens_warp.as_deref(),
    )
}

/// Attaches a tool's hooks: the package's `tool.luau` ([`prism_luau`]), built-in or
/// downloaded alike. A Luau hook reaches the app through [`luau_app`]. Fails when the
/// `tool.luau` doesn't load, or `tool.toml` names a hook the tool lacks
/// ([`ToolDef::check_hooks`]).
pub fn attach_hooks(def: &mut ToolDef) -> Result<(), String> {
    prism_luau::attach_with(def, luau_app())?;
    def.check_hooks()
}

/// What Luau hooks reach of the app: the engine's AI mask models ([`luau_ml`]) and the
/// lensfun lookup of `ctx.lens_profile` ([`lensfun::profile`], with the user's profiles).
pub fn luau_app() -> prism_luau::App {
    prism_luau::App {
        ml: Arc::new(luau_ml),
        lens_profile: Arc::new(|ctx| {
            let p = lensfun::profile(ctx.lens.as_deref()?, lensfun::user_profiles(ctx))?;
            Some(prism_luau::LensProfile {
                lens: p.lens,
                k: p.k,
                imported: p.imported,
            })
        }),
    }
}

/// The models a Luau bake's `prism.ml` runs: the engine's AI mask models, if set.
pub fn luau_ml(ctx: &Ctx) -> Option<Arc<dyn prism_luau::Ml>> {
    let models = ctx.tool_data::<ai_mask::MaskModels>()?;
    Some(Arc::new(models.clone()))
}

/// All built-in tool definitions with their callbacks.
pub fn tools() -> Vec<ToolDef> {
    packages()
        .into_iter()
        .map(|mut d| {
            attach_hooks(&mut d).expect("the built-in tools' hooks load");
            d
        })
        .collect()
}

pub struct Builtins;

impl Extension for Builtins {
    fn register(&self, reg: &mut Registry) -> Result<(), RegisterError> {
        tools().into_iter().try_for_each(|t| reg.add_tool(t))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::reference::{Guide, GuideAxis, guide_axis, guide_residual, solve_guide_offsets};

    use prism_core::color::Cct;
    use prism_core::params::ParamKind;
    use prism_core::{Pt, Size};

    /// White Balance's manifest ranges are the ones the decoder clamps as-shot whites to.
    #[test]
    fn white_balance_ranges_match_the_as_shot_clamp() {
        let def = tools()
            .into_iter()
            .find(|d| d.id.0 == "builtin.white_balance")
            .unwrap();
        let range = |key: &str| match def.params.iter().find(|p| p.key == key).map(|p| &p.kind) {
            Some(ParamKind::Float { min, max, .. }) => (f64::from(*min), f64::from(*max)),
            other => panic!("{key}: {other:?}"),
        };
        assert_eq!(range("temperature"), Cct::KELVIN_RANGE);
        assert_eq!(range("tint"), Cct::TINT_RANGE);
        let d = def.default_params();
        assert_eq!(
            (d.get::<f32>("temperature"), d.get::<f32>("tint")),
            (
                Some(Cct::NEUTRAL.kelvin as f32),
                Some(Cct::NEUTRAL.tint as f32)
            )
        );
    }

    const GUIDE_FRAME: [f32; 2] = [1.0, 0.75];

    fn geom_defaults() -> GeomParams {
        GeomParams::from_params(&Params::default())
    }

    /// Guides that are exactly vertical/horizontal in `g`'s output, as stored in the input
    /// frame: inverse-map a known output line through `g`.
    fn solved_guides(g: &GeomParams) -> Vec<Guide> {
        let line = |a: Pt, b: Pt| Guide {
            start: inv_transform(a, GUIDE_FRAME, g),
            end: inv_transform(b, GUIDE_FRAME, g),
        };
        vec![
            line(Pt::new(0.25, 0.15), Pt::new(0.25, 0.85)),
            line(Pt::new(0.7, 0.15), Pt::new(0.7, 0.85)),
            line(Pt::new(0.15, 0.3), Pt::new(0.85, 0.3)),
            line(Pt::new(0.15, 0.7), Pt::new(0.85, 0.7)),
        ]
    }

    fn max_residual(g: &GeomParams, guides: &[Guide]) -> f64 {
        guides
            .iter()
            .map(|guide| {
                let axis = guide_axis(guide);
                guide_residual(g, GUIDE_FRAME, guide, axis).abs()
            })
            .fold(0.0, f64::max)
    }

    #[test]
    fn guided_solve_is_independent_of_crop_orientation() {
        let mut known = geom_defaults();
        known.vertical = 18.0;
        known.horizontal = -12.0;
        known.rotate = 6.0;
        let guides = solved_guides(&known);
        let base = geom_defaults();
        let straight = solve_guide_offsets(&base, GUIDE_FRAME, &guides);
        let mut turned = base;
        turned.rotate90 = 1;
        turned.flip_h = true;
        let rotated = solve_guide_offsets(&turned, GUIDE_FRAME, &guides);
        for i in 0..3 {
            assert!(
                (straight[i] - rotated[i]).abs() < 1e-5,
                "solve changed with crop orientation: {straight:?} vs {rotated:?}"
            );
        }
        assert_eq!(guide_axis(&guides[0]), GuideAxis::Vertical);
        assert_eq!(guide_axis(&guides[2]), GuideAxis::Horizontal);
    }

    #[test]
    fn guided_one_guide_solves_rotation_only() {
        let mut known = geom_defaults();
        known.rotate = 12.0;
        let guides = solved_guides(&known);
        // A single vertical guide: rotation levels it and keystone stays zero.
        let [v, h, r] = solve_guide_offsets(&geom_defaults(), GUIDE_FRAME, &guides[..1]);
        assert_eq!((v, h), (0.0, 0.0));
        let mut solved = geom_defaults();
        solved.guide_rotate = r;
        assert!(
            max_residual(&solved, &guides[..1]) < 1e-4,
            "residual {}",
            max_residual(&solved, &guides[..1])
        );
        assert!((solved.total_rotate() - 12.0).abs() < 0.01);
    }

    #[test]
    fn guided_four_guides_recover_known_keystone_and_rotation() {
        let mut known = geom_defaults();
        known.vertical = 25.0;
        known.horizontal = -15.0;
        known.rotate = 5.0;
        known.focal = 1.6;
        let guides = solved_guides(&known);
        let mut base = geom_defaults();
        base.focal = 1.6;
        let [v, h, r] = solve_guide_offsets(&base, GUIDE_FRAME, &guides);
        let mut solved = geom_defaults();
        solved.focal = 1.6;
        solved.guide_vertical = v;
        solved.guide_horizontal = h;
        solved.guide_rotate = r;
        assert!(
            max_residual(&solved, &guides) < 1e-4,
            "residual {}",
            max_residual(&solved, &guides)
        );
        assert!((solved.total_vertical() - 25.0).abs() < 0.5, "{v}");
        assert!((solved.total_horizontal() + 15.0).abs() < 0.5, "{h}");
        assert!((solved.total_rotate() - 5.0).abs() < 0.5, "{r}");
    }

    #[test]
    fn guided_solve_works_without_lens_focal_and_with_four_guides() {
        let mut known = geom_defaults();
        known.vertical = -30.0;
        known.rotate = -8.0;
        let guides = solved_guides(&known);
        let [v, h, r] = solve_guide_offsets(&geom_defaults(), GUIDE_FRAME, &guides);
        let mut solved = geom_defaults();
        solved.guide_vertical = v;
        solved.guide_horizontal = h;
        solved.guide_rotate = r;
        assert!(
            max_residual(&solved, &guides) < 1e-4,
            "residual {}",
            max_residual(&solved, &guides)
        );
    }

    #[test]
    fn lens_focal_uses_focal_length_and_crop_factor() {
        let mut ctx = Ctx::new(1.0, Size::new(1, 1), Rect::from_size(1.0, 0.75));
        assert_eq!(lens_focal(&ctx, GUIDE_FRAME), PERSP_FOCAL);
        ctx.lens = Some(Arc::new(prism_core::io::LensInfo {
            focal_length: Some(50.0),
            crop_factor: Some(1.0),
            ..Default::default()
        }));
        // 50 mm on the 36 mm width of a 3:2 full frame, in long-edge units.
        let frame_3_2 = [1.0, 2.0 / 3.0];
        assert!((lens_focal(&ctx, frame_3_2) - 50.0 / 36.0).abs() < 1e-5);
        ctx.lens = Some(Arc::new(prism_core::io::LensInfo {
            focal_length: Some(50.0),
            crop_factor: None,
            ..Default::default()
        }));
        assert_eq!(lens_focal(&ctx, GUIDE_FRAME), PERSP_FOCAL);
    }
}
