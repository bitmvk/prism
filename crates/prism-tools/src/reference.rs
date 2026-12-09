//! The Rust hooks the built-ins ported to Luau had (`docs/plans/luau-builtins.md`, part 1):
//! kept only as the reference the conformance tests ([`crate::conformance`]) hold each
//! `tool.luau` to. The app runs the Luau hooks. Part 2 of the plan deletes this file with
//! the rest of the Rust hook path.

use prism_core::color::Cct;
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
