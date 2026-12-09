//! The Rust hooks the built-ins ported to Luau had (`docs/plans/luau-builtins.md`): kept
//! only as the reference the conformance tests ([`crate::conformance`]) hold each
//! `tool.luau` to. The app runs the Luau hooks.

use prism_core::color::{Cct, Chromaticity, Primaries, WorkingSpace, bradford, rgb_matrix};
use prism_core::geom::{Pt, rotate};
use prism_core::params::{Curve, ParamKind, ParamValue, Stroke, StrokePoint, WheelVal};
use prism_core::tool::{
    Ctx, Handle, HandleShape, MigrateFn, OnChangeFn, Phase, ProbeCtx, StrokeEvent, ToolDef,
};
use prism_core::Params;
use std::sync::Arc;

// ── tone curve migration ───────────────────────────────────────────

/// Tone curve v1 → v2: fills the Luminance point curve (identity) and the four "vs" curves
/// (flat at 0.5 = no change).
pub(crate) fn migrate_tone_curve(from: u32, mut p: Params) -> Params {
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

// ── brush ──────────────────────────────────────────────────────────

/// Brush's `mode` option that erases.
pub(crate) const BRUSH_ERASE: usize = 1;

/// Brush v1 → v2: `erase` becomes `mode`, and `hardness` becomes `feather` = 100 − hardness.
/// The painted strokes carry their own hardness and stay as they are.
pub(crate) fn migrate_brush(from: u32, mut p: Params) -> Params {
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

// ── white balance ──────────────────────────────────────────────────

/// What White Balance's callbacks need from its manifest: its defaults (As Shot is the
/// `mode` default, with the neutral Temp and Tint) and the `mode` option that is Custom.
pub(crate) struct WbSchema {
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
                    options.iter().position(|o| o.key == "custom")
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
pub(crate) fn white_balance_on_change(def: &ToolDef) -> OnChangeFn {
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
pub(crate) fn white_balance_migrate(def: &ToolDef) -> MigrateFn {
    let wb = WbSchema::of(def);
    Arc::new(move |from, mut p| {
        if from < 2 {
            let (t0, n0) = WbSchema::values(&wb.defaults);
            let temperature = p.get::<f32>("temperature").unwrap_or(t0);
            let tint = p.get::<f32>("tint").map_or(n0, |n| n * -0.3);
            if (temperature, tint) == (t0, n0) {
                return Ok(wb.defaults.clone());
            }
            p.set("mode", ParamValue::Enum(wb.custom));
            p.set("temperature", temperature);
            p.set("tint", tint);
        }
        Ok(p)
    })
}

/// The Custom light that renders like v1's relative `light` (Lightroom tint units) on a
/// photo balanced for `as_shot`. v1 scaled the Bradford cone responses by neutral / light,
/// v2 by as_shot / light', so light' is `light` adapted from the neutral 6500 K / 0 to
/// `as_shot`. (Up to overall brightness: both name lights at luminance 1, so the result
/// differs by the luminance the adaptation gives `light`, a few percent at most.)
pub(crate) fn v1_light_on(light: Cct, as_shot: Cct) -> Option<Cct> {
    let xyz =
        prism_core::color::bradford(Cct::NEUTRAL.xy(), as_shot.xy()).apply(light.xy().to_xyz());
    let sum: f64 = xyz.iter().sum();
    Cct::from_xy(prism_core::color::Chromaticity::new(
        xyz[0] / sum,
        xyz[1] / sum,
    ))
}

/// White Balance's neutral eyedropper as the editor had it: `(temperature, tint)` that make
/// the working-space colour `rgb` neutral, or the message it showed. `raw` is whether the
/// photo is a raw mosaic.
pub(crate) fn white_balance_pick(
    def: &ToolDef,
    ctx: &Ctx,
    working: &WorkingSpace,
    rgb: [f32; 3],
    raw: bool,
) -> Result<(f32, f32), &'static str> {
    const NEUTRAL_MIN: f32 = 0.004;
    const NEUTRAL_MAX: f32 = 0.95;
    const NEUTRAL_MAX_709: f32 = 0.99;
    let range = |key: &str| match def.params.iter().find(|p| p.key == key).map(|p| &p.kind) {
        Some(ParamKind::Float { min, max, .. }) => (*min, *max),
        _ => unreachable!("{key} is a float"),
    };
    let (temps, tints) = (range("temperature"), range("tint"));
    let max = rgb[0].max(rgb[1]).max(rgb[2]);
    let max_709 = || {
        let c = rgb_matrix(&working.primaries, &Primaries::REC709).apply(rgb.map(f64::from));
        c.into_iter().fold(0.0, f64::max) as f32
    };
    if max < NEUTRAL_MIN {
        return Err("Too dark to pick");
    }
    if max > NEUTRAL_MAX || (!raw && max_709() > NEUTRAL_MAX_709) {
        return Err("Too bright to pick");
    }
    // The same (decode-clamped) as-shot white the shader adapts to.
    let defaults = def.default_params();
    let (kelvin, tint) = ctx.as_shot.map(|c| (c.kelvin as f32, c.tint as f32)).unwrap_or((
        defaults.get::<f32>("temperature").unwrap(),
        defaults.get::<f32>("tint").unwrap(),
    ));
    let as_shot = Cct { kelvin: kelvin.into(), tint: tint.into() }.xy();
    // The scene light White Balance must adapt from to make `rgb` neutral: the responses
    // of `rgb` scaled by what `as_shot` has over the output white.
    let xyz = working.to_xyz().apply(rgb.map(f64::from));
    let light = bradford(working.primaries.white, as_shot).apply(xyz);
    let sum: f64 = light.iter().sum();
    if light.iter().any(|v| !v.is_finite() || *v <= 0.0) {
        return Err("That color can't be made neutral");
    }
    let xy = Chromaticity::new(light[0] / sum, light[1] / sum);
    let c = Cct::from_xy_within(xy, (temps.0.into(), temps.1.into()))
        .ok_or("That color can't be made neutral")?;
    Ok((c.kelvin as f32, (c.tint as f32).clamp(tints.0, tints.1)))
}

// ── color grading migration ─────────────────────────────────────────

/// CPU copy of `hue_srgb` in `color_grading/shader.wgsl`: the fully saturated sRGB colour at a
/// wheel hue, which is the HSV ramp with its 60° corners rounded over ±15°.
pub(crate) fn hue_srgb(hue: f32) -> [f32; 3] {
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
pub(crate) fn tint_angle(hue: f32) -> f32 {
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
pub(crate) fn hue_for_tint_angle(angle: f32) -> f32 {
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
pub(crate) fn migrate_color_grading(from: u32, mut p: Params) -> Params {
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

// ── presence (halo + dark-channel airlight probe) ──────────────────────

/// Halo in render pixels needed around each tile for the currently active spatial stages of
/// `builtin.presence`. Sequential stages sum their halos; inactive (zero) stages contribute 0.
pub(crate) fn presence_halo(p: &Params, ctx: &Ctx) -> u32 {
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

/// Tile-consistent atmospheric light (airlight) estimate for `builtin.presence`'s Dehaze
/// stage (He et al. / darktable dark-channel prior):
/// 1. Reads the low-res whole-frame working-space probe image: the stack below Presence, so
///    Tone (and White Balance) there are already applied, as in the pixels entering Dehaze.
/// 2. Computes the dark channel `min_{patch} min(r, g, b)` via a separable 2D min filter.
/// 3. Averages the RGB values of the brightest 0.1% dark-channel pixels (clamped >= 0.02 per
///    channel to avoid division by zero on near-black frames).
pub(crate) fn presence_airlight_probe(probe: &ProbeCtx) -> [f32; 4] {
    let w = probe.input.size.w as usize;
    let h = probe.input.size.h as usize;
    let n = w * h;
    if n == 0 || probe.input.data.len() < n {
        return [1.0, 1.0, 1.0, 1.0];
    }

    let rgb_img: Vec<[f32; 3]> = probe.input.data[..n]
        .iter()
        .map(|px| [px[0], px[1], px[2]])
        .collect();
    let dc0: Vec<f32> = rgb_img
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
pub(crate) fn feather_halo(p: &Params, ctx: &Ctx) -> u32 {
    let reach = p.get::<f32>("radius").unwrap_or(0.0) * ctx.scale * 1.5;
    let extra = if reach > 63.0 { 24.0 } else { 2.0 };
    (reach + extra).max(0.0).ceil() as u32
}

// ── mask handles ────────────────────────────────────────────────────

pub(crate) fn point_handle(id: &str, at: Pt) -> Handle {
    Handle {
        id: id.into(),
        shape: HandleShape::Point,
        at,
    }
}

pub(crate) fn linear_ends(p: &Params) -> (Pt, Pt) {
    (
        p.get("start").unwrap_or_default(),
        p.get("end").unwrap_or_default(),
    )
}

pub(crate) fn midpoint(a: Pt, b: Pt) -> Pt {
    Pt::new((a.x + b.x) * 0.5, (a.y + b.y) * 0.5)
}

/// `start` (carrying the gradient line), `end` and `move`, halfway between them.
pub(crate) fn linear_handles(p: &Params, _: &Ctx) -> Vec<Handle> {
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

pub(crate) fn linear_drag(p: &mut Params, _: &Ctx, id: &str, pos: Pt) {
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
pub(crate) const ROTATION_GAP: f32 = 0.04;
/// Range of the radial mask's radii (keep in sync with tool.toml).
pub(crate) const RADIUS_RANGE: (f32, f32) = (0.001, 2.0);

/// The radial mask's ellipse. "Local" positions are Pt offsets from its center along its own
/// axes; Pt is isotropic, so turning them needs no aspect correction.
pub(crate) struct Ellipse {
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
pub(crate) fn radial_handles(p: &Params, _: &Ctx) -> Vec<Handle> {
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

pub(crate) fn radial_drag(p: &mut Params, _: &Ctx, id: &str, pos: Pt) {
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

// ── brush stroke ───────────────────────────────────────────────────

/// Brush's `stroke`: a stroke starts with the brush's settings; each move adds a point to
/// the last stroke.
pub(crate) fn brush_stroke(p: &mut Params, _: &Ctx, ev: StrokeEvent) {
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
}

// ── geometry ───────────────────────────────────────────────────────
//
// Geometry's hooks as they were in Rust. The maps they share with the app's Crop & Rotate
// helpers (`GeomParams`, `effective_crop`, `covers_crop`, ...) stay in the crate root.

use crate::{
    effective_crop, fwd_rotate90, fwd_transform, inverse_geom, set_struct_field,
    target_aspect, covers_crop, default_crop_rect, geometry_constrain, GeomParams, OUTSIDE,
    GUIDE_MAX, HORIZONTAL_RANGE, ROTATE_RANGE, SCALE_RANGE, VERTICAL_RANGE,
};
use prism_core::geom::Rect;
use prism_core::ParamPath;

/// One Guided Upright guide, both endpoints in the tool's input frame.
#[derive(Clone, Copy, Debug, PartialEq)]
pub(crate) struct Guide {
    pub(crate) start: Pt,
    pub(crate) end: Pt,
}

/// The well-formed guides stored in `geometry.guides`, at most [`GUIDE_MAX`], each with
/// whether it is shown (`enabled`). Malformed entries are skipped.
pub(crate) fn stored_guides(p: &Params) -> Vec<(Guide, bool)> {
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
pub(crate) fn guides_from(p: &Params) -> Vec<Guide> {
    stored_guides(p)
        .into_iter()
        .filter_map(|(g, enabled)| enabled.then_some(g))
        .collect()
}

/// Whether there is any guide, shown or hidden ([`stored_guides`]).
pub(crate) fn has_guides(p: &Params) -> bool {
    !stored_guides(p).is_empty()
}

/// Which frame axis a guide should end up parallel to, in the transform's own (input)
/// frame. Crop rotate 90°/flips happen after the transform and only turn the corrected
/// image, so they do not change which keystone axis a guide needs.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum GuideAxis {
    Vertical,
    Horizontal,
}

pub(crate) fn guide_axis(guide: &Guide) -> GuideAxis {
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
pub(crate) fn guide_residual(g: &GeomParams, in_frame: [f32; 2], guide: &Guide, axis: GuideAxis) -> f64 {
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

pub(crate) fn with_guide_offsets(base: &GeomParams, x: [f64; 3]) -> GeomParams {
    let mut g = *base;
    g.guide_vertical = x[0] as f32;
    g.guide_horizontal = x[1] as f32;
    g.guide_rotate = x[2] as f32;
    g
}

/// The guide offsets may not push the rendered total out of the visible sliders' ranges.
pub(crate) fn guide_bounds(base: &GeomParams) -> [[f64; 2]; 3] {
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

pub(crate) fn guide_residuals(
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
pub(crate) fn solve_guide_offsets(base: &GeomParams, in_frame: [f32; 2], guides: &[Guide]) -> [f32; 3] {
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
        let Some(delta) = prism_core::geom::Mat3(a).solve(b) else {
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
pub(crate) fn update_guide_solution(p: &mut Params, ctx: &Ctx, solve: bool) {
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

pub(crate) fn geometry_inverse(p: &Params, ctx: &Ctx, out_pos: Pt) -> Pt {
    let g = GeomParams::new(p, ctx);
    inverse_geom(&g, [ctx.frame.width(), ctx.frame.height()], out_pos)
}

pub(crate) fn geometry_forward(p: &Params, ctx: &Ctx, in_pos: Pt) -> Pt {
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

/// Constrain crop: the smallest `geometry.scale` (percent, 0.01 steps) at or above 100 % at
/// which the transformed image covers the effective crop. 100 exactly whenever 100 % already
/// covers (crop/rotate/flip alone never uncover anything). Constrain only zooms in: it never
/// pulls a small crop below 100 %. Returns `(scale, covered)`: at [`SCALE_RANGE`]'s maximum
/// the crop can still be uncovered for extreme transforms, and then Constrain is switched off
/// so the toggle never lies.
pub(crate) fn fit_scale(p: &Params, ctx: &Ctx) -> (f32, bool) {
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
/// & Rotate's Straighten and does not count as a Geometry edit. Up to v5, cropping was
/// always constrained while this held; the v6 migration uses it to keep those records
/// constrained.
pub(crate) fn geometry_is_untouched(p: &Params) -> bool {
    let g = GeomParams::from_params(p);
    let scale_manual = p.get_at_as::<bool>("geometry.scale_manual").unwrap_or(false);
    geometry_warps_default(&g) && !has_guides(p) && !scale_manual
}

pub(crate) fn geometry_warps_default(g: &GeomParams) -> bool {
    g.distortion == 0.0
        && g.total_vertical() == 0.0
        && g.total_horizontal() == 0.0
        && g.aspect == 0.0
        && g.offset_x == 0.0
        && g.offset_y == 0.0
}

/// Level linking (the tool's `on_change`):
/// - Straighten and `geometry.rotate` are one value shown at both levels, including whole-
///   struct writes to `crop` or `geometry`.
/// - Rotate 90° resets the crop rect (it lived in the old orientation).
/// - Flips mirror the crop rect in the pre-crop frame, so the same content stays framed.
/// - Constrain crop (`geometry.constrain`) belongs to the Geometry tab: while on, a Geometry
///   change that can uncover the cropped output (a warp slider, Rotate, the guides) sets
///   `geometry.scale` to [`fit_scale`]; switching it on fits, switching it off returns to
///   100 % (the warps may then leave empty corners). Lowering Scale below the fit by hand
///   turns `geometry.constrain` off when it was on. If the crop cannot be covered even at the
///   maximum scale, Scale stays at the maximum and `geometry.constrain` is turned off.
///   Crop & Rotate changes never refit: its view shows the photo at 100 %
///   ([`geometry_crop_view`]), so a crop rect written there takes Scale back to 100 %.
/// - Guided Upright solves the hidden `guide_*` offsets (added to the manual sliders for
///   rendering only) whenever the guide list or Distortion changes. Zeroing the manual
///   sliders when the first guide is drawn is the app's job: `on_change` cannot see the
///   previous guide list.
pub(crate) fn geometry_on_change(p: &mut Params, ctx: &Ctx, changed: &ParamPath) {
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
    let constrain = geometry_constrain(p);
    // Only the Geometry tab's changes refit: Crop & Rotate (the `crop` fields, Straighten
    // included) works on the photo at 100 % and leaves Constrain alone; leaving it with
    // white in the box switches Constrain off (the app's job).
    let uncovers = [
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
        // `changed`. The app re-runs the Constrain switch (still on) after a reset, so the
        // `geometry.constrain` branch writes the fit in the same edit.
        if manual && constrain && sc < fit_scale(p, ctx).0 {
            set(p, "geometry.constrain", ParamValue::Bool(false));
        }
    } else if changed.is("crop.rect") {
        // The box is set in the Crop & Rotate view, over the photo at 100 % with Constrain
        // on ([`geometry_crop_view`]): Scale goes back to 100 % with it.
        if constrain && get(p, "geometry.scale", 100.0) > 100.0 {
            set(p, "geometry.scale", ParamValue::Float(100.0));
            set(p, "geometry.scale_manual", ParamValue::Bool(false));
        }
    } else if constrain && uncovers {
        let (scale, covered) = fit_scale(p, ctx);
        set(p, "geometry.scale", ParamValue::Float(scale));
        set(p, "geometry.scale_manual", ParamValue::Bool(false));
        if !covered {
            set(p, "geometry.constrain", ParamValue::Bool(false));
        }
    }
}

/// The crop box, to move, and its corners, to resize (pre-crop frame).
pub(crate) fn geometry_handles(p: &Params, ctx: &Ctx) -> Vec<Handle> {
    let g = GeomParams::from_params(p);
    let r = effective_crop(&g, g.pre_crop_frame([ctx.frame.width(), ctx.frame.height()]));
    vec![
        Handle { id: "rect".into(), shape: HandleShape::Rect(r), at: r.center() },
        point_handle("tl", r.min),
        point_handle("tr", Pt::new(r.max.x, r.min.y)),
        point_handle("br", r.max),
        point_handle("bl", Pt::new(r.min.x, r.max.y)),
    ]
}

/// Drags a crop handle to `pos` (pre-crop frame): a corner (`tl`, `tr`, `br`, `bl`) resizes
/// against the opposite corner, keeping the aspect preset, anywhere in the frame; `rect`
/// moves the whole box so its centre is at `pos`, keeping its size ([`crop_move`]).
pub(crate) fn geometry_drag(p: &mut Params, ctx: &Ctx, id: &str, pos: Pt) {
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

/// The crop box `r` (effective, pre-crop frame) moved so its centre is at `pos`, kept
/// inside the frame. Constrain crop does not limit it: it acts on the Geometry tab only.
pub(crate) fn crop_move(p: &Params, ctx: &Ctx, r: Rect, pos: Pt) -> Rect {
    let pre = GeomParams::from_params(p).pre_crop_frame([ctx.frame.width(), ctx.frame.height()]);
    let (w, h) = (r.width().min(pre[0]), r.height().min(pre[1]));
    let x = (pos.x - w * 0.5).clamp(0.0, pre[0] - w);
    let y = (pos.y - h * 0.5).clamp(0.0, pre[1] - h);
    Rect::new(Pt::new(x, y), Pt::new(x + w, y + h))
}

/// Geometry v1 → v2 → v3 → v4 → v5 → v6.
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
/// - v5 → v6: `constrain` defaults to true and is the only source of truth. v5 constrained
///   while Geometry was untouched whatever `constrain` said, so such a record gets true; any
///   other record keeps its stored value (missing meant v5's default, false), written out so
///   the new default does not change it. Scale was already fitted, so renders are unchanged.
pub(crate) fn migrate_geometry(from: u32, mut p: Params) -> Params {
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
    if from < 6 {
        let constrain = geometry_is_untouched(&p)
            || p.get_at_as::<bool>("geometry.constrain").unwrap_or(false);
        set_struct_field(&mut p, "geometry", "constrain", ParamValue::Bool(constrain));
    }
    p
}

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
}
