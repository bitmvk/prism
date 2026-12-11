use prism_core::color::{Cct, Chromaticity, Primaries, WorkingSpace, bradford, rgb_matrix};
use prism_core::geom::{Pt, rotate};
use prism_core::params::{Curve, ParamKind, ParamValue, Stroke, StrokePoint, WheelVal};
use prism_core::tool::{
    Ctx, Handle, HandleShape, MigrateFn, Phase, ProbeCtx, StrokeEvent, ToolDef,
};
use prism_core::{ParamPath, Params};
use std::sync::Arc;

fn set_if_absent(p: &mut Params, key: &str, v: ParamValue) {
    if p.at(&prism_core::ParamPath::key(key)).is_none() {
        p.set(key, v);
    }
}

pub(crate) fn migrate_tone_curve(from: u32, mut p: Params) -> Params {
    if from >= 2 {
        return p;
    }
    set_if_absent(&mut p, "luminance", ParamValue::Curve(Curve::identity()));
    const VS_CURVE_FLAT_AT_NO_CHANGE: f32 = 0.5;
    for key in ["lum_sat", "hue_hue", "hue_sat", "hue_lum"] {
        set_if_absent(&mut p, key, ParamValue::Curve(Curve::flat(VS_CURVE_FLAT_AT_NO_CHANGE)));
    }
    p
}

option_enum!(pub(crate) enum BrushMode default Paint {
    Paint = "brush",
    Erase = "erase",
});

option_enum!(pub(crate) enum WhiteBalanceMode default AsShot {
    AsShot = "as_shot",
    Custom = "custom",
});

pub(crate) fn migrate_brush(from: u32, mut p: Params) -> Params {
    if from >= 2 {
        return p;
    }
    if let Some(ParamValue::Bool(erase)) = p.remove(&prism_core::ParamPath::key("erase")) {
        p.set("mode", ParamValue::Enum(if erase { BrushMode::Erase } else { BrushMode::Paint }.key().into()));
    }
    if let Some(ParamValue::Float(h)) = p.remove(&prism_core::ParamPath::key("hardness")) {
        p.set("feather", ParamValue::Float(100.0 - h));
    }
    p
}

pub(crate) struct WbSchema {
    defaults: Params,
}

impl WbSchema {
    fn of(def: &ToolDef) -> Self {
        Self {
            defaults: def.default_params(),
        }
    }

    fn is_custom(&self, p: &Params) -> bool {
        WhiteBalanceMode::chosen_at(p, param_path!("mode")) == Some(WhiteBalanceMode::Custom)
    }

    fn values(p: &Params) -> (f32, f32) {
        (
            p.at_as::<f32>(param_path!("temperature")).unwrap_or_default(),
            p.at_as::<f32>(param_path!("tint")).unwrap_or_default(),
        )
    }

    fn identity_defaults(&self) -> (f32, f32) {
        Self::values(&self.defaults)
    }

    fn as_shot(&self, ctx: &Ctx) -> (f32, f32) {
        ctx.as_shot
            .map(|c| (c.kelvin as f32, c.tint as f32))
            .unwrap_or_else(|| Self::values(&self.defaults))
    }
}

pub(crate) fn white_balance_on_change(def: &ToolDef) -> impl Fn(&mut Params, &Ctx, &ParamPath) + use<> {
    let wb = WbSchema::of(def);
    move |p, ctx, changed| {
        let custom = wb.is_custom(p);
        let as_shot = wb.as_shot(ctx);
        let (temperature, tint) = if changed == param_path!("mode") {
            if custom {
                as_shot
            } else {
                wb.identity_defaults()
            }
        } else if changed == param_path!("temperature") || changed == param_path!("tint") {
            let chosen = WbSchema::values(p);
            let next = match (custom, changed == param_path!("temperature")) {
                (true, _) => chosen,
                (false, true) => (chosen.0, as_shot.1),
                (false, false) => (as_shot.0, chosen.1),
            };
            if next == as_shot {
                p.set("mode", ParamValue::Enum(WhiteBalanceMode::AsShot.key().into()));
                wb.identity_defaults()
            } else if custom {
                return;
            } else {
                p.set("mode", ParamValue::Enum(WhiteBalanceMode::Custom.key().into()));
                next
            }
        } else {
            return;
        };
        p.set("temperature", temperature);
        p.set("tint", tint);
    }
}

pub(crate) fn white_balance_migrate(def: &ToolDef) -> MigrateFn {
    let wb = WbSchema::of(def);
    Arc::new(move |from, mut p| {
        if from < 2 {
            let (t0, n0) = WbSchema::values(&wb.defaults);
            let temperature = p.at_as::<f32>(param_path!("temperature")).unwrap_or(t0);
            const V1_MAGENTA_1E4_DUV_TO_LIGHTROOM_GREEN_3000_DUV: f32 = -0.3;
            let tint = p
                .at_as::<f32>(param_path!("tint"))
                .map_or(n0, |n| n * V1_MAGENTA_1E4_DUV_TO_LIGHTROOM_GREEN_3000_DUV);
            let at_v1_defaults = (temperature, tint) == (t0, n0);
            if at_v1_defaults {
                return Ok(wb.defaults.clone());
            }
            p.set("mode", ParamValue::Enum(WhiteBalanceMode::Custom.key().into()));
            p.set("temperature", temperature);
            p.set("tint", tint);
        }
        Ok(p)
    })
}

pub(crate) fn v1_light_on(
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
    let defaults = def.default_params();
    let (as_shot_kelvin, as_shot_tint) = ctx.as_shot.map(|c| (c.kelvin as f32, c.tint as f32)).unwrap_or((
        defaults.at_as::<f32>(param_path!("temperature")).unwrap(),
        defaults.at_as::<f32>(param_path!("tint")).unwrap(),
    ));
    let as_shot = Cct { kelvin: as_shot_kelvin.into(), tint: as_shot_tint.into() }.xy();
    let xyz = working.to_xyz().apply(rgb.map(f64::from));
    let scene_light_xyz = bradford(working.primaries.white(), as_shot).apply(xyz);
    let sum: f64 = scene_light_xyz.iter().sum();
    if scene_light_xyz.iter().any(|v| !v.is_finite() || *v <= 0.0) {
        return Err("That color can't be made neutral");
    }
    let xy = Chromaticity::new(scene_light_xyz[0] / sum, scene_light_xyz[1] / sum);
    let c = Cct::from_xy_within(xy, (temps.0.into(), temps.1.into()))
        .ok_or("That color can't be made neutral")?;
    Ok((c.kelvin as f32, (c.tint as f32).clamp(tints.0, tints.1)))
}

pub(crate) fn hue_srgb(hue: f32) -> [f32; 3] {
    const RGB_PEAK_HUES: [f32; 3] = [0.0, 120.0, 240.0];
    RGB_PEAK_HUES.map(|peak| {
        let sectors_of_60_from_peak = ((hue - peak + 180.0).rem_euclid(360.0) - 180.0).abs() / 60.0;
        let hsv_corner_rounded_over_15_deg =
            |corner: f32| (1.0 - (sectors_of_60_from_peak - corner).abs() * 4.0).max(0.0).powi(3);
        (2.0 - sectors_of_60_from_peak).clamp(0.0, 1.0) + (hsv_corner_rounded_over_15_deg(2.0) - hsv_corner_rounded_over_15_deg(1.0)) / 24.0
    })
}

pub(crate) fn tint_angle(hue: f32) -> f32 {
    let [r, g, b] = hue_srgb(hue).map(|v| {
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

pub(crate) fn migrate_color_grading(from: u32, mut p: Params) -> Params {
    if from < 2 {
        color_grading_v1_to_v2(&mut p);
    }
    if from < 3 && p.at(param_path!("global")).is_none() {
        p.set("global", WheelVal::default());
    }
    p
}

fn color_grading_v1_to_v2(p: &mut Params) {
    for key in ["shadows", "midtones", "highlights"] {
        let untouched = |w: &WheelVal| w.sat == 0.0;
        if let Some(mut wheel) = p.at_as::<WheelVal>(&prism_core::ParamPath::key(key))
            && !untouched(&wheel)
        {
            wheel.hue = hue_for_tint_angle(wheel.hue);
            p.set(key, wheel);
        }
    }
}

pub(crate) fn presence_halo(p: &Params, ctx: &Ctx) -> u32 {
    let f = |k: &ParamPath| p.at_as::<f32>(k).unwrap_or(0.0);
    let mut halo = 0u32;
    if f(param_path!("presence.dehaze")) != 0.0 {
        let r_min = (8.0 * ctx.scale * 0.25).round().clamp(1.0, 12.0);
        let r_g = (20.0 * ctx.scale * 0.25).round().clamp(2.0, 20.0);
        halo += (4.0 * (r_min + 2.0 * r_g) + 16.0).ceil() as u32;
    }
    if f(param_path!("presence.texture")) != 0.0 {
        let sigma_hi = (6.0 * ctx.scale).max(0.4);
        let r_hi = (sigma_hi * 3.0).ceil().min(32.0);
        halo += (r_hi + 4.0).ceil() as u32;
    }
    if f(param_path!("presence.clarity")) != 0.0 {
        halo += (16.0 + 60.0 * ctx.scale).ceil() as u32;
    }
    halo
}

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
    const MIN_AIRLIGHT: f64 = 0.02;
    [
        (sum[0] * inv).max(MIN_AIRLIGHT) as f32,
        (sum[1] * inv).max(MIN_AIRLIGHT) as f32,
        (sum[2] * inv).max(MIN_AIRLIGHT) as f32,
        1.0,
    ]
}

pub(crate) fn feather_halo(p: &Params, ctx: &Ctx) -> u32 {
    const THREE_SIGMA_IN_RADII: f32 = 1.5;
    const EIGHTH_SIZE_MIN_REACH: f32 = 63.0;
    const EIGHTH_SIZE_PAD: f32 = 24.0;
    let reach = p.at_as::<f32>(param_path!("radius")).unwrap_or(0.0) * ctx.scale * THREE_SIGMA_IN_RADII;
    let extra = if reach > EIGHTH_SIZE_MIN_REACH {
        EIGHTH_SIZE_PAD
    } else {
        2.0
    };
    (reach + extra).max(0.0).ceil() as u32
}

pub(crate) fn point_handle(id: &str, at: Pt) -> Handle {
    Handle {
        id: id.into(),
        shape: HandleShape::Point,
        at,
    }
}

pub(crate) fn linear_ends(p: &Params) -> (Pt, Pt) {
    (
        p.at_as(param_path!("start")).unwrap_or_default(),
        p.at_as(param_path!("end")).unwrap_or_default(),
    )
}

pub(crate) fn midpoint(a: Pt, b: Pt) -> Pt {
    Pt::new((a.x + b.x) * 0.5, (a.y + b.y) * 0.5)
}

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

const ROTATION_HANDLE_GAP_ABOVE_ELLIPSE_TOP_PT: f32 = 0.04;
pub(crate) const RADIUS_RANGE: (f32, f32) = (0.001, 2.0);

pub(crate) struct Ellipse {
    center: Pt,
    rx: f32,
    ry: f32,
    angle: f32,
    feather_share_of_radius: f32,
}

impl Ellipse {
    fn from_params(p: &Params) -> Self {
        let f = |k: &ParamPath| p.at_as::<f32>(k).unwrap_or(0.0);
        Self {
            center: p.at_as(param_path!("center")).unwrap_or_default(),
            rx: f(param_path!("radius_x")),
            ry: f(param_path!("radius_y")),
            angle: f(param_path!("angle")),
            feather_share_of_radius: f(param_path!("feather")) / 100.0,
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
        point_handle("rotation", e.to_frame(Pt::new(0.0, -e.ry - ROTATION_HANDLE_GAP_ABOVE_ELLIPSE_TOP_PT))),
        point_handle(
            "feather",
            e.to_frame(Pt::new(-e.rx * (1.0 - e.feather_share_of_radius), 0.0)),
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
        "rotation" if pos.dist(e.center) > 1e-6 => {
            let d = Pt::new(pos.x - e.center.x, pos.y - e.center.y);
            let angle_deg = d.x.atan2(-d.y).to_degrees();
            p.set("angle", angle_deg);
        }
        "feather" => {
            let r = (local.x / e.rx).hypot(local.y / e.ry);
            p.set("feather", (100.0 * (1.0 - r)).clamp(0.0, 100.0));
        }
        _ => {}
    }
}

pub(crate) fn brush_stroke(p: &mut Params, _: &Ctx, ev: StrokeEvent) {
    let mut strokes: Vec<Stroke> = p.at_as(param_path!("strokes")).unwrap_or_default();
    let pt = StrokePoint {
        at: ev.at,
        pressure: ev.pressure,
    };
    match ev.phase {
        Phase::Begin => strokes.push(Stroke {
            points: vec![pt],
            radius: p.at_as(param_path!("size")).unwrap_or(0.03),
            hardness: 1.0 - p.at_as::<f32>(param_path!("feather")).unwrap_or(50.0) / 100.0,
            flow: p.at_as::<f32>(param_path!("flow")).unwrap_or(100.0) / 100.0,
            erase: BrushMode::chosen_at(p, param_path!("mode")) == Some(BrushMode::Erase),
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
    fn mode_enums_match_the_manifest() {
        let mode_of = |id: &str| {
            let def = crate::builtin_variant(id);
            def.params.iter().find(|p| p.key == "mode").unwrap().kind.clone()
        };
        use crate::option_enum::assert_matches_manifest;
        assert_matches_manifest(&mode_of("builtin.mask.brush"), BrushMode::ALL, BrushMode::key, BrushMode::MANIFEST_DEFAULT, "brush mode");
        assert_matches_manifest(
            &mode_of("builtin.white_balance"),
            WhiteBalanceMode::ALL,
            WhiteBalanceMode::key,
            WhiteBalanceMode::MANIFEST_DEFAULT,
            "white balance mode",
        );
    }

    #[test]
    fn brush_v1_migrates_erase_and_hardness() {
        let mut p = Params::default();
        p.set("erase", ParamValue::Bool(true));
        p.set("hardness", ParamValue::Float(80.0));
        let p = migrate_brush(1, p);
        assert_eq!(p.at(param_path!("mode")), Some(&ParamValue::Enum(BrushMode::Erase.key().into())));
        assert_eq!(p.at(param_path!("feather")), Some(&ParamValue::Float(20.0)));
        assert!(p.at(param_path!("erase")).is_none() && p.at(param_path!("hardness")).is_none());
        let kept = migrate_brush(2, p.clone());
        assert_eq!(kept, p, "v2 params are left alone");
    }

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
