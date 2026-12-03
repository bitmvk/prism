//! Built-in tools: the basic set every editor has. Each tool is a package folder under
//! `tools/` (manifest + WGSL + icon), embedded at compile time. Rust only adds the CPU
//! callbacks that need code: geometry maps, on-canvas handles, brush strokes, linked values
//! (`on_change`) and upgrades of params saved by older tool versions.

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

pub mod lensfun;
pub mod vignette_correction;

/// Shared WGSL snippets included by multiple built-in tools (`#include "shared/..."`).
/// Basic is the only place the Tone/Presence/Levels stages live, and White Balance (Basic's
/// first stage up to v3) is its own tool; the shared files keep Basic's spatial (filter-pass)
/// and fused (pixel-pass) paths on the exact same math.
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
        package!(
            "basic",
            [
                "tool.toml",
                "icon.svg",
                "pixel.wgsl",
                "pre.wgsl",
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
        package!("mask/brush", ["tool.toml", "shader.wgsl", "icon.svg"]),
        package!("mask/luminance", ["tool.toml", "shader.wgsl", "icon.svg"]),
        package!("mask/color", ["tool.toml", "shader.wgsl", "icon.svg"]),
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

// ── tone curve migration ───────────────────────────────────────────

/// Tone curve v1 → v2: fills the Luminance point curve (identity) and the four "vs" curves
/// (flat at 0.5 = no change).
fn migrate_tone_curve(from: u32, mut p: Params) -> Params {
    if from >= 2 {
        return p;
    }
    p.0.entry("luminance".into())
        .or_insert_with(|| ParamValue::Curve(Curve::identity()));
    for key in ["lum_sat", "hue_hue", "hue_sat", "hue_lum"] {
        p.0.entry(key.into())
            .or_insert_with(|| ParamValue::Curve(Curve::flat(0.5)));
    }
    p
}

// ── basic migration ────────────────────────────────────────────────

/// Basic v1 → v4, applied in order:
/// - v1 → v2: fills Light › Black Point / White Point at their defaults (0 / 100 %). Both
///   are exact no-ops, so a v1 record renders exactly as before.
/// - v2 → v3: splits the Light / Color / Effects groups into White Balance, Tone, Presence
///   and Levels. This is a schema reorganisation only; every value moves to its new key
///   and the shader stage order is unchanged, so the record renders exactly as before.
/// - v3 → v4: removes the White Balance section, which is now `builtin.white_balance`.
fn migrate_basic(from: u32, mut p: Params) -> Params {
    if from < 2
        && let Some(ParamValue::Struct(light)) = p.0.get_mut("light")
    {
        light
            .entry("black_point".to_string())
            .or_insert(ParamValue::Float(0.0));
        light
            .entry("white_point".to_string())
            .or_insert(ParamValue::Float(100.0));
    }
    if from < 3 {
        // Removes one old field; a missing or non-float value falls back to its new default.
        fn take(p: &mut Params, section: &str, key: &str, default: f32) -> f32 {
            p.0.get_mut(section)
                .and_then(|v| match v {
                    ParamValue::Struct(m) => m.remove(key),
                    _ => None,
                })
                .and_then(|v| match v {
                    ParamValue::Float(x) => Some(x),
                    _ => None,
                })
                .unwrap_or(default)
        }
        fn group(fields: &[(&str, f32)]) -> ParamValue {
            ParamValue::Struct(
                fields
                    .iter()
                    .map(|(k, v)| (k.to_string(), ParamValue::Float(*v)))
                    .collect(),
            )
        }
        let white_balance = [
            ("temperature", take(&mut p, "color", "temperature", 6500.0)),
            ("tint", take(&mut p, "color", "tint", 0.0)),
        ];
        let tone = [
            ("exposure", take(&mut p, "light", "exposure", 0.0)),
            ("contrast", take(&mut p, "light", "contrast", 0.0)),
            ("highlights", take(&mut p, "light", "highlights", 0.0)),
            ("shadows", take(&mut p, "light", "shadows", 0.0)),
            ("whites", take(&mut p, "light", "whites", 0.0)),
            ("blacks", take(&mut p, "light", "blacks", 0.0)),
        ];
        let presence = [
            ("texture", take(&mut p, "effects", "texture", 0.0)),
            ("clarity", take(&mut p, "effects", "clarity", 0.0)),
            ("dehaze", take(&mut p, "effects", "dehaze", 0.0)),
            ("vibrance", take(&mut p, "color", "vibrance", 0.0)),
            ("saturation", take(&mut p, "color", "saturation", 0.0)),
        ];
        let levels = [
            ("black_point", take(&mut p, "light", "black_point", 0.0)),
            ("white_point", take(&mut p, "light", "white_point", 100.0)),
        ];
        p.set("white_balance", group(&white_balance));
        p.set("tone", group(&tone));
        p.set("presence", group(&presence));
        p.set("levels", group(&levels));
        p.0.remove("light");
        p.0.remove("color");
        p.0.remove("effects");
    }
    if from < 4 {
        // The section moved to `builtin.white_balance`. A params-only migration cannot add
        // that instance to the stack, so Temp/Tint is dropped (no saved edits had it).
        p.0.remove("white_balance");
    }
    p
}

// ── white balance ──────────────────────────────────────────────────

/// What White Balance's callbacks need from its manifest: its defaults (As Shot is the
/// `mode` default, with the neutral Temp and Tint) and the `mode` option that is Custom.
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

    /// `(Temp, Tint)` of `p`.
    fn values(p: &Params) -> (f32, f32) {
        (
            p.get::<f32>("temperature").unwrap_or_default(),
            p.get::<f32>("tint").unwrap_or_default(),
        )
    }

    /// The white Custom adapts from (the shader's `core_as_shot()`): the source's as-shot
    /// white, else the default (neutral) Temp and Tint.
    fn as_shot(&self, ctx: &Ctx) -> (f32, f32) {
        ctx.as_shot
            .map(|c| (c.kelvin as f32, c.tint as f32))
            .unwrap_or_else(|| Self::values(&self.defaults))
    }
}

/// Keeps White Balance's mode and values consistent (its `on_change`):
/// - Choosing As Shot resets Temp and Tint to their defaults, so an As Shot instance is at
///   its (identity) defaults and nothing photo-specific is saved or copied.
/// - Choosing Custom starts from the as-shot values, so the photo does not change. (Every
///   write of the mode runs this: the app writes Custom only when it is not already chosen.)
/// - Moving Temp or Tint in As Shot switches to Custom; the other value takes its as-shot
///   value, so both continue from what the panel showed.
fn white_balance_on_change(def: &ToolDef) -> OnChangeFn {
    let wb = WbSchema::of(def);
    Arc::new(move |p, ctx, changed| {
        let custom = wb.is_custom(p);
        let (temperature, tint) = if changed.is("mode") {
            if custom {
                wb.as_shot(ctx)
            } else {
                WbSchema::values(&wb.defaults)
            }
        } else if !custom && (changed.is("temperature") || changed.is("tint")) {
            // The changed value itself is kept by the core; only the other one is linked.
            p.set("mode", ParamValue::Enum(wb.custom));
            wb.as_shot(ctx)
        } else {
            return;
        };
        p.set("temperature", temperature);
        p.set("tint", tint);
    })
}

/// White Balance v1 → v2. v1's Temp and Tint were relative to the photo's colors (6500 K /
/// 0 = no change) and its Tint counted 1e-4 Δuv toward magenta; v2's Tint is Lightroom's
/// (3000 × Δuv, positive = green), so it is scaled by -0.3. A v1 instance off the defaults
/// becomes Custom with those values, others the As Shot default.
///
/// That renders the same on a file without an as-shot white (JPEG, PNG…), where Custom
/// adapts from 6500 K / 0 as v1 did. A camera raw file's Custom adapts from its as-shot
/// white instead, so its old edits shift: keeping them needs the as-shot white, which a
/// params-only migration does not get ([`v1_light_on`] is the conversion it would apply).
fn white_balance_migrate(def: &ToolDef) -> MigrateFn {
    let wb = WbSchema::of(def);
    Arc::new(move |from, mut p| {
        if from < 2 {
            let (t0, n0) = WbSchema::values(&wb.defaults);
            let temperature = p.get::<f32>("temperature").unwrap_or(t0);
            let tint = p.get::<f32>("tint").map_or(n0, |n| n * -0.3);
            if (temperature, tint) == (t0, n0) {
                return wb.defaults.clone();
            }
            p.set("mode", ParamValue::Enum(wb.custom));
            p.set("temperature", temperature);
            p.set("tint", tint);
        }
        p
    })
}

/// The Custom light that renders like v1's relative `light` (Lightroom tint units) on a
/// photo balanced for `as_shot`. v1 scaled the Bradford cone responses by neutral / light,
/// v2 by as_shot / light', so light' is `light` adapted from the neutral 6500 K / 0 to
/// `as_shot`. (Up to overall brightness: both name lights at luminance 1, so the result
/// differs by the luminance the adaptation gives `light`, a few percent at most.)
#[cfg_attr(not(test), allow(dead_code))]
fn v1_light_on(light: Cct, as_shot: Cct) -> Option<Cct> {
    let xyz =
        prism_core::color::bradford(Cct::NEUTRAL.xy(), as_shot.xy()).apply(light.xy().to_xyz());
    let sum: f64 = xyz.iter().sum();
    Cct::from_xy(prism_core::color::Chromaticity::new(
        xyz[0] / sum,
        xyz[1] / sum,
    ))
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

/// One Guided Upright guide, both endpoints in the tool's input frame.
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
    /// The visible sliders' manual values; the render uses these plus the matching
    /// `guide_*` solution ([`Self::total_vertical`] and friends).
    vertical: f32,
    horizontal: f32,
    rotate: f32,
    aspect: f32,
    scale: f32,
    offset_x: f32,
    offset_y: f32,
    scale_manual: bool,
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
            scale_manual: p.get_at_as("geometry.scale_manual").unwrap_or(false),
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

/// The well-formed guides stored in `geometry.guides`, at most [`GUIDE_MAX`], each with
/// whether it is shown (`enabled`). Malformed entries are skipped.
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
        .take(GUIDE_MAX)
        .collect()
}

/// The guides the solve uses: the shown ones of [`stored_guides`].
fn guides_from(p: &Params) -> Vec<Guide> {
    stored_guides(p)
        .into_iter()
        .filter_map(|(g, enabled)| enabled.then_some(g))
        .collect()
}

/// Whether there is any guide, shown or hidden ([`stored_guides`]).
fn has_guides(p: &Params) -> bool {
    !stored_guides(p).is_empty()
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

/// Which frame axis a guide should end up parallel to, in the transform's own (input)
/// frame. Crop rotate 90°/flips happen after the transform and only turn the corrected
/// image, so they do not change which keystone axis a guide needs.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum GuideAxis {
    Vertical,
    Horizontal,
}

fn guide_axis(guide: &Guide) -> GuideAxis {
    let dx = guide.end.x - guide.start.x;
    let dy = guide.end.y - guide.start.y;
    if dy.abs() >= dx.abs() {
        GuideAxis::Vertical
    } else {
        GuideAxis::Horizontal
    }
}

/// How far a guide is from lying on the axis it should, after the transform: the sine of
/// its angle error. Dividing by the guide's own transformed length keeps a long guide from
/// dominating a short one.
fn guide_residual(g: &GeomParams, in_frame: [f32; 2], guide: &Guide, axis: GuideAxis) -> f64 {
    let a = fwd_transform(guide.start, in_frame, g);
    let b = fwd_transform(guide.end, in_frame, g);
    if a == OUTSIDE || b == OUTSIDE {
        return 1.0;
    }
    let (dx, dy) = (b.x - a.x, b.y - a.y);
    let len = dx.hypot(dy).max(1e-6);
    let diff = match axis {
        GuideAxis::Vertical => dx,
        GuideAxis::Horizontal => dy,
    };
    (diff / len) as f64
}

fn with_guide_offsets(base: &GeomParams, x: [f64; 3]) -> GeomParams {
    let mut g = *base;
    g.guide_vertical = x[0] as f32;
    g.guide_horizontal = x[1] as f32;
    g.guide_rotate = x[2] as f32;
    g
}

/// The guide offsets may not push the rendered total out of the visible sliders' ranges.
fn guide_bounds(base: &GeomParams) -> [[f64; 2]; 3] {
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

/// Least-squares solve of the three hidden offsets (vertical, horizontal, rotate) so every
/// guide becomes vertical or horizontal in the transform's own frame. Each guide's target
/// axis is whichever it is closer to in the input frame ([`guide_axis`]).
/// - One guide solves rotation only (one line cannot fix a keystone).
/// - Two or more solve rotation plus whichever keystone axes their guides call for; a
///   keystone no guide asks for stays at zero.
///
/// Levenberg–Marquardt from zero with forward-difference Jacobians, clamped to the slider
/// ranges. `REG` is a tiny Tikhonov term that only keeps the normal equations solvable when
/// the guides leave an offset free (e.g. one vertical + one horizontal guide: 2 residuals,
/// 3 unknowns); it is too small to pick a minimum-norm answer, so such a mix returns
/// whichever exact solution the iteration reaches from zero, in practice a nearby one.
///
/// The manual perspective/rotation sliders are treated as zero, so the offsets depend only
/// on the guides, Distortion and the lens focal; rendering adds the manual values on top.
fn solve_guide_offsets(base: &GeomParams, in_frame: [f32; 2], guides: &[Guide]) -> [f32; 3] {
    const REG: f64 = 1e-9;
    if guides.is_empty() {
        return [0.0; 3];
    }
    let mut solve_base = *base;
    solve_base.vertical = 0.0;
    solve_base.horizontal = 0.0;
    solve_base.rotate = 0.0;
    solve_base.guide_vertical = 0.0;
    solve_base.guide_horizontal = 0.0;
    solve_base.guide_rotate = 0.0;
    let axes: Vec<GuideAxis> = guides.iter().map(guide_axis).collect();
    let mut active = [true; 3];
    if guides.len() == 1 {
        // A single guide can only level; keystone would be underdetermined.
        active[0] = false;
        active[1] = false;
    } else {
        active[0] = axes.contains(&GuideAxis::Vertical);
        active[1] = axes.contains(&GuideAxis::Horizontal);
    }
    let bounds = guide_bounds(&solve_base);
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

/// Refreshes the hidden guided offsets, when `solve`, for the current guides; without a
/// solve it only clears them when the list is empty. Manual sliders are not consulted: the
/// offsets depend on the guides (and distortion/focal) and rendering adds the manual values
/// on top.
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
/// offset.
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

fn geometry_inverse(p: &Params, ctx: &Ctx, out_pos: Pt) -> Pt {
    let g = GeomParams::new(p, ctx);
    inverse_geom(&g, [ctx.frame.width(), ctx.frame.height()], out_pos)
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

/// Constrain crop: the smallest `geometry.scale` (percent, 0.01 steps) at or above 100 % at
/// which the transformed image covers the effective crop. 100 exactly whenever 100 % already
/// covers (crop/rotate/flip alone never uncover anything). Constrain only zooms in: it never
/// pulls a small crop below 100 %. Returns `(scale, covered)`: at [`SCALE_RANGE`]'s maximum
/// the crop can still be uncovered for extreme transforms, and then Constrain is switched off
/// so the toggle never lies.
fn fit_scale(p: &Params, ctx: &Ctx) -> (f32, bool) {
    let in_frame = [ctx.frame.width(), ctx.frame.height()];
    let g = GeomParams::new(p, ctx);
    let lens = ctx.lens_warp.as_deref();
    if g.warp_is_identity() && lens.is_none() {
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
    // Coverage only grows with scale above 100 %: seed the bracket from the current value so
    // a drag that changed the crop slightly converges in a couple of steps instead of the
    // whole range.
    let (mut lo, mut hi) = (base, hi_pct);
    let current = g.scale.clamp(lo, hi);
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

/// Whether every Geometry-section field except `constrain` is untouched (all warp fields at
/// default, no guides, shown or hidden, and `scale` was not set by hand). `geometry.rotate` is linked to Crop
/// & Rotate's Straighten and does not count as a Geometry edit. While true, cropping is
/// always constrained regardless of `geometry.constrain`.
pub fn geometry_is_untouched(p: &Params) -> bool {
    let g = GeomParams::from_params(p);
    geometry_warps_default(&g) && !has_guides(p) && !g.scale_manual
}

fn geometry_warps_default(g: &GeomParams) -> bool {
    g.distortion == 0.0
        && g.total_vertical() == 0.0
        && g.total_horizontal() == 0.0
        && g.aspect == 0.0
        && g.offset_x == 0.0
        && g.offset_y == 0.0
}

/// Effective Constrain crop state: always true while Geometry is untouched, otherwise
/// `geometry.constrain`.
pub fn geometry_effective_constrain(p: &Params) -> bool {
    geometry_is_untouched(p) || p.get_at_as::<bool>("geometry.constrain").unwrap_or(false)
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

/// Level linking (the tool's `on_change`):
/// - Straighten and `geometry.rotate` are one value shown at both levels, including whole-
///   struct writes to `crop` or `geometry`.
/// - Rotate 90° resets the crop rect (it lived in the old orientation).
/// - Flips mirror the crop rect in the pre-crop frame, so the same content stays framed.
/// - Effective Constrain crop (always on while Geometry is untouched, else
///   `geometry.constrain`): any change that can uncover the cropped output sets
///   `geometry.scale` to [`fit_scale`]; switching `geometry.constrain` on fits, switching it
///   off (when Geometry is touched) returns to 100 %. Lowering Scale below the fit by hand
///   turns `geometry.constrain` off when it was on. If the crop cannot be covered even at the
///   maximum scale, Scale stays at the maximum and `geometry.constrain` is turned off.
/// - Guided Upright solves the hidden `guide_*` offsets (added to the manual sliders for
///   rendering only) whenever the guide list or Distortion changes. Zeroing the manual
///   sliders when the first guide is drawn is the app's job: `on_change` cannot see the
///   previous guide list.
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
        // The changed whole `geometry` struct (including `scale`, `scale_manual`, the
        // guides and `constrain`) is restored after `on_change`, so only the linked
        // `crop.straighten` field outside it can sync. Whole-struct writes therefore skip
        // the guided re-solve and Constrain fitting.
        let v = get(p, "geometry.rotate", 0.0);
        set(p, "crop.straighten", ParamValue::Float(v));
        return;
    } else if changed.is("crop.straighten") {
        let v = get(p, "crop.straighten", 0.0);
        set(p, "geometry.rotate", ParamValue::Float(v));
    } else if changed.is("geometry.rotate") {
        let v = get(p, "geometry.rotate", 0.0);
        set(p, "crop.straighten", ParamValue::Float(v));
    } else if changed.is("crop.rotate90") {
        set(p, "crop.rect", ParamValue::Rect(default_crop_rect()));
    } else if changed.is("crop.flip_h") || changed.is("crop.flip_v") {
        let g = GeomParams::from_params(p);
        let pre = g.pre_crop_frame(in_frame);
        let r = if changed.is("crop.flip_h") {
            let (lo, hi) = (
                g.crop_rect.min.x.clamp(0.0, pre[0]),
                g.crop_rect.max.x.clamp(0.0, pre[0]),
            );
            if g.crop_rect.min.x <= 0.0 && g.crop_rect.max.x >= pre[0] {
                // The full width is framed: mirroring it would write the sentinel out of
                // bounds, and the content is the same either way.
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
            if g.crop_rect.min.y <= 0.0 && g.crop_rect.max.y >= pre[1] {
                g.crop_rect
            } else {
                Rect::new(
                    Pt::new(g.crop_rect.min.x, pre[1] - hi),
                    Pt::new(g.crop_rect.max.x, pre[1] - lo),
                )
            }
        };
        set(p, "crop.rect", ParamValue::Rect(r));
    }
    // Guided Upright: guides and offsets live in the transform's input frame, so crop
    // rotate 90°/flips/rect never need a re-solve. Only the guides and Distortion (applied
    // before the keystone) move where a guide lands; Aspect, Scale and Offset scale or
    // shift along the frame axes and keep a vertical line vertical.
    update_guide_solution(
        p,
        ctx,
        changed.is("geometry.guides") || changed.is("geometry.distortion"),
    );
    let switch_on = p.get_at_as::<bool>("geometry.constrain").unwrap_or(false);
    let constrain = geometry_effective_constrain(p);
    let uncovers = [
        "crop",
        "crop.straighten",
        "crop.rect",
        "crop.aspect",
        "crop.orientation",
        "crop.rotate90",
        "crop.flip_h",
        "crop.flip_v",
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
    if changed.is("geometry.constrain") {
        if constrain {
            let (scale, _) = fit_scale(p, ctx);
            set(p, "geometry.scale", ParamValue::Float(scale));
            // Enabling Constrain when even 400 % cannot cover is refused by the app, which
            // disables the toggle in that state; `on_change` cannot rewrite `changed`.
        } else {
            set(p, "geometry.scale", ParamValue::Float(100.0));
        }
        set(p, "geometry.scale_manual", ParamValue::Bool(false));
    } else if changed.is("geometry.scale") {
        let sc = get(p, "geometry.scale", 100.0);
        let manual = sc != 100.0;
        set(p, "geometry.scale_manual", ParamValue::Bool(manual));
        // A reset to 100 cannot write the fitted Scale here: the core restores the value at
        // `changed`. The app re-runs the unchanged crop-rect path after a reset so this
        // `constrain && uncovers` branch writes the fit in the same edit.
        if manual && switch_on && sc < fit_scale(p, ctx).0 {
            set(p, "geometry.constrain", ParamValue::Bool(false));
        }
    } else if constrain && uncovers {
        // Editing the crop box never zooms the photo out: while the current Scale still
        // covers the new box (a move, which the drag clamps to what this Scale covers, or a
        // shrink) Scale stays; past that it refits up to the smallest Scale that covers.
        if changed.is("crop.rect")
            && covers_crop(&GeomParams::new(p, ctx), in_frame, ctx.lens_warp.as_deref())
        {
            return;
        }
        let (scale, covered) = fit_scale(p, ctx);
        set(p, "geometry.scale", ParamValue::Float(scale));
        set(p, "geometry.scale_manual", ParamValue::Bool(false));
        if !covered && switch_on {
            set(p, "geometry.constrain", ParamValue::Bool(false));
        }
    }
}

fn default_crop_rect() -> Rect {
    Rect::new(Pt::new(0.0, 0.0), Pt::new(100.0, 100.0))
}

/// `p` with its crop undone (full rect, Free aspect) but every transform kept: what the
/// Crop & Rotate view shows under the crop box. `None` if `p` is not a geometry instance.
pub fn geometry_uncropped(p: &Params) -> Option<Params> {
    let mut out = p.clone();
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

/// `p` as the Guided Upright panel shows it: no crop (like [`geometry_uncropped`]) and
/// Scale at 100 %, so every guide endpoint lies on the photo even when Constrain crop zooms
/// in. `None` if `p` is not a geometry instance.
pub fn geometry_guided_view(p: &Params) -> Option<Params> {
    let mut out = geometry_uncropped(p)?;
    set_struct_field(&mut out, "geometry", "scale", ParamValue::Float(100.0)).then_some(out)
}

/// Drags a crop handle to `pos` (pre-crop frame): a corner (`tl`, `tr`, `br`, `bl`) resizes
/// against the opposite corner, keeping the aspect preset, and Constrain crop then refits
/// Scale through `on_change`; `rect` moves the whole box so its centre is at `pos`, keeping
/// its size ([`crop_move`]).
fn geometry_drag(p: &mut Params, ctx: &Ctx, id: &str, pos: Pt) {
    let frame = ctx.frame;
    let g = GeomParams::from_params(p);
    let pre = g.pre_crop_frame([frame.width(), frame.height()]);
    let r = effective_crop(&g, pre);
    if id == "rect" {
        let next = crop_move(p, ctx, r, pos);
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

/// The crop box `r` (effective, pre-crop frame) moved so its centre heads for `pos`, kept
/// inside the frame. Under Constrain crop it also stays inside the transformed image at the
/// current Scale (the [`covers_crop`] test [`fit_scale`] uses), so a move never changes
/// Scale: the box goes as far along the drag as stays covered, then slides along x or y
/// alone. A box the current Scale does not cover to begin with moves inside the frame only.
fn crop_move(p: &Params, ctx: &Ctx, r: Rect, pos: Pt) -> Rect {
    let in_frame = [ctx.frame.width(), ctx.frame.height()];
    let mut g = GeomParams::new(p, ctx);
    let pre = g.pre_crop_frame(in_frame);
    let (w, h) = (r.width().min(pre[0]), r.height().min(pre[1]));
    let at = |x: f32, y: f32| {
        let (x, y) = (x.clamp(0.0, pre[0] - w), y.clamp(0.0, pre[1] - h));
        Rect::new(Pt::new(x, y), Pt::new(x + w, y + h))
    };
    let target = at(pos.x - w * 0.5, pos.y - h * 0.5);
    let start = at(r.min.x, r.min.y);
    let mut covers = |b: Rect| {
        g.crop_rect = b;
        covers_crop(&g, in_frame, ctx.lens_warp.as_deref())
    };
    if !geometry_effective_constrain(p) || covers(target) || !covers(start) {
        return target;
    }
    // Furthest covered point from `from` toward `to`. Covered positions of a box inside the
    // (convex) transformed image form a convex set, so they are an interval along the line.
    let mut reach = |from: Rect, to: Rect| {
        let lerp = |t: f32| {
            at(
                from.min.x + t * (to.min.x - from.min.x),
                from.min.y + t * (to.min.y - from.min.y),
            )
        };
        let (mut lo, mut hi) = (0.0f32, 1.0f32);
        if covers(lerp(hi)) {
            return lerp(hi);
        }
        for _ in 0..20 {
            let mid = (lo + hi) * 0.5;
            if covers(lerp(mid)) {
                lo = mid;
            } else {
                hi = mid;
            }
        }
        lerp(lo)
    };
    let mut b = reach(start, target);
    b = reach(b, at(target.min.x, b.min.y));
    reach(b, at(b.min.x, target.min.y))
}

/// Geometry v1 → v2 → v3 → v4 → v5.
/// - v1 → v2: v1 had `crop.{rect, aspect, portrait}`, `rotate.{straighten, rotate90,
///   flip_h, flip_v}` and `perspective.{vertical, horizontal, rotate, aspect, scale, offset_*}`,
///   and straighten shrank the frame. v2 keeps the frame, so every migrated v1 record starts
///   with Constrain crop ON: that is the closest match to v1's auto-crop, and re-fitting
///   reproduces a covered output.
/// - v2 → v3: `constrain` moves from `crop` to `geometry` (default false). Any existing
///   `crop.constrain` value is moved to `geometry.constrain` and removed from `crop`.
/// - v3 → v4: adds the hidden fields at their defaults: `scale_manual` false, no guides or
///   solved offsets (no saved user edits existed).
/// - v4 → v5: each guide gets `enabled` true (all v4 guides were shown and solved).
fn migrate_geometry(from: u32, mut p: Params) -> Params {
    if from < 2 {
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
        p = out;
    }
    if from < 3 {
        let old = match p.0.get_mut("crop") {
            Some(ParamValue::Struct(m)) => m.remove("constrain"),
            _ => None,
        };
        let constrain = matches!(old, Some(ParamValue::Bool(true)));
        set_struct_field(&mut p, "geometry", "constrain", ParamValue::Bool(constrain));
    }
    if from < 4 {
        set_struct_field(&mut p, "geometry", "scale_manual", ParamValue::Bool(false));
        set_struct_field(&mut p, "geometry", "guides", ParamValue::List(Vec::new()));
        for key in ["guide_vertical", "guide_horizontal", "guide_rotate"] {
            set_struct_field(&mut p, "geometry", key, ParamValue::Float(0.0));
        }
    }
    if from < 5
        && let Some(ParamValue::Struct(geometry)) = p.0.get_mut("geometry")
        && let Some(ParamValue::List(guides)) = geometry.get_mut("guides")
    {
        for guide in guides {
            if let ParamValue::Struct(m) = guide {
                m.entry("enabled".to_string())
                    .or_insert(ParamValue::Bool(true));
            }
        }
    }
    p
}

// ── color grading migration ─────────────────────────────────────────

/// CPU copy of `hue_srgb` in `color_grading/shader.wgsl`: the fully saturated sRGB colour at a
/// wheel hue, which is the HSV ramp with its 60° corners rounded over ±15°.
fn hue_srgb(hue: f32) -> [f32; 3] {
    // Red, green and blue peak at 0°, 120° and 240°.
    [0.0, 120.0, 240.0].map(|peak| {
        // Distance from the channel's peak in 60° sectors, 0..3. The plain ramp turns at 1 and 2.
        let away = ((hue - peak + 180.0).rem_euclid(360.0) - 180.0).abs() / 60.0;
        let near = |corner: f32| (1.0 - (away - corner).abs() * 4.0).max(0.0).powi(3);
        (2.0 - away).clamp(0.0, 1.0) + (near(2.0) - near(1.0)) / 24.0
    })
}

/// The OKLab angle, in degrees 0..360, that colour grading tints toward at a wheel hue: the CPU
/// side of `tint` in `color_grading/shader.wgsl`.
fn tint_angle(hue: f32) -> f32 {
    let [r, g, b] = hue_srgb(hue).map(|v| {
        if v <= 0.04045 {
            v / 12.92
        } else {
            ((v + 0.055) / 1.055).powf(2.4)
        }
    });
    // Björn Ottosson's linear sRGB → OKLab.
    let l = (0.412_221_46 * r + 0.536_332_55 * g + 0.051_445_995 * b).cbrt();
    let m = (0.211_903_5 * r + 0.680_699_5 * g + 0.107_396_96 * b).cbrt();
    let s = (0.088_302_46 * r + 0.281_718_85 * g + 0.629_978_7 * b).cbrt();
    let a = 1.977_998_5 * l - 2.428_592_2 * m + 0.450_593_7 * s;
    let b = 0.025_904_037 * l + 0.782_771_77 * m - 0.808_675_77 * s;
    b.atan2(a).to_degrees().rem_euclid(360.0)
}

/// The wheel hue whose [`tint_angle`] is `angle`. One turn of the hue is one turn of the angle,
/// from red back to red and never backwards, so bisecting the angle travelled from red finds it.
fn hue_for_tint_angle(angle: f32) -> f32 {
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

/// Colour grading migration:
/// - v1 → v2: converts each wheel's `hue` from OKLab tint angle to HSV wheel hue (preserving the
///   rendered tint; untouched wheels with `sat == 0` stay at default).
/// - v2 → v3: adds the `global` wheel at its default (`WheelVal::default()`).
fn migrate_color_grading(from: u32, mut p: Params) -> Params {
    if from < 2 {
        for key in ["shadows", "midtones", "highlights"] {
            if let Some(mut wheel) = p.get::<WheelVal>(key)
                && wheel.sat != 0.0
            {
                wheel.hue = hue_for_tint_angle(wheel.hue);
                p.set(key, wheel);
            }
        }
    }
    if from < 3 && !p.0.contains_key("global") {
        p.set("global", WheelVal::default());
    }
    p
}

// ── basic (halo + dark-channel airlight probe) ──────────────────────

fn smoothstep(e0: f32, e1: f32, x: f32) -> f32 {
    let t = ((x - e0) / (e1 - e0)).clamp(0.0, 1.0);
    t * t * (3.0 - 2.0 * t)
}

/// Halo in render pixels needed around each tile for the currently active spatial stages of
/// `builtin.basic`. Sequential stages sum their halos; inactive (zero) stages contribute 0.
fn basic_halo(p: &Params, ctx: &Ctx) -> u32 {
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

/// Basic's pre-Dehaze pixel stages (Exposure → Levels → Tone), mirroring
/// `shared/{exposure,levels,tone}.wgsl` stage for stage.
struct BasicPre {
    exposure: f32,
    exp_mul: f32,
    /// `(black, white - black)` in working-space linear units, when Levels is active.
    levels: Option<(f32, f32)>,
    tone: Option<[f32; 5]>,
    luma: [f32; 3],
}

impl BasicPre {
    fn new(p: &Params, working: prism_core::WorkingSpace) -> Self {
        let get = |k: &str, d: f32| p.get_at_as::<f32>(k).unwrap_or(d);
        let exposure = get("tone.exposure", 0.0);
        let black_point = get("levels.black_point", 0.0);
        let white_point = get("levels.white_point", 100.0);
        let tone = [
            get("tone.contrast", 0.0),
            get("tone.highlights", 0.0),
            get("tone.shadows", 0.0),
            get("tone.whites", 0.0),
            get("tone.blacks", 0.0),
        ];
        let to_xyz = working.to_xyz();
        Self {
            exposure,
            exp_mul: if exposure != 0.0 {
                exposure.exp2()
            } else {
                1.0
            },
            levels: (black_point != 0.0 || white_point != 100.0).then(|| {
                let lo = black_point / 100.0;
                let hi = white_point / 100.0;
                (lo, (hi - lo).max(1e-3))
            }),
            tone: tone.iter().any(|&v| v != 0.0).then_some(tone),
            luma: to_xyz.0[1].map(|v| v as f32),
        }
    }

    fn apply(&self, rgb: [f32; 3]) -> [f32; 3] {
        let mut c = rgb;
        if self.exposure != 0.0 {
            c = c.map(|v| v * self.exp_mul);
        }
        if let Some((lo, gap)) = self.levels {
            c = c.map(|v| ((v - lo) / gap).max(0.0));
        }
        if let Some([contrast, highlights, shadows, whites, blacks]) = self.tone {
            let l = self.luma[0] * c[0] + self.luma[1] * c[1] + self.luma[2] * c[2];
            if l > 1e-7 {
                let ev = (l / 0.18).log2();
                let mut e = ev * (1.0 + contrast / 200.0);
                e += highlights / 100.0 * smoothstep(0.0, 3.0, ev);
                e += shadows / 100.0 * (1.0 - smoothstep(-4.0, 0.0, ev));
                e += whites / 100.0 * smoothstep(1.0, 4.0, ev);
                e += blacks / 100.0 * (1.0 - smoothstep(-6.0, -2.0, ev));
                let s = (e - ev).exp2();
                c = c.map(|v| v * s);
            }
        }
        c
    }
}

/// Tile-consistent atmospheric light (airlight) estimate for `builtin.basic`'s Dehaze stage
/// (He et al. / darktable dark-channel prior):
/// 1. Applies Basic's pre-dehaze pixel stages (Exposure -> Levels -> Tone) to the low-res
///    whole-frame working-space probe image (the stack below Basic, so a White Balance
///    instance there is already applied) so airlight matches the pixels entering Dehaze.
/// 2. Computes the dark channel `min_{patch} min(r, g, b)` via a separable 2D min filter.
/// 3. Averages the RGB values of the brightest 0.1% dark-channel pixels (clamped >= 0.02 per
///    channel to avoid division by zero on near-black frames).
fn basic_airlight_probe(p: &Params, probe: &ProbeCtx) -> [f32; 4] {
    let w = probe.input.size.w as usize;
    let h = probe.input.size.h as usize;
    let n = w * h;
    if n == 0 || probe.input.data.len() < n {
        return [1.0, 1.0, 1.0, 1.0];
    }

    let pre = BasicPre::new(p, probe.working);
    let mut rgb_img: Vec<[f32; 3]> = Vec::with_capacity(n);
    let mut dc0: Vec<f32> = Vec::with_capacity(n);
    for px in &probe.input.data[..n] {
        let c = pre.apply([px[0], px[1], px[2]]);
        dc0.push(c[0].min(c[1]).min(c[2]).max(0.0));
        rgb_img.push(c);
    }

    let r = ((w.max(h) as f32 * 0.015).round() as isize).clamp(1, 3);
    let mut min_h = vec![0.0f32; n];
    for y in 0..h {
        let row = y * w;
        for x in 0..w {
            let x0 = (x as isize - r).max(0) as usize;
            let x1 = (x as isize + r).min(w as isize - 1) as usize;
            let mut m = f32::INFINITY;
            for xi in x0..=x1 {
                m = m.min(dc0[row + xi]);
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

    let k = ((n as f32 * 0.001).ceil() as usize).clamp(1, n);
    let mut order: Vec<usize> = (0..n).collect();
    order.sort_by(|&a, &b| dark[b].total_cmp(&dark[a]).then_with(|| a.cmp(&b)));

    let mut sum = [0.0f64; 3];
    for &idx in &order[..k] {
        for c in 0..3 {
            sum[c] += rgb_img[idx][c].max(0.0) as f64;
        }
    }
    let inv = 1.0 / k as f64;
    [
        (sum[0] * inv).max(0.02) as f32,
        (sum[1] * inv).max(0.02) as f32,
        (sum[2] * inv).max(0.02) as f32,
        1.0,
    ]
}

/// Px the mask feather reads around each output px (see `mask/feather/common.wgsl`): its
/// 3 sigma (1.5 radius), plus the 8 px blocks the 1/8 size path rounds to and interpolates.
/// That path starts above 64 px; one less allows for rounding.
fn feather_halo(p: &Params, ctx: &Ctx) -> u32 {
    let reach = p.get::<f32>("radius").unwrap_or(0.0) * ctx.scale * 1.5;
    let extra = if reach > 63.0 { 24.0 } else { 2.0 };
    (reach + extra).max(0.0).ceil() as u32
}

// ── mask handles ────────────────────────────────────────────────────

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

/// `start` (carrying the gradient line), `end` and `move`, halfway between them.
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

/// Pt between the top of the ellipse and the `rotation` handle above it.
const ROTATION_GAP: f32 = 0.04;
/// Range of the radial mask's radii (keep in sync with tool.toml).
const RADIUS_RANGE: (f32, f32) = (0.001, 2.0);

/// The radial mask's ellipse. "Local" positions are Pt offsets from its center along its own
/// axes; Pt is isotropic, so turning them needs no aspect correction.
struct Ellipse {
    center: Pt,
    rx: f32,
    ry: f32,
    angle: f32,
    /// Feather share of the radius, 0..1.
    feather: f32,
}

impl Ellipse {
    fn from_params(p: &Params) -> Self {
        let f = |k: &str| p.get::<f32>(k).unwrap_or(0.0);
        Self {
            center: p.get("center").unwrap_or_default(),
            rx: f("radius_x"),
            ry: f("radius_y"),
            angle: f("angle"),
            feather: f("feather") / 100.0,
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

/// `center` (carrying the ellipse), `width` and `height` on its edge, `rotation` beyond its
/// top and `feather` where the full effect ends, opposite `width` (on the center at 100 %).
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
        point_handle("rotation", e.to_frame(Pt::new(0.0, -e.ry - ROTATION_GAP))),
        point_handle(
            "feather",
            e.to_frame(Pt::new(-e.rx * (1.0 - e.feather), 0.0)),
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
        // The handle points up at 0°; on the center itself there is no direction.
        "rotation" if pos.dist(e.center) > 1e-6 => {
            let d = Pt::new(pos.x - e.center.x, pos.y - e.center.y);
            p.set("angle", d.x.atan2(-d.y).to_degrees());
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
        // Built from the manifest, which `def.callbacks` cannot be borrowed alongside.
        let (on_change, migrate) = (white_balance_on_change(def), white_balance_migrate(def));
        def.callbacks.on_change = Some(on_change);
        def.callbacks.migrate = Some(migrate);
        return;
    }
    let cb = &mut def.callbacks;
    match def.id.0.as_str() {
        "builtin.basic" => {
            cb.halo = Some(Arc::new(basic_halo));
            cb.frame_probe = Some(FrameProbe {
                needed: Arc::new(|p, _| {
                    p.get_at_as::<f32>("presence.dehaze").unwrap_or(0.0) != 0.0
                }),
                compute: Arc::new(|p, probe| basic_airlight_probe(p, probe).into()),
            });
            cb.migrate = Some(Arc::new(migrate_basic));
        }
        "builtin.color_grading" => cb.migrate = Some(Arc::new(migrate_color_grading)),
        "builtin.tone_curve" => cb.migrate = Some(Arc::new(migrate_tone_curve)),
        "builtin.geometry" => {
            cb.inverse = Some(Arc::new(geometry_inverse));
            cb.forward = Some(Arc::new(geometry_forward));
            cb.bounds = Some(Arc::new(|p, _ctx, frame| {
                let g = GeomParams::from_params(p);
                let pre = g.pre_crop_frame([frame.width(), frame.height()]);
                effective_crop(&g, pre)
            }));
            cb.handles = Some(Arc::new(|p, ctx| {
                let g = GeomParams::from_params(p);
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
        "builtin.mask.linear" => {
            cb.handles = Some(Arc::new(linear_handles));
            cb.drag = Some(Arc::new(linear_drag));
        }
        "builtin.mask.radial" => {
            cb.handles = Some(Arc::new(radial_handles));
            cb.drag = Some(Arc::new(radial_drag));
        }
        "builtin.mask.brush" => {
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
                        hardness: p.get::<f32>("hardness").unwrap_or(50.0) / 100.0,
                        flow: p.get::<f32>("flow").unwrap_or(100.0) / 100.0,
                        erase: p.get("erase").unwrap_or(false),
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

/// All built-in tool definitions with their callbacks.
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
    use prism_core::edit::{SourceId, StackEntry};
    use prism_core::engine::ProbePoint;
    use prism_core::io::{SourceImage, SourcePixels};
    use prism_core::{
        DeviceLimits, Engine, GpuContext, ParamPath, ParamValue, Primaries, Pt, Registry, Size,
        ToolId,
    };

    /// [`v1_light_on`] keeps v1's render on a photo with an as-shot white: Custom at the
    /// converted light scales the Bradford cones like v1's light did (up to one factor for
    /// all three), and without an as-shot white (6500 K / 0) it is the light itself.
    #[test]
    fn v1_light_on_keeps_the_cone_ratio() {
        use prism_core::color::bradford;
        let light = Cct {
            kelvin: 4300.0,
            tint: -6.0,
        };
        let same = v1_light_on(light, Cct::NEUTRAL).unwrap();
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
            let v2 = bradford(v1_light_on(light, as_shot).unwrap().xy(), as_shot.xy());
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

    /// The CPU port of Basic's pre-Dehaze stages must agree with the GPU `pre`/fused pixel
    /// stages: if `shared/{exposure,levels,tone}.wgsl` changes, the airlight would
    /// otherwise silently come from different pixels than the ones Dehaze receives.
    #[test]
    fn cpu_airlight_pre_transform_matches_the_gpu_pre_stages() {
        let (w, h) = (16u32, 12u32);
        let data: Vec<[f32; 4]> = (0..h)
            .flat_map(|y| {
                (0..w).map(move |x| {
                    let fx = x as f32 / (w - 1) as f32;
                    let fy = y as f32 / (h - 1) as f32;
                    [0.02 + 0.8 * fx, 0.03 + 0.6 * fy, 0.9 - 0.7 * fx, 1.0]
                })
            })
            .collect();
        let gpu = GpuContext::headless().expect("a GPU adapter");
        let mut reg = Registry::new(DeviceLimits::MOBILE);
        reg.install(&Builtins).unwrap();
        let eng = Engine::new(gpu, reg);
        let mut rec = eng
            .add_source(SourceImage::new(
                SourceId("pre-gpu".into()),
                7,
                Size::new(w, h),
                Primaries::REC709,
                SourcePixels::Rgb(data),
            ))
            .unwrap();
        let def = eng
            .registry()
            .tool(&ToolId::new("builtin.basic"))
            .unwrap()
            .clone();
        let inst = rec.instance(&def);
        let id = inst.id;
        rec.stack.push(StackEntry::Tool(inst));
        for (path, v) in [
            ("tone.exposure", 0.7f32),
            ("levels.black_point", 3.0),
            ("levels.white_point", 92.0),
            ("tone.contrast", 25.0),
            ("tone.highlights", -30.0),
            ("tone.shadows", 40.0),
            ("tone.whites", 12.0),
            ("tone.blacks", -18.0),
        ] {
            eng.set_param(&mut rec, id, &ParamPath::parse(path), ParamValue::Float(v))
                .unwrap();
        }

        let pre = BasicPre::new(&rec.find(id).unwrap().params, rec.working);
        let long = w.max(h) as f32;
        for (x, y) in [(0, 0), (3, 2), (8, 7), (13, 10)] {
            let pos = Pt::new(x as f32 / long, y as f32 / long);
            let before = eng.probe(&rec, ProbePoint::Before(id), pos).unwrap().rgba;
            let after = eng.probe(&rec, ProbePoint::After(id), pos).unwrap().rgba;
            let cpu = pre.apply([before[0], before[1], before[2]]);
            for c in 0..3 {
                assert!(
                    (cpu[c] - after[c]).abs() <= 1e-4,
                    "({x},{y}) channel {c}: cpu {} vs gpu {}",
                    cpu[c],
                    after[c]
                );
            }
        }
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
