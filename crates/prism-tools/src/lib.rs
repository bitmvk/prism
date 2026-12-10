use prism_core::color::Cct;
use prism_core::geom::{Pt, Rect, rotate};
use prism_core::io::LensWarp;
use prism_core::params::{Curve, ParamKind, ParamValue, Stroke, StrokePoint, WheelVal};
use prism_core::registry::{Extension, RegisterError, Registry};
use prism_core::tool::{
    Ctx, FrameProbe, Handle, HandleShape, MigrateFn, OnChangeFn, Phase, ProbeCtx, ToolDef,
};
use prism_core::{ParamPath, Params};
use std::sync::Arc;

pub mod ai_mask;
pub mod lensfun;
pub mod matting;
pub mod vignette_correction;

const SHARED_WGSL_KEEPING_PRESENCE_SPATIAL_AND_FUSED_PATHS_ON_ONE_MATH: &[(&str, &[u8])] = &[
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
                .chain(SHARED_WGSL_KEEPING_PRESENCE_SPATIAL_AND_FUSED_PATHS_ON_ONE_MATH.iter())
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
        package!("white_balance", ["tool.toml", "shader.wgsl", "icon.svg"]),
        package!("tone_curve", ["tool.toml", "shader.wgsl", "icon.svg"]),
        package!("hsl", ["tool.toml", "shader.wgsl", "icon.svg"]),
        package!("color_grading", ["tool.toml", "shader.wgsl", "icon.svg"]),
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
        package!("geometry", ["tool.toml", "inverse.wgsl", "icon.svg"]),
        package!("mask/linear", ["tool.toml", "shader.wgsl", "icon.svg"]),
        package!("mask/radial", ["tool.toml", "shader.wgsl", "icon.svg"]),
        package!("mask/brush", ["tool.toml", "shader.wgsl", "icon.svg", "eraser.svg"]),
        package!("mask/luminance", ["tool.toml", "shader.wgsl", "icon.svg"]),
        package!("mask/color", ["tool.toml", "shader.wgsl", "icon.svg"]),
        package!(
            "mask/subject",
            [
                "tool.toml",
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
        package!("raw/vignette", ["tool.toml", "shader.wgsl", "icon.svg"]),
        package!("demosaic/bilinear", ["tool.toml", "main.wgsl", "icon.svg"]),
        package!("demosaic/mhc", ["tool.toml", "main.wgsl", "icon.svg"]),
    ]
}

fn migrate_tone_curve(from: u32, mut p: Params) -> Params {
    if from >= 2 {
        return p;
    }
    p.0.entry("luminance".into())
        .or_insert_with(|| ParamValue::Curve(Curve::identity()));
    const VS_CURVE_FLAT_AT_NO_CHANGE: f32 = 0.5;
    for key in ["lum_sat", "hue_hue", "hue_sat", "hue_lum"] {
        p.0.entry(key.into())
            .or_insert_with(|| ParamValue::Curve(Curve::flat(VS_CURVE_FLAT_AT_NO_CHANGE)));
    }
    p
}

const BRUSH_ERASE: usize = 1;

fn migrate_brush(from: u32, mut p: Params) -> Params {
    if from >= 2 {
        return p;
    }
    if let Some(ParamValue::Bool(erase)) = p.0.remove("erase") {
        p.set("mode", ParamValue::Enum(if erase { BRUSH_ERASE } else { 0 }));
    }
    if let Some(ParamValue::Float(h)) = p.0.remove("hardness") {
        p.set("feather", ParamValue::Float(100.0 - h));
    }
    p
}

struct WbSchema {
    defaults: Params,
    custom: usize,
}

impl WbSchema {
    fn of(def: &ToolDef) -> Self {
        let custom = def
            .params
            .iter()
            .find_map(|p| match (&p.key[..], &p.kind) {
                ("mode", ParamKind::Enum { options, .. }) => {
                    options.iter().position(|o| o == "Custom")
                }
                _ => None,
            })
            .expect("White Balance's `mode` has a Custom option");
        Self {
            defaults: def.default_params(),
            custom,
        }
    }

    fn is_custom(&self, p: &Params) -> bool {
        p.get::<usize>("mode") == Some(self.custom)
    }

    fn values(p: &Params) -> (f32, f32) {
        (
            p.get::<f32>("temperature").unwrap_or_default(),
            p.get::<f32>("tint").unwrap_or_default(),
        )
    }

    fn as_shot_resets_to_identity_defaults_so_nothing_photo_specific_is_saved(&self) -> (f32, f32) {
        Self::values(&self.defaults)
    }

    fn custom_starts_from_as_shot_so_the_photo_does_not_change(&self, ctx: &Ctx) -> (f32, f32) {
        self.white_custom_adapts_from_like_shader_core_as_shot(ctx)
    }

    fn white_custom_adapts_from_like_shader_core_as_shot(&self, ctx: &Ctx) -> (f32, f32) {
        ctx.as_shot
            .map(|c| (c.kelvin as f32, c.tint as f32))
            .unwrap_or_else(|| Self::values(&self.defaults))
    }
}

fn white_balance_on_change(def: &ToolDef) -> OnChangeFn {
    let wb = WbSchema::of(def);
    Arc::new(move |p, ctx, changed| {
        let custom = wb.is_custom(p);
        let (temperature, tint) = if changed.is("mode") {
            if custom {
                wb.custom_starts_from_as_shot_so_the_photo_does_not_change(ctx)
            } else {
                wb.as_shot_resets_to_identity_defaults_so_nothing_photo_specific_is_saved()
            }
        } else if !custom && (changed.is("temperature") || changed.is("tint")) {
            let moving_temp_or_tint_in_as_shot_switches_to_custom = wb.custom;
            p.set(
                "mode",
                ParamValue::Enum(moving_temp_or_tint_in_as_shot_switches_to_custom),
            );
            wb.custom_starts_from_as_shot_so_the_photo_does_not_change(ctx)
        } else {
            return;
        };
        p.set("temperature", temperature);
        p.set("tint", tint);
    })
}

fn white_balance_migrate(def: &ToolDef) -> MigrateFn {
    let wb = WbSchema::of(def);
    Arc::new(move |from, mut p| {
        if from < 2 {
            let (t0, n0) = WbSchema::values(&wb.defaults);
            let temperature = p.get::<f32>("temperature").unwrap_or(t0);
            const V1_MAGENTA_1E4_DUV_TO_LIGHTROOM_GREEN_3000_DUV: f32 = -0.3;
            let tint = p
                .get::<f32>("tint")
                .map_or(n0, |n| n * V1_MAGENTA_1E4_DUV_TO_LIGHTROOM_GREEN_3000_DUV);
            let v1_at_defaults_becomes_as_shot = (temperature, tint) == (t0, n0);
            if v1_at_defaults_becomes_as_shot {
                return wb.defaults.clone();
            }
            p.set("mode", ParamValue::Enum(wb.custom));
            p.set("temperature", temperature);
            p.set("tint", tint);
        }
        p
    })
}

#[cfg_attr(not(test), allow(dead_code))]
fn v1_light_on_a_raw_needs_the_as_shot_white_a_params_only_migration_lacks(
    light: Cct,
    as_shot: Cct,
) -> Option<Cct> {
    let xyz =
        prism_core::color::bradford(Cct::NEUTRAL.xy(), as_shot.xy()).apply(light.xy().to_xyz());
    let sum: f64 = xyz.iter().sum();
    Cct::from_xy(prism_core::color::Chromaticity::new(
        xyz[0] / sum,
        xyz[1] / sum,
    ))
}

const PERSP_MAX_DEG: f32 = 22.0;
const UNKNOWN_LENS_FOCAL_LONG_EDGES: f32 = 1.0;
const FULL_FRAME_DIAGONAL_MM: f32 = 43.266_615;
const LENS_FOCAL_MAX: f32 = 1000.0;
const FOCAL_RANGE: (f32, f32) = (0.05, 50.0);
const DISTORT_MAX_K: f32 = 0.25;
const OUTSIDE_NO_INPUT_CORE_FILLS_WHITE: Pt = Pt { x: -1e6, y: -1e6 };
const ASPECT_FREE: usize = 1;
const SCALE_RANGE: (f32, f32) = (50.0, 400.0);
const VERTICAL_RANGE: (f32, f32) = (-100.0, 100.0);
const HORIZONTAL_RANGE: (f32, f32) = (-100.0, 100.0);
const ROTATE_RANGE: (f32, f32) = (-45.0, 45.0);
pub const GUIDE_MAX: usize = 4;
const GUIDE_MAX_AS_ON_CHANGE_CANNOT_SHORTEN_THE_LIST_IT_WAS_CALLED_FOR: usize = GUIDE_MAX;

#[derive(Clone, Copy, Debug, PartialEq)]
struct Guide {
    start: Pt,
    end: Pt,
}

#[derive(Clone, Copy, Debug)]
struct GeomParams {
    crop_rect: Rect,
    crop_aspect: usize,
    orientation: usize,
    rotate90: usize,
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
    scale_manual: bool,
    guide_vertical: f32,
    guide_horizontal: f32,
    guide_rotate: f32,
    focal_long_edges_from_lens_metadata_not_params: f32,
}

impl GeomParams {
    fn new(p: &Params, ctx: &Ctx) -> Self {
        Self::with_focal(p, lens_focal_assuming_input_has_the_sensor_aspect(ctx, [ctx.frame.width(), ctx.frame.height()]))
    }

    fn for_reading_params_not_keystone_maps(p: &Params) -> Self {
        Self::with_focal(p, UNKNOWN_LENS_FOCAL_LONG_EDGES)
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
            scale_manual: p.get_at_as("geometry.scale_manual").unwrap_or(false),
            guide_vertical: f("geometry.guide_vertical", 0.0),
            guide_horizontal: f("geometry.guide_horizontal", 0.0),
            guide_rotate: f("geometry.guide_rotate", 0.0),
            focal_long_edges_from_lens_metadata_not_params: focal,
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

    fn warp_is_identity_ignoring_scale_which_still_moves_pixels(&self) -> bool {
        self.distortion == 0.0
            && self.total_vertical() == 0.0
            && self.total_horizontal() == 0.0
            && self.total_rotate() == 0.0
            && self.aspect == 0.0
            && self.offset_x == 0.0
            && self.offset_y == 0.0
    }

    fn transform_is_identity(&self) -> bool {
        self.warp_is_identity_ignoring_scale_which_still_moves_pixels() && self.scale == 100.0
    }

    fn pre_crop_frame(&self, in_frame: [f32; 2]) -> [f32; 2] {
        if (self.rotate90 & 1) != 0 {
            [in_frame[1], in_frame[0]]
        } else {
            in_frame
        }
    }
}

fn stored_guides(p: &Params) -> Vec<(Guide, bool)> {
    let Some(ParamValue::List(items)) = p.get_at("geometry.guides") else {
        return Vec::new();
    };
    let field = |v: &ParamValue, key: &str| match v {
        ParamValue::Struct(m) => m.get(key).cloned(),
        _ => None,
    };
    let point = |v: &ParamValue, key: &str| match field(v, key) {
        Some(ParamValue::Point(p)) => Some(p),
        _ => None,
    };
    items
        .iter()
        .filter_map(|v| {
            let enabled = !matches!(field(v, "enabled"), Some(ParamValue::Bool(false)));
            Some((
                Guide {
                    start: point(v, "start")?,
                    end: point(v, "end")?,
                },
                enabled,
            ))
        })
        .take(GUIDE_MAX_AS_ON_CHANGE_CANNOT_SHORTEN_THE_LIST_IT_WAS_CALLED_FOR)
        .collect()
}

fn guides_from(p: &Params) -> Vec<Guide> {
    stored_guides(p)
        .into_iter()
        .filter_map(|(g, enabled)| enabled.then_some(g))
        .collect()
}

fn has_guides(p: &Params) -> bool {
    !stored_guides(p).is_empty()
}

fn lens_focal_assuming_input_has_the_sensor_aspect(ctx: &Ctx, in_frame: [f32; 2]) -> f32 {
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

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum GuideAxis {
    Vertical,
    Horizontal,
}

fn guide_axis_in_input_frame_as_crop_turns_come_after(guide: &Guide) -> GuideAxis {
    let dx = guide.end.x - guide.start.x;
    let dy = guide.end.y - guide.start.y;
    if dy.abs() >= dx.abs() {
        GuideAxis::Vertical
    } else {
        GuideAxis::Horizontal
    }
}

fn guide_residual(g: &GeomParams, in_frame: [f32; 2], guide: &Guide, axis: GuideAxis) -> f64 {
    let a = fwd_transform(guide.start, in_frame, g);
    let b = fwd_transform(guide.end, in_frame, g);
    if a == OUTSIDE_NO_INPUT_CORE_FILLS_WHITE || b == OUTSIDE_NO_INPUT_CORE_FILLS_WHITE {
        return 1.0;
    }
    let (dx, dy) = (b.x - a.x, b.y - a.y);
    let len = dx.hypot(dy).max(1e-6);
    let diff = match axis {
        GuideAxis::Vertical => dx,
        GuideAxis::Horizontal => dy,
    };
    let sine_of_angle_error_so_long_guides_do_not_dominate_short_ones = diff / len;
    sine_of_angle_error_so_long_guides_do_not_dominate_short_ones as f64
}

fn with_guide_offsets(base: &GeomParams, x: [f64; 3]) -> GeomParams {
    let mut g = *base;
    g.guide_vertical = x[0] as f32;
    g.guide_horizontal = x[1] as f32;
    g.guide_rotate = x[2] as f32;
    g
}

fn guide_bounds_keeping_rendered_totals_in_slider_ranges(base: &GeomParams) -> [[f64; 2]; 3] {
    let bound = |lo: f32, hi: f32, manual: f32, field: (f32, f32)| {
        let lo = (lo - manual).max(field.0);
        let hi = (hi - manual).min(field.1);
        [lo.min(hi) as f64, lo.max(hi) as f64]
    };
    [
        bound(
            VERTICAL_RANGE.0,
            VERTICAL_RANGE.1,
            base.vertical,
            VERTICAL_RANGE,
        ),
        bound(
            HORIZONTAL_RANGE.0,
            HORIZONTAL_RANGE.1,
            base.horizontal,
            HORIZONTAL_RANGE,
        ),
        bound(ROTATE_RANGE.0, ROTATE_RANGE.1, base.rotate, ROTATE_RANGE),
    ]
}

fn guide_residuals(
    base: &GeomParams,
    in_frame: [f32; 2],
    guides: &[Guide],
    axes: &[GuideAxis],
    x: [f64; 3],
) -> Vec<f64> {
    let g = with_guide_offsets(base, x);
    guides
        .iter()
        .zip(axes)
        .map(|(guide, axis)| guide_residual(&g, in_frame, guide, *axis))
        .collect()
}

fn solve3(mut a: [[f64; 3]; 3], mut b: [f64; 3]) -> Option<[f64; 3]> {
    for col in 0..3 {
        let piv = (col..3).max_by(|&i, &j| a[i][col].abs().total_cmp(&a[j][col].abs()))?;
        if a[piv][col].abs() < 1e-12 {
            return None;
        }
        a.swap(col, piv);
        b.swap(col, piv);
        let pivot = a[col];
        for row in col + 1..3 {
            let f = a[row][col] / pivot[col];
            for (k, v) in a[row][col..].iter_mut().enumerate() {
                *v -= f * pivot[col + k];
            }
            b[row] -= f * b[col];
        }
    }
    let mut x = [0.0; 3];
    for i in (0..3).rev() {
        let s: f64 = (i + 1..3).map(|k| a[i][k] * x[k]).sum();
        x[i] = (b[i] - s) / a[i][i];
    }
    Some(x)
}

fn without_manual_sliders_as_rendering_adds_them_on_top(base: &GeomParams) -> GeomParams {
    let mut solve_base = *base;
    solve_base.vertical = 0.0;
    solve_base.horizontal = 0.0;
    solve_base.rotate = 0.0;
    solve_base.guide_vertical = 0.0;
    solve_base.guide_horizontal = 0.0;
    solve_base.guide_rotate = 0.0;
    solve_base
}

fn solve_guide_offsets(base: &GeomParams, in_frame: [f32; 2], guides: &[Guide]) -> [f32; 3] {
    const REG_ONLY_KEEPS_NORMAL_EQUATIONS_SOLVABLE_TOO_SMALL_TO_PICK_MIN_NORM: f64 = 1e-9;
    const REG: f64 = REG_ONLY_KEEPS_NORMAL_EQUATIONS_SOLVABLE_TOO_SMALL_TO_PICK_MIN_NORM;
    if guides.is_empty() {
        return [0.0; 3];
    }
    let solve_base = without_manual_sliders_as_rendering_adds_them_on_top(base);
    let axes: Vec<GuideAxis> = guides.iter().map(guide_axis_in_input_frame_as_crop_turns_come_after).collect();
    let mut active = [true; 3];
    let one_line_cannot_fix_a_keystone_so_it_only_levels = guides.len() == 1;
    if one_line_cannot_fix_a_keystone_so_it_only_levels {
        active[0] = false;
        active[1] = false;
    } else {
        active[0] = axes.contains(&GuideAxis::Vertical);
        active[1] = axes.contains(&GuideAxis::Horizontal);
    }
    let bounds = guide_bounds_keeping_rendered_totals_in_slider_ranges(&solve_base);
    let clamp = |x: [f64; 3]| {
        [
            x[0].clamp(bounds[0][0], bounds[0][1]),
            x[1].clamp(bounds[1][0], bounds[1][1]),
            x[2].clamp(bounds[2][0], bounds[2][1]),
        ]
    };
    let residual_cost = |x: [f64; 3]| {
        let residuals: f64 = guide_residuals(&solve_base, in_frame, guides, &axes, x)
            .iter()
            .map(|v| v * v)
            .sum();
        let regulariser: f64 = x.iter().map(|v| v * v).sum::<f64>() * REG;
        residuals + regulariser
    };
    let mut x = [0.0; 3];
    let mut cost = residual_cost(x);
    let mut lambda = 1e-3;
    for _ in 0..64 {
        let r = guide_residuals(&solve_base, in_frame, guides, &axes, x);
        if r.iter().all(|v| v.abs() < 1e-7) {
            break;
        }
        let mut jac = vec![[0.0; 3]; r.len()];
        for j in 0..3 {
            if !active[j] {
                continue;
            }
            let h = 0.25;
            let mut xp = x;
            xp[j] = (xp[j] + h).min(bounds[j][1]);
            if xp[j] - x[j] < 1e-6 {
                xp[j] = (x[j] - h).max(bounds[j][0]);
                let step = x[j] - xp[j];
                if step < 1e-6 {
                    continue;
                }
                let rp = guide_residuals(&solve_base, in_frame, guides, &axes, xp);
                for k in 0..r.len() {
                    jac[k][j] = (r[k] - rp[k]) / step;
                }
            } else {
                let step = xp[j] - x[j];
                let rp = guide_residuals(&solve_base, in_frame, guides, &axes, xp);
                for k in 0..r.len() {
                    jac[k][j] = (rp[k] - r[k]) / step;
                }
            }
        }
        let mut a = [[0.0; 3]; 3];
        let mut b = [0.0; 3];
        for i in 0..3 {
            if !active[i] {
                a[i][i] = 1.0;
                continue;
            }
            for k in 0..r.len() {
                b[i] -= jac[k][i] * r[k];
            }
            b[i] -= REG * x[i];
            for j in 0..3 {
                if active[j] {
                    a[i][j] = (0..r.len()).map(|k| jac[k][i] * jac[k][j]).sum();
                }
            }
            a[i][i] += REG;
            a[i][i] = a[i][i] * (1.0 + lambda) + 1e-12;
        }
        let Some(delta) = solve3(a, b) else {
            break;
        };
        let trial = clamp([x[0] + delta[0], x[1] + delta[1], x[2] + delta[2]]);
        let trial_cost = residual_cost(trial);
        if trial_cost < cost {
            let step = (0..3).map(|i| (trial[i] - x[i]).abs()).fold(0.0, f64::max);
            x = trial;
            cost = trial_cost;
            lambda = (lambda * 0.3).max(1e-9);
            if step < 1e-4 {
                break;
            }
        } else {
            lambda = (lambda * 10.0).min(1e9);
            if lambda >= 1e9 {
                break;
            }
        }
    }
    [x[0] as f32, x[1] as f32, x[2] as f32]
}

fn update_guide_solution(p: &mut Params, ctx: &Ctx, solve: bool) {
    let in_frame = [ctx.frame.width(), ctx.frame.height()];
    let guides = guides_from(p);
    if guides.is_empty() {
        for key in ["guide_vertical", "guide_horizontal", "guide_rotate"] {
            set_struct_field(p, "geometry", key, ParamValue::Float(0.0));
        }
        return;
    }
    if !solve {
        return;
    }
    let g = GeomParams::new(p, ctx);
    let [vertical, horizontal, rotate] = solve_guide_offsets(&g, in_frame, &guides);
    set_struct_field(p, "geometry", "guide_vertical", ParamValue::Float(vertical));
    set_struct_field(
        p,
        "geometry",
        "guide_horizontal",
        ParamValue::Float(horizontal),
    );
    set_struct_field(p, "geometry", "guide_rotate", ParamValue::Float(rotate));
}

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

pub fn geometry_pre_crop_frame(p: &Params, frame: Rect) -> [f32; 2] {
    GeomParams::for_reading_params_not_keystone_maps(p).pre_crop_frame([frame.width(), frame.height()])
}

fn target_aspect(aspect: usize, orientation: usize, pre_frame: [f32; 2]) -> Option<f32> {
    geometry_target_aspect(aspect, orientation, pre_frame)
}

fn effective_crop(g: &GeomParams, pre_frame: [f32; 2]) -> Rect {
    let finite_or_uncropped_side_so_migrated_records_never_panic_in_clamp =
        |v: f32, fallback: f32| if v.is_finite() { v } else { fallback };
    let finite_or = finite_or_uncropped_side_so_migrated_records_never_panic_in_clamp;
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
                return OUTSIDE_NO_INPUT_CORE_FILLS_WHITE;
            };
            let s = r / ri;
            ux *= s;
            uy *= s;
        }
    }

    let vertical = g.total_vertical();
    let horizontal = g.total_horizontal();
    if vertical != 0.0 || horizontal != 0.0 {
        let focal = g.focal_long_edges_from_lens_metadata_not_params;
        let (sa, ca) = (vertical / 100.0 * PERSP_MAX_DEG).to_radians().sin_cos();
        let (sb, cb) = (horizontal / 100.0 * PERSP_MAX_DEG).to_radians().sin_cos();
        let w = 1.0 + (sb * ux + sa * cb * uy) / focal;
        if w <= 1e-5 {
            return OUTSIDE_NO_INPUT_CORE_FILLS_WHITE;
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
    match inv_to_distortion_through_affine_and_homography_stages_keeping_lines_straight(q, in_frame, g) {
        Some(u) => undistort(u, in_frame, g),
        None => OUTSIDE_NO_INPUT_CORE_FILLS_WHITE,
    }
}

fn inv_to_distortion_through_affine_and_homography_stages_keeping_lines_straight(q: Pt, in_frame: [f32; 2], g: &GeomParams) -> Option<[f32; 2]> {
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
        let focal = g.focal_long_edges_from_lens_metadata_not_params;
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
            return OUTSIDE_NO_INPUT_CORE_FILLS_WHITE;
        }
        let s = 1.0 + k * r2;
        ux *= s;
        uy *= s;
    }
    Pt::new(c[0] + ux * d, c[1] + uy * d)
}

fn geometry_inverse(p: &Params, ctx: &Ctx, out_pos: Pt) -> Pt {
    let g = GeomParams::new(p, ctx);
    inverse_geom_shared_by_renderer_and_constrain_so_both_read_the_same(&g, [ctx.frame.width(), ctx.frame.height()], out_pos)
}

fn inverse_geom_shared_by_renderer_and_constrain_so_both_read_the_same(g: &GeomParams, in_frame: [f32; 2], out_pos: Pt) -> Pt {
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

fn geometry_forward(p: &Params, ctx: &Ctx, in_pos: Pt) -> Pt {
    let g = GeomParams::new(p, ctx);
    let in_frame = [ctx.frame.width(), ctx.frame.height()];
    let pre_frame = g.pre_crop_frame(in_frame);
    let crop = effective_crop(&g, pre_frame);

    let mut q = fwd_transform(in_pos, in_frame, &g);
    q = fwd_rotate90(q, in_frame, g.rotate90);
    if g.flip_h {
        q.x = pre_frame[0] - q.x;
    }
    if g.flip_v {
        q.y = pre_frame[1] - q.y;
    }
    Pt::new(q.x - crop.min.x, q.y - crop.min.y)
}

fn covers_crop(g: &GeomParams, in_frame: [f32; 2], lens: Option<&LensWarp>) -> bool {
    const STEPS_PER_EDGE_AS_8_MISSED_A_4PX_BULGE_AT_4000PX: usize = 32;
    const N: usize = STEPS_PER_EDGE_AS_8_MISSED_A_4PX_BULGE_AT_4000PX;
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
    let mapped = |p: Pt| inside(inverse_geom_shared_by_renderer_and_constrain_so_both_read_the_same(g, in_frame, p));
    let straight_edges_stay_straight_so_mapped_corners_bound_the_crop =
        g.distortion == 0.0 && lens.is_none();
    if straight_edges_stay_straight_so_mapped_corners_bound_the_crop {
        return corners.iter().all(|&p| mapped(p));
    }
    (0..4).all(|e| {
        let (a, b) = (corners[e], corners[(e + 1) % 4]);
        let uniform = (0..=N).all(|i| {
            let t = i as f32 / N as f32;
            let p = Pt::new(a.x + t * (b.x - a.x), a.y + t * (b.y - a.y));
            mapped(p)
        });
        uniform && distortion_axis_crossings_where_edges_bow_most_are_inside(g, in_frame, a, b, &inside)
    })
}

fn distortion_axis_crossings_where_edges_bow_most_are_inside(
    g: &GeomParams,
    in_frame: [f32; 2],
    a: Pt,
    b: Pt,
    inside: &impl Fn(Pt) -> bool,
) -> bool {
    let u = |p: Pt| inv_to_distortion_through_affine_and_homography_stages_keeping_lines_straight(uncrop(g, in_frame, p), in_frame, g);
    const PAST_THE_KEYSTONE_HORIZON_ALREADY_FAILED_THE_UNIFORM_SAMPLES: bool = true;
    let (Some(ua), Some(ub)) = (u(a), u(b)) else {
        return PAST_THE_KEYSTONE_HORIZON_ALREADY_FAILED_THE_UNIFORM_SAMPLES;
    };
    let edge_is_straight_in_u_up_to_distortion_so_crossings_are_exact = (ua, ub);
    let (ua, ub) = edge_is_straight_in_u_up_to_distortion_so_crossings_are_exact;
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

fn fit_scale_zooming_in_only_and_whether_max_covers(p: &Params, ctx: &Ctx) -> (f32, bool) {
    let in_frame = [ctx.frame.width(), ctx.frame.height()];
    let g = GeomParams::new(p, ctx);
    let lens = ctx.lens_warp.as_deref();
    if g.warp_is_identity_ignoring_scale_which_still_moves_pixels() && lens.is_none() {
        return (100.0, true);
    }
    let covers = |pct: f32| {
        let mut t = g;
        t.scale = pct;
        covers_crop(&t, in_frame, lens)
    };
    let (base, hi_pct) = (100.0f32, SCALE_RANGE.1);
    if covers(base) {
        return (base, true);
    }
    if !covers(hi_pct) {
        return (hi_pct, false);
    }
    let (mut lo, mut hi) = (base, hi_pct);
    let coverage_grows_with_scale_so_seed_the_bracket_from_current_for_small_drags =
        g.scale.clamp(lo, hi);
    let current = coverage_grows_with_scale_so_seed_the_bracket_from_current_for_small_drags;
    if current > lo && current < hi {
        if covers(current) {
            hi = current;
        } else {
            lo = current;
        }
    }
    for _ in 0..16 {
        let mid = (lo + hi) * 0.5;
        if covers(mid) {
            hi = mid;
        } else {
            lo = mid;
        }
    }
    (((hi * 100.0).ceil() / 100.0).clamp(base, hi_pct), true)
}

fn geometry_is_untouched_so_v5_kept_the_crop_constrained(p: &Params) -> bool {
    let g = GeomParams::for_reading_params_not_keystone_maps(p);
    warps_default_ignoring_rotate_as_straighten_owns_it(&g) && !has_guides(p) && !g.scale_manual
}

fn warps_default_ignoring_rotate_as_straighten_owns_it(g: &GeomParams) -> bool {
    g.distortion == 0.0
        && g.total_vertical() == 0.0
        && g.total_horizontal() == 0.0
        && g.aspect == 0.0
        && g.offset_x == 0.0
        && g.offset_y == 0.0
}

pub fn geometry_constrain(p: &Params) -> bool {
    p.get_at_as::<bool>("geometry.constrain").unwrap_or(true)
}

pub fn geometry_can_constrain(p: &Params, ctx: &Ctx) -> bool {
    let mut g = GeomParams::new(p, ctx);
    g.scale = SCALE_RANGE.1;
    let in_frame = [ctx.frame.width(), ctx.frame.height()];
    covers_crop(&g, in_frame, ctx.lens_warp.as_deref())
}

fn set_struct_field(p: &mut Params, group: &str, key: &str, v: ParamValue) -> bool {
    if let Some(ParamValue::Struct(m)) = p.0.get_mut(group) {
        m.insert(key.to_string(), v);
        true
    } else {
        false
    }
}

fn geometry_on_change(p: &mut Params, ctx: &Ctx, changed: &ParamPath) {
    let in_frame = [ctx.frame.width(), ctx.frame.height()];
    let set = |p: &mut Params, path: &str, v: ParamValue| {
        if let Some((group, key)) = path.split_once('.') {
            set_struct_field(p, group, key, v);
        }
    };
    let get = |p: &Params, path: &str, d: f32| p.get_at_as::<f32>(path).unwrap_or(d);

    if changed.is("crop") {
        let v = get(p, "crop.straighten", 0.0);
        set(p, "geometry.rotate", ParamValue::Float(v));
    } else if changed.is("geometry") {
        return sync_straighten_only_as_whole_geometry_writes_are_restored_after_on_change(p);
    } else if changed.is("crop.straighten") {
        let v = get(p, "crop.straighten", 0.0);
        set(p, "geometry.rotate", ParamValue::Float(v));
    } else if changed.is("geometry.rotate") {
        let v = get(p, "geometry.rotate", 0.0);
        set(p, "crop.straighten", ParamValue::Float(v));
    } else if changed.is("crop.rotate90") {
        let reset_as_the_rect_lived_in_the_old_orientation = default_crop_rect();
        set(
            p,
            "crop.rect",
            ParamValue::Rect(reset_as_the_rect_lived_in_the_old_orientation),
        );
    } else if changed.is("crop.flip_h") || changed.is("crop.flip_v") {
        let g = GeomParams::for_reading_params_not_keystone_maps(p);
        let pre = g.pre_crop_frame(in_frame);
        let r = if changed.is("crop.flip_h") {
            let (lo, hi) = (
                g.crop_rect.min.x.clamp(0.0, pre[0]),
                g.crop_rect.max.x.clamp(0.0, pre[0]),
            );
            let full_width_framed_and_mirroring_would_push_the_sentinel_out_of_bounds =
                g.crop_rect.min.x <= 0.0 && g.crop_rect.max.x >= pre[0];
            if full_width_framed_and_mirroring_would_push_the_sentinel_out_of_bounds {
                g.crop_rect
            } else {
                Rect::new(
                    Pt::new(pre[0] - hi, g.crop_rect.min.y),
                    Pt::new(pre[0] - lo, g.crop_rect.max.y),
                )
            }
        } else {
            let (lo, hi) = (
                g.crop_rect.min.y.clamp(0.0, pre[1]),
                g.crop_rect.max.y.clamp(0.0, pre[1]),
            );
            let full_height_framed_and_mirroring_would_push_the_sentinel_out_of_bounds =
                g.crop_rect.min.y <= 0.0 && g.crop_rect.max.y >= pre[1];
            if full_height_framed_and_mirroring_would_push_the_sentinel_out_of_bounds {
                g.crop_rect
            } else {
                Rect::new(
                    Pt::new(g.crop_rect.min.x, pre[1] - hi),
                    Pt::new(g.crop_rect.max.x, pre[1] - lo),
                )
            }
        };
        let mirrored_in_the_pre_crop_frame_keeping_the_same_content_framed = r;
        set(
            p,
            "crop.rect",
            ParamValue::Rect(mirrored_in_the_pre_crop_frame_keeping_the_same_content_framed),
        );
    }
    let only_guides_and_distortion_move_where_a_guide_lands_in_the_input_frame =
        changed.is("geometry.guides") || changed.is("geometry.distortion");
    update_guide_solution(
        p,
        ctx,
        only_guides_and_distortion_move_where_a_guide_lands_in_the_input_frame,
    );
    let constrain = geometry_constrain(p);
    let geometry_tab_changes_refit_as_crop_and_rotate_works_at_100_percent = [
        "geometry.distortion",
        "geometry.vertical",
        "geometry.horizontal",
        "geometry.rotate",
        "geometry.aspect",
        "geometry.offset_x",
        "geometry.offset_y",
        "geometry.guides",
    ]
    .iter()
    .any(|k| changed.is(k));
    let uncovers = geometry_tab_changes_refit_as_crop_and_rotate_works_at_100_percent;
    if changed.is("geometry.constrain") {
        if constrain {
            let (scale, _app_disables_the_toggle_when_uncoverable_as_changed_cannot_be_rewritten) =
                fit_scale_zooming_in_only_and_whether_max_covers(p, ctx);
            set(p, "geometry.scale", ParamValue::Float(scale));
        } else {
            set(p, "geometry.scale", ParamValue::Float(100.0));
        }
        set(p, "geometry.scale_manual", ParamValue::Bool(false));
    } else if changed.is("geometry.scale") {
        let sc = get(p, "geometry.scale", 100.0);
        let reset_to_100_is_refit_by_the_app_rerunning_the_constrain_switch = sc == 100.0;
        let manual = !reset_to_100_is_refit_by_the_app_rerunning_the_constrain_switch;
        set(p, "geometry.scale_manual", ParamValue::Bool(manual));
        if manual && constrain && sc < fit_scale_zooming_in_only_and_whether_max_covers(p, ctx).0 {
            set(p, "geometry.constrain", ParamValue::Bool(false));
        }
    } else if changed.is("crop.rect") {
        let box_was_set_over_the_photo_at_100_percent_in_the_crop_view =
            constrain && get(p, "geometry.scale", 100.0) > 100.0;
        if box_was_set_over_the_photo_at_100_percent_in_the_crop_view {
            set(p, "geometry.scale", ParamValue::Float(100.0));
            set(p, "geometry.scale_manual", ParamValue::Bool(false));
        }
    } else if constrain && uncovers {
        let (scale, covered) = fit_scale_zooming_in_only_and_whether_max_covers(p, ctx);
        set(p, "geometry.scale", ParamValue::Float(scale));
        set(p, "geometry.scale_manual", ParamValue::Bool(false));
        if !covered {
            set(p, "geometry.constrain", ParamValue::Bool(false));
        }
    }
}

fn sync_straighten_only_as_whole_geometry_writes_are_restored_after_on_change(p: &mut Params) {
    let v = p.get_at_as::<f32>("geometry.rotate").unwrap_or(0.0);
    set_struct_field(p, "crop", "straighten", ParamValue::Float(v));
}

fn default_crop_rect() -> Rect {
    Rect::new(Pt::new(0.0, 0.0), Pt::new(100.0, 100.0))
}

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

fn without_constrain_scale(p: &Params) -> Params {
    let mut out = p.clone();
    if geometry_constrain(p) && GeomParams::for_reading_params_not_keystone_maps(p).scale > 100.0 {
        set_struct_field(&mut out, "geometry", "scale", ParamValue::Float(100.0));
        set_struct_field(&mut out, "geometry", "scale_manual", ParamValue::Bool(false));
    }
    out
}

pub fn geometry_crop_view(p: &Params, frame: Rect) -> Option<Params> {
    let g = GeomParams::for_reading_params_not_keystone_maps(p);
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
    let d = in_frame[0].max(in_frame[1]);
    let scale_pivot_is_centre_moved_by_offset_as_scale_applies_before_offset = Pt::new(
        in_frame[0] * 0.5 + g.offset_x / 200.0 * d,
        in_frame[1] * 0.5 + g.offset_y / 200.0 * d,
    );
    let mut q = fwd_rotate90(
        scale_pivot_is_centre_moved_by_offset_as_scale_applies_before_offset,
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
    let shift_back_inside_when_a_large_offset_pushed_the_pivot_out = |lo: f32, hi: f32, max: f32| {
        if lo < 0.0 {
            -lo
        } else if hi > max {
            max - hi
        } else {
            0.0
        }
    };
    let shift = shift_back_inside_when_a_large_offset_pushed_the_pivot_out;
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

pub fn geometry_crop_covered(p: &Params, ctx: &Ctx) -> bool {
    covers_crop(
        &GeomParams::new(p, ctx),
        [ctx.frame.width(), ctx.frame.height()],
        ctx.lens_warp.as_deref(),
    )
}

fn geometry_drag(p: &mut Params, ctx: &Ctx, id: &str, pos: Pt) {
    let frame = ctx.frame;
    let g = GeomParams::for_reading_params_not_keystone_maps(p);
    let pre = g.pre_crop_frame([frame.width(), frame.height()]);
    let r = effective_crop(&g, pre);
    if id == "rect" {
        let next = crop_move_unlimited_by_constrain_which_acts_on_the_geometry_tab_only(p, ctx, r, pos);
        set_struct_field(p, "crop", "rect", ParamValue::Rect(next));
        return;
    }
    let (anchor, sx, sy) = match id {
        "tl" => (r.max, -1.0f32, -1.0f32),
        "tr" => (Pt::new(r.min.x, r.max.y), 1.0, -1.0),
        "br" => (r.min, 1.0, 1.0),
        "bl" => (Pt::new(r.max.x, r.min.y), -1.0, 1.0),
        _ => return,
    };
    let max_w = if sx > 0.0 {
        pre[0] - anchor.x
    } else {
        anchor.x
    }
    .max(1e-4);
    let max_h = if sy > 0.0 {
        pre[1] - anchor.y
    } else {
        anchor.y
    }
    .max(1e-4);
    let min_side = (pre[0].min(pre[1]) * 0.02).max(1e-3);
    let mut w = ((pos.x - anchor.x) * sx).clamp(min_side.min(max_w), max_w);
    let mut h = ((pos.y - anchor.y) * sy).clamp(min_side.min(max_h), max_h);
    if let Some(ar) = target_aspect(g.crop_aspect, g.orientation, pre) {
        let t_max = (max_w / ar).min(max_h);
        let t_min = (min_side / ar).max(min_side).min(t_max);
        let t = ((w * ar + h) / (ar * ar + 1.0)).clamp(t_min, t_max);
        w = t * ar;
        h = t;
    }
    let other = Pt::new(anchor.x + sx * w, anchor.y + sy * h);
    let next = Rect::new(
        Pt::new(anchor.x.min(other.x), anchor.y.min(other.y)),
        Pt::new(anchor.x.max(other.x), anchor.y.max(other.y)),
    );
    set_struct_field(p, "crop", "rect", ParamValue::Rect(next));
}

fn crop_move_unlimited_by_constrain_which_acts_on_the_geometry_tab_only(p: &Params, ctx: &Ctx, r: Rect, pos: Pt) -> Rect {
    let pre = GeomParams::for_reading_params_not_keystone_maps(p).pre_crop_frame([ctx.frame.width(), ctx.frame.height()]);
    let (w, h) = (r.width().min(pre[0]), r.height().min(pre[1]));
    let x = (pos.x - w * 0.5).clamp(0.0, pre[0] - w);
    let y = (pos.y - h * 0.5).clamp(0.0, pre[1] - h);
    Rect::new(Pt::new(x, y), Pt::new(x + w, y + h))
}

fn migrate_geometry(from: u32, mut p: Params) -> Params {
    if from < 2 {
        p = v1_to_v2_keeps_the_frame_so_constrain_starts_on_like_v1_auto_crop(&p);
    }
    if from < 3 {
        v2_to_v3_moves_constrain_from_crop_to_geometry(&mut p);
    }
    if from < 4 {
        v3_to_v4_adds_hidden_fields_at_defaults_as_no_user_edits_existed(&mut p);
    }
    if from < 5 {
        v4_to_v5_enables_every_guide_as_v4_showed_and_solved_all(&mut p);
    }
    if from < 6 {
        v5_to_v6_makes_constrain_the_only_truth_keeping_renders(&mut p);
    }
    p
}

fn v1_to_v2_keeps_the_frame_so_constrain_starts_on_like_v1_auto_crop(p: &Params) -> Params {
    {
        let f = |k: &str, d: f32| p.get_at_as::<f32>(k).unwrap_or(d);
        let b = |k: &str| p.get_at_as::<bool>(k).unwrap_or(false);
        let aspect: usize = p.get_at_as("crop.aspect").unwrap_or(0).min(7);
        let orientation = match (b("crop.portrait"), aspect) {
            (true, _) => 2,
            (false, 2..) => 1,
            (false, _) => 0,
        };
        let rotate =
            (f("rotate.straighten", 0.0) + f("perspective.rotate", 0.0)).clamp(-45.0, 45.0);
        let geometry: [(&str, f32); 8] = [
            ("distortion", 0.0),
            ("vertical", f("perspective.vertical", 0.0)),
            ("horizontal", f("perspective.horizontal", 0.0)),
            ("rotate", rotate),
            ("aspect", f("perspective.aspect", 0.0)),
            (
                "scale",
                f("perspective.scale", 100.0).clamp(SCALE_RANGE.0, SCALE_RANGE.1),
            ),
            ("offset_x", f("perspective.offset_x", 0.0)),
            ("offset_y", f("perspective.offset_y", 0.0)),
        ];
        let crop = [
            (
                "rect",
                ParamValue::Rect(p.get_at_as("crop.rect").unwrap_or_else(default_crop_rect)),
            ),
            ("aspect", ParamValue::Enum(aspect)),
            ("orientation", ParamValue::Enum(orientation)),
            ("straighten", ParamValue::Float(rotate)),
            (
                "rotate90",
                ParamValue::Enum(p.get_at_as::<usize>("rotate.rotate90").unwrap_or(0).min(3)),
            ),
            ("flip_h", ParamValue::Bool(b("rotate.flip_h"))),
            ("flip_v", ParamValue::Bool(b("rotate.flip_v"))),
            ("constrain", ParamValue::Bool(true)),
        ];
        let mut out = Params::default();
        out.set(
            "crop",
            ParamValue::Struct(crop.into_iter().map(|(k, v)| (k.to_string(), v)).collect()),
        );
        out.set(
            "geometry",
            ParamValue::Struct(
                geometry
                    .into_iter()
                    .map(|(k, v)| (k.to_string(), ParamValue::Float(v)))
                    .collect(),
            ),
        );
        out
    }
}

fn v2_to_v3_moves_constrain_from_crop_to_geometry(p: &mut Params) {
    {
        let old = match p.0.get_mut("crop") {
            Some(ParamValue::Struct(m)) => m.remove("constrain"),
            _ => None,
        };
        let constrain = matches!(old, Some(ParamValue::Bool(true)));
        set_struct_field(p, "geometry", "constrain", ParamValue::Bool(constrain));
    }
}

fn v3_to_v4_adds_hidden_fields_at_defaults_as_no_user_edits_existed(p: &mut Params) {
    {
        set_struct_field(p, "geometry", "scale_manual", ParamValue::Bool(false));
        set_struct_field(p, "geometry", "guides", ParamValue::List(Vec::new()));
        for key in ["guide_vertical", "guide_horizontal", "guide_rotate"] {
            set_struct_field(p, "geometry", key, ParamValue::Float(0.0));
        }
    }
}

fn v4_to_v5_enables_every_guide_as_v4_showed_and_solved_all(p: &mut Params) {
    if let Some(ParamValue::Struct(geometry)) = p.0.get_mut("geometry")
        && let Some(ParamValue::List(guides)) = geometry.get_mut("guides")
    {
        for guide in guides {
            if let ParamValue::Struct(m) = guide {
                m.entry("enabled".to_string())
                    .or_insert(ParamValue::Bool(true));
            }
        }
    }
}

fn v5_to_v6_makes_constrain_the_only_truth_keeping_renders(p: &mut Params) {
    let missing_meant_v5s_default_false = false;
    let constrain = geometry_is_untouched_so_v5_kept_the_crop_constrained(p)
        || p.get_at_as::<bool>("geometry.constrain")
            .unwrap_or(missing_meant_v5s_default_false);
    let written_out_so_the_new_default_true_does_not_change_it = constrain;
    set_struct_field(
        p,
        "geometry",
        "constrain",
        ParamValue::Bool(written_out_so_the_new_default_true_does_not_change_it),
    );
}

fn hue_srgb_cpu_copy_of_color_grading_shader(hue: f32) -> [f32; 3] {
    const RGB_PEAK_HUES: [f32; 3] = [0.0, 120.0, 240.0];
    RGB_PEAK_HUES.map(|peak| {
        let sectors_of_60_from_peak = ((hue - peak + 180.0).rem_euclid(360.0) - 180.0).abs() / 60.0;
        let away = sectors_of_60_from_peak;
        let hsv_corner_rounded_over_15_deg =
            |corner: f32| (1.0 - (away - corner).abs() * 4.0).max(0.0).powi(3);
        let near = hsv_corner_rounded_over_15_deg;
        (2.0 - away).clamp(0.0, 1.0) + (near(2.0) - near(1.0)) / 24.0
    })
}

fn tint_angle(hue: f32) -> f32 {
    let [r, g, b] = hue_srgb_cpu_copy_of_color_grading_shader(hue).map(|v| {
        if v <= 0.04045 {
            v / 12.92
        } else {
            ((v + 0.055) / 1.055).powf(2.4)
        }
    });
    let [a, b] = ottosson_linear_srgb_to_oklab_ab(r, g, b);
    b.atan2(a).to_degrees().rem_euclid(360.0)
}

fn ottosson_linear_srgb_to_oklab_ab(r: f32, g: f32, b: f32) -> [f32; 2] {
    let l = (0.412_221_46 * r + 0.536_332_55 * g + 0.051_445_995 * b).cbrt();
    let m = (0.211_903_5 * r + 0.680_699_5 * g + 0.107_396_96 * b).cbrt();
    let s = (0.088_302_46 * r + 0.281_718_85 * g + 0.629_978_7 * b).cbrt();
    let a = 1.977_998_5 * l - 2.428_592_2 * m + 0.450_593_7 * s;
    let b = 0.025_904_037 * l + 0.782_771_77 * m - 0.808_675_77 * s;
    [a, b]
}

fn hue_for_tint_angle_bisecting_the_monotone_travel_from_red(angle: f32) -> f32 {
    let red = tint_angle(0.0);
    let travel = |hue: f32| (tint_angle(hue) - red).rem_euclid(360.0);
    let wanted = (angle - red).rem_euclid(360.0);
    let (mut lo, mut hi) = (0.0f32, 360.0f32);
    for _ in 0..32 {
        let mid = (lo + hi) * 0.5;
        if travel(mid) < wanted {
            lo = mid;
        } else {
            hi = mid;
        }
    }
    ((lo + hi) * 0.5).rem_euclid(360.0)
}

fn v1_to_v2_turns_oklab_tint_angles_into_hsv_wheel_hues_keeping_the_render(p: &mut Params) {
    for key in ["shadows", "midtones", "highlights"] {
        let untouched_wheels_stay_at_default = |w: &WheelVal| w.sat == 0.0;
        if let Some(mut wheel) = p.get::<WheelVal>(key)
            && !untouched_wheels_stay_at_default(&wheel)
        {
            wheel.hue = hue_for_tint_angle_bisecting_the_monotone_travel_from_red(wheel.hue);
            p.set(key, wheel);
        }
    }
}

fn migrate_color_grading(from: u32, mut p: Params) -> Params {
    if from < 2 {
        v1_to_v2_turns_oklab_tint_angles_into_hsv_wheel_hues_keeping_the_render(&mut p);
    }
    if from < 3 && !p.0.contains_key("global") {
        p.set("global", WheelVal::default());
    }
    p
}

fn presence_halo(p: &Params, ctx: &Ctx) -> u32 {
    let f = |k: &str| p.get_at_as::<f32>(k).unwrap_or(0.0);
    let mut halo = 0u32;
    if f("presence.dehaze") != 0.0 {
        let r_min = (8.0 * ctx.scale * 0.25).round().clamp(1.0, 12.0);
        let r_g = (20.0 * ctx.scale * 0.25).round().clamp(2.0, 20.0);
        halo += (4.0 * (r_min + 2.0 * r_g) + 16.0).ceil() as u32;
    }
    if f("presence.texture") != 0.0 {
        let sigma_hi = (6.0 * ctx.scale).max(0.4);
        let r_hi = (sigma_hi * 3.0).ceil().min(32.0);
        halo += (r_hi + 4.0).ceil() as u32;
    }
    if f("presence.clarity") != 0.0 {
        halo += (40.0 * ctx.scale * 1.5 + 16.0).ceil() as u32;
    }
    halo
}

fn presence_airlight_probe(probe: &ProbeCtx) -> [f32; 4] {
    let w = probe.input.size.w as usize;
    let h = probe.input.size.h as usize;
    let n = w * h;
    if n == 0 || probe.input.data.len() < n {
        return [1.0, 1.0, 1.0, 1.0];
    }

    let below_presence_with_tone_and_wb_applied: Vec<[f32; 3]> = probe.input.data[..n]
        .iter()
        .map(|px| [px[0], px[1], px[2]])
        .collect();
    let rgb_img = below_presence_with_tone_and_wb_applied;
    let dark_channel_before_patch_min: Vec<f32> = rgb_img
        .iter()
        .map(|c| c[0].min(c[1]).min(c[2]).max(0.0))
        .collect();

    let r = ((w.max(h) as f32 * 0.015).round() as isize).clamp(1, 3);
    let mut min_h = vec![0.0f32; n];
    for y in 0..h {
        let row = y * w;
        for x in 0..w {
            let x0 = (x as isize - r).max(0) as usize;
            let x1 = (x as isize + r).min(w as isize - 1) as usize;
            let mut m = f32::INFINITY;
            for xi in x0..=x1 {
                m = m.min(dark_channel_before_patch_min[row + xi]);
            }
            min_h[row + x] = m;
        }
    }
    let mut dark = vec![0.0f32; n];
    for y in 0..h {
        let y0 = (y as isize - r).max(0) as usize;
        let y1 = (y as isize + r).min(h as isize - 1) as usize;
        for x in 0..w {
            let mut m = f32::INFINITY;
            for yi in y0..=y1 {
                m = m.min(min_h[yi * w + x]);
            }
            dark[y * w + x] = m;
        }
    }

    const BRIGHTEST_DARK_CHANNEL_SHARE: f32 = 0.001;
    let k = ((n as f32 * BRIGHTEST_DARK_CHANNEL_SHARE).ceil() as usize).clamp(1, n);
    let mut order: Vec<usize> = (0..n).collect();
    order.sort_by(|&a, &b| dark[b].total_cmp(&dark[a]).then_with(|| a.cmp(&b)));

    let mut sum = [0.0f64; 3];
    for &idx in &order[..k] {
        for c in 0..3 {
            sum[c] += rgb_img[idx][c].max(0.0) as f64;
        }
    }
    let inv = 1.0 / k as f64;
    const MIN_AIRLIGHT_SO_BLACK_FRAMES_DO_NOT_DIVIDE_BY_ZERO: f64 = 0.02;
    let floor = MIN_AIRLIGHT_SO_BLACK_FRAMES_DO_NOT_DIVIDE_BY_ZERO;
    [
        (sum[0] * inv).max(floor) as f32,
        (sum[1] * inv).max(floor) as f32,
        (sum[2] * inv).max(floor) as f32,
        1.0,
    ]
}

fn feather_halo(p: &Params, ctx: &Ctx) -> u32 {
    const THREE_SIGMA_IN_RADII: f32 = 1.5;
    const EIGHTH_SIZE_PATH_STARTS_ABOVE_64_LESS_ONE_FOR_ROUNDING: f32 = 63.0;
    const EIGHTH_SIZE_PATH_8PX_BLOCKS_ROUNDED_AND_INTERPOLATED: f32 = 24.0;
    let reach = p.get::<f32>("radius").unwrap_or(0.0) * ctx.scale * THREE_SIGMA_IN_RADII;
    let extra = if reach > EIGHTH_SIZE_PATH_STARTS_ABOVE_64_LESS_ONE_FOR_ROUNDING {
        EIGHTH_SIZE_PATH_8PX_BLOCKS_ROUNDED_AND_INTERPOLATED
    } else {
        2.0
    };
    (reach + extra).max(0.0).ceil() as u32
}

fn point_handle(id: &str, at: Pt) -> Handle {
    Handle {
        id: id.into(),
        shape: HandleShape::Point,
        at,
    }
}

fn linear_ends(p: &Params) -> (Pt, Pt) {
    (
        p.get("start").unwrap_or_default(),
        p.get("end").unwrap_or_default(),
    )
}

fn midpoint(a: Pt, b: Pt) -> Pt {
    Pt::new((a.x + b.x) * 0.5, (a.y + b.y) * 0.5)
}

fn linear_handles(p: &Params, _: &Ctx) -> Vec<Handle> {
    let (start, end) = linear_ends(p);
    vec![
        Handle {
            id: "start".into(),
            shape: HandleShape::Line(end),
            at: start,
        },
        point_handle("end", end),
        point_handle("move", midpoint(start, end)),
    ]
}

fn linear_drag(p: &mut Params, _: &Ctx, id: &str, pos: Pt) {
    match id {
        "start" | "end" => p.set(id, pos),
        "move" => {
            let (start, end) = linear_ends(p);
            let mid = midpoint(start, end);
            let shift = |q: Pt| Pt::new(q.x + pos.x - mid.x, q.y + pos.y - mid.y);
            p.set("start", shift(start));
            p.set("end", shift(end));
        }
        _ => {}
    }
}

const ROTATION_HANDLE_GAP_ABOVE_ELLIPSE_TOP_PT: f32 = 0.04;
const RADIUS_RANGE: (f32, f32) = (0.001, 2.0);

struct Ellipse {
    center: Pt,
    rx: f32,
    ry: f32,
    angle: f32,
    feather_share_of_radius: f32,
}

impl Ellipse {
    fn from_params(p: &Params) -> Self {
        let f = |k: &str| p.get::<f32>(k).unwrap_or(0.0);
        Self {
            center: p.get("center").unwrap_or_default(),
            rx: f("radius_x"),
            ry: f("radius_y"),
            angle: f("angle"),
            feather_share_of_radius: f("feather") / 100.0,
        }
    }

    fn to_frame(&self, local: Pt) -> Pt {
        let p = Pt::new(self.center.x + local.x, self.center.y + local.y);
        rotate(p, self.angle, self.center)
    }

    fn to_local(&self, pos: Pt) -> Pt {
        let p = rotate(pos, -self.angle, self.center);
        Pt::new(p.x - self.center.x, p.y - self.center.y)
    }
}

fn radial_handles(p: &Params, _: &Ctx) -> Vec<Handle> {
    let e = Ellipse::from_params(p);
    vec![
        Handle {
            id: "center".into(),
            shape: HandleShape::Ellipse {
                rx: e.rx,
                ry: e.ry,
                angle: e.angle,
            },
            at: e.center,
        },
        point_handle("width", e.to_frame(Pt::new(e.rx, 0.0))),
        point_handle("height", e.to_frame(Pt::new(0.0, e.ry))),
        point_handle("rotation", e.to_frame(Pt::new(0.0, -e.ry - ROTATION_HANDLE_GAP_ABOVE_ELLIPSE_TOP_PT))),
        point_handle(
            "feather",
            e.to_frame(Pt::new(-e.rx * (1.0 - e.feather_share_of_radius), 0.0)),
        ),
    ]
}

fn radial_drag(p: &mut Params, _: &Ctx, id: &str, pos: Pt) {
    let e = Ellipse::from_params(p);
    let local = e.to_local(pos);
    let radius = |v: f32| v.abs().clamp(RADIUS_RANGE.0, RADIUS_RANGE.1);
    match id {
        "center" => p.set("center", pos),
        "width" => p.set("radius_x", radius(local.x)),
        "height" => p.set("radius_y", radius(local.y)),
        "rotation" if pos.dist(e.center) > 1e-6 => {
            let d = Pt::new(pos.x - e.center.x, pos.y - e.center.y);
            let handle_points_up_at_0_deg = d.x.atan2(-d.y).to_degrees();
            p.set("angle", handle_points_up_at_0_deg);
        }
        "feather" => {
            let r = (local.x / e.rx).hypot(local.y / e.ry);
            p.set("feather", (100.0 * (1.0 - r)).clamp(0.0, 100.0));
        }
        _ => {}
    }
}

fn attach_callbacks(def: &mut ToolDef) {
    if def.id.0 == "builtin.white_balance" {
        let built_from_the_manifest_before_borrowing_callbacks =
            (white_balance_on_change(def), white_balance_migrate(def));
        let (on_change, migrate) = built_from_the_manifest_before_borrowing_callbacks;
        def.callbacks.on_change = Some(on_change);
        def.callbacks.migrate = Some(migrate);
        return;
    }
    let cb = &mut def.callbacks;
    match def.id.0.as_str() {
        "builtin.presence" => {
            cb.halo = Some(Arc::new(presence_halo));
            cb.frame_probe = Some(FrameProbe {
                needed: Arc::new(|p, _| {
                    p.get_at_as::<f32>("presence.dehaze").unwrap_or(0.0) != 0.0
                }),
                compute: Arc::new(|_, probe| presence_airlight_probe(probe).into()),
            });
        }
        "builtin.color_grading" => cb.migrate = Some(Arc::new(migrate_color_grading)),
        "builtin.tone_curve" => cb.migrate = Some(Arc::new(migrate_tone_curve)),
        "builtin.geometry" => {
            cb.inverse = Some(Arc::new(geometry_inverse));
            cb.forward = Some(Arc::new(geometry_forward));
            cb.bounds = Some(Arc::new(|p, _ctx, frame| {
                let g = GeomParams::for_reading_params_not_keystone_maps(p);
                let pre = g.pre_crop_frame([frame.width(), frame.height()]);
                effective_crop(&g, pre)
            }));
            cb.handles = Some(Arc::new(|p, ctx| {
                let g = GeomParams::for_reading_params_not_keystone_maps(p);
                let pre = g.pre_crop_frame([ctx.frame.width(), ctx.frame.height()]);
                let r = effective_crop(&g, pre);
                vec![
                    Handle {
                        id: "rect".into(),
                        shape: HandleShape::Rect(r),
                        at: r.center(),
                    },
                    Handle {
                        id: "tl".into(),
                        shape: HandleShape::Point,
                        at: r.min,
                    },
                    Handle {
                        id: "tr".into(),
                        shape: HandleShape::Point,
                        at: Pt::new(r.max.x, r.min.y),
                    },
                    Handle {
                        id: "br".into(),
                        shape: HandleShape::Point,
                        at: r.max,
                    },
                    Handle {
                        id: "bl".into(),
                        shape: HandleShape::Point,
                        at: Pt::new(r.min.x, r.max.y),
                    },
                ]
            }));
            cb.drag = Some(Arc::new(|p, ctx, id, pos| {
                geometry_drag(p, ctx, id, pos);
            }));
            cb.on_change = Some(Arc::new(geometry_on_change));
            cb.migrate = Some(Arc::new(migrate_geometry));
        }
        "builtin.raw.vignette" => {
            cb.frame_probe = Some(vignette_correction::frame_probe());
            cb.lens_warp = Some(Arc::new(vignette_correction::lens_warp_parts));
            cb.identity = Some(Arc::new(vignette_correction::pixels_unchanged));
            cb.migrate = Some(Arc::new(vignette_correction::migrate));
        }
        "builtin.mask.feather" => cb.halo = Some(Arc::new(feather_halo)),
        ai_mask::SUBJECT => {
            cb.halo = Some(Arc::new(ai_mask::halo));
            cb.bake = Some(Arc::new(ai_mask::bake));
            cb.bake_size = Some(Arc::new(ai_mask::bake_size));
            cb.identity = Some(Arc::new(ai_mask::unbaked_so_the_engine_skips_it_and_background_selects_nothing_yet));
        }
        "builtin.mask.linear" => {
            cb.handles = Some(Arc::new(linear_handles));
            cb.drag = Some(Arc::new(linear_drag));
        }
        "builtin.mask.radial" => {
            cb.handles = Some(Arc::new(radial_handles));
            cb.drag = Some(Arc::new(radial_drag));
        }
        "builtin.mask.brush" => {
            cb.migrate = Some(Arc::new(migrate_brush));
            cb.stroke = Some(Arc::new(|p, _, ev| {
                let mut strokes: Vec<Stroke> = p.get("strokes").unwrap_or_default();
                let pt = StrokePoint {
                    at: ev.at,
                    pressure: ev.pressure,
                };
                match ev.phase {
                    Phase::Begin => strokes.push(Stroke {
                        points: vec![pt],
                        radius: p.get("size").unwrap_or(0.03),
                        hardness: 1.0 - p.get::<f32>("feather").unwrap_or(50.0) / 100.0,
                        flow: p.get::<f32>("flow").unwrap_or(100.0) / 100.0,
                        erase: p.get::<usize>("mode") == Some(BRUSH_ERASE),
                    }),
                    Phase::Move => {
                        if let Some(s) = strokes.last_mut() {
                            s.points.push(pt);
                        }
                    }
                    Phase::End => {}
                }
                p.set("strokes", strokes);
            }));
        }
        _ => {}
    }
}

pub fn tools() -> Vec<ToolDef> {
    packages()
        .into_iter()
        .map(|mut d| {
            attach_callbacks(&mut d);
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

    #[test]
    fn brush_v1_migrates_erase_and_hardness() {
        let mut p = Params::default();
        p.set("erase", ParamValue::Bool(true));
        p.set("hardness", ParamValue::Float(80.0));
        let p = migrate_brush(1, p);
        assert_eq!(p.value("mode"), Some(&ParamValue::Enum(BRUSH_ERASE)));
        assert_eq!(p.value("feather"), Some(&ParamValue::Float(20.0)));
        assert!(p.value("erase").is_none() && p.value("hardness").is_none());
        let kept = migrate_brush(2, p.clone());
        assert_eq!(kept, p, "v2 params are left alone");
    }
    use prism_core::{Pt, Size};

    #[test]
    fn v1_light_on_keeps_the_cone_ratio() {
        use prism_core::color::bradford;
        let light = Cct {
            kelvin: 4300.0,
            tint: -6.0,
        };
        let same = v1_light_on_a_raw_needs_the_as_shot_white_a_params_only_migration_lacks(light, Cct::NEUTRAL).unwrap();
        assert!((same.kelvin - 4300.0).abs() < 1.0 && (same.tint + 6.0).abs() < 0.05);
        for as_shot in [
            Cct {
                kelvin: 3100.0,
                tint: 4.0,
            },
            Cct {
                kelvin: 5600.0,
                tint: 12.0,
            },
        ] {
            let v1 = bradford(light.xy(), Cct::NEUTRAL.xy());
            let v2 = bradford(v1_light_on_a_raw_needs_the_as_shot_white_a_params_only_migration_lacks(light, as_shot).unwrap().xy(), as_shot.xy());
            let k = v2.0[1][1] / v1.0[1][1];
            for r in 0..3 {
                for c in 0..3 {
                    assert!(
                        (v2.0[r][c] - k * v1.0[r][c]).abs() < 1e-4,
                        "{as_shot:?}: {v2:?} vs {k} × {v1:?}"
                    );
                }
            }
            assert!((k - 1.0).abs() < 0.05, "brightness {k}");
        }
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
            (d.get::<f32>("temperature"), d.get::<f32>("tint")),
            (
                Some(Cct::NEUTRAL.kelvin as f32),
                Some(Cct::NEUTRAL.tint as f32)
            )
        );
    }

    const GUIDE_FRAME: [f32; 2] = [1.0, 0.75];

    fn geom_defaults() -> GeomParams {
        GeomParams::for_reading_params_not_keystone_maps(&Params::default())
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
                let axis = guide_axis_in_input_frame_as_crop_turns_come_after(guide);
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
        assert_eq!(guide_axis_in_input_frame_as_crop_turns_come_after(&guides[0]), GuideAxis::Vertical);
        assert_eq!(guide_axis_in_input_frame_as_crop_turns_come_after(&guides[2]), GuideAxis::Horizontal);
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
        known.focal_long_edges_from_lens_metadata_not_params = 1.6;
        let guides = solved_guides(&known);
        let mut base = geom_defaults();
        base.focal_long_edges_from_lens_metadata_not_params = 1.6;
        let [v, h, r] = solve_guide_offsets(&base, GUIDE_FRAME, &guides);
        let mut solved = geom_defaults();
        solved.focal_long_edges_from_lens_metadata_not_params = 1.6;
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
            None => &def.params,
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
        assert_eq!(float_range(&radial, None, "radius_x"), RADIUS_RANGE);
        assert_eq!(float_range(&radial, None, "radius_y"), RADIUS_RANGE);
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
        assert_eq!(lens_focal_assuming_input_has_the_sensor_aspect(&ctx, GUIDE_FRAME), UNKNOWN_LENS_FOCAL_LONG_EDGES);
        ctx.lens = Some(Arc::new(prism_core::io::LensInfo {
            focal_length: Some(50.0),
            crop_factor: Some(1.0),
            ..Default::default()
        }));
        let frame_3_2 = [1.0, 2.0 / 3.0];
        assert!(
            (lens_focal_assuming_input_has_the_sensor_aspect(&ctx, frame_3_2) - 50.0 / 36.0).abs()
                < 1e-5,
            "50 mm on the 36 mm width of a 3:2 full frame, in long-edge units"
        );
        ctx.lens = Some(Arc::new(prism_core::io::LensInfo {
            focal_length: Some(50.0),
            crop_factor: None,
            ..Default::default()
        }));
        assert_eq!(lens_focal_assuming_input_has_the_sensor_aspect(&ctx, GUIDE_FRAME), UNKNOWN_LENS_FOCAL_LONG_EDGES);
    }
}
