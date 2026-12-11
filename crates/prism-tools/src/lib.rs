#[macro_use]
extern crate prism_core;
use prism_core::geom::{Pt, Rect};
use prism_core::io::LensWarp;
use prism_core::params::{ParamPath, ParamSchema, ParamValue};
use prism_core::registry::{Extension, RegisterError, Registry};
use prism_core::tool::{Ctx, ToolDef};
use prism_core::Params;
use std::sync::Arc;

#[macro_use]
mod option_enum;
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
pub use prism_luau as luau;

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

const PERSP_MAX_DEG: f32 = 22.0;
const UNKNOWN_LENS_FOCAL_LONG_EDGES: f32 = 1.0;
const FULL_FRAME_DIAGONAL_MM: f32 = 43.266_615;
const LENS_FOCAL_MAX: f32 = 1000.0;
const FOCAL_RANGE: (f32, f32) = (0.05, 50.0);
const DISTORT_MAX_K: f32 = 0.25;
const OUTSIDE: Pt = Pt { x: -1e6, y: -1e6 };

option_enum!(pub enum CropAspect default Original {
    Original = "original",
    Free = "free",
    Square = "1_1",
    FourByFive = "4_5",
    FiveBySeven = "5_7",
    ThreeByFour = "3_4",
    TwoByThree = "2_3",
    NineBySixteen = "9_16",
});

option_enum!(pub enum CropOrientation default Auto {
    Auto = "auto",
    Landscape = "landscape",
    Portrait = "portrait",
});

option_enum!(pub enum RightAngleTurn default Upright {
    Upright = "0",
    Quarter = "90",
    Half = "180",
    ThreeQuarter = "270",
});

impl CropAspect {
    fn width_over_height(self, pre_frame: [f32; 2]) -> Option<f32> {
        match self {
            Self::Free => None,
            Self::Original => Some(pre_frame[0] / pre_frame[1].max(1e-6)),
            Self::Square => Some(1.0),
            Self::FourByFive => Some(4.0 / 5.0),
            Self::FiveBySeven => Some(5.0 / 7.0),
            Self::ThreeByFour => Some(3.0 / 4.0),
            Self::TwoByThree => Some(2.0 / 3.0),
            Self::NineBySixteen => Some(9.0 / 16.0),
        }
    }
}

impl CropOrientation {
    pub fn is_landscape(self, pre_frame: [f32; 2]) -> bool {
        match self {
            Self::Landscape => true,
            Self::Portrait => false,
            Self::Auto => pre_frame[0] >= pre_frame[1],
        }
    }
}

impl RightAngleTurn {
    pub fn swaps_axes(self) -> bool {
        matches!(self, Self::Quarter | Self::ThreeQuarter)
    }
}

const SCALE_RANGE: (f32, f32) = (50.0, 400.0);
const VERTICAL_RANGE: (f32, f32) = (-100.0, 100.0);
const HORIZONTAL_RANGE: (f32, f32) = (-100.0, 100.0);
const ROTATE_RANGE: (f32, f32) = (-45.0, 45.0);
pub const GUIDE_MAX: usize = 4;

#[derive(Clone, Copy, Debug)]
struct GeomParams {
    crop_rect: Rect,
    crop_aspect: CropAspect,
    orientation: CropOrientation,
    rotate90: RightAngleTurn,
    flip_h: bool,
    flip_v: bool,
    distortion: f32,
    vertical: f32,
    horizontal: f32,
    rotate: f32,
    aspect: f32,
    scale: f32,
    offset_x: f32,
    offset_y: f32,
    guide_vertical: f32,
    guide_horizontal: f32,
    guide_rotate: f32,
    lens_focal_long_edges: f32,
}

impl GeomParams {
    fn new(p: &Params, ctx: &Ctx) -> Self {
        Self::with_focal(p, lens_focal(ctx, [ctx.frame.width(), ctx.frame.height()]))
    }

    fn from_params(p: &Params) -> Self {
        Self::with_focal(p, UNKNOWN_LENS_FOCAL_LONG_EDGES)
    }

    fn with_focal(p: &Params, focal: f32) -> Self {
        let f = |k: &ParamPath, d: f32| p.at_as(k).unwrap_or(d);
        Self {
            crop_rect: p
                .at_as(param_path!("crop.rect"))
                .unwrap_or_else(|| Rect::new(Pt::new(0.0, 0.0), Pt::new(100.0, 100.0))),
            crop_aspect: CropAspect::chosen_at(p, param_path!("crop.aspect")).unwrap_or(CropAspect::MANIFEST_DEFAULT),
            orientation: CropOrientation::chosen_at(p, param_path!("crop.orientation")).unwrap_or(CropOrientation::MANIFEST_DEFAULT),
            rotate90: RightAngleTurn::chosen_at(p, param_path!("crop.rotate90")).unwrap_or(RightAngleTurn::MANIFEST_DEFAULT),
            flip_h: p.at_as(param_path!("crop.flip_h")).unwrap_or(false),
            flip_v: p.at_as(param_path!("crop.flip_v")).unwrap_or(false),
            distortion: f(param_path!("geometry.distortion"), 0.0),
            vertical: f(param_path!("geometry.vertical"), 0.0),
            horizontal: f(param_path!("geometry.horizontal"), 0.0),
            rotate: f(param_path!("geometry.rotate"), 0.0),
            aspect: f(param_path!("geometry.aspect"), 0.0),
            scale: f(param_path!("geometry.scale"), 100.0),
            offset_x: f(param_path!("geometry.offset_x"), 0.0),
            offset_y: f(param_path!("geometry.offset_y"), 0.0),
            guide_vertical: f(param_path!("geometry.guide_vertical"), 0.0),
            guide_horizontal: f(param_path!("geometry.guide_horizontal"), 0.0),
            guide_rotate: f(param_path!("geometry.guide_rotate"), 0.0),
            lens_focal_long_edges: focal,
        }
    }

    fn total_vertical(&self) -> f32 {
        (self.vertical + self.guide_vertical).clamp(VERTICAL_RANGE.0, VERTICAL_RANGE.1)
    }

    fn total_horizontal(&self) -> f32 {
        (self.horizontal + self.guide_horizontal).clamp(HORIZONTAL_RANGE.0, HORIZONTAL_RANGE.1)
    }

    fn total_rotate(&self) -> f32 {
        (self.rotate + self.guide_rotate).clamp(ROTATE_RANGE.0, ROTATE_RANGE.1)
    }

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

    fn pre_crop_frame(&self, in_frame: [f32; 2]) -> [f32; 2] {
        if self.rotate90.swaps_axes() {
            [in_frame[1], in_frame[0]]
        } else {
            in_frame
        }
    }
}

fn lens_focal(ctx: &Ctx, in_frame: [f32; 2]) -> f32 {
    let Some(lens) = &ctx.lens else {
        return UNKNOWN_LENS_FOCAL_LONG_EDGES;
    };
    let (Some(mm), Some(crop)) = (lens.focal_length, lens.crop_factor) else {
        return UNKNOWN_LENS_FOCAL_LONG_EDGES;
    };
    if !(mm > 0.0 && crop > 0.0 && mm.is_finite() && crop.is_finite()) {
        return UNKNOWN_LENS_FOCAL_LONG_EDGES;
    }
    let sensor_diagonal_mm = FULL_FRAME_DIAGONAL_MM / crop;
    let of_diagonal = (mm / sensor_diagonal_mm).min(LENS_FOCAL_MAX);
    let (w, h) = (in_frame[0], in_frame[1]);
    let focal = of_diagonal * w.hypot(h) / w.max(h).max(1e-6);
    if focal.is_finite() {
        focal.clamp(FOCAL_RANGE.0, FOCAL_RANGE.1)
    } else {
        UNKNOWN_LENS_FOCAL_LONG_EDGES
    }
}

pub fn geometry_target_aspect(
    aspect: CropAspect,
    orientation: CropOrientation,
    pre_frame: [f32; 2],
) -> Option<f32> {
    let r = aspect.width_over_height(pre_frame)?;
    Some(if orientation.is_landscape(pre_frame) {
        r.max(1.0 / r)
    } else {
        r.min(1.0 / r)
    })
}

#[derive(Clone, Copy)]
pub struct BuiltinGeometry<'a> {
    schema: &'a ParamSchema,
}

impl<'a> BuiltinGeometry<'a> {
    pub const TOOL_ID: &'static str = "builtin.geometry";

    pub fn of(def: &'a ToolDef) -> Option<Self> {
        (def.id.0 == Self::TOOL_ID).then_some(Self { schema: &def.params })
    }

    pub fn turn(self, p: &Params) -> RightAngleTurn {
        GeomParams::from_params(p).rotate90
    }

    pub fn pre_crop_frame(self, p: &Params, frame: Rect) -> [f32; 2] {
        GeomParams::from_params(p).pre_crop_frame([frame.width(), frame.height()])
    }

    pub fn constrain(self, p: &Params) -> bool {
        geometry_constrain(p)
    }

    pub fn can_constrain(self, p: &Params, ctx: &Ctx) -> bool {
        geometry_can_constrain(p, ctx)
    }

    pub fn crop_covered(self, p: &Params, ctx: &Ctx) -> bool {
        geometry_crop_covered(p, ctx)
    }

    pub fn uncropped(self, p: &Params) -> Option<Params> {
        geometry_uncropped(self.schema, p)
    }

    pub fn crop_view(self, p: &Params, frame: Rect) -> Option<Params> {
        geometry_crop_view(self.schema, p, frame)
    }
}

fn effective_crop(g: &GeomParams, pre_frame: [f32; 2]) -> Rect {
    let finite_or =
        |v: f32, fallback: f32| if v.is_finite() { v } else { fallback };
    let lo = Pt::new(
        finite_or(g.crop_rect.min.x, 0.0).clamp(0.0, pre_frame[0]),
        finite_or(g.crop_rect.min.y, 0.0).clamp(0.0, pre_frame[1]),
    );
    let hi = Pt::new(
        finite_or(g.crop_rect.max.x, pre_frame[0]).clamp(lo.x, pre_frame[0]),
        finite_or(g.crop_rect.max.y, pre_frame[1]).clamp(lo.y, pre_frame[1]),
    );
    let size = [(hi.x - lo.x).max(1e-4), (hi.y - lo.y).max(1e-4)];
    let Some(ar) = geometry_target_aspect(g.crop_aspect, g.orientation, pre_frame) else {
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

fn fwd_rotate90(p: Pt, frame: [f32; 2], turn: RightAngleTurn) -> Pt {
    match turn {
        RightAngleTurn::Upright => p,
        RightAngleTurn::Quarter => Pt::new(frame[1] - p.y, p.x),
        RightAngleTurn::Half => Pt::new(frame[0] - p.x, frame[1] - p.y),
        RightAngleTurn::ThreeQuarter => Pt::new(p.y, frame[0] - p.x),
    }
}

fn inv_rotate90(q: Pt, frame: [f32; 2], turn: RightAngleTurn) -> Pt {
    match turn {
        RightAngleTurn::Upright => q,
        RightAngleTurn::Quarter => Pt::new(q.y, frame[1] - q.x),
        RightAngleTurn::Half => Pt::new(frame[0] - q.x, frame[1] - q.y),
        RightAngleTurn::ThreeQuarter => Pt::new(frame[0] - q.y, q.x),
    }
}

fn centred(p: Pt, in_frame: [f32; 2]) -> ([f32; 2], [f32; 2], f32) {
    let c = [in_frame[0] * 0.5, in_frame[1] * 0.5];
    let d = in_frame[0].max(in_frame[1]);
    ([(p.x - c[0]) / d, (p.y - c[1]) / d], c, d)
}

fn distortion_k(g: &GeomParams, in_frame: [f32; 2], d: f32) -> (f32, f32) {
    let k = -g.distortion / 100.0 * DISTORT_MAX_K;
    let half_diag2 = (in_frame[0] * in_frame[0] + in_frame[1] * in_frame[1]) * 0.25 / (d * d);
    (k, half_diag2)
}

#[cfg(test)]
fn fwd_transform(p: Pt, in_frame: [f32; 2], g: &GeomParams) -> Pt {
    if g.transform_is_identity() {
        return p;
    }
    let ([mut ux, mut uy], c, d) = centred(p, in_frame);

    if g.distortion != 0.0 {
        let (k, half_diag2) = distortion_k(g, in_frame, d);
        let ri = ((ux * ux + uy * uy) / half_diag2).sqrt();
        if ri > 0.0 {
            let Some(r) = solve_ro_times_1_plus_k_ro2_eq_ri_on_monotone_branch(ri, k) else {
                return OUTSIDE;
            };
            let s = r / ri;
            ux *= s;
            uy *= s;
        }
    }

    let vertical = g.total_vertical();
    let horizontal = g.total_horizontal();
    if vertical != 0.0 || horizontal != 0.0 {
        let focal = g.lens_focal_long_edges;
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

#[cfg(test)]
fn solve_ro_times_1_plus_k_ro2_eq_ri_on_monotone_branch(ri: f32, k: f32) -> Option<f32> {
    let r_max = if k < 0.0 {
        (1.0 / (-3.0 * k)).sqrt()
    } else {
        f32::INFINITY
    };
    if k < 0.0 && ri >= r_max * (1.0 + k * r_max * r_max) {
        return None;
    }
    let mut r = ri.min(r_max);
    for _ in 0..32 {
        let f = r * (1.0 + k * r * r) - ri;
        let df = 1.0 + 3.0 * k * r * r;
        let next = (r - f / df.max(1e-6)).clamp(0.0, r_max);
        if (next - r).abs() <= 1e-7 * r.max(1.0) {
            return Some(next);
        }
        r = next;
    }
    Some(r)
}

fn inv_transform(q: Pt, in_frame: [f32; 2], g: &GeomParams) -> Pt {
    if g.transform_is_identity() {
        return q;
    }
    match inv_to_distortion(q, in_frame, g) {
        Some(u) => undistort(u, in_frame, g),
        None => OUTSIDE,
    }
}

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
        let focal = g.lens_focal_long_edges;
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

fn inverse_geom(g: &GeomParams, in_frame: [f32; 2], out_pos: Pt) -> Pt {
    inv_transform(uncrop(g, in_frame, out_pos), in_frame, g)
}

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

fn covers_crop(g: &GeomParams, in_frame: [f32; 2], lens: Option<&LensWarp>) -> bool {
    const STEPS_PER_EDGE: usize = 32;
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
    let edges_straight =
        g.distortion == 0.0 && lens.is_none();
    if edges_straight {
        return corners.iter().all(|&p| mapped(p));
    }
    (0..4).all(|e| {
        let (a, b) = (corners[e], corners[(e + 1) % 4]);
        let uniform = (0..=STEPS_PER_EDGE).all(|i| {
            let t = i as f32 / STEPS_PER_EDGE as f32;
            let p = Pt::new(a.x + t * (b.x - a.x), a.y + t * (b.y - a.y));
            mapped(p)
        });
        uniform && axis_crossings_inside(g, in_frame, a, b, &inside)
    })
}

fn axis_crossings_inside(
    g: &GeomParams,
    in_frame: [f32; 2],
    a: Pt,
    b: Pt,
    inside: &impl Fn(Pt) -> bool,
) -> bool {
    let u = |p: Pt| inv_to_distortion(uncrop(g, in_frame, p), in_frame, g);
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

fn geometry_constrain(p: &Params) -> bool {
    p.at_as::<bool>(param_path!("geometry.constrain")).unwrap_or(true)
}

fn geometry_can_constrain(p: &Params, ctx: &Ctx) -> bool {
    let mut g = GeomParams::new(p, ctx);
    g.scale = SCALE_RANGE.1;
    let in_frame = [ctx.frame.width(), ctx.frame.height()];
    covers_crop(&g, in_frame, ctx.lens_warp.as_deref())
}

fn set_struct_field(schema: &ParamSchema, p: &mut Params, group: &str, key: &str, v: ParamValue) -> bool {
    let Some(ParamValue::Struct(_)) = p.at(&prism_core::ParamPath::key(group)) else {
        return false;
    };
    let path = ParamPath::key(group).field(key);
    schema.write_computed_value(p, &path, v).is_ok()
}

fn default_crop_rect() -> Rect {
    Rect::new(Pt::new(0.0, 0.0), Pt::new(100.0, 100.0))
}

fn geometry_uncropped(schema: &ParamSchema, p: &Params) -> Option<Params> {
    let mut out = without_constrain_scale(schema, p);
    if !set_struct_field(
        schema,
        &mut out,
        "crop",
        "rect",
        ParamValue::Rect(default_crop_rect()),
    ) || !set_struct_field(schema, &mut out, "crop", "aspect", ParamValue::Enum(CropAspect::Free.key().into()))
    {
        return None;
    }
    Some(out)
}

fn without_constrain_scale(schema: &ParamSchema, p: &Params) -> Params {
    let mut out = p.clone();
    if geometry_constrain(p) && GeomParams::from_params(p).scale > 100.0 {
        set_struct_field(schema, &mut out, "geometry", "scale", ParamValue::Float(100.0));
        set_struct_field(schema, &mut out, "geometry", "scale_manual", ParamValue::Bool(false));
    }
    out
}

fn geometry_crop_view(schema: &ParamSchema, p: &Params, frame: Rect) -> Option<Params> {
    let g = GeomParams::from_params(p);
    let mut out = without_constrain_scale(schema, p);
    let Some(ParamValue::Struct(_)) = p.at(param_path!("crop")) else {
        return None;
    };
    if !geometry_constrain(p) || g.scale <= 100.0 {
        return Some(out);
    }
    let in_frame = [frame.width(), frame.height()];
    let pre = g.pre_crop_frame(in_frame);
    let crop = effective_crop(&g, pre);
    let d = in_frame[0].max(in_frame[1]);
    let scale_pivot = Pt::new(
        in_frame[0] * 0.5 + g.offset_x / 200.0 * d,
        in_frame[1] * 0.5 + g.offset_y / 200.0 * d,
    );
    let mut q = fwd_rotate90(
        scale_pivot,
        in_frame,
        g.rotate90,
    );
    if g.flip_h {
        q.x = pre[0] - q.x;
    }
    if g.flip_v {
        q.y = pre[1] - q.y;
    }
    let k = 100.0 / g.scale;
    let at = |x: Pt| Pt::new(q.x + (x.x - q.x) * k, q.y + (x.y - q.y) * k);
    let (lo, hi) = (at(crop.min), at(crop.max));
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
        schema,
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

fn geometry_crop_covered(p: &Params, ctx: &Ctx) -> bool {
    covers_crop(
        &GeomParams::new(p, ctx),
        [ctx.frame.width(), ctx.frame.height()],
        ctx.lens_warp.as_deref(),
    )
}

pub fn attach_hooks(def: &mut ToolDef) -> Result<(), String> {
    prism_luau::attach(def, &luau_host())?;
    def.check_hooks()
}

pub fn luau_host() -> prism_luau::Host {
    prism_luau::Host {
        ml: Some(Arc::new(luau_ml)),
        lens_profiles: Some(Arc::new(|ctx| {
            let p = lensfun::profile(ctx.lens.as_deref()?, lensfun::user_profiles(ctx))?;
            Some(prism_luau::LensProfile {
                lens: p.lens,
                k: p.k_r1_at_photo_corners,
                imported: p.imported,
            })
        })),
    }
}

pub fn luau_ml(ctx: &Ctx) -> Option<Arc<dyn prism_luau::Ml>> {
    let models = ctx.tool_data::<ai_mask::MaskModels>()?;
    Some(Arc::new(models.clone()))
}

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

    #[test]
    fn geometry_option_enums_match_the_manifest() {
        let def = tools().into_iter().find(|d| d.id.0 == "builtin.geometry").unwrap();
        let Some(ParamKind::Struct { fields }) =
            def.params.iter().find(|p| p.key == "crop").map(|p| &p.kind)
        else {
            panic!("geometry has a `crop` struct");
        };
        let field = |key: &str| &fields.iter().find(|f| f.key == key).unwrap().kind;
        use crate::option_enum::assert_matches_manifest;
        assert_matches_manifest(field("aspect"), CropAspect::ALL, CropAspect::key, CropAspect::MANIFEST_DEFAULT, "crop.aspect");
        assert_matches_manifest(field("orientation"), CropOrientation::ALL, CropOrientation::key, CropOrientation::MANIFEST_DEFAULT, "crop.orientation");
        assert_matches_manifest(field("rotate90"), RightAngleTurn::ALL, RightAngleTurn::key, RightAngleTurn::MANIFEST_DEFAULT, "crop.rotate90");
    }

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
            (d.at_as::<f32>(param_path!("temperature")), d.at_as::<f32>(param_path!("tint"))),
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
        turned.rotate90 = RightAngleTurn::Quarter;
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
        let [v, h, r] = solve_guide_offsets(&geom_defaults(), GUIDE_FRAME, &guides[..1]);
        assert_eq!((v, h), (0.0, 0.0), "one vertical guide levels; keystone stays zero");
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
        known.lens_focal_long_edges = 1.6;
        let guides = solved_guides(&known);
        let mut base = geom_defaults();
        base.lens_focal_long_edges = 1.6;
        let [v, h, r] = solve_guide_offsets(&base, GUIDE_FRAME, &guides);
        let mut solved = geom_defaults();
        solved.lens_focal_long_edges = 1.6;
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

    fn float_range(def: &ToolDef, group: Option<&str>, key: &str) -> (f32, f32) {
        let specs = match group {
            None => &def.params[..],
            Some(g) => match &def.params.iter().find(|p| p.key == g).unwrap().kind {
                ParamKind::Struct { fields } => fields,
                other => panic!("{g}: {other:?}"),
            },
        };
        match &specs.iter().find(|p| p.key == key).unwrap().kind {
            ParamKind::Float { min, max, .. } => (*min, *max),
            other => panic!("{key}: {other:?}"),
        }
    }

    fn builtin(id: &str) -> ToolDef {
        tools().into_iter().find(|d| d.id.0 == id).unwrap()
    }

    #[test]
    fn slider_ranges_in_code_match_the_tool_tomls() {
        let geometry = builtin("builtin.geometry");
        for (key, range) in [
            ("scale", SCALE_RANGE),
            ("vertical", VERTICAL_RANGE),
            ("horizontal", HORIZONTAL_RANGE),
            ("rotate", ROTATE_RANGE),
        ] {
            assert_eq!(float_range(&geometry, Some("geometry"), key), range, "geometry.{key}");
        }
        let radial = builtin("builtin.mask.radial");
        assert_eq!(float_range(&radial, None, "radius_x"), crate::reference::RADIUS_RANGE);
        assert_eq!(float_range(&radial, None, "radius_y"), crate::reference::RADIUS_RANGE);
    }

    #[test]
    fn lens_focal_limits_match_inverse_wgsl() {
        let wgsl = include_str!("../tools/geometry/inverse.wgsl");
        let clamp = format!("{:?}, {:?})", FOCAL_RANGE.0, FOCAL_RANGE.1);
        assert!(wgsl.contains(&clamp), "inverse.wgsl clamps the focal to {clamp}");
    }

    #[test]
    fn lens_focal_uses_focal_length_and_crop_factor() {
        let mut ctx = Ctx::new(1.0, Size::new(1, 1), Rect::from_size(1.0, 0.75));
        assert_eq!(lens_focal(&ctx, GUIDE_FRAME), UNKNOWN_LENS_FOCAL_LONG_EDGES);
        ctx.lens = Some(Arc::new(prism_core::io::LensInfo {
            focal_length: Some(50.0),
            crop_factor: Some(1.0),
            ..Default::default()
        }));
        let frame_3_2 = [1.0, 2.0 / 3.0];
        assert!(
            (lens_focal(&ctx, frame_3_2) - 50.0 / 36.0).abs()
                < 1e-5,
            "50 mm on the 36 mm width of a 3:2 full frame, in long-edge units"
        );
        ctx.lens = Some(Arc::new(prism_core::io::LensInfo {
            focal_length: Some(50.0),
            crop_factor: None,
            ..Default::default()
        }));
        assert_eq!(lens_focal(&ctx, GUIDE_FRAME), UNKNOWN_LENS_FOCAL_LONG_EDGES);
    }
}
