use prism_core::color::{Cct, Chromaticity, Primaries, WorkingSpace, bradford, rgb_matrix};
use prism_core::geom::{Pt, rotate};
use prism_core::params::{Curve, ParamKind, ParamValue, Stroke, StrokePoint, WheelVal};
use prism_core::tool::{
    Ctx, Handle, HandleShape, MigrateFn, Phase, ProbeCtx, StrokeEvent, ToolDef,
};
use prism_core::Params;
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
const FULL_FRAME_NOISE: f32 = 1e-5;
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

use crate::{
    effective_crop, fwd_rotate90, fwd_transform, inverse_geom,
    geometry_target_aspect, covers_crop, default_crop_rect, geometry_constrain, GeomParams, OUTSIDE,
    GUIDE_MAX, HORIZONTAL_RANGE, ROTATE_RANGE, SCALE_RANGE, VERTICAL_RANGE, CropAspect,
    CropOrientation, RightAngleTurn,
};
use prism_core::geom::Rect;
use prism_core::ParamPath;

#[derive(Clone, Copy, Debug, PartialEq)]
pub(crate) struct Guide {
    pub(crate) start: Pt,
    pub(crate) end: Pt,
}

pub(crate) fn stored_guides(p: &Params) -> Vec<(Guide, bool)> {
    let Some(ParamValue::List(items)) = p.at(param_path!("geometry.guides")) else {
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

pub(crate) fn guides_from(p: &Params) -> Vec<Guide> {
    stored_guides(p)
        .into_iter()
        .filter_map(|(g, enabled)| enabled.then_some(g))
        .collect()
}

pub(crate) fn has_guides(p: &Params) -> bool {
    !stored_guides(p).is_empty()
}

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
    let sine_error = diff / len;
    sine_error as f64
}

pub(crate) fn with_guide_offsets(base: &GeomParams, x: [f64; 3]) -> GeomParams {
    let mut g = *base;
    g.guide_vertical = x[0] as f32;
    g.guide_horizontal = x[1] as f32;
    g.guide_rotate = x[2] as f32;
    g
}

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

pub(crate) fn solve_guide_offsets(base: &GeomParams, in_frame: [f32; 2], guides: &[Guide]) -> [f32; 3] {
    const REG: f64 = 1e-9;
    if guides.is_empty() {
        return [0.0; 3];
    }
    let solve_base = without_manual_sliders(base);
    let axes: Vec<GuideAxis> = guides.iter().map(guide_axis).collect();
    let mut active = [true; 3];
    let single_guide = guides.len() == 1;
    if single_guide {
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

fn without_manual_sliders(base: &GeomParams) -> GeomParams {
    let mut solve_base = *base;
    solve_base.vertical = 0.0;
    solve_base.horizontal = 0.0;
    solve_base.rotate = 0.0;
    solve_base.guide_vertical = 0.0;
    solve_base.guide_horizontal = 0.0;
    solve_base.guide_rotate = 0.0;
    solve_base
}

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
    let (mut lo, mut hi) = (base, hi_pct);
    let current =
        g.scale.clamp(lo, hi);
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

pub(crate) fn geometry_is_untouched(p: &Params) -> bool {
    let g = GeomParams::from_params(p);
    let scale_manual = p.at_as::<bool>(param_path!("geometry.scale_manual")).unwrap_or(false);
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

pub(crate) fn geometry_on_change(p: &mut Params, ctx: &Ctx, changed: &ParamPath) {
    let in_frame = [ctx.frame.width(), ctx.frame.height()];
    let set = |p: &mut Params, path: &str, v: ParamValue| {
        if let Some((group, key)) = path.split_once('.') {
            set_struct_field(p, group, key, v);
        }
    };
    let get = |p: &Params, path: &ParamPath, d: f32| p.at_as::<f32>(path).unwrap_or(d);

    if changed == param_path!("crop") {
        let v = get(p, param_path!("crop.straighten"), 0.0);
        set(p, "geometry.rotate", ParamValue::Float(v));
    } else if changed == param_path!("geometry") {
        return sync_straighten(p);
    } else if changed == param_path!("crop.straighten") {
        let v = get(p, param_path!("crop.straighten"), 0.0);
        set(p, "geometry.rotate", ParamValue::Float(v));
    } else if changed == param_path!("geometry.rotate") {
        let v = get(p, param_path!("geometry.rotate"), 0.0);
        set(p, "crop.straighten", ParamValue::Float(v));
    } else if changed == param_path!("crop.rotate90") {
        set(
            p,
            "crop.rect",
            ParamValue::Rect(default_crop_rect()),
        );
    } else if changed == param_path!("crop.flip_h") || changed == param_path!("crop.flip_v") {
        let g = GeomParams::from_params(p);
        let pre = g.pre_crop_frame(in_frame);
        let r = if changed == param_path!("crop.flip_h") {
            let (lo, hi) = (
                g.crop_rect.min.x.clamp(0.0, pre[0]),
                g.crop_rect.max.x.clamp(0.0, pre[0]),
            );
            let full_width =
                g.crop_rect.min.x <= 0.0 && g.crop_rect.max.x >= pre[0];
            if full_width {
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
            let full_height =
                g.crop_rect.min.y <= 0.0 && g.crop_rect.max.y >= pre[1];
            if full_height {
                g.crop_rect
            } else {
                Rect::new(
                    Pt::new(g.crop_rect.min.x, pre[1] - hi),
                    Pt::new(g.crop_rect.max.x, pre[1] - lo),
                )
            }
        };
        set(
            p,
            "crop.rect",
            ParamValue::Rect(r),
        );
    }
    let guide_inputs_moved =
        changed == param_path!("geometry.guides") || changed == param_path!("geometry.distortion");
    update_guide_solution(
        p,
        ctx,
        guide_inputs_moved,
    );
    let constrain = geometry_constrain(p);
    let uncovers = [
        param_path!("geometry.distortion"),
        param_path!("geometry.vertical"),
        param_path!("geometry.horizontal"),
        param_path!("geometry.rotate"),
        param_path!("geometry.aspect"),
        param_path!("geometry.offset_x"),
        param_path!("geometry.offset_y"),
        param_path!("geometry.guides"),
    ]
    .into_iter()
    .any(|k| changed == k);
    if changed == param_path!("geometry.constrain") {
        if constrain {
            let (scale, _) =
                fit_scale(p, ctx);
            set(p, "geometry.scale", ParamValue::Float(scale));
        } else {
            set(p, "geometry.scale", ParamValue::Float(100.0));
        }
        set(p, "geometry.scale_manual", ParamValue::Bool(false));
    } else if changed == param_path!("geometry.scale") {
        let sc = get(p, param_path!("geometry.scale"), 100.0);
        let manual = sc != 100.0;
        set(p, "geometry.scale_manual", ParamValue::Bool(manual));
        if !manual && constrain {
            let (fit, _) = fit_scale(p, ctx);
            set(p, "geometry.scale", ParamValue::Float(fit));
        } else if manual && constrain && sc < fit_scale(p, ctx).0 {
            set(p, "geometry.constrain", ParamValue::Bool(false));
        }
    } else if changed == param_path!("crop.rect") {
        let g = GeomParams::from_params(p);
        let pre = g.pre_crop_frame(in_frame);
        let r = g.crop_rect;
        let noise = FULL_FRAME_NOISE * pre[0].max(pre[1]);
        let covers_the_whole_frame =
            r.min.x <= noise && r.min.y <= noise && r.max.x >= pre[0] - noise && r.max.y >= pre[1] - noise;
        if covers_the_whole_frame {
            set(p, "crop.rect", ParamValue::Rect(default_crop_rect()));
        }
        let zoomed_in =
            constrain && get(p, param_path!("geometry.scale"), 100.0) > 100.0;
        if zoomed_in {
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

fn sync_straighten(p: &mut Params) {
    let v = p.at_as::<f32>(param_path!("geometry.rotate")).unwrap_or(0.0);
    set_struct_field(p, "crop", "straighten", ParamValue::Float(v));
}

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
    if let Some(ar) = geometry_target_aspect(g.crop_aspect, g.orientation, pre) {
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

pub(crate) fn crop_move(p: &Params, ctx: &Ctx, r: Rect, pos: Pt) -> Rect {
    let pre = GeomParams::from_params(p).pre_crop_frame([ctx.frame.width(), ctx.frame.height()]);
    let (w, h) = (r.width().min(pre[0]), r.height().min(pre[1]));
    let x = (pos.x - w * 0.5).clamp(0.0, pre[0] - w);
    let y = (pos.y - h * 0.5).clamp(0.0, pre[1] - h);
    Rect::new(Pt::new(x, y), Pt::new(x + w, y + h))
}

pub(crate) fn migrate_geometry(from: u32, mut p: Params) -> Params {
    if from < 2 {
        p = geometry_v1_to_v2(&p);
    }
    if from < 3 {
        geometry_v2_to_v3(&mut p);
    }
    if from < 4 {
        geometry_v3_to_v4(&mut p);
    }
    if from < 5 {
        geometry_v4_to_v5(&mut p);
    }
    if from < 6 {
        geometry_v5_to_v6(&mut p);
    }
    if from < 7 {
        geometry_v6_to_v7(&mut p);
    }
    p
}

fn covers_every_frame(r: Rect) -> bool {
    r.min.x <= 0.0 && r.min.y <= 0.0 && r.max.x >= 1.0 && r.max.y >= 1.0
}

fn geometry_v6_to_v7(p: &mut Params) {
    if p.at_as::<Rect>(param_path!("crop.rect")).is_some_and(covers_every_frame) {
        set_struct_field(p, "crop", "rect", ParamValue::Rect(default_crop_rect()));
    }
}

fn saved_option<T: Copy>(
    p: &Params,
    path: &ParamPath,
    all: &[T],
    from_key: impl Fn(&str) -> Option<T>,
    manifest_default: T,
) -> T {
    match p.at(path) {
        Some(ParamValue::Enum(chosen)) => from_key(chosen.as_str()).unwrap_or(manifest_default),
        Some(ParamValue::UnresolvedEnumIndex(index)) => all[(*index as usize).min(all.len() - 1)],
        _ => manifest_default,
    }
}

fn geometry_v1_to_v2(p: &Params) -> Params {
    {
        let f = |k: &ParamPath, d: f32| p.at_as::<f32>(k).unwrap_or(d);
        let b = |k: &ParamPath| p.at_as::<bool>(k).unwrap_or(false);
        let aspect = saved_option(p, param_path!("crop.aspect"), CropAspect::ALL, CropAspect::from_key, CropAspect::MANIFEST_DEFAULT);
        let orientation = match (b(param_path!("crop.portrait")), aspect) {
            (true, _) => CropOrientation::Portrait,
            (false, CropAspect::Original | CropAspect::Free) => CropOrientation::Auto,
            (false, _) => CropOrientation::Landscape,
        };
        let turn = saved_option(
            p,
            param_path!("rotate.rotate90"),
            RightAngleTurn::ALL,
            RightAngleTurn::from_key,
            RightAngleTurn::MANIFEST_DEFAULT,
        );
        let rotate =
            (f(param_path!("rotate.straighten"), 0.0) + f(param_path!("perspective.rotate"), 0.0)).clamp(-45.0, 45.0);
        let geometry: [(&str, f32); 8] = [
            ("distortion", 0.0),
            ("vertical", f(param_path!("perspective.vertical"), 0.0)),
            ("horizontal", f(param_path!("perspective.horizontal"), 0.0)),
            ("rotate", rotate),
            ("aspect", f(param_path!("perspective.aspect"), 0.0)),
            (
                "scale",
                f(param_path!("perspective.scale"), 100.0).clamp(SCALE_RANGE.0, SCALE_RANGE.1),
            ),
            ("offset_x", f(param_path!("perspective.offset_x"), 0.0)),
            ("offset_y", f(param_path!("perspective.offset_y"), 0.0)),
        ];
        let crop = [
            (
                "rect",
                ParamValue::Rect(p.at_as(param_path!("crop.rect")).unwrap_or_else(default_crop_rect)),
            ),
            ("aspect", ParamValue::Enum(aspect.key().into())),
            ("orientation", ParamValue::Enum(orientation.key().into())),
            ("straighten", ParamValue::Float(rotate)),
            ("rotate90", ParamValue::Enum(turn.key().into())),
            ("flip_h", ParamValue::Bool(b(param_path!("rotate.flip_h")))),
            ("flip_v", ParamValue::Bool(b(param_path!("rotate.flip_v")))),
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

fn set_struct_field(p: &mut Params, group: &str, key: &str, v: ParamValue) {
    if let Some(ParamValue::Struct(m)) = p.value_mut(group) {
        m.insert(key.to_string(), v);
    }
}

fn geometry_v2_to_v3(p: &mut Params) {
    {
        let old = match p.value_mut("crop") {
            Some(ParamValue::Struct(m)) => m.remove("constrain"),
            _ => None,
        };
        let constrain = matches!(old, Some(ParamValue::Bool(true)));
        set_struct_field(p, "geometry", "constrain", ParamValue::Bool(constrain));
    }
}

fn geometry_v3_to_v4(p: &mut Params) {
    {
        set_struct_field(p, "geometry", "scale_manual", ParamValue::Bool(false));
        set_struct_field(p, "geometry", "guides", ParamValue::List(Vec::new()));
        for key in ["guide_vertical", "guide_horizontal", "guide_rotate"] {
            set_struct_field(p, "geometry", key, ParamValue::Float(0.0));
        }
    }
}

fn geometry_v4_to_v5(p: &mut Params) {
    if let Some(ParamValue::Struct(geometry)) = p.value_mut("geometry")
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

fn geometry_v5_to_v6(p: &mut Params) {
    let constrain = geometry_is_untouched(p)
        || p.at_as::<bool>(param_path!("geometry.constrain"))
            .unwrap_or(false);
    set_struct_field(
        p,
        "geometry",
        "constrain",
        ParamValue::Bool(constrain),
    );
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
