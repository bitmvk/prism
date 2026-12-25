use super::*;
use crate::geometry::StagePt;
use crate::geometry::StageRect;
use crate::value_format::ValueFormat;
use crate::widgets::wheel_disc::WheelFrame;
use crate::widgets::wheel_hold::{self, WheelPart};
use prism_core::RenderScale;
use prism_core::param_path;
use prism_core::params::{HueZones, HueZonesShape};
use prism_core::render::{Encoded, Render};
use prism_core::tool::Caller;

#[test]
fn every_offered_tool_has_an_icon_and_builds_controls() {
    let mut rt = opened();
    let eng = rt.state.engine.cloned().unwrap();
    let tools: Vec<ToolId> = tool_order(&eng).iter().map(|d| d.id.clone()).collect();
    assert!(tools.len() >= 12, "{tools:?}");
    assert!(tools.contains(&ToolId::new("bitmvk.white_balance")));
    for t in &tools {
        assert!(
            rt.state.icons.knows_the_tool(t),
            "{t} has no rasterized icon"
        );
    }
    for t in &tools {
        rt.update(|s, _| tap_tool(s, t));
        rt.frame(0.0);
        assert!(
            instances(&rt.state).is_empty(),
            "tapping {t} without editing must not add it to the stack"
        );
    }
    for t in &tools {
        rt.update(|s, _| add_tool(s, t));
        settle(&mut rt, "render after adding a tool", idle);
        assert!(
            rt.state.toasts.shown().is_none(),
            "{t}: unexpected error toast {:?}",
            rt.state.toasts.shown()
        );
        assert!(rt.state.has_preview);
        rt.frame(0.0);
    }
    assert_eq!(instances(&rt.state).len(), tools.len());
}

fn every_kind_tool() -> ToolDef {
    let mut def = test_tool("test.every_kind", vec![]);
    let temperature = (prism_tools::builtin("bitmvk.white_balance")
        .def()
        .params
        .iter())
    .find(|p| p.key == "temperature")
    .unwrap()
    .clone();
    let spec = |key: &str, kind: ParamKind| ParamSpec {
        key: key.into(),
        label: key.into(),
        kind,
        hidden: false,
        gesture: true,
    };
    let float = ParamKind::Float {
        default: 2.5,
        min: -10.0,
        max: 10.0,
        unit: ParamUnit::Plain,
    };
    def.params = vec![
        temperature,
        spec("float", float.clone()),
        spec(
            "int",
            ParamKind::Int {
                default: 3,
                min: 0,
                max: 9,
            },
        ),
        spec(
            "angle",
            ParamKind::Float {
                default: 12.0,
                min: -180.0,
                max: 180.0,
                unit: ParamUnit::Degrees,
            },
        ),
        spec(
            "nest",
            ParamKind::Struct {
                fields: vec![spec("inner", float)],
            },
        ),
        spec(
            "range",
            ParamKind::Range {
                default: RangeVal {
                    lo: 0.2,
                    hi: 0.8,
                    feather: 0.1,
                },
                picker: false,
                max: prism_core::params::RANGE_TOP_AT_DIFFUSE_WHITE,
            },
        ),
        spec(
            "wheel",
            ParamKind::Wheel {
                default: WheelVal {
                    hue: 120.0,
                    sat: 0.4,
                    lum: -0.2,
                },
            },
        ),
        spec(
            "curve",
            ParamKind::Curve {
                default: Curve::flat(0.35),
                periodic: false,
            },
        ),
        spec(
            "matrix",
            ParamKind::Matrix3 {
                default: Mat3([[1.0, 0.25, 0.0], [0.0, 1.0, 0.0], [0.0, 0.0, 1.0]]),
            },
        ),
        spec(
            "color",
            ParamKind::Color {
                default: [0.25, 0.5, 0.75],
                picker: true,
            },
        ),
        spec(
            "point",
            ParamKind::Point {
                default: Pt::new(50.0, 50.0),
                unit: prism_core::params::ParamUnit::Plain,
            },
        ),
        spec(
            "rect",
            ParamKind::Rect {
                default: Rect::new(Pt::new(60.0, 60.0), Pt::new(90.0, 90.0)),
                unit: prism_core::params::ParamUnit::Plain,
            },
        ),
    ]
    .into();
    def
}

fn every_kind_view(s: &State, _: &mut Cx<State>) -> El {
    let k = Kit::neutral(true);
    let def = every_kind_tool();
    let rec = s.session.doc.rec().unwrap();
    let inst = rec.find(InstanceId::for_test(1)).unwrap();
    let ctl = Ctl::new(&k, inst.id(), 330.0, 1.0, s);
    let frame = Rect::new(Pt::new(0.0, 0.0), Pt::new(100.0, 100.0));
    let (handles_vis, handles_in) = widgets::on_canvas(
        s,
        inst,
        &std::sync::Arc::new(def.clone()),
        &def.params,
        Ctx::new(1.0, prism_core::Size::new(1, 1), frame),
        crate::geometry::Aspect::of_ratio(1.0),
        &widgets::LineLayer::at_rest(
            crate::geometry::StageSize::new(200.0, 200.0),
            StageRect::of_xywh([0.0, 0.0, 200.0, 200.0]),
        ),
        false,
    )
    .unwrap();
    let mut c = col()
        .w_full()
        .gap(14.0)
        .child(el().size(200.0, 200.0).child(handles_vis).child(handles_in));
    for child in ctl.tool_params(&def, inst) {
        c = c.child(child);
    }
    c
}

fn canvas_tool(id: &str, keys: &[&str]) -> ToolDef {
    let params = keys
        .iter()
        .map(|k| ParamSpec {
            key: (*k).into(),
            label: (*k).into(),
            kind: ParamKind::Point {
                default: Pt::new(50.0, 50.0),
                unit: prism_core::params::ParamUnit::Plain,
            },
            hidden: false,
            gesture: true,
        })
        .collect();
    test_tool(id, params)
}

fn canvas_switch_view(s: &State, _: &mut Cx<State>) -> El {
    let id = s.open_committed_tool().unwrap_or(InstanceId::for_test(0));
    let def = if id == InstanceId::for_test(1) {
        canvas_tool("test.canvas_a", &["p1", "p2"])
    } else {
        canvas_tool("test.canvas_b", &["p1"])
    };
    let mut c = col().w_full().h_full();
    if let Some(inst) = s.session.doc.rec().and_then(|r| r.find(id))
        && let Some((vis, input)) = widgets::on_canvas(
            s,
            inst,
            &std::sync::Arc::new(def.clone()),
            &def.params,
            Ctx::new(
                1.0,
                prism_core::Size::new(1, 1),
                Rect::new(Pt::new(0.0, 0.0), Pt::new(100.0, 100.0)),
            ),
            crate::geometry::Aspect::of_ratio(1.0),
            &widgets::LineLayer::at_rest(
                crate::geometry::StageSize::new(200.0, 200.0),
                StageRect::of_xywh([0.0, 0.0, 200.0, 200.0]),
            ),
            false,
        )
    {
        c = c.child(el().size(200.0, 200.0).child(vis).child(input));
    }
    c
}

#[test]
fn switching_tools_mid_canvas_drag_does_not_panic_or_write_the_new_tool() {
    let (a, b) = (InstanceId::for_test(1), InstanceId::for_test(2));
    let mut stack = Vec::new();
    let mut put = |id, tool: &str, points: &[(&str, Pt)]| {
        let params = points
            .iter()
            .fold(Params::default(), |p, (k, at)| p.with(k, *at));
        stack.push(StackEntry::Tool(
            Instance::for_test(id, ToolId::new(tool)).with_saved_params(|saved| *saved = params),
        ));
    };
    put(
        a,
        "test.canvas_a",
        &[("p1", Pt::new(30.0, 30.0)), ("p2", Pt::new(70.0, 70.0))],
    );
    put(b, "test.canvas_b", &[("p1", Pt::new(50.0, 50.0))]);
    let source = SourceRef {
        id: SourceId("canvas-switch".into()),
        content_hash: 0,
    };
    let rec = EditRecord::assembled_for_test(source, None, stack);

    let spec = AppSpec {
        init: State::new::<PhoneTest>,
        view: canvas_switch_view,
        setup: None,
        poll: None,
        ..phone_app()
    };
    let mut rt = crate::app_hooks(spec).headless_runtime((390.0, 400.0), Env::new(true, 1.0));
    let eng = keyed_engine_with(vec![
        canvas_tool("test.canvas_a", &["p1", "p2"]),
        canvas_tool("test.canvas_b", &["p1"]),
    ]);
    rt.update(|s, _| {
        s.engine.put(eng);
        s.session.doc.open(rec);
        s.open_the_committed_tool(a);
    });
    rt.frame(0.0);

    let (cx, cy) = rt
        .find(&crate::widgets::keys::on_canvas(a))
        .expect("tool A overlay");
    let (ox, oy) = (cx - 100.0, cy - 100.0);
    let (hx, hy) = (ox + 140.0, oy + 140.0);
    rt.frame(1.0);
    rt.pointer_down(hx, hy);
    rt.pointer_move(hx + 4.0, hy + 4.0);
    rt.frame(1.0 / 60.0);

    rt.update(|s, _| s.open_the_committed_tool(b));
    rt.frame(0.0);
    rt.pointer_move(hx + 20.0, hy + 20.0);
    rt.pointer_up(hx + 20.0, hy + 20.0);
    rt.frame(1.0 / 60.0);

    let b_point = rt
        .state
        .session
        .doc
        .rec()
        .unwrap()
        .find(b)
        .unwrap()
        .params()
        .at_as::<Pt>(param_path!("p1"));
    assert_eq!(
        b_point,
        Some(Pt::new(50.0, 50.0)),
        "tool B was never written"
    );
}

fn record_of_every_kind(id: InstanceId, point: Pt, rect: Rect) -> EditRecord {
    use ParamValue as V;
    let range = |lo, hi, feather| V::Range(RangeVal { lo, hi, feather });
    let wheel = |hue, sat, lum| V::Wheel(WheelVal { hue, sat, lum });
    let mut rec = record_with(id, "test.every_kind");
    edit_behind_the_apps_back(&mut rec, |rec| {
        let i = rec.find_mut(id).unwrap();
        *i = i.with_saved_params(|p| {
            *p = Params::default()
                .with("temperature", V::Float(4000.0))
                .with("float", V::Float(-4.0))
                .with("int", V::Int(8))
                .with("angle", V::Float(-90.0))
                .with(
                    "nest",
                    V::Struct([("inner".to_string(), V::Float(-4.0))].into()),
                )
                .with("range", range(0.4, 0.6, 0.3))
                .with("wheel", wheel(10.0, 0.9, 0.5))
                .with("curve", V::Curve(Curve::flat(0.9)))
                .with("matrix", V::Matrix3(Mat3([[0.5; 3]; 3])))
                .with("color", V::Color([0.9, 0.1, 0.1]))
                .with("point", V::Point(point))
                .with("rect", V::Rect(rect))
        });
    });
    rec
}

#[test]
fn double_tap_defaults_come_from_each_param_kind() {
    use ParamValue as V;
    let id = InstanceId::for_test(1);
    let range = |lo, hi, feather| V::Range(RangeVal { lo, hi, feather });
    let wheel = |hue, sat, lum| V::Wheel(WheelVal { hue, sat, lum });

    let point = Pt::new(25.0, 75.0);
    let rect = Rect::new(Pt::new(10.0, 10.0), Pt::new(40.0, 40.0));
    let rec = record_of_every_kind(id, point, rect);
    let spec = AppSpec {
        init: State::new::<PhoneTest>,
        view: every_kind_view,
        setup: None,
        poll: None,
        ..phone_app()
    };
    let mut rt = crate::app_hooks(spec).headless_runtime((390.0, 3000.0), Env::new(true, 1.0));
    let eng = keyed_engine_with(vec![every_kind_tool()]);
    rt.update(|s, _| {
        s.engine.put(eng);
        s.session.doc.open(rec);
    });

    let resets_at = |rt: &mut Runtime<State>,
                     element: &str,
                     x: f32,
                     y: f32,
                     field: &Field,
                     want: ParamValue| {
        let path = field.path().expect("a param field");
        rt.frame(1.0);
        assert_ne!(
            current_value(&rt.state, id, path),
            Some(&want),
            "{element} starts away from the default"
        );
        for _ in 0..2 {
            rt.pointer_down(x, y);
            rt.pointer_up(x, y);
            rt.frame(1.0 / 60.0);
        }
        assert_eq!(
            current_value(&rt.state, id, path),
            Some(&want),
            "{element} resets to the schema default"
        );
    };
    let elem_rect = |rt: &Runtime<State>, key: &str| -> [f32; 4] {
        rt.elements()
            .into_iter()
            .find(|e| e.key.as_deref() == Some(key))
            .unwrap_or_else(|| panic!("no element `{key}`"))
            .rect
    };
    let at = |path: &Field| param_key(id, path);

    let negated_inverse_root = |kelvin: f32| -kelvin.sqrt().recip();
    rt.frame(0.0);
    for (path, cur, (lo, hi), want) in [
        (
            Field::from(param_path!("temperature")),
            negated_inverse_root(4000.0),
            (negated_inverse_root(2000.0), negated_inverse_root(50000.0)),
            V::Float(6500.0),
        ),
        (
            Field::from(param_path!("float")),
            -4.0,
            (-10.0, 10.0),
            V::Float(2.5),
        ),
        (Field::from(param_path!("int")), 8.0, (0.0, 9.0), V::Int(3)),
        (
            Field::from(param_path!("angle")),
            -90.0,
            (-180.0, 180.0),
            V::Float(12.0),
        ),
        (
            Field::from(param_path!("nest.inner")),
            -4.0,
            (-10.0, 10.0),
            V::Float(2.5),
        ),
        (
            Field::from(param_path!("range")).comp(2),
            0.3,
            (0.0, 0.5),
            range(0.4, 0.6, 0.1),
        ),
        (
            Field::from(param_path!("wheel")).comp(2),
            0.5,
            (-1.0, 1.0),
            wheel(10.0, 0.9, -0.2),
        ),
    ] {
        let k = at(&path);
        let r = elem_rect(&rt, &k);
        let t = ((cur - lo) / (hi - lo)).clamp(0.0, 1.0);
        let thumb_x = r[0] + t * r[2];
        let cy = r[1] + r[3] * 0.5;
        resets_at(&mut rt, &k, thumb_x, cy, &path, want);
    }
    let path = Field::from(param_path!("range"));
    let bar_k = crate::widgets::keys::bar(&at(&path));
    let bar_r = elem_rect(&rt, &bar_k);
    let lo_x = bar_r[0] + 16.0 + 0.4 * (bar_r[2] - 32.0);
    resets_at(
        &mut rt,
        &bar_k,
        lo_x,
        bar_r[1] + bar_r[3] * 0.5,
        &path,
        range(0.2, 0.8, 0.1),
    );
    let path = Field::from(param_path!("wheel"));
    let disc_k = crate::widgets::keys::disc(&at(&path));
    let disc_r = elem_rect(&rt, &disc_k);
    let radius = disc_r[2].min(disc_r[3]) * 0.5;
    let angle = 10.0f32.to_radians();
    let puck_x = disc_r[0] + disc_r[2] * 0.5 + angle.cos() * 0.9 * radius;
    let puck_y = disc_r[1] + disc_r[3] * 0.5 - angle.sin() * 0.9 * radius;
    resets_at(
        &mut rt,
        &disc_k,
        puck_x,
        puck_y,
        &path,
        wheel(120.0, 0.4, -0.2),
    );
    let path = Field::from(param_path!("curve"));
    let graph_k = crate::widgets::keys::graph(&at(&path));
    let (gx, gy) = rt.find(&graph_k).unwrap();
    resets_at(
        &mut rt,
        &graph_k,
        gx,
        gy,
        &path,
        V::Curve(Curve::flat(0.35)),
    );
    let path = Field::from(param_path!("matrix"));
    let mat_k = format!("{}-4", at(&path));
    let (mx, my) = rt.find(&mat_k).unwrap();
    resets_at(
        &mut rt,
        &mat_k,
        mx,
        my,
        &path,
        V::Matrix3(Mat3([[0.5, 0.5, 0.5], [0.5, 1.0, 0.5], [0.5, 0.5, 0.5]])),
    );
    let mut resets = |element: String, offset: [f32; 2], path: &Field, want: ParamValue| {
        let (x, y) = rt
            .find(&element)
            .unwrap_or_else(|| panic!("no element `{element}`"));
        resets_at(&mut rt, &element, x + offset[0], y + offset[1], path, want);
    };
    let centre = [0.0, 0.0];
    let path = Field::from(param_path!("color"));
    resets(
        crate::widgets::keys::reset(&at(&path)),
        centre,
        &path,
        V::Color([0.25, 0.5, 0.75]),
    );
    let handle = |p: Pt| [p.x * 2.0 - 100.0, p.y * 2.0 - 100.0];
    resets(
        crate::widgets::keys::on_canvas(id),
        handle(point),
        &Field::from(param_path!("point")),
        V::Point(Pt::new(50.0, 50.0)),
    );
    resets(
        crate::widgets::keys::on_canvas(id),
        handle(rect.min),
        &Field::from(param_path!("rect")),
        V::Rect(Rect::new(Pt::new(60.0, 60.0), Pt::new(90.0, 90.0))),
    );
}

#[test]
fn wheel_and_curve_math_maps_values() {
    let center = [50.0, 50.0];
    let radius = 40.0;
    let (hue, sat) = widgets::wheel_from_point(90.0, 50.0, center, radius);
    assert!((hue - 0.0).abs() < 1e-4, "right edge is 0°: {hue}");
    assert!((sat - 1.0).abs() < 1e-4);
    let (hue, sat) = widgets::wheel_from_point(50.0, 10.0, center, radius);
    assert!((hue - 90.0).abs() < 1e-4, "up is 90°: {hue}");
    assert!((sat - 1.0).abs() < 1e-4);
    let (hue, sat) = widgets::wheel_from_point(50.0, 50.0, center, radius);
    assert_eq!((hue, sat), (0.0, 0.0), "the centre has no saturation");

    for (h, s) in [(0.0, 1.0), (90.0, 0.5), (210.0, 0.25), (359.0, 0.9)] {
        let at = widgets::wheel_point(h, s, center, radius);
        let (h2, s2) = widgets::wheel_from_point(at[0], at[1], center, radius);
        assert!(
            (h - h2).abs() < 0.01 || (h - h2).abs() > 359.99,
            "{h} -> {h2}"
        );
        assert!((s - s2).abs() < 1e-4, "{s} -> {s2}");
    }

    let rect = widgets::curve_graph_rect(228.0, 180.0);
    let (x, y) = widgets::curve_local_value(rect[0], rect[1] + rect[3], rect);
    assert_eq!((x, y), (0.0, 0.0), "bottom-left is (0, 0)");
    let (x, y) =
        widgets::curve_local_value(rect[0] + rect[2] * 0.25, rect[1] + rect[3] * 0.25, rect);
    assert!((x - 0.25).abs() < 1e-5 && (y - 0.75).abs() < 1e-5);
    let at = widgets::curve_value_local(0.25, 0.75, rect);
    assert!((at[0] - (rect[0] + rect[2] * 0.25)).abs() < 1e-5);
    assert!((at[1] - (rect[1] + rect[3] * 0.25)).abs() < 1e-5);

    let c = Curve::identity();
    assert_eq!(
        widgets::nearest_curve_point(
            &c,
            widgets::curve_value_local(0.0, 0.0, rect)[0],
            widgets::curve_value_local(0.0, 0.0, rect)[1],
            rect,
            10.0
        ),
        Some(0)
    );
    assert_eq!(
        widgets::nearest_curve_point(&c, rect[0] + rect[2] * 0.5, rect[1], rect, 10.0),
        None
    );
}

fn oklab_distance(a: [f32; 3], b: [f32; 3]) -> f32 {
    let lab = |srgb: [f32; 3]| {
        let color = rune::Color {
            r: rune::color::srgb_decode(srgb[0]),
            g: rune::color::srgb_decode(srgb[1]),
            b: rune::color::srgb_decode(srgb[2]),
            a: 1.0,
        };
        let [l, a, b, _] = color.to_oklab();
        [l, a, b]
    };
    let (a, b) = (lab(a), lab(b));
    100.0 * ((a[0] - b[0]).powi(2) + (a[1] - b[1]).powi(2) + (a[2] - b[2]).powi(2)).sqrt()
}

#[test]
fn wheel_reference_matches_the_measured_samples() {
    let reference_5x5_averages: Vec<(f32, f32, [u8; 3])> =
        serde_json::from_str(include_str!("data/reference-wheel-samples.json"))
            .expect("the reference sample fixture parses");
    let samples = &reference_5x5_averages;
    assert_eq!(samples.len(), 144);
    let mut total = 0.0f32;
    let mut worst = 0.0f32;
    for &(hue_deg_ccw_from_x, radius_frac, srgb_bytes) in samples {
        let want = srgb_bytes.map(|v| v as f32 / 255.0);
        let de = oklab_distance(widgets::wheel_srgb(hue_deg_ccw_from_x, radius_frac), want);
        total += de;
        worst = worst.max(de);
    }
    let mean = total / samples.len() as f32;
    assert!(mean <= 3.0, "mean ΔE {mean:.2} over the reference samples");
    assert!(
        worst <= 8.0,
        "worst ΔE {worst:.2} over the reference samples"
    );
}

fn hsv_hue([r, g, b]: [f32; 3]) -> f32 {
    let max = r.max(g).max(b);
    let chroma = max - r.min(g).min(b);
    let sector = if max == r {
        (g - b) / chroma
    } else if max == g {
        2.0 + (b - r) / chroma
    } else {
        4.0 + (r - g) / chroma
    };
    (sector * 60.0).rem_euclid(360.0)
}

fn hue_difference(a: f32, b: f32) -> f32 {
    (a - b + 180.0).rem_euclid(360.0) - 180.0
}

#[test]
fn wheel_hue_is_the_angle() {
    let size = 672u32;
    let r = size as f32 * 0.5;
    let pixels = widgets::bake_wheel(size);
    let mut worst = 0.0f32;
    let read = pixels.with_rgba(|w, _, rgba| {
        for ring in [0.5, 0.75, 0.95] {
            for degrees in 0..360 {
                let a = (degrees as f32).to_radians();
                let x = (r + a.cos() * ring * r) as u32;
                let y = (r - a.sin() * ring * r) as u32;
                let i = ((y * w + x) * 4) as usize;
                let rgb = [0, 1, 2].map(|c| rgba[i + c] as f32 / 255.0);
                let (dx, dy) = (x as f32 + 0.5 - r, y as f32 + 0.5 - r);
                let angle = (-dy).atan2(dx).to_degrees();
                worst = worst.max(hue_difference(hsv_hue(rgb), angle).abs());
            }
        }
    });
    assert!(read.is_some(), "baked pixels are readable");
    assert!(worst < 1.5, "a baked hue is {worst:.2}° off its angle");
}

fn oklab_of(srgb: [f32; 3]) -> [f32; 3] {
    let [r, g, b] = srgb.map(rune::color::srgb_decode);
    let [l, a, b, _] = rune::Color { r, g, b, a: 1.0 }.to_oklab();
    [l, a, b]
}

fn oklab_hue(srgb: [f32; 3]) -> f32 {
    let [_, a, b] = oklab_of(srgb);
    b.atan2(a).to_degrees()
}

#[test]
fn wheel_hue_ramp_is_the_applied_tint() {
    let eng = make_engine(prism_core::testing::gpu()).expect("GPU").engine;
    let (_source, mut rec) = eng
        .add_source(prism_core::io::SourceImage::new(
            SourceId("grey".into()),
            1,
            prism_core::Size::new(16, 16),
            prism_core::Primaries::REC709,
            prism_core::io::SourcePixels::Rgb(vec![[0.2, 0.2, 0.2, 1.0]; 16 * 16]),
        ))
        .unwrap();
    rec.edit(eng.registry(), |rec| {
        rec.set_output(prism_core::OutputTarget {
            bit_depth: prism_core::BitDepth::U16,
            ..Default::default()
        })
    });
    let rendered = |rec: &EditRecord| {
        let pixels = eng
            .render(
                rec,
                &Render::preview(
                    RenderRequest::full(RenderScale::SOURCE),
                    prism_core::render::NEVER_STALE,
                ),
                Encoded,
            )
            .unwrap()
            .0;
        let [r, g, b, _] = pixels.data[0];
        oklab_of([r, g, b])
    };
    let [_, base_a, base_b] = rendered(&rec);
    let def = eng
        .registry()
        .tool(&ToolId::new("bitmvk.color_grading"))
        .unwrap()
        .clone();
    for degrees in (0..360).step_by(5) {
        let hue = degrees as f32;
        let mut inst = rec.instance(&def);
        let wheel = WheelVal {
            hue,
            sat: 1.0,
            lum: 0.0,
        };
        inst.params_checked_on_drop(eng.registry())
            .set("midtones", wheel);
        rec.edit(eng.registry(), |rec| {
            rec.set_stack(vec![StackEntry::Tool(inst)])
        });
        let [_, a, b] = rendered(&rec);
        let applied = (b - base_b).atan2(a - base_a).to_degrees();
        let drawn = oklab_hue(prism_core::saturated_srgb_at_wheel_hue(hue));
        assert!(
            hue_difference(applied, drawn).abs() < 0.1,
            "at {hue}° the wheel shows {drawn:.2}° and the tool applies {applied:.2}°"
        );
    }
}

#[test]
fn wheel_rim_stays_near_the_applied_tint() {
    let mut total = 0.0f32;
    let mut worst = 0.0f32;
    for degrees in 0..360 {
        let hue = degrees as f32;
        let rim = widgets::wheel_srgb(hue, 1.0);
        let ramp = prism_core::saturated_srgb_at_wheel_hue(hue);
        assert!(
            hue_difference(hsv_hue(rim), hsv_hue(ramp)).abs() < 0.01,
            "the fitted shaping changed the HSV hue at {hue}°"
        );
        let off = hue_difference(oklab_hue(rim), oklab_hue(ramp)).abs();
        total += off;
        worst = worst.max(off);
    }
    let mean = total / 360.0;
    assert!(
        mean < 1.3,
        "the rim looks {mean:.2}° off its tint on average"
    );
    assert!(worst < 6.5, "the rim looks up to {worst:.2}° off its tint");
}

#[test]
fn wheel_has_no_ridges_at_the_hue_corners() {
    let sharpest = |colour: &dyn Fn(f32) -> [f32; 3]| {
        (0..1440)
            .map(|i| {
                let hue = i as f32 * 0.25;
                let [before, at, after] = [hue - 1.0, hue, hue + 1.0].map(colour);
                (0..3)
                    .map(|c| (before[c] - 2.0 * at[c] + after[c]).abs())
                    .fold(0.0, f32::max)
            })
            .fold(0.0, f32::max)
    };
    let ramp = sharpest(&prism_core::saturated_srgb_at_wheel_hue);
    assert!(ramp < 0.0015, "the hue ramp bends by {ramp} per degree²");
    for radius in [0.25, 0.5, 0.75, 1.0] {
        let disc = sharpest(&|hue| widgets::wheel_srgb(hue, radius));
        assert!(disc < 0.005, "the disc bends by {disc} at radius {radius}");
    }
}

#[test]
fn wheel_centre_is_white_and_colours_stay_in_gamut() {
    for hue in [0.0, 90.0, 210.0, 359.0] {
        let [l, a, b, _] = widgets::wheel_color(hue, 0.0).to_oklab();
        assert!(l > 0.999, "centre lightness at {hue}°: {l}");
        assert!(
            a.abs() < 1e-4 && b.abs() < 1e-4,
            "centre is neutral: {a} {b}"
        );
        assert_eq!(widgets::wheel_srgb(hue, 0.0), [1.0; 3]);
    }

    for hue in (0..360).step_by(5) {
        for sat in [0.0, 0.25, 0.5, 0.75, 1.0] {
            for v in widgets::wheel_srgb(hue as f32, sat) {
                assert!(
                    (-1e-4..=1.000_1).contains(&v),
                    "hue {hue} sat {sat} left sRGB: {v}"
                );
            }
        }
    }
}

#[test]
fn wheel_disc_has_no_colour_seams() {
    let size = 672;
    let pixels = widgets::bake_wheel(size);
    let mut worst = 0u8;
    let mut at = (0u32, 0u32);
    let read = pixels.with_rgba(|w, h, rgba| {
        let px = |x: u32, y: u32| {
            let i = ((y * w + x) * 4) as usize;
            [rgba[i], rgba[i + 1], rgba[i + 2], rgba[i + 3]]
        };
        for y in 1..h - 1 {
            for x in 1..w - 1 {
                let p = px(x, y);
                if p[3] != 255 {
                    continue;
                }
                for (nx, ny) in [(x + 1, y), (x, y + 1)] {
                    let q = px(nx, ny);
                    if q[3] != 255 {
                        continue;
                    }
                    let d = (0..3).map(|c| p[c].abs_diff(q[c])).max().unwrap();
                    if d > worst {
                        worst = d;
                        at = (x, y);
                    }
                }
            }
        }
    });
    assert!(read.is_some(), "baked pixels are readable");
    assert!(worst <= 3, "adjacent pixels differ by {worst} at {at:?}");
}

#[test]
fn color_grading_wheels_have_a_hue_slider_that_sets_the_wheel_hue() {
    let mut rt = opened();
    rt.update(|s, _| add_tool(s, &ToolId::new("bitmvk.color_grading")));
    settle(&mut rt, "color grading", idle);
    let id = rt
        .state
        .open_committed_tool()
        .expect("color grading selected");
    for _ in 0..30 {
        rt.frame(1.0 / 60.0);
    }
    let shadows = param_path!("shadows").clone();
    let hue = Field::from(param_path!("shadows")).comp(0);
    let wheel = |rt: &Runtime<State>| match current_value(&rt.state, id, &shadows) {
        Some(ParamValue::Wheel(w)) => *w,
        v => panic!("shadows wheel: {v:?}"),
    };

    let h = element_rect(&rt, &param_key(id, &hue));
    let disc = element_rect(&rt, &widgets::wheel_group_disc_key(id, None));
    assert!(h[0] > disc[0] + disc[2], "beside the wheel: {h:?} {disc:?}");

    rt.update(|s, _| {
        set_param(
            s,
            id,
            Field::from(param_path!("shadows")).comp(1),
            0.4,
            Progress::Completed,
        )
    });
    tap(&mut rt, &crate::widgets::keys::value(&param_key(id, &hue)));
    let field = rt.state.value_entry.field().cloned().expect("dialog open");
    assert_eq!(field.label, "Hue");
    assert_eq!(field.range, (0.0, 360.0));
    type_value(&mut rt, "200");
    tap(&mut rt, "value-entry-ok");
    settle(&mut rt, "hue typed", idle);
    let w = wheel(&rt);
    assert!(
        (w.hue - 200.0).abs() < 1e-3 && (w.sat - 0.4).abs() < 1e-6,
        "{w:?}"
    );

    rt.frame(1.0);
    scroll_into_every_scroller_around(&mut rt, &param_key(id, &hue));
    let h = element_rect(&rt, &param_key(id, &hue));
    let (x, y) = (h[0] + h[2] - 4.0, h[1] + h[3] * 0.5);
    rt.pointer_down(x, y);
    rt.pointer_up(x, y);
    rt.frame(1.0 / 60.0);
    assert!(wheel(&rt).hue > 200.0, "{:?}", wheel(&rt));

    rt.frame(1.0);
    tap(&mut rt, &crate::widgets::keys::value(&param_key(id, &hue)));
    type_value(&mut rt, "360");
    tap(&mut rt, "value-entry-ok");
    settle(&mut rt, "hue 360", idle);
    assert_eq!(wheel(&rt).hue, 0.0);
    assert!(
        rt.state.toasts.shown().is_none(),
        "{:?}",
        rt.state.toasts.shown()
    );
    rt.update(|s, _| set_param(s, id, &hue, 360.0, Progress::Completed));
    assert_eq!(wheel(&rt).hue, 0.0, "a drag to the end too");

    let opacity = |rt: &mut Runtime<State>| {
        rt.frame(1.0 / 60.0);
        let key = param_key(id, &hue);
        rt.elements()
            .into_iter()
            .find(|e| e.key.as_deref() == Some(key.as_str()) && !e.exiting)
            .unwrap()
            .opacity
    };
    assert!((opacity(&mut rt) - 1.0).abs() < 1e-3);
    rt.update(|s, _| {
        set_param(
            s,
            id,
            Field::from(param_path!("shadows")).comp(1),
            0.0,
            Progress::Completed,
        )
    });
    assert!((opacity(&mut rt) - widgets::HUE_IDLE_OPACITY).abs() < 1e-3);

    tap(&mut rt, &widgets::wheel_swatch_key(id, None, 1));
    let mid_hue = Field::from(param_path!("midtones")).comp(0);
    assert!(rt.find(&param_key(id, &mid_hue)).is_some());
    assert!(rt.find(&param_key(id, &hue)).is_none());
}

#[test]
fn wheel_double_tap_resets_to_default() {
    let mut rt = opened();
    rt.update(|s, _| add_tool(s, &ToolId::new("bitmvk.color_grading")));
    settle(&mut rt, "color grading", idle);
    let id = rt
        .state
        .open_committed_tool()
        .expect("color grading selected");
    rt.frame(0.0);
    let (cx, cy) = rt
        .find(&widgets::wheel_group_disc_key(id, None))
        .expect("the wheel");
    let path = param_path!("shadows").clone();
    let (tx, ty) = (cx + 50.0, cy - 30.0);
    rt.pointer_down(tx, ty);
    rt.pointer_up(tx, ty);
    rt.frame(1.0 / 60.0);
    assert_eq!(
        current_value(&rt.state, id, &path),
        Some(&ParamValue::Wheel(WheelVal::default())),
        "a single tap on the wheel disc does not jump the puck"
    );

    rt.frame(1.0);
    rt.pointer_down(cx, cy);
    rt.pointer_move(cx + 50.0, cy - 30.0);
    rt.pointer_up(cx + 50.0, cy - 30.0);
    rt.frame(1.0 / 60.0);
    let Some(ParamValue::Wheel(moved)) = current_value(&rt.state, id, &path).cloned() else {
        panic!("shadows wheel value missing");
    };
    assert!(moved.sat > 0.2, "drag moved the puck: {moved:?}");

    rt.frame(1.0);
    rt.pointer_down(tx, ty);
    rt.pointer_up(tx, ty);
    rt.frame(1.0 / 60.0);
    assert_eq!(
        current_value(&rt.state, id, &path),
        Some(&ParamValue::Wheel(moved)),
        "first tap of a double-tap leaves no intermediate value"
    );
    rt.pointer_down(tx, ty);
    rt.pointer_up(tx, ty);
    rt.frame(1.0 / 60.0);
    let Some(ParamValue::Wheel(reset)) = current_value(&rt.state, id, &path).cloned() else {
        panic!("shadows wheel value missing after reset");
    };
    assert_eq!(
        reset,
        WheelVal::default(),
        "double-tap resets the wheel even after pointer release"
    );
}

#[test]
fn the_range_track_draws_the_feather_outside_the_band_where_the_shader_ramps() {
    let top = 2.0;
    let track = widgets::RangeTrack::of(400.0, top);
    let v = RangeVal {
        lo: 0.5,
        hi: 1.2,
        feather: 0.25,
    };
    let [below, above] = track.feather_ramps_px(v);
    assert_eq!(below[1], track.x_of(v.lo), "the lower ramp ends at lo");
    assert!((track.value_at(below[0]) - (v.lo - v.feather)).abs() < 1e-5);
    assert_eq!(above[0], track.x_of(v.hi), "the upper ramp starts at hi");
    assert!((track.value_at(above[1]) - (v.hi + v.feather)).abs() < 1e-5);
    assert_eq!(track.value_at(track.x_of(top) + 50.0), top);
}

#[test]
fn range_and_on_canvas_math_maps_values() {
    let track = widgets::RangeTrack::of(200.0, 1.0);
    let (left, right) = (track.x_of(0.0), track.x_of(1.0));
    assert_eq!(track.value_at(left), 0.0);
    assert_eq!(track.value_at(right), 1.0);
    assert!((track.value_at((left + right) * 0.5) - 0.5).abs() < 1e-5);

    let v = RangeVal {
        lo: 0.2,
        hi: 0.8,
        feather: 0.1,
    };
    assert_eq!(track.nearest_handle(v, track.x_of(0.2)), 0);
    assert_eq!(track.nearest_handle(v, track.x_of(0.8)), 1);

    let img = crate::geometry::Aspect::of_ratio(2.0)
        .fitted_in(StageRect::of_xywh([0.0, 0.0, 200.0, 100.0]));
    assert_eq!(img, StageRect::of_xywh([0.0, 0.0, 200.0, 100.0]));
    let img = crate::geometry::Aspect::of_ratio(2.0)
        .fitted_in(StageRect::of_xywh([0.0, 0.0, 100.0, 200.0]));
    assert_eq!(img, StageRect::of_xywh([0.0, 75.0, 100.0, 50.0]));

    let frame = Rect::new(Pt::new(0.0, 0.0), Pt::new(2.0, 1.0));
    let img = [0.0, 0.0, 100.0, 50.0];
    let p = Pt::new(0.5, 0.25);
    let local = widgets::image_to_local(p, frame, StageRect::of_xywh(img));
    assert_eq!(local, StagePt::new(25.0, 12.5));
    let back = widgets::local_to_image(local.x, local.y, frame, StageRect::of_xywh(img));
    assert!((back.x - p.x).abs() < 1e-5 && (back.y - p.y).abs() < 1e-5);
    let clamped = widgets::local_to_image(-100.0, 500.0, frame, StageRect::of_xywh(img));
    assert_eq!(clamped, Pt::new(0.0, 1.0));
}

#[test]
fn slider_tap_on_the_thumb_does_nothing() {
    let mut rt = opened();
    rt.update(|s, _| add_tool(s, &ToolId::new("bitmvk.tone")));
    settle(&mut rt, "exposure added", idle);
    let id = rt.state.open_committed_tool().expect("exposure selected");
    let path = param_path!("tone.exposure").clone();
    rt.frame(0.0);
    let (cx, cy) = rt.find(&param_key(id, &path)).expect("exposure slider");
    rt.frame(1.0);
    rt.pointer_down(cx, cy);
    rt.pointer_up(cx, cy);
    rt.frame(1.0 / 60.0);
    assert_eq!(
        current_scalar(&rt.state, id, &path),
        Some(0.0),
        "a tap on the thumb is not a step"
    );
}

#[test]
fn slider_tap_step_clamps_at_the_range_ends_and_ignores_the_thumb() {
    let scale = |range, step| {
        widgets::SliderScale::new(range, step, ValueFormat::of(ParamUnit::Plain, range, step))
    };
    assert_eq!(
        widgets::slider_tap_value(scale((-5.0, 5.0), 0.0), 4.95, 200.0, 100.0),
        Some(5.0),
        "right tap clamps at the maximum"
    );
    assert_eq!(
        widgets::slider_tap_value(scale((-5.0, 5.0), 0.0), -4.95, 0.0, 100.0),
        Some(-5.0),
        "left tap clamps at the minimum"
    );
    assert_eq!(
        widgets::slider_tap_value(scale((-5.0, 5.0), 0.0), 0.0, 100.0, 100.0),
        None,
        "a tap on the thumb does not step"
    );
    assert_eq!(
        widgets::slider_tap_value(scale((0.0, 9.0), 1.0), 8.0, 300.0, 280.0),
        None
    );
    assert_eq!(
        widgets::slider_tap_value(scale((0.0, 9.0), 1.0), 8.0, 310.0, 280.0),
        Some(9.0)
    );
}

#[test]
fn color_grading_saturation_slider_and_fourth_global_wheel() {
    let named = [
        ("global", "Global"),
        ("shadows", "Shadows"),
        ("midtones", "Midtones"),
        ("highlights", "Highlights"),
    ];
    let paths: Vec<ParamPath> = named.iter().map(|(k, _)| ParamPath::key(k)).collect();
    let mut wheels: Vec<widgets::WheelEntry> = named
        .iter()
        .zip(&paths)
        .map(|((_, label), path)| widgets::WheelEntry {
            label,
            value: WheelVal::default(),
            default: WheelVal::default(),
            path,
        })
        .collect();
    widgets::order_wheels(&mut wheels);
    let labels: Vec<&str> = wheels.iter().map(|w| w.label).collect();
    assert_eq!(labels, ["Shadows", "Midtones", "Highlights", "Global"]);

    let mut rt = opened();
    rt.update(|s, _| add_tool(s, &ToolId::new("bitmvk.color_grading")));
    settle(&mut rt, "color grading", idle);
    let id = rt
        .state
        .open_committed_tool()
        .expect("color grading selected");
    rt.frame(0.0);

    let mut ys = Vec::new();
    for i in 0..4 {
        let (_, y) = rt
            .find(&widgets::wheel_swatch_key(id, None, i))
            .unwrap_or_else(|| panic!("missing swatch {i}"));
        ys.push(y);
    }
    assert!(
        ys.iter().all(|&y| (y - ys[0]).abs() < 2.0),
        "4 swatches sit neatly on one row: {ys:?}"
    );

    tap(&mut rt, &widgets::wheel_swatch_key(id, None, 3));
    rt.frame(0.0);
    let global_path = param_path!("global").clone();
    let sat_path = Field::from(param_path!("global")).comp(1);
    let lum_path = Field::from(param_path!("global")).comp(2);
    assert!(rt.find(&param_key(id, &sat_path)).is_some());
    assert!(rt.find(&param_key(id, &lum_path)).is_some());

    let (cx, cy) = rt.find(&widgets::wheel_group_disc_key(id, None)).unwrap();
    rt.frame(1.0);
    rt.pointer_down(cx, cy);
    rt.pointer_move(cx + 35.0, cy - 20.0);
    rt.pointer_up(cx + 35.0, cy - 20.0);
    settle(&mut rt, "puck dragged", idle);
    let Some(ParamValue::Wheel(after_puck)) = current_value(&rt.state, id, &global_path).cloned()
    else {
        panic!("missing global wheel");
    };
    assert!(
        after_puck.sat > 0.2,
        "puck drag updated sat: {after_puck:?}"
    );
    assert_eq!(
        current_scalar(&rt.state, id, &sat_path),
        Some(after_puck.sat),
        "Saturation slider reflects puck sat"
    );

    scroll_into_every_scroller_around(&mut rt, &param_key(id, &sat_path));
    let (sx, sy) = rt.find(&param_key(id, &sat_path)).unwrap();
    rt.frame(1.0);
    rt.pointer_down(sx, sy);
    rt.pointer_move(sx + 60.0, sy);
    rt.pointer_up(sx + 60.0, sy);
    settle(&mut rt, "sat slider dragged", idle);
    let Some(ParamValue::Wheel(after_slider)) = current_value(&rt.state, id, &global_path).cloned()
    else {
        panic!("missing global wheel");
    };
    assert!(
        after_slider.sat > after_puck.sat + 0.05,
        "Saturation slider increased wheel sat: {after_puck:?} -> {after_slider:?}"
    );
    assert!(
        (after_slider.hue - after_puck.hue).abs() < 1e-4,
        "Saturation slider keeps hue intact"
    );

    let track = element_rect(&rt, &param_key(id, &sat_path));
    let thumb_x = track[0]
        + widgets::SLIDER_KNOB_D * 0.5
        + after_slider.sat * (track[2] - widgets::SLIDER_KNOB_D);
    rt.frame(1.0);
    for _ in 0..2 {
        rt.pointer_down(thumb_x, sy);
        rt.pointer_up(thumb_x, sy);
        rt.frame(1.0 / 60.0);
    }
    settle(&mut rt, "sat double-tap reset", idle);
    let Some(ParamValue::Wheel(after_reset)) = current_value(&rt.state, id, &global_path).cloned()
    else {
        panic!("missing global wheel");
    };
    assert_eq!(after_reset.sat, 0.0);
    assert!((after_reset.hue - after_puck.hue).abs() < 1e-4);
}

#[test]
fn constrain_is_disabled_with_a_hint_when_400_percent_cannot_cover() {
    let mut rt = opened();
    rt.update(|s, _| add_tool(s, &ToolId::new("bitmvk.geometry")));
    settle(&mut rt, "geometry added", idle);
    let id = rt.state.open_committed_tool().expect("geometry selected");
    let path = |k: &str| param_path!("geometry").clone().field(k);
    let extremes = [
        ("distortion", -100.0),
        ("vertical", -100.0),
        ("horizontal", -100.0),
        ("rotate", -45.0),
        ("aspect", -100.0),
        ("offset_x", 100.0),
        ("offset_y", -100.0),
    ];
    rt.update(|s, _| {
        for (key, value) in extremes {
            set_param(s, id, &path(key), value, Progress::Completed);
        }
    });
    settle(&mut rt, "uncoverable transform", idle);
    let constrain = param_path!("geometry.constrain").clone();
    assert!(
        !current_bool(&rt.state, id, &constrain),
        "Constrain is off for uncoverable settings"
    );
    let key = param_key(id, &constrain);
    tap(&mut rt, &crate::tool_panel::keys::tab(id, "geometry"));
    rt.frame(0.0);
    assert!(rt.find(&key).is_some(), "Constrain switch");
    let texts: Vec<String> = rt.elements().into_iter().filter_map(|e| e.text).collect();
    assert!(
        texts
            .iter()
            .any(|t| t == "Can't fill the crop at these settings"),
        "the disabled toggle explains why: {texts:?}"
    );

    let switch = |rt: &Runtime<State>| {
        rt.elements()
            .into_iter()
            .find(|e| e.key.as_deref() == Some(key.as_str()))
            .expect("Constrain switch element")
    };
    assert!(
        !switch(&rt).focusable,
        "the disabled switch is not focusable, so it cannot be toggled"
    );
    assert!(
        !current_bool(&rt.state, id, &constrain),
        "the disabled toggle stays off"
    );

    rt.update(|s, _| {
        for (key, _) in extremes {
            set_param(s, id, &path(key), 0.0, Progress::Completed);
        }
    });
    settle(&mut rt, "coverable again", idle);
    rt.frame(0.0);
    assert!(
        switch(&rt).focusable,
        "Constrain is focusable again when 400% covers"
    );
}

#[test]
fn slider_drag_back_to_its_start_does_not_step_on_release() {
    let mut rt = opened();
    rt.update(|s, _| add_tool(s, &ToolId::new("bitmvk.tone")));
    settle(&mut rt, "exposure added", idle);
    let id = rt.state.open_committed_tool().expect("exposure selected");
    let path = param_path!("tone.exposure").clone();
    rt.update(|s, _| set_param(s, id, &path, 1.5, Progress::Completed));
    settle(&mut rt, "exposure set", idle);
    rt.frame(0.0);
    let (cx, cy) = rt.find(&param_key(id, &path)).expect("exposure slider");
    let start_x = cx - 80.0;

    let back = start_x;
    rt.frame(1.0);
    rt.pointer_down(start_x, cy);
    rt.pointer_move(start_x + 40.0, cy);
    rt.frame(1.0 / 60.0);
    rt.pointer_move(back, cy);
    rt.frame(1.0 / 60.0);
    rt.pointer_up(back, cy);
    settle(&mut rt, "drag released back at its start", idle);
    assert_eq!(
        current_scalar(&rt.state, id, &path),
        Some(1.5),
        "a drag that returned to its starting value must not step like a tap"
    );
}

#[test]
fn range_drag_back_to_its_start_does_not_step_on_release() {
    let id = InstanceId::for_test(1);
    let path = param_path!("range").clone();
    let mut rec = record_with(id, "test.every_kind");
    edit_behind_the_apps_back(&mut rec, |rec| {
        let i = rec.find_mut(id).unwrap();
        *i = i.with_saved_params(|p| {
            *p = every_kind_tool().default_params().with(
                "range",
                ParamValue::Range(RangeVal {
                    lo: 0.2,
                    hi: 0.8,
                    feather: 0.1,
                }),
            )
        });
    });
    let spec = AppSpec {
        init: State::new::<PhoneTest>,
        view: every_kind_view,
        setup: None,
        poll: None,
        ..phone_app()
    };
    let mut rt = crate::app_hooks(spec).headless_runtime((390.0, 3000.0), Env::new(true, 1.0));
    let eng = keyed_engine_with(vec![every_kind_tool()]);
    rt.update(|s, _| {
        s.engine.put(eng);
        s.session.doc.open(rec);
    });
    rt.frame(0.0);
    let key = crate::widgets::keys::bar(&param_key(id, &path));
    let (cx, cy) = rt.find(&key).expect("range bar");
    let hi_x = cx + 91.0 + 20.0;

    let back = hi_x;
    rt.frame(1.0);
    rt.pointer_down(hi_x, cy);
    rt.pointer_move(hi_x + 40.0, cy);
    rt.frame(1.0 / 60.0);
    rt.pointer_move(back, cy);
    rt.frame(1.0 / 60.0);
    rt.pointer_up(back, cy);
    rt.frame(1.0 / 60.0);
    let Some(ParamValue::Range(r)) = current_value(&rt.state, id, &path).cloned() else {
        panic!("range value missing");
    };
    assert!(
        (r.hi - 0.8).abs() < 1e-4,
        "a range drag that returned to its start must not step on release: {r:?}"
    );
}

#[test]
fn a_swipe_up_on_a_range_bar_leaves_its_value() {
    let id = InstanceId::for_test(1);
    let path = param_path!("range").clone();
    let mut rec = record_with(id, "test.every_kind");
    edit_behind_the_apps_back(&mut rec, |rec| {
        let i = rec.find_mut(id).unwrap();
        *i = i.with_saved_params(|p| {
            *p = every_kind_tool().default_params().with(
                "range",
                ParamValue::Range(RangeVal {
                    lo: 0.2,
                    hi: 0.8,
                    feather: 0.1,
                }),
            )
        });
    });
    let spec = AppSpec {
        init: State::new::<PhoneTest>,
        view: every_kind_view,
        setup: None,
        poll: None,
        ..phone_app()
    };
    let mut rt = crate::app_hooks(spec).headless_runtime((390.0, 3000.0), Env::new(true, 1.0));
    let eng = keyed_engine_with(vec![every_kind_tool()]);
    rt.update(|s, _| {
        s.engine.put(eng);
        s.session.doc.open(rec);
    });
    rt.frame(0.0);
    let key = crate::widgets::keys::bar(&param_key(id, &path));
    let (cx, cy) = rt.find(&key).expect("range bar");
    let before = current_value(&rt.state, id, &path).cloned();
    let (x, y) = (cx + 91.0, cy);
    let mut t = 10.0;
    rt.touch(1, rune::TouchPhase::Started, x, y, t);
    for (dx, dy) in [
        (9.0, -2.0),
        (11.0, -10.0),
        (13.0, -18.0),
        (16.0, -30.0),
        (19.0, -42.0),
    ] {
        t += 1.0 / 60.0;
        rt.touch(1, rune::TouchPhase::Moved, x + dx, y + dy, t);
        rt.frame(1.0 / 60.0);
    }
    rt.touch(1, rune::TouchPhase::Ended, x + 19.0, y - 42.0, t + 0.01);
    rt.frame(1.0);
    assert_eq!(current_value(&rt.state, id, &path).cloned(), before);
}

#[test]
fn tone_and_presence_show_their_sections_and_edit_via_set_param() {
    let mut rt = opened();

    tap(&mut rt, "tool-bitmvk.tone");
    rt.frame(0.0);
    let id = rt
        .state
        .session
        .doc
        .pending()
        .expect("tone opens pending")
        .id();
    assert!(instances(&rt.state).is_empty());
    for section in ["tone", "levels"] {
        assert!(
            rt.find(&crate::tool_panel::keys::tab(id, section))
                .is_none(),
            "no {section} tab"
        );
    }
    assert!(rt.find(&format!("divider-{}-tone", id.number())).is_none());
    assert!(
        rt.find(&format!("divider-{}-levels", id.number()))
            .is_some(),
        "thin divider before the Levels section"
    );
    for k in [
        "tone.exposure",
        "tone.contrast",
        "tone.highlights",
        "tone.shadows",
        "tone.whites",
        "tone.blacks",
        "levels.black_point",
        "levels.white_point",
    ] {
        assert!(
            rt.find(&crate::param_key(id, &k)).is_some(),
            "Tone's list must mount {k}"
        );
    }
    assert!(
        rt.find(&crate::param_key(id, param_path!("presence.texture")))
            .is_none()
    );

    let before = rt.state.preview.with_rgba(|_, _, b| b.to_vec()).unwrap();
    rt.update(|s, _| {
        set_param(
            s,
            id,
            param_path!("tone.exposure"),
            1.2,
            Progress::Completed,
        )
    });
    settle(&mut rt, "tone edit", idle);
    assert_eq!(instances(&rt.state), [("bitmvk.tone".to_string(), true)]);
    assert_eq!(rt.state.open_committed_tool(), Some(id));
    assert!(rt.state.session.doc.pending().is_none());
    let after = rt.state.preview.with_rgba(|_, _, b| b.to_vec()).unwrap();
    assert_ne!(after, before, "Tone's exposure changed the preview");

    let exp_key = crate::param_key(id, param_path!("tone.exposure"));
    let exp_rect = rt
        .elements()
        .into_iter()
        .find(|e| e.key.as_deref() == Some(exp_key.as_str()))
        .unwrap()
        .rect;
    let thumb_x = exp_rect[0] + ((1.2 - (-5.0)) / 10.0) * exp_rect[2];
    let thumb_y = exp_rect[1] + exp_rect[3] * 0.5;
    rt.frame(1.0);
    for _ in 0..2 {
        rt.pointer_down(thumb_x, thumb_y);
        rt.pointer_up(thumb_x, thumb_y);
        rt.frame(1.0 / 60.0);
    }
    settle(&mut rt, "exposure reset", idle);
    assert_eq!(
        rt.state
            .session
            .doc
            .rec()
            .unwrap()
            .find(id)
            .unwrap()
            .params()
            .at_as::<f32>(param_path!("tone.exposure")),
        Some(0.0)
    );

    tap(&mut rt, "tool-bitmvk.presence");
    rt.frame(0.0);
    let pid = rt
        .state
        .session
        .doc
        .pending()
        .expect("presence opens pending")
        .id();
    for k in [
        "presence.texture",
        "presence.clarity",
        "presence.dehaze",
        "presence.vibrance",
        "presence.saturation",
    ] {
        assert!(
            rt.find(&crate::param_key(pid, &k)).is_some(),
            "Presence's list must mount {k}"
        );
    }
    rt.update(|s, _| {
        for (k, v) in [("texture", 35.0), ("clarity", 20.0), ("dehaze", 40.0)] {
            set_param(
                s,
                pid,
                &param_path!("presence").clone().field(k),
                v,
                Progress::Completed,
            );
        }
    });
    settle(&mut rt, "presence edit", idle);
    assert_eq!(
        instances(&rt.state),
        [
            ("bitmvk.tone".to_string(), true),
            ("bitmvk.presence".to_string(), true)
        ]
    );
    let params = rt
        .state
        .session
        .doc
        .rec()
        .unwrap()
        .find(pid)
        .unwrap()
        .params();
    assert_eq!(
        params.at_as::<f32>(param_path!("presence.texture")),
        Some(35.0)
    );
    assert_eq!(
        params.at_as::<f32>(param_path!("presence.clarity")),
        Some(20.0)
    );
    assert_eq!(
        params.at_as::<f32>(param_path!("presence.dehaze")),
        Some(40.0)
    );
}

#[test]
fn a_wobbly_or_slow_first_thumb_tap_still_double_taps_to_reset() {
    let id = InstanceId::for_test(1);
    let fp = param_path!("float").clone();
    let mut rec = record_with(id, "test.every_kind");
    edit_behind_the_apps_back(&mut rec, |rec| {
        let i = rec.find_mut(id).unwrap();
        *i = i.with_saved_params(|p| {
            *p = Params::default()
                .with("float", ParamValue::Float(4.0))
                .with("point", ParamValue::Point(Pt::new(50.0, 50.0)))
                .with(
                    "rect",
                    ParamValue::Rect(Rect::new(Pt::new(10.0, 10.0), Pt::new(40.0, 40.0))),
                )
        });
    });
    let spec = AppSpec {
        init: State::new::<PhoneTest>,
        view: every_kind_view,
        setup: None,
        poll: None,
        ..phone_app()
    };
    let mut rt = crate::app_hooks(spec).headless_runtime((390.0, 3000.0), Env::new(true, 1.0));
    rt.update(|s, _| {
        s.engine
            .put(crate::app_tests::keyed_engine_with(vec![every_kind_tool()]));
        s.session.doc.open(rec);
    });
    let eng = rt.state.engine.cloned().unwrap();
    rt.frame(0.0);
    let fk = param_key(id, &fp);
    let fr = rt
        .elements()
        .into_iter()
        .find(|e| e.key.as_deref() == Some(fk.as_str()))
        .unwrap()
        .rect;
    let cy = fr[1] + fr[3] * 0.5;
    let thumb_x = fr[0] + 0.7 * (fr[2] - widgets::SLIDER_KNOB_D) + widgets::SLIDER_KNOB_D * 0.5;
    let reset_to_4 = |rt: &mut Runtime<State>| {
        rt.update(|s, _| {
            edit_behind_the_apps_back(s.session.doc.record_behind_the_apps_back(), |rec| {
                rec.find_mut(id)
                    .unwrap()
                    .params_checked_on_drop(eng.registry())
                    .set("float", 4.0f32)
            })
        });
        rt.frame(1.0);
    };
    let value = |rt: &Runtime<State>| current_scalar(&rt.state, id, &fp).unwrap();

    rt.frame(1.0);
    rt.pointer_down(thumb_x, cy);
    rt.frame(1.0 / 60.0);
    rt.pointer_move(thumb_x + 3.0, cy + 1.0);
    rt.frame(1.0 / 60.0);
    rt.pointer_move(thumb_x + 5.0, cy);
    rt.frame(1.0 / 60.0);
    rt.pointer_up(thumb_x + 5.0, cy);
    rt.frame(1.0 / 60.0);
    assert_eq!(value(&rt), 4.0, "the wobbly first tap left the value alone");
    rt.pointer_down(thumb_x + 2.0, cy);
    rt.pointer_up(thumb_x + 2.0, cy);
    rt.frame(1.0 / 60.0);
    assert_eq!(value(&rt), 2.5, "the second tap reset the slider");

    reset_to_4(&mut rt);
    rt.pointer_down(thumb_x, cy);
    rt.frame(1.0 / 60.0);
    rt.frame(0.3);
    rt.pointer_up(thumb_x, cy);
    rt.frame(1.0 / 60.0);
    assert_eq!(value(&rt), 4.0, "the held first tap left the value alone");
    rt.pointer_down(thumb_x, cy);
    rt.pointer_up(thumb_x, cy);
    rt.frame(1.0 / 60.0);
    assert_eq!(
        value(&rt),
        2.5,
        "a quick second tap after a held first one resets"
    );

    reset_to_4(&mut rt);
    rt.pointer_down(thumb_x, cy);
    rt.frame(1.0 / 60.0);
    rt.frame(1.5);
    rt.pointer_up(thumb_x, cy);
    rt.frame(1.0 / 60.0);
    rt.pointer_down(thumb_x, cy);
    rt.pointer_up(thumb_x, cy);
    rt.frame(1.0 / 60.0);
    assert_eq!(value(&rt), 4.0, "a hold then a tap does not reset");

    reset_to_4(&mut rt);
    rt.pointer_down(thumb_x, cy);
    rt.frame(1.0 / 60.0);
    rt.pointer_move(thumb_x + 4.0, cy);
    rt.frame(1.0 / 60.0);
    rt.pointer_move(thumb_x + 8.0, cy);
    rt.frame(1.0 / 60.0);
    rt.pointer_up(thumb_x + 8.0, cy);
    rt.frame(1.0 / 60.0);
    assert!(value(&rt) > 4.0, "the nudge applied: {}", value(&rt));

    reset_to_4(&mut rt);
    rt.pointer_down(thumb_x, cy);
    rt.pointer_up(thumb_x, cy);
    rt.frame(1.0 / 60.0);
    rt.frame(DOUBLE_TAP_WINDOW_SECS + 0.2);
    rt.pointer_down(thumb_x, cy);
    rt.pointer_up(thumb_x, cy);
    rt.frame(1.0 / 60.0);
    assert_eq!(value(&rt), 4.0, "slow taps do not reset");

    reset_to_4(&mut rt);
    rt.pointer_down(thumb_x, cy);
    rt.pointer_move(thumb_x + 20.0, cy);
    rt.frame(1.0 / 60.0);
    rt.pointer_move(thumb_x + 40.0, cy);
    rt.frame(1.0 / 60.0);
    rt.pointer_up(thumb_x + 40.0, cy);
    rt.frame(1.0 / 60.0);
    let dragged = value(&rt);
    assert!(dragged > 4.5, "the drag moved the value: {dragged}");
    let new_thumb = thumb_x + 40.0;
    rt.pointer_down(new_thumb, cy);
    rt.pointer_up(new_thumb, cy);
    rt.frame(1.0 / 60.0);
    assert_eq!(
        value(&rt),
        dragged,
        "a tap right after a drag is a single tap"
    );
}

#[test]
fn thumb_handle_and_puck_only_double_tap_reset_for_slider_range_and_wheel() {
    use ParamValue as V;
    let id = InstanceId::for_test(1);
    let range = |lo, hi, feather| V::Range(RangeVal { lo, hi, feather });
    let wheel = |hue, sat, lum| V::Wheel(WheelVal { hue, sat, lum });

    let mut rec = record_with(id, "test.every_kind");
    edit_behind_the_apps_back(&mut rec, |rec| {
        let i = rec.find_mut(id).unwrap();
        *i = i.with_saved_params(|p| {
            *p = Params::default()
                .with("float", V::Float(4.0))
                .with("range", range(0.35, 0.65, 0.1))
                .with("wheel", wheel(45.0, 0.75, 0.0))
                .with("point", V::Point(Pt::new(50.0, 50.0)))
                .with(
                    "rect",
                    V::Rect(Rect::new(Pt::new(10.0, 10.0), Pt::new(40.0, 40.0))),
                )
        });
    });
    let spec = AppSpec {
        init: State::new::<PhoneTest>,
        view: every_kind_view,
        setup: None,
        poll: None,
        ..phone_app()
    };
    let mut rt = crate::app_hooks(spec).headless_runtime((390.0, 3000.0), Env::new(true, 1.0));
    rt.update(|s, _| {
        s.engine
            .put(crate::app_tests::keyed_engine_with(vec![every_kind_tool()]));
        s.session.doc.open(rec);
    });
    let eng = rt.state.engine.cloned().unwrap();
    rt.frame(0.0);

    let elem_rect = |rt: &Runtime<State>, k: &str| -> [f32; 4] {
        rt.elements()
            .into_iter()
            .find(|e| e.key.as_deref() == Some(k))
            .unwrap()
            .rect
    };

    let fp = param_path!("float").clone();
    let fk = param_key(id, &fp);
    let fr = elem_rect(&rt, &fk);
    let fcy = fr[1] + fr[3] * 0.5;
    let travel = fr[2] - widgets::SLIDER_KNOB_D;
    let old_thumb = fr[0] + 0.7 * travel + widgets::SLIDER_KNOB_D * 0.5;
    let near_x = old_thumb + widgets::SLIDER_THUMB_HIT_R + 1.0;
    rt.frame(1.0);
    for _ in 0..2 {
        rt.pointer_down(near_x, fcy);
        rt.pointer_up(near_x, fcy);
        rt.frame(1.0 / 60.0);
    }
    let after_near = current_scalar(&rt.state, id, &fp).unwrap();
    assert!(
        (after_near - 4.2).abs() < 1e-3,
        "a near-thumb double-tap stepped once and must not reset after the thumb moves: {after_near}"
    );
    rt.update(|s, _| {
        edit_behind_the_apps_back(s.session.doc.record_behind_the_apps_back(), |rec| {
            rec.find_mut(id)
                .unwrap()
                .params_checked_on_drop(eng.registry())
                .set("float", 4.0f32)
        })
    });
    rt.frame(0.0);
    let off_x = fr[0] + fr[2] * 0.15;
    rt.frame(1.0);
    for _ in 0..2 {
        rt.pointer_down(off_x, fcy);
        rt.pointer_up(off_x, fcy);
        rt.frame(1.0 / 60.0);
    }
    let after_off = current_scalar(&rt.state, id, &fp).unwrap();
    assert!(
        (after_off - 3.6).abs() < 1e-3,
        "off-thumb double-tap steps twice instead of resetting: {after_off}"
    );
    let thumb_x = fr[0] + ((after_off + 10.0) / 20.0) * fr[2];
    rt.frame(1.0);
    for _ in 0..2 {
        rt.pointer_down(thumb_x, fcy);
        rt.pointer_up(thumb_x, fcy);
        rt.frame(1.0 / 60.0);
    }
    assert_eq!(
        current_scalar(&rt.state, id, &fp),
        Some(2.5),
        "on-thumb double-tap resets slider to default"
    );

    let rp = param_path!("range").clone();
    let rk = crate::widgets::keys::bar(&param_key(id, &rp));
    let rr = elem_rect(&rt, &rk);
    let rcy = rr[1] + rr[3] * 0.5;
    let span = rr[2] - 32.0;
    let off_rx = rr[0] + 16.0 + 0.05 * span;
    rt.frame(1.0);
    for _ in 0..2 {
        rt.pointer_down(off_rx, rcy);
        rt.pointer_up(off_rx, rcy);
        rt.frame(1.0 / 60.0);
    }
    let cur_lo = match current_value(&rt.state, id, &rp) {
        Some(V::Range(r)) => r.lo,
        other => panic!("expected range, got {other:?}"),
    };
    assert!(
        (cur_lo - 0.33).abs() < 1e-3,
        "off-handle double-tap stepped range lo twice (0.01 each) instead of resetting: {cur_lo}"
    );
    let hi_x = rr[0] + 16.0 + 0.65 * span;
    rt.frame(1.0);
    for _ in 0..2 {
        rt.pointer_down(hi_x, rcy);
        rt.pointer_up(hi_x, rcy);
        rt.frame(1.0 / 60.0);
    }
    assert_eq!(
        current_value(&rt.state, id, &rp),
        Some(&range(0.2, 0.8, 0.1)),
        "on-handle double-tap resets range bar to default"
    );

    let wp = param_path!("wheel").clone();
    let wk = crate::widgets::keys::disc(&param_key(id, &wp));
    let wr = elem_rect(&rt, &wk);
    let radius = wr[2].min(wr[3]) * 0.5;
    let cx = wr[0] + wr[2] * 0.5;
    let cy = wr[1] + wr[3] * 0.5;
    let angle = 45.0f32.to_radians();
    let puck_x = cx + angle.cos() * 0.75 * radius;
    let puck_y = cy - angle.sin() * 0.75 * radius;
    let off_wx = cx - angle.cos() * 0.6 * radius;
    let off_wy = cy + angle.sin() * 0.6 * radius;
    rt.frame(1.0);
    for _ in 0..2 {
        rt.pointer_down(off_wx, off_wy);
        rt.pointer_up(off_wx, off_wy);
        rt.frame(1.0 / 60.0);
    }
    assert_eq!(
        current_value(&rt.state, id, &wp),
        Some(&wheel(45.0, 0.75, 0.0)),
        "off-puck double-tap must not reset wheel"
    );
    rt.frame(1.0);
    for _ in 0..2 {
        rt.pointer_down(puck_x, puck_y);
        rt.pointer_up(puck_x, puck_y);
        rt.frame(1.0 / 60.0);
    }
    assert_eq!(
        current_value(&rt.state, id, &wp),
        Some(&wheel(120.0, 0.4, -0.2)),
        "on-puck double-tap resets wheel to schema default"
    );
}

#[test]
fn curve_drag_off_clamps_wraps_periodic_and_deletes_only_interior_points_on_double_tap() {
    let mut rt = opened();
    rt.update(|s, _| add_tool(s, &ToolId::new("bitmvk.tone_curve")));
    settle(&mut rt, "tone_curve added", idle);
    let id = rt.state.open_committed_tool().unwrap();

    let master_path = param_path!("master").clone();
    rt.update(|s, _| {
        set_param_value(
            s,
            id,
            &master_path,
            ParamValue::Curve(Curve {
                points: vec![Pt::new(0.0, 0.0), Pt::new(0.5, 0.5), Pt::new(1.0, 1.0)],
            }),
            Progress::Completed,
        )
    });
    settle(&mut rt, "master interior point", idle);
    let gk = crate::widgets::keys::graph(&param_key(id, &master_path));
    scroll_into_every_scroller_around(&mut rt, &gk);
    let gr = rt
        .elements()
        .into_iter()
        .find(|e| e.key.as_deref() == Some(gk.as_str()))
        .unwrap()
        .rect;
    let mid_x = gr[0] + 0.5 * gr[2];
    let mid_y = gr[1] + 0.5 * gr[3];
    rt.frame(1.0);
    rt.pointer_down(mid_x, mid_y);
    rt.pointer_move(gr[0] + gr[2] + 120.0, gr[1] - 120.0);
    rt.frame(1.0 / 60.0);
    rt.pointer_up(gr[0] + gr[2] + 120.0, gr[1] - 120.0);
    settle(&mut rt, "clamped off-graph drag", idle);
    let c = match current_value(&rt.state, id, &master_path) {
        Some(ParamValue::Curve(c)) => c.clone(),
        other => panic!("expected curve, got {other:?}"),
    };
    assert_eq!(
        c.points.len(),
        3,
        "dragging a curve point off-graph must clamp and NEVER delete it: {:?}",
        c.points
    );
    assert!(
        c.points
            .iter()
            .all(|p| (0.0..=1.0).contains(&p.x) && (0.0..=1.0).contains(&p.y)),
        "all dragged points stay clamped in [0, 1]: {:?}",
        c.points
    );

    rt.update(|s, _| {
        set_param_value(
            s,
            id,
            &master_path,
            ParamValue::Curve(Curve {
                points: vec![Pt::new(0.0, 0.0), Pt::new(0.5, 0.65), Pt::new(1.0, 1.0)],
            }),
            Progress::Completed,
        )
    });
    settle(&mut rt, "3-point curve", idle);
    rt.frame(1.0);
    for _ in 0..2 {
        rt.pointer_down(gr[0] + 2.0, gr[1] + gr[3] - 2.0);
        rt.pointer_up(gr[0] + 2.0, gr[1] + gr[3] - 2.0);
        rt.frame(1.0 / 60.0);
    }
    settle(&mut rt, "endpoint double-tap", idle);
    let after_ep = match current_value(&rt.state, id, &master_path) {
        Some(ParamValue::Curve(c)) => c.clone(),
        _ => unreachable!(),
    };
    assert_eq!(
        after_ep.points.len(),
        3,
        "double-tapping an endpoint must never delete it"
    );
    let ix = gr[0] + 0.5 * gr[2];
    let iy = gr[1] + (1.0 - 0.65) * gr[3];
    rt.frame(1.0);
    for _ in 0..2 {
        rt.pointer_down(ix, iy);
        rt.pointer_up(ix, iy);
        rt.frame(1.0 / 60.0);
    }
    settle(&mut rt, "interior point deleted", idle);
    let after_del = match current_value(&rt.state, id, &master_path) {
        Some(ParamValue::Curve(c)) => c.clone(),
        _ => unreachable!(),
    };
    assert_eq!(
        after_del.points.len(),
        2,
        "double-tapping an interior point deletes only that point: {:?}",
        after_del.points
    );

    rt.update(|s, _| s.session.picks.select_curve(id, "", 6));
    rt.frame(0.0);
    let hh_path = param_path!("hue_hue").clone();
    rt.update(|s, _| {
        set_param_value(
            s,
            id,
            &hh_path,
            ParamValue::Curve(Curve {
                points: vec![Pt::new(0.1, 0.5), Pt::new(0.85, 0.5)],
            }),
            Progress::Completed,
        )
    });
    settle(&mut rt, "periodic hue_hue points", idle);
    let hgk = crate::widgets::keys::graph(&param_key(id, &hh_path));
    let hgr = rt
        .elements()
        .into_iter()
        .find(|e| e.key.as_deref() == Some(hgk.as_str()))
        .unwrap()
        .rect;
    let pad = 14.0;
    let inner_w = hgr[2] - pad * 2.0;
    let px_start = hgr[0] + pad + 0.85 * inner_w;
    let py_start = hgr[1] + hgr[3] * 0.5;
    rt.frame(1.0);
    rt.pointer_down(px_start, py_start);
    rt.pointer_move(px_start + 0.30 * inner_w, py_start - 20.0);
    rt.frame(1.0 / 60.0);
    rt.pointer_up(px_start + 0.30 * inner_w, py_start - 20.0);
    settle(&mut rt, "periodic wrap drag", idle);
    let hc = match current_value(&rt.state, id, &hh_path) {
        Some(ParamValue::Curve(c)) => c.clone(),
        _ => unreachable!(),
    };
    assert_eq!(
        hc.points.len(),
        2,
        "periodic wrap drag keeps point count intact: {:?}",
        hc.points
    );
    assert!(
        hc.points.iter().any(|p| (p.x - 0.15).abs() < 0.05),
        "dragging past right edge wrapped X around to ~0.15: {:?}",
        hc.points
    );

    rt.update(|s, _| {
        set_param_value(
            s,
            id,
            &hh_path,
            ParamValue::Curve(Curve {
                points: vec![Pt::new(0.0, 0.5), Pt::new(1.0, 0.5)],
            }),
            Progress::Completed,
        )
    });
    settle(&mut rt, "periodic seam points", idle);
    rt.frame(0.0);
    let seam_x = hgr[0] + hgr[2] - pad;
    let seam_y = hgr[1] + hgr[3] * 0.5;
    rt.pointer_down(seam_x, seam_y);
    rt.pointer_move(seam_x, seam_y - 40.0);
    rt.frame(1.0 / 60.0);
    rt.pointer_up(seam_x, seam_y - 40.0);
    settle(&mut rt, "right seam vertical drag", idle);
    let seam = match current_value(&rt.state, id, &hh_path) {
        Some(ParamValue::Curve(c)) => c.clone(),
        _ => unreachable!(),
    };
    assert_eq!(seam.points.len(), 2, "{:?}", seam.points);
    let left = seam
        .points
        .iter()
        .find(|p| p.x.abs() < 1e-3)
        .unwrap_or_else(|| panic!("left seam handle lost: {:?}", seam.points));
    let right = seam
        .points
        .iter()
        .find(|p| (p.x - 1.0).abs() < 1e-3)
        .unwrap_or_else(|| panic!("right seam handle folded to x = 0: {:?}", seam.points));
    assert!(
        (left.y - right.y).abs() < 1e-4,
        "seam twins must keep the same Y: {:?}",
        seam.points
    );
    assert!(
        right.y > 0.5,
        "vertical drag raised the seam: {:?}",
        seam.points
    );
}

#[test]
fn a_press_on_the_curve_line_adds_a_point_and_a_double_tap_restores_a_default_point() {
    let mut rt = opened();
    rt.update(|s, _| add_tool(s, &ToolId::new("bitmvk.tone_curve")));
    settle(&mut rt, "tone_curve added", idle);
    let id = rt.state.open_committed_tool().unwrap();
    let curve_of = |rt: &Runtime<State>, path: &ParamPath| match current_value(&rt.state, id, path)
    {
        Some(ParamValue::Curve(c)) => c.clone(),
        other => panic!("expected curve, got {other:?}"),
    };
    let graph = |rt: &mut Runtime<State>, path: &ParamPath| {
        let gk = crate::widgets::keys::graph(&param_key(id, path));
        scroll_into_every_scroller_around(rt, &gk);
        element_rect(rt, &gk)
    };
    let at = |gr: [f32; 4], x: f32, y: f32| {
        let p = widgets::curve_value_local(x, y, widgets::curve_graph_rect(gr[2], gr[3]));
        (gr[0] + p[0], gr[1] + p[1])
    };
    let double_tap = |rt: &mut Runtime<State>, (x, y): (f32, f32)| {
        rt.frame(1.0);
        for _ in 0..2 {
            rt.pointer_down(x, y);
            rt.pointer_up(x, y);
            rt.frame(1.0 / 60.0);
        }
        settle(rt, "double-tap", idle);
    };
    let master = param_path!("master").clone();
    let gr = graph(&mut rt, &master);

    let (x, y) = at(gr, 0.25, 0.9);
    rt.frame(1.0);
    rt.pointer_down(x, y);
    rt.frame(1.0 / 60.0);
    assert_eq!(curve_of(&rt, &master).points.len(), 2);
    rt.pointer_up(x, y);
    settle(&mut rt, "tap off the line", idle);
    assert_eq!(curve_of(&rt, &master).points.len(), 2);

    let (x, y) = at(gr, 0.25, 0.25);
    let y = y + 6.0;
    rt.frame(1.0);
    rt.pointer_down(x, y);
    rt.frame(1.0 / 60.0);
    let c = curve_of(&rt, &master);
    assert_eq!(c.points.len(), 3, "{:?}", c.points);
    let p = c.points[2];
    assert!(
        (p.x - p.y).abs() < 1e-3 && (0.2..0.3).contains(&p.x),
        "on the line: {p:?}"
    );
    rt.pointer_move(x, y - 40.0);
    rt.frame(1.0 / 60.0);
    rt.pointer_up(x, y - 40.0);
    settle(&mut rt, "added point dragged", idle);
    let c = curve_of(&rt, &master);
    assert_eq!(c.points.len(), 3, "{:?}", c.points);
    assert!(
        c.points[2].y > c.points[2].x + 0.1,
        "dragged up: {:?}",
        c.points
    );

    let held = curve_of(&rt, &master).points[2];
    let (x, y) = at(gr, held.x, held.y);
    let (x, y) = (x + 12.0, y + 9.0);
    rt.frame(1.0);
    rt.pointer_down(x, y);
    rt.pointer_move(x + 3.0, y);
    rt.frame(1.0 / 60.0);
    let nudged = curve_of(&rt, &master).points[2];
    let graph_w = widgets::curve_graph_rect(gr[2], gr[3])[2];
    assert!(
        (nudged.x - held.x - 3.0 / graph_w).abs() < 1e-3 && (nudged.y - held.y).abs() < 1e-3,
        "a point held off its centre moves by the finger's travel: {held:?} → {nudged:?}"
    );
    rt.pointer_move(x, y);
    rt.frame(1.0 / 60.0);
    rt.pointer_up(x, y);
    settle(&mut rt, "point put back", idle);

    let (x, y) = at(gr, 0.8, curve_of(&rt, &master).eval(0.8, false));
    rt.frame(1.0);
    rt.pointer_down(x, y);
    rt.pointer_up(x, y);
    settle(&mut rt, "tap on the line", idle);
    assert_eq!(curve_of(&rt, &master).points.len(), 4);

    let moved = Curve {
        points: vec![Pt::new(0.0, 0.3), Pt::new(1.0, 1.0), Pt::new(0.5, 0.75)],
    };
    rt.update(|s, _| {
        set_param_value(
            s,
            id,
            &master,
            ParamValue::Curve(moved),
            Progress::Completed,
        )
    });
    settle(&mut rt, "moved endpoint", idle);
    double_tap(&mut rt, at(gr, 0.0, 0.3));
    let c = curve_of(&rt, &master);
    assert_eq!(
        c.points,
        vec![Pt::new(0.0, 0.0), Pt::new(1.0, 1.0), Pt::new(0.5, 0.75)]
    );
    double_tap(&mut rt, at(gr, 0.5, 0.75));
    assert_eq!(curve_of(&rt, &master).points, Curve::identity().points);

    rt.update(|s, _| s.session.picks.select_curve(id, "", 6));
    rt.frame(0.0);
    let hue = param_path!("hue_hue").clone();
    let raised = Curve {
        points: vec![Pt::new(0.0, 0.8), Pt::new(1.0, 0.8), Pt::new(0.5, 0.3)],
    };
    rt.update(|s, _| set_param_value(s, id, &hue, ParamValue::Curve(raised), Progress::Completed));
    settle(&mut rt, "raised seam", idle);
    let hgr = graph(&mut rt, &hue);
    double_tap(&mut rt, at(hgr, 0.0, 0.8));
    assert_eq!(
        curve_of(&rt, &hue).points,
        vec![Pt::new(0.0, 0.5), Pt::new(1.0, 0.5), Pt::new(0.5, 0.3)]
    );
}

#[test]
fn curves_panel_renders_schema_tabs_hue_strip_and_remembers_selection() {
    let mut rt = opened();
    rt.update(|s, _| add_tool(s, &ToolId::new("bitmvk.tone_curve")));
    settle(&mut rt, "tone_curve added", idle);
    let id = rt.state.open_committed_tool().unwrap();
    rt.frame(0.0);

    for i in 0..9 {
        assert!(
            rt.find(&widgets::curve_tab_key(id, None, i)).is_some(),
            "curve tab {i} visible"
        );
    }
    let graphs_at_start = rt
        .elements()
        .into_iter()
        .filter(|e| {
            e.key
                .as_deref()
                .is_some_and(|k| k.ends_with(crate::widgets::keys::GRAPH_SUFFIX))
        })
        .count();
    assert_eq!(graphs_at_start, 1, "only one curve editor shown at a time");

    tap(&mut rt, &widgets::curve_tab_key(id, None, 1));
    rt.frame(0.0);
    let red_path = param_path!("red").clone();
    assert!(
        rt.find(&crate::widgets::keys::graph(&param_key(id, &red_path)))
            .is_some(),
        "Red graph shown after tapping R tab"
    );

    rt.update(|s, _| s.session.picks.select_curve(id, "", 7));
    rt.frame(0.0);
    let hs_path = param_path!("hue_sat").clone();
    assert!(
        rt.find(&crate::widgets::keys::graph(&param_key(id, &hs_path)))
            .is_some(),
        "Hue vs Sat graph shown"
    );
    assert!(
        rt.find(&crate::widgets::keys::hue_strip(&param_key(id, &hs_path)))
            .is_some(),
        "periodic hue curve draws hue gradient strip underneath"
    );

    close_panel(&mut rt);
    rt.frame(0.0);
    let (tx, ty) = rt.find(crate::tool_row::keys::TOOLS).expect("tool row");
    rt.wheel_xy(tx, ty, -1000.0, 0.0);
    rt.frame(1.0);
    tap(&mut rt, "tool-bitmvk.tone_curve");
    rt.frame(0.0);
    assert!(
        rt.find(&crate::widgets::keys::graph(&param_key(id, &hs_path)))
            .is_some(),
        "curve tab selection remembered per instance"
    );

    let spec_curve = |k: &str, periodic: bool| ParamSpec {
        key: k.into(),
        label: k.into(),
        kind: ParamKind::Curve {
            default: Curve::identity(),
            periodic,
        },
        hidden: false,
        gesture: true,
    };
    let custom = test_tool(
        "test.custom_curves",
        vec![
            spec_curve("alpha", false),
            spec_curve("beta", false),
            spec_curve("gamma_hue", true),
        ],
    );
    let eng = keyed_engine_with(vec![custom]);
    let cid = InstanceId::for_test(9);
    let rec = record_with(cid, "test.custom_curves");
    let app_spec = AppSpec {
        init: State::new::<PhoneTest>,
        view: |s: &State, cx: &mut Cx<State>| {
            let k = Kit::neutral(true);
            let eng = s.engine.get().unwrap();
            tool_panel(s, eng, InstanceId::for_test(9), &k, 350.0, cx.env().scale)
                .map_or_else(col, |p| p.whole())
        },
        setup: None,
        poll: None,
        ..phone_app()
    };
    let mut crt = crate::app_hooks(app_spec).headless_runtime((390.0, 600.0), Env::new(true, 1.0));
    crt.update(|s, _| {
        s.engine.put(eng);
        s.session.doc.open(rec);
    });
    crt.frame(0.0);
    for i in 0..3 {
        assert!(crt.find(&widgets::curve_tab_key(cid, None, i)).is_some());
    }
    assert!(crt.find(&widgets::curve_tab_key(cid, None, 3)).is_none());
}

fn hue_turned_by_the_hsl_tool(eng: &Engine, color: rune::Color, band: usize, slider: f32) -> f32 {
    let size = prism_core::Size::new(32, 32);
    let flat = prism_core::testing::flat_source("band", size, [color.r, color.g, color.b]);
    let mut photo = prism_core::testing::add_photo(eng, flat);
    let def = eng.registry().tool(&ToolId::new("bitmvk.hsl")).unwrap();
    let mut tool = photo.rec.instance(def);
    let turned = |turn: f32| {
        let fields = [("hue", turn), ("sat", 0.0), ("lum", 0.0)];
        ParamValue::Struct(
            fields
                .map(|(key, v)| (key.to_string(), ParamValue::Float(v)))
                .into(),
        )
    };
    let bands = (0..8).map(|i| turned(if i == band { slider } else { 0.0 }));
    tool.params_checked_on_drop(eng.registry())
        .set("bands", ParamValue::List(bands.collect()));
    let id = tool.id();
    photo.rec.edit(eng.registry(), |rec| {
        rec.push(prism_core::Place::Stack, StackEntry::Tool(tool))
    });
    let whole = Render::preview(
        prism_core::RenderRequest::full(RenderScale::SOURCE),
        prism_core::render::NEVER_STALE,
    );
    let at = prism_core::render::WorkingAt(prism_core::render::Stage::After(id));
    let (out, _) = eng.render(&photo.rec, &whole, at).unwrap();
    let [r, g, b, _] = out.data[out.data.len() / 2 + 16];
    let to_srgb = prism_core::color::rgb_matrix(
        &photo.rec.working().primaries,
        &prism_core::Primaries::REC709,
    );
    let [r, g, b] = to_srgb.apply([r, g, b].map(f64::from)).map(|v| v as f32);
    let [_, a, b, _] = rune::Color { r, g, b, a: 1.0 }.to_oklab();
    b.atan2(a).to_degrees()
}

#[test]
fn the_hsl_hue_track_ends_at_the_hues_the_shader_turns_a_band_to() {
    const MOST_DEGREES_HELD_BACK_NEAR_GREY: f32 = 1.0;
    let eng = engine_with(vec![]);
    let names = crate::tool_panel::list_item_names("Bands", 8);
    let hues: Vec<f32> = (names.iter().enumerate())
        .map(|(i, name)| widgets::band_hue_deg(name.as_str(), i, names.len()))
        .collect();
    for band in 0..8 {
        let around = [hues[(band + 7) % 8], hues[band], hues[(band + 1) % 8]];
        for end in [-1.0, 1.0] {
            let shown = widgets::band_hue_moved_to(around, end);
            let color = widgets::oklch_vivid(hues[band]);
            let rendered = hue_turned_by_the_hsl_tool(&eng, color, band, end * 100.0);
            let apart = widgets::hue_delta(shown, rendered);
            assert!(
                apart.abs() < MOST_DEGREES_HELD_BACK_NEAR_GREY,
                "{} at {end}: the track shows {shown}, the photo turns to {rendered}",
                names[band]
            );
        }
    }
}

#[test]
fn hsl_panel_renders_color_swatches_gradient_sliders_and_remembers_band_selection() {
    let mut rt = opened();
    rt.update(|s, _| add_tool(s, &ToolId::new("bitmvk.hsl")));
    settle(&mut rt, "hsl added", idle);
    let id = rt.state.open_committed_tool().unwrap();
    rt.frame(0.0);

    let parent = param_path!("bands").clone();
    for i in 0..8 {
        assert!(
            rt.find(&widgets::band_swatch_key(id, &parent, i)).is_some(),
            "HSL swatch {i} visible"
        );
    }
    let shows = |rt: &Runtime<State>, label: &str| {
        (rt.elements().iter()).any(|e| e.text.as_deref() == Some(label) && !e.exiting)
    };
    assert!(shows(&rt, "Red hue"));
    for f in ["hue", "sat", "lum"] {
        let p = param_path!("bands").clone().index(0).field(f);
        assert!(
            rt.find(&param_key(id, &p)).is_some(),
            "Red {f} slider visible"
        );
    }
    let green_hue = param_path!("bands.3.hue").clone();
    assert!(
        rt.find(&param_key(id, &green_hue)).is_none(),
        "only selected band's sliders are mounted"
    );

    tap(&mut rt, &widgets::band_swatch_key(id, &parent, 3));
    rt.frame(0.0);
    assert!(shows(&rt, "Green hue"));
    assert!(rt.find(&param_key(id, &green_hue)).is_some());
    rt.update(|s, _| set_param(s, id, &green_hue, 12.0, Progress::Completed));
    settle(&mut rt, "hsl green hue edit", idle);
    assert_eq!(current_scalar(&rt.state, id, &green_hue), Some(12.0));

    close_panel(&mut rt);
    rt.frame(0.0);
    tap(&mut rt, "tool-bitmvk.hsl");
    rt.frame(0.0);
    assert!(
        shows(&rt, "Green hue"),
        "HSL band selection remembered per instance"
    );

    let f = |k: &str, l: &str| ParamSpec {
        key: k.into(),
        label: l.into(),
        kind: ParamKind::Float {
            default: 0.0,
            min: -100.0,
            max: 100.0,
            unit: ParamUnit::Plain,
        },
        hidden: false,
        gesture: true,
    };
    let custom = test_tool(
        "test.custom_bands",
        vec![ParamSpec {
            key: "tones".into(),
            label: "Tones".into(),
            kind: ParamKind::List {
                item: Box::new(ParamKind::Struct {
                    fields: vec![
                        f("hue", "Hue"),
                        f("sat", "Saturation"),
                        f("lum", "Luminance"),
                    ],
                }),
                default_len: 3,
                max_len: None,
            },
            hidden: false,
            gesture: true,
        }],
    );
    let eng = keyed_engine_with(vec![custom]);
    let cid = InstanceId::for_test(10);
    let rec = record_with(cid, "test.custom_bands");
    let app_spec = AppSpec {
        init: State::new::<PhoneTest>,
        view: |s: &State, cx: &mut Cx<State>| {
            let k = Kit::neutral(true);
            let eng = s.engine.get().unwrap();
            tool_panel(s, eng, InstanceId::for_test(10), &k, 350.0, cx.env().scale)
                .map_or_else(col, |p| p.whole())
        },
        setup: None,
        poll: None,
        ..phone_app()
    };
    let mut brt = crate::app_hooks(app_spec).headless_runtime((390.0, 600.0), Env::new(true, 1.0));
    brt.update(|s, _| {
        s.engine.put(eng);
        s.session.doc.open(rec);
    });
    brt.frame(0.0);
    let bp = param_path!("tones").clone();
    for i in 0..3 {
        assert!(brt.find(&widgets::band_swatch_key(cid, &bp, i)).is_some());
    }
    assert!(brt.find(&widgets::band_swatch_key(cid, &bp, 3)).is_none());
}

#[test]
fn curve_modified_dot_pins_to_each_tabs_top_right() {
    let spec_curve = |k: &str, label: &str| ParamSpec {
        key: k.into(),
        label: label.into(),
        kind: ParamKind::Curve {
            default: Curve::identity(),
            periodic: false,
        },
        hidden: false,
        gesture: true,
    };
    let custom = test_tool(
        "test.wide_curve_tabs",
        vec![spec_curve("long", "WWWWW"), spec_curve("short", "RGB")],
    );
    let eng = keyed_engine_with(vec![custom]);
    let cid = InstanceId::for_test(9);
    let mut rec = record_with(cid, "test.wide_curve_tabs");
    edit_behind_the_apps_back(&mut rec, |rec| {
        let i = rec.find_mut(cid).unwrap();
        *i = i.with_saved_params(|p| {
            *p = Params::default()
                .with(
                    "long",
                    ParamValue::Curve(Curve {
                        points: vec![Pt::new(0.0, 0.1), Pt::new(1.0, 0.9)],
                    }),
                )
                .with("short", ParamValue::Curve(Curve::identity()))
        });
    });
    let app_spec = AppSpec {
        init: State::new::<PhoneTest>,
        view: |s: &State, cx: &mut Cx<State>| {
            let k = Kit::neutral(true);
            let eng = s.engine.get().unwrap();
            tool_panel(s, eng, InstanceId::for_test(9), &k, 350.0, cx.env().scale)
                .map_or_else(col, |p| p.whole())
        },
        setup: None,
        poll: None,
        ..phone_app()
    };
    let mut crt = crate::app_hooks(app_spec).headless_runtime((390.0, 600.0), Env::new(true, 1.0));
    crt.update(|s, _| {
        s.engine.put(eng);
        s.session.doc.open(rec);
    });
    crt.frame(0.0);
    let rect_of = |k: String| {
        crt.elements()
            .into_iter()
            .find(|e| e.key.as_deref() == Some(k.as_str()))
            .unwrap_or_else(|| panic!("no element {k}"))
            .rect
    };
    let tab = rect_of(widgets::curve_tab_key(cid, None, 0));
    let dot = rect_of(widgets::curve_modified_key(cid, None, 0));
    assert!(tab[2] > 48.5, "wide label must grow the tab: {tab:?}");
    assert!(
        (dot[0] - (tab[0] + tab[2] - 10.0)).abs() < 1.0 && (dot[1] - (tab[1] + 5.0)).abs() < 1.0,
        "modified dot must sit 5 pt from the tab's top-right, not at a fixed x: dot {dot:?} tab {tab:?}"
    );
    assert!(
        crt.find(&widgets::curve_modified_key(cid, None, 1))
            .is_none(),
        "only modified tabs carry a dot"
    );
}

#[test]
fn non_float_list_structs_fall_back_to_the_generic_editor() {
    let float = ParamSpec {
        key: "hue".into(),
        label: "Hue".into(),
        kind: ParamKind::Float {
            default: 0.0,
            min: -1.0,
            max: 1.0,
            unit: ParamUnit::Plain,
        },
        hidden: false,
        gesture: true,
    };
    let boolean = ParamSpec {
        key: "enabled".into(),
        label: "Enabled".into(),
        kind: ParamKind::Bool { default: true },
        hidden: false,
        gesture: true,
    };
    let list = ParamSpec {
        key: "items".into(),
        label: "Bands".into(),
        kind: ParamKind::List {
            item: Box::new(ParamKind::Struct {
                fields: vec![float, boolean],
            }),
            default_len: 2,
            max_len: None,
        },
        hidden: false,
        gesture: true,
    };
    let custom = test_tool("test.mixed_bands", vec![list]);
    let eng = keyed_engine_with(vec![custom]);
    let cid = InstanceId::for_test(9);
    let mut rec = record_with(cid, "test.mixed_bands");
    let item = |hue: f32, enabled: bool| {
        ParamValue::Struct(std::collections::BTreeMap::from([
            ("hue".to_string(), ParamValue::Float(hue)),
            ("enabled".to_string(), ParamValue::Bool(enabled)),
        ]))
    };
    edit_behind_the_apps_back(&mut rec, |rec| {
        let i = rec.find_mut(cid).unwrap();
        *i = i.with_saved_params(|p| {
            *p = Params::default().with(
                "items",
                ParamValue::List(vec![item(0.1, true), item(0.2, false)]),
            )
        });
    });

    let app_spec = AppSpec {
        init: State::new::<PhoneTest>,
        view: |s: &State, cx: &mut Cx<State>| {
            let k = Kit::neutral(true);
            let eng = s.engine.get().unwrap();
            tool_panel(s, eng, InstanceId::for_test(9), &k, 350.0, cx.env().scale)
                .map_or_else(col, |p| p.whole())
        },
        setup: None,
        poll: None,
        ..phone_app()
    };
    let mut crt = crate::app_hooks(app_spec).headless_runtime((390.0, 900.0), Env::new(true, 1.0));
    crt.update(|s, _| {
        s.engine.put(eng);
        s.session.doc.open(rec);
    });
    crt.frame(0.0);

    assert!(
        crt.find(&widgets::band_swatch_key(cid, param_path!("items"), 0))
            .is_none(),
        "non-float list struct must not use colour-band swatches"
    );
    for i in 0..2 {
        for (field, key) in [("hue", "hue"), ("enabled", "enabled")] {
            let p = param_path!("items").clone().index(i).field(key);
            assert!(
                crt.find(&param_key(cid, &p)).is_some(),
                "generic editor is missing item {i} field {field}"
            );
        }
    }
}

#[test]
fn channel_mixer_double_tap_resets_only_that_cell_even_with_finger_offset() {
    use prism_core::geom::Mat3;

    let mut rt = opened();
    rt.update(|s, _| add_tool(s, &ToolId::new("bitmvk.channel_mixer")));
    settle(&mut rt, "channel mixer added", idle);
    let id = rt
        .state
        .open_committed_tool()
        .expect("channel mixer selected");
    let mat_path = param_path!("matrix").clone();
    let modified = Mat3([[1.4, 0.2, 0.0], [0.0, 0.6, 0.0], [0.0, 0.0, 1.0]]);
    rt.update(|s, _| {
        set_param_value(
            s,
            id,
            &mat_path,
            ParamValue::Matrix3(modified),
            Progress::Completed,
        );
    });
    settle(&mut rt, "matrix edited", idle);
    rt.frame(1.0);

    let cell4_key = format!("{}-4", param_key(id, &mat_path));
    let (cx, cy) = rt.find(&cell4_key).expect("matrix cell 4");
    rt.pointer_down(cx - 9.0, cy - 4.0);
    rt.pointer_up(cx - 9.0, cy - 4.0);
    rt.frame(0.12);
    rt.pointer_down(cx + 9.0, cy + 4.0);
    rt.pointer_up(cx + 9.0, cy + 4.0);
    settle(&mut rt, "cell 4 double-tap reset", idle);

    let after = match current_value(&rt.state, id, &mat_path) {
        Some(ParamValue::Matrix3(m)) => *m,
        other => panic!("expected Matrix3, got {other:?}"),
    };
    assert!(
        (after.0[1][1] - 1.0).abs() < 1e-4,
        "double-tapped cell [1][1] must reset to schema default 1.0, got {}",
        after.0[1][1]
    );
    assert!(
        (after.0[0][0] - 1.4).abs() < 1e-4 && (after.0[0][1] - 0.2).abs() < 1e-4,
        "other cells must stay untouched: {after:?}"
    );

    let cell0_key = format!("{}-0", param_key(id, &mat_path));
    let (c0x, c0y) = rt.find(&cell0_key).expect("matrix cell 0");
    rt.frame(1.0);
    rt.pointer_down(c0x, c0y);
    rt.pointer_move(c0x + 25.0, c0y);
    rt.pointer_up(c0x + 25.0, c0y);
    settle(&mut rt, "cell 0 dragged", idle);
    let dragged_val = match current_value(&rt.state, id, &mat_path) {
        Some(ParamValue::Matrix3(m)) => m.0[0][0],
        _ => panic!("expected Matrix3"),
    };
    assert!(
        (dragged_val - 1.65).abs() < 0.05,
        "dragged cell 0: {dragged_val}"
    );

    rt.frame(0.1);
    rt.pointer_down(c0x, c0y);
    rt.pointer_up(c0x, c0y);
    settle(&mut rt, "single tap after drag", idle);
    let after_tap = match current_value(&rt.state, id, &mat_path) {
        Some(ParamValue::Matrix3(m)) => m.0[0][0],
        _ => panic!("expected Matrix3"),
    };
    assert!(
        (after_tap - dragged_val).abs() < 1e-4,
        "single tap after a drag must not reset the cell"
    );
}

#[test]
fn value_dialog_converts_display_units_and_handles_matrix_cells() {
    let mut rt = opened();

    rt.update(|s, _| add_tool(s, &ToolId::new("bitmvk.color_grading")));
    settle(&mut rt, "color grading", idle);
    let cg = rt.state.open_committed_tool().expect("color grading");
    let sat = Field::from(param_path!("shadows")).comp(1);
    tap(&mut rt, &crate::widgets::keys::value(&param_key(cg, &sat)));
    assert_eq!(rt.state.value_entry.typed(), "0");
    type_value(&mut rt, "140");
    assert!(
        value_entry::check(&rt.state, rt.state.value_entry.field().unwrap(), "140")
            .is_err_and(|e| e == "Must be between 0 and 100%")
    );
    type_value(&mut rt, "40%");
    tap(&mut rt, "value-entry-ok");
    settle(&mut rt, "typed saturation", idle);
    let got = current_scalar(&rt.state, cg, &sat).unwrap();
    assert!((got - 0.4).abs() < 1e-6, "40% is 0.4, got {got}");

    let whole = value_entry::ValueField {
        id: cg,
        path: Field::from(&sat),
        label: "Saturation".into(),
        range: (0.0, 1.0),
        format: crate::value_format::ValueFormat::WHOLE_PERCENT_OF_ONE,
        whole: true,
    };
    assert_eq!(
        value_entry::check(&rt.state, &whole, "12.5").unwrap_err(),
        "Enter a whole number"
    );

    rt.update(|s, _| add_tool(s, &ToolId::new("bitmvk.channel_mixer")));
    settle(&mut rt, "channel mixer", idle);
    let cm = rt.state.open_committed_tool().expect("channel mixer");
    let mat = param_path!("matrix").clone();
    let cell = format!("{}-1", param_key(cm, &mat));
    tap(&mut rt, &cell);
    assert!(
        !rt.state.value_entry.is_open(),
        "the dialog waits out the double-tap window"
    );
    rt.frame(0.5);
    rt.frame(1.0 / 60.0);
    let field = rt
        .state
        .value_entry
        .field()
        .cloned()
        .expect("matrix cell dialog");
    assert_eq!(field.label, "Red from green");
    assert_eq!(rt.state.value_entry.typed(), "0");
    type_value(&mut rt, "-0.35");
    tap(&mut rt, "value-entry-ok");
    settle(&mut rt, "typed matrix cell", idle);
    match current_value(&rt.state, cm, &mat) {
        Some(ParamValue::Matrix3(m)) => {
            assert!((m.0[0][1] + 0.35).abs() < 1e-6, "{m:?}");
            assert_eq!(m.0[0][0], 1.0, "other cells untouched");
        }
        other => panic!("expected Matrix3, got {other:?}"),
    }
}

fn check_slider_heads(rt: &Runtime<State>) -> usize {
    let els = rt.elements();
    let mut checked = 0;
    for value in els.iter().filter(|e| !e.exiting) {
        let Some(key) = value
            .key
            .as_deref()
            .and_then(|k| k.strip_suffix(crate::widgets::keys::VALUE_SUFFIX))
        else {
            continue;
        };
        let track = element_rect(rt, key);
        let name = els
            .iter()
            .find(|e| e.key.as_deref() == Some(key))
            .and_then(|e| e.label.clone())
            .unwrap();
        let centre = |r: [f32; 4]| r[1] + r[3] * 0.5;
        let head = value.rect;
        let name_rect = els
            .iter()
            .find(|e| {
                e.text.as_deref() == Some(name.as_str())
                    && (centre(e.rect) - centre(head)).abs() < 12.0
            })
            .unwrap_or_else(|| panic!("{key}: no name next to its value"))
            .rect;
        let text_rect = els
            .iter()
            .find(|e| e.text.is_some() && e.path.starts_with(&value.path) && e.path != value.path)
            .unwrap_or_else(|| panic!("{key}: no value text"))
            .rect;
        assert!(
            (text_rect[0] + text_rect[2] - (track[0] + track[2])).abs() < 0.5,
            "{key}: value {text_rect:?} ends at the track's right edge {track:?}"
        );
        assert!(
            (name_rect[0] - track[0]).abs() < 0.5,
            "{key}: {name_rect:?}"
        );
        assert!(
            (centre(text_rect) - centre(name_rect)).abs() < 0.5
                && (text_rect[3] - name_rect[3]).abs() < 0.5,
            "{key}: value {text_rect:?} shares the name's line {name_rect:?}"
        );
        let track_h = (centre(track) - centre(name_rect)) * 2.0 - widgets::CONTROL_LABEL_H;
        assert!(
            (widgets::SLIDER_TRACK_MIN - 0.5..=widgets::SLIDER_TRACK_H + 0.5).contains(&track_h),
            "{key}: track {track:?} under {name_rect:?}"
        );
        checked += 1;
    }
    checked
}

#[test]
fn slider_values_share_the_right_edge_and_the_names_line() {
    let mut rt = opened();
    rt.update(|s, _| add_tool(s, &ToolId::new("bitmvk.tone")));
    let id = rt.state.open_committed_tool().unwrap();
    let tone = |k: &str| param_path!("tone").clone().field(k);
    rt.update(|s, _| {
        set_param(s, id, &tone("exposure"), 0.35, Progress::Completed);
        set_param(s, id, &tone("contrast"), 22.0, Progress::Completed);
    });
    settle(&mut rt, "tone", idle);
    rt.frame(0.5);
    assert_eq!(
        check_slider_heads(&rt),
        8,
        "tone's six sliders and Levels' two"
    );
    rt.update(|s, _| add_tool(s, &ToolId::new("bitmvk.color_grading")));
    settle(&mut rt, "color grading", idle);
    rt.frame(0.5);
    assert_eq!(check_slider_heads(&rt), 3, "Hue, Saturation, Luminance");
    let grading = rt.state.open_committed_tool().unwrap();
    tap(&mut rt, &widgets::keys::tone_ranges(grading));
    rt.frame(0.5);
    assert_eq!(check_slider_heads(&rt), 4, "two borders, two blendings");
    rt.update(|s, _| add_tool(s, &ToolId::new("bitmvk.hsl")));
    settle(&mut rt, "hsl", idle);
    rt.frame(0.5);
    assert_eq!(check_slider_heads(&rt), 3);
}

#[test]
fn taps_between_adjacent_sliders_reach_the_right_control() {
    let mut rt = opened();
    rt.update(|s, _| add_tool(s, &ToolId::new("bitmvk.tone")));
    let id = rt.state.open_committed_tool().unwrap();
    let exposure = param_path!("tone.exposure").clone();
    let contrast = param_path!("tone.contrast").clone();
    rt.update(|s, _| {
        set_param(s, id, &exposure, 5.0, Progress::Completed);
        set_param(s, id, &contrast, 100.0, Progress::Completed);
    });
    settle(&mut rt, "tone", idle);
    rt.frame(0.5);
    let track = element_rect(&rt, &param_key(id, &exposure));
    let next = element_rect(&rt, &param_key(id, &contrast));
    let mid = track[1] + track[3] * 0.5;
    let thumb_x = track[0] + track[2] - widgets::SLIDER_KNOB_D * 0.5;
    assert_eq!(track[3], 48.0, "the thumb keeps a 48 dp touch area");
    assert!((next[1] - track[1] - widgets::SLIDER_ROW_H).abs() < 0.5);
    let values = |rt: &Runtime<State>| {
        (
            current_scalar(&rt.state, id, &exposure).unwrap(),
            current_scalar(&rt.state, id, &contrast).unwrap(),
        )
    };
    let tap_at = |rt: &mut Runtime<State>, x: f32, y: f32| {
        rt.frame(1.0);
        rt.pointer_down(x, y);
        rt.pointer_up(x, y);
        rt.frame(1.0 / 60.0);
    };

    for (path, name) in [(&exposure, "Exposure"), (&contrast, "Contrast")] {
        let label = element_rect(&rt, &crate::widgets::keys::value(&param_key(id, path)));
        assert!((label[3] - widgets::VALUE_HIT_H).abs() < 0.1, "{label:?}");
        for dy in [1.0, label[3] * 0.5, label[3] - 1.0] {
            tap_at(&mut rt, thumb_x, label[1] + dy);
            let field = rt.state.value_entry.field().cloned().unwrap_or_else(|| {
                panic!("{name}: a tap {dy} into its value label opens the dialog")
            });
            assert_eq!(field.label, name);
            assert_eq!(values(&rt), (5.0, 100.0));
            rt.update(|s, _| crate::value_entry::close(s));
        }
    }

    for dy in [-9.0, 9.0] {
        rt.update(|s, _| set_param(s, id, &exposure, 5.0, Progress::Completed));
        rt.frame(1.0);
        for _ in 0..2 {
            rt.pointer_down(thumb_x, mid + dy);
            rt.pointer_up(thumb_x, mid + dy);
            rt.frame(1.0 / 60.0);
        }
        assert!(!rt.state.value_entry.is_open());
        assert_eq!(
            values(&rt),
            (0.0, 100.0),
            "double-tap {dy} off the thumb's centre"
        );
    }

    let left_x = track[0] + 30.0;
    for (n, dy) in [-15.0, 15.0].into_iter().enumerate() {
        tap_at(&mut rt, left_x, mid + dy);
        let (e, c) = values(&rt);
        assert!(
            (e + 0.1 * (n + 1) as f32).abs() < 1e-4 && c == 100.0,
            "{dy}: {e} {c}"
        );
    }
    let before = values(&rt);
    for dy in [-20.0, 20.0] {
        tap_at(&mut rt, left_x, mid + dy);
        rt.frame(1.0);
        rt.pointer_down(left_x, mid + dy);
        rt.pointer_move(left_x + 60.0, mid + dy);
        rt.pointer_up(left_x + 60.0, mid + dy);
        rt.frame(1.0 / 60.0);
    }
    assert_eq!(values(&rt), before);
    assert!(!rt.state.value_entry.is_open());

    for dy in [-22.0, 22.0] {
        rt.update(|s, _| set_param(s, id, &exposure, 0.0, Progress::Completed));
        rt.frame(1.0);
        let x = track[0] + track[2] * 0.5;
        rt.pointer_down(x, mid + dy);
        rt.pointer_move(x + 60.0, mid + dy);
        rt.pointer_up(x + 60.0, mid + dy);
        rt.frame(1.0 / 60.0);
        let (e, c) = values(&rt);
        assert!(e > 1.0 && c == 100.0, "{dy}: {e} {c}");
    }
}

#[test]
fn constrain_switch_appears_only_in_geometry_section() {
    let mut rt = opened();
    rt.update(|s, _| add_tool(s, &ToolId::new("bitmvk.geometry")));
    settle(&mut rt, "geometry added", idle);
    let id = rt.state.open_committed_tool().expect("geometry selected");
    let constrain_path = param_path!("geometry.constrain").clone();
    let toggle_key = param_key(id, &constrain_path);

    rt.frame(1.0 / 60.0);
    assert!(
        rt.find(&toggle_key).is_none(),
        "Constrain switch must not appear on Crop & Rotate"
    );
    assert!(
        !texts(&rt).iter().any(|t| t == "Constrain crop"),
        "Crop & Rotate has no Constrain crop switch"
    );

    tap(&mut rt, &crate::tool_panel::keys::tab(id, "geometry"));
    rt.frame(1.0 / 60.0);
    assert!(
        rt.find(&toggle_key).is_some(),
        "Constrain switch appears on Geometry tab"
    );
    assert!(
        current_bool(&rt.state, id, &constrain_path),
        "Constrain switch defaults to on"
    );
}

#[test]
fn aspect_picker_grid_orientation_320dp_layout_and_a11y_roles() {
    let mut rt = opened_at((320.0, 700.0));
    rt.update(|s, _| add_tool(s, &ToolId::new("bitmvk.geometry")));
    settle(&mut rt, "geometry added", idle);
    let id = rt.state.open_committed_tool().expect("geometry selected");
    let aspect_path = param_path!("crop.aspect").clone();
    let orient_path = param_path!("crop.orientation").clone();
    let aspect_base = param_key(id, &aspect_path);
    let orient_base = param_key(id, &orient_path);

    rt.frame(1.0 / 60.0);

    fn find_a11y<'a>(
        v: &'a rune::rune_json::Value,
        key: &str,
    ) -> Option<&'a rune::rune_json::Value> {
        if v["key"] == key {
            return Some(v);
        }
        v["children"]
            .as_array()?
            .iter()
            .find_map(|c| find_a11y(c, key))
    }
    let a11y_node = |rt: &Runtime<State>, key: &str| {
        let json = rt.accessibility_json();
        let n = find_a11y(&json, key).unwrap_or_else(|| panic!("missing a11y node for {key}"));
        let role = n["role"].as_str().unwrap_or("").to_string();
        let label = n["name"].as_str().map(String::from);
        let states = n["states"].as_array().map_or(Vec::new(), |s| {
            s.iter()
                .filter_map(|v| v.as_str().map(String::from))
                .collect()
        });
        (role, label, states)
    };

    let (grid_role, grid_label, _) = a11y_node(&rt, &crate::widgets::keys::grid(&aspect_base));
    assert_eq!(grid_role, "radio-group");
    assert_eq!(grid_label.as_deref(), Some("Aspect"));

    let (og_role, og_label, _) = a11y_node(&rt, &crate::widgets::keys::group(&orient_base));
    assert_eq!(og_role, "radio-group");
    assert_eq!(og_label.as_deref(), Some("Orientation"));

    let expected_labels = [
        "Original",
        "Free",
        "1:1",
        "4:5",
        "5:7",
        "3:4",
        "2:3",
        "9:16",
        "Perspective",
    ];
    let mut rects = Vec::new();
    for (idx, name) in expected_labels.iter().enumerate() {
        let key = format!("{aspect_base}-{idx}");
        let el = rt
            .elements()
            .into_iter()
            .find(|e| e.key.as_deref() == Some(key.as_str()))
            .unwrap_or_else(|| panic!("missing aspect cell {key}"));
        assert!(
            el.rect[0] >= 0.0 && el.rect[0] + el.rect[2] <= 320.5,
            "aspect cell {name} overflows 320 dp: {:?}",
            el.rect
        );
        assert!(
            el.rect[3] >= 48.0,
            "aspect cell {name} keeps >= 48 dp touch height: {:?}",
            el.rect
        );
        let (role, label, states) = a11y_node(&rt, &key);
        assert_eq!(role, "radio-button");
        assert_eq!(label.as_deref(), Some(format!("Aspect {name}").as_str()));
        if idx == 0 {
            assert!(states.contains(&"checked".to_string()), "{states:?}");
        } else {
            assert!(states.contains(&"unchecked".to_string()), "{states:?}");
        }
        rects.push(el.rect);
    }
    let reading_order = {
        let mut cells: Vec<usize> = (0..rects.len()).collect();
        cells.sort_by_key(|&i| (rects[i][1] as i32, rects[i][0] as i32));
        cells.into_iter().map(|i| expected_labels[i])
    };
    assert!(
        reading_order.eq([
            "Perspective",
            "Original",
            "Free",
            "1:1",
            "4:5",
            "5:7",
            "3:4",
            "2:3",
            "9:16"
        ]),
        "perspective comes first, though saved edits keep it last in the options"
    );
    let rows: std::collections::BTreeSet<i32> = rects.iter().map(|r| r[1] as i32).collect();
    assert_eq!(rows.len(), 3, "a 3×3 grid");

    for (idx, name) in ["Auto", "Landscape", "Portrait"].iter().enumerate() {
        let key = format!("{orient_base}-{idx}");
        let el = rt
            .elements()
            .into_iter()
            .find(|e| e.key.as_deref() == Some(key.as_str()))
            .unwrap_or_else(|| panic!("missing orient button {key}"));
        assert!(
            el.rect[0] >= 0.0 && el.rect[0] + el.rect[2] <= 320.5,
            "orientation {name} overflows 320 dp: {:?}",
            el.rect
        );
        let (role, _, states) = a11y_node(&rt, &key);
        assert_eq!(role, "radio-button");
        assert!(
            states.contains(&(if idx == 0 { "checked" } else { "unchecked" }).to_string()),
            "{name}: {states:?}"
        );
    }

    tap(&mut rt, &format!("{aspect_base}-3"));
    settle(&mut rt, "aspect 4:5", idle);
    assert_eq!(
        rt.state
            .find_instance(id)
            .unwrap()
            .params()
            .at_as::<prism_core::params::OptionKey>(param_path!("crop.aspect")),
        Some("4_5".into())
    );
    let (_, _, st3) = a11y_node(&rt, &format!("{aspect_base}-3"));
    assert!(st3.contains(&"checked".to_string()), "{st3:?}");

    tap(&mut rt, &format!("{orient_base}-2"));
    settle(&mut rt, "orientation portrait", idle);
    assert_eq!(
        rt.state
            .find_instance(id)
            .unwrap()
            .params()
            .at_as::<prism_core::params::OptionKey>(param_path!("crop.orientation")),
        Some("portrait".into())
    );
    let (_, _, stp) = a11y_node(&rt, &format!("{orient_base}-2"));
    assert!(stp.contains(&"checked".to_string()), "{stp:?}");

    let four_by_five = |orientation: &str| {
        let def = rt.state.cropping_tool(id).unwrap();
        let mut p = rt.state.find_instance(id).unwrap().params().clone();
        let orientation = prism_core::params::OptionKey::from(orientation);
        def.params
            .write_computed_value(
                &mut p,
                param_path!("crop.orientation"),
                ParamValue::Enum(orientation),
            )
            .unwrap();
        let ctx = Ctx::new(
            1.0,
            prism_core::Size::new(1, 1),
            prism_core::Rect::from_size(1.0, 0.625),
        );
        def.callbacks
            .framings(Caller::Gesture, &p, &ctx)
            .defined()
            .unwrap()
            .unwrap()["4_5"]
    };
    let (land, port) = (four_by_five("landscape"), four_by_five("portrait"));
    let (lw, lh) = widgets::aspect_box_dims(land.width_over_height, land.landscape, 20.0);
    let (pw, ph) = widgets::aspect_box_dims(port.width_over_height, port.landscape, 20.0);
    assert!(
        lw > lh && pw < ph,
        "landscape {lw}x{lh}, portrait {pw}x{ph}"
    );
}

#[test]
fn hidden_params_and_struct_fields_are_not_rendered() {
    let f = |key: &str, hidden: bool| ParamSpec {
        key: key.into(),
        label: key.into(),
        kind: ParamKind::Float {
            default: 0.0,
            min: -10.0,
            max: 10.0,
            unit: ParamUnit::Plain,
        },
        hidden,
        gesture: true,
    };
    let custom = test_tool(
        "test.hidden_ui",
        vec![
            f("visible_top", false),
            f("hidden_top", true),
            ParamSpec {
                key: "grp".into(),
                label: "Group".into(),
                kind: ParamKind::Struct {
                    fields: vec![f("shown_field", false), f("hidden_field", true)],
                },
                hidden: false,
                gesture: true,
            },
        ],
    );
    let eng = keyed_engine_with(vec![custom]);
    let cid = InstanceId::for_test(11);
    let rec = record_with(cid, "test.hidden_ui");
    let app_spec = AppSpec {
        init: State::new::<PhoneTest>,
        view: |s: &State, cx: &mut Cx<State>| {
            let k = Kit::neutral(true);
            let eng = s.engine.get().unwrap();
            tool_panel(s, eng, InstanceId::for_test(11), &k, 350.0, cx.env().scale)
                .map_or_else(col, |p| p.whole())
        },
        setup: None,
        poll: None,
        ..phone_app()
    };
    let mut rt = crate::app_hooks(app_spec).headless_runtime((390.0, 600.0), Env::new(true, 1.0));
    rt.update(|s, _| {
        s.engine.put(eng);
        s.session.doc.open(rec);
    });
    rt.frame(0.0);

    assert!(
        rt.find(&param_key(cid, param_path!("visible_top")))
            .is_some()
    );
    assert!(
        rt.find(&param_key(cid, param_path!("hidden_top")))
            .is_none()
    );
    assert!(
        rt.find(&param_key(cid, param_path!("grp.shown_field")))
            .is_some()
    );
    assert!(
        rt.find(&param_key(cid, param_path!("grp.hidden_field")))
            .is_none()
    );
}

#[test]
fn constrain_switches_off_before_any_geometry_edit_and_stays_off() {
    let mut rt = opened();
    let id = open_geometry_tab(&mut rt);
    let toggle = param_key(id, param_path!("geometry.constrain"));
    assert!(switch_on(&mut rt, &toggle), "on by default");
    tap(&mut rt, &toggle);
    settle(&mut rt, "off", idle);
    assert!(!switch_on(&mut rt, &toggle));
    rt.update(|s, _| {
        let straighten = param_path!("crop.straighten").clone();
        set_param(s, id, &straighten, 10.0, Progress::Completed);
    });
    settle(&mut rt, "straighten", idle);
    let scale = |rt: &Runtime<State>| {
        rt.state
            .find_instance(id)
            .unwrap()
            .params()
            .at_as::<f32>(param_path!("geometry.scale"))
            .unwrap()
    };
    assert_eq!(scale(&rt), 100.0, "straighten leaves empty corners");
    let vertical = param_path!("geometry.vertical").clone();
    scroll_into_every_scroller_around(&mut rt, &param_key(id, &vertical));
    rt.frame(0.0);
    let (cx, cy) = rt.find(&param_key(id, &vertical)).expect("Vertical slider");
    rt.frame(1.0);
    rt.pointer_down(cx - 80.0, cy);
    rt.pointer_move(cx - 60.0, cy);
    rt.frame(1.0 / 60.0);
    rt.pointer_move(cx - 20.0, cy);
    rt.frame(1.0 / 60.0);
    rt.pointer_up(cx - 20.0, cy);
    settle(&mut rt, "vertical", idle);
    rt.frame(0.0);
    let p = rt.state.find_instance(id).unwrap().params();
    assert_ne!(
        p.at_as::<f32>(param_path!("geometry.vertical")),
        Some(0.0),
        "Vertical moved"
    );
    assert_eq!(
        p.at_as::<bool>(param_path!("geometry.constrain")),
        Some(false)
    );
    assert_eq!(scale(&rt), 100.0);
    assert!(!switch_on(&mut rt, &toggle), "still off");
}

#[test]
fn wheel_and_curve_groups_fit_their_share_of_phone_windows() {
    const TALL_ENOUGH_FOR_EVERY_WHEEL_ROW: f32 = 780.0;
    for size in [
        (390.0, 844.0),
        (360.0, 780.0),
        (360.0, 640.0),
        (320.0, 700.0),
    ] {
        let mut rt = opened_at(size);
        let inside = |rt: &Runtime<State>, what: &str, top: f32, bottom: f32| {
            let shell = element_rect(rt, crate::chrome::keys::PANEL_SHELL);
            let cap = (size.1 * crate::chrome::MOST_OF_THE_WINDOW_WITH_A_COLOR_FIELD).floor() + 0.5;
            assert!(shell[3] <= cap, "{size:?}: panel {} tall", shell[3]);
            assert!(
                top >= shell[1] - 0.5 && bottom <= shell[1] + shell[3] + 0.5,
                "{size:?}: {what} spans {top}..{bottom}, panel {shell:?}"
            );
        };
        let target = |rt: &Runtime<State>, key: &str| {
            let r = element_rect(rt, key);
            assert!(r[2] >= 47.5 && r[3] >= 47.5, "{size:?}: {key} is {r:?}");
            r
        };
        let open_id = |rt: &Runtime<State>| match panel_view(&rt.state) {
            PanelView::Tool(id) => id,
            v => panic!("{v:?}"),
        };

        tap(&mut rt, "tool-bitmvk.color_grading");
        settle_frames(&mut rt);
        let id = open_id(&rt);
        for i in 0..4 {
            let r = target(&rt, &widgets::wheel_swatch_key(id, None, i));
            inside(&rt, "a swatch", r[1], r[1] + r[3]);
        }
        let shadows = param_path!("shadows").clone();
        let disc = element_rect(&rt, &widgets::wheel_group_disc_key(id, None));
        inside(&rt, "the disc", disc[1], disc[1] + disc[3]);
        for c in 0..3 {
            let key = param_key(id, &Field::param(shadows.clone()).comp(c));
            if size.1 < TALL_ENOUGH_FOR_EVERY_WHEEL_ROW {
                scroll_into_every_scroller_around(&mut rt, &key);
            }
            let r = target(&rt, &key);
            let mid = r[1] + r[3] * 0.5;
            let knob = widgets::SLIDER_KNOB_D * 0.5;
            inside(&rt, &key, mid - knob, mid + knob);
            let label = element_rect(&rt, &crate::widgets::keys::value(&key));
            inside(
                &rt,
                "a value label",
                label[1] + 2.0,
                label[1] + label[3] - 2.0,
            );
        }
        close_panel(&mut rt);

        tap(&mut rt, "tool-bitmvk.tone_curve");
        settle_frames(&mut rt);
        let id = open_id(&rt);
        let r = target(&rt, &widgets::curve_tab_key(id, None, 0));
        inside(&rt, "a curve tab", r[1], r[1] + r[3]);
        let graph = element_rect(
            &rt,
            &crate::widgets::keys::graph(&param_key(id, param_path!("master"))),
        );
        assert!(graph[3] >= 79.5, "{size:?}: graph {graph:?}");
        inside(&rt, "the graph", graph[1], graph[1] + graph[3]);
        close_panel(&mut rt);
    }
}

const TONE_KEYS: [&str; 3] = ["shadows", "midtones", "highlights"];

const BALANCES: [&str; 2] = ["shadow_balance", "highlight_balance"];

struct Grading {
    rt: Runtime<State>,
    id: InstanceId,
}

impl Grading {
    fn opened(harmony: &str) -> Self {
        Self::opened_at((390.0, 844.0), harmony)
    }

    fn opened_at(size: (f32, f32), harmony: &str) -> Self {
        let mut rt = opened_at(size);
        rt.update(|s, _| add_tool(s, &ToolId::new("bitmvk.color_grading")));
        settle_frames(&mut rt);
        let id = rt.state.open_tool_id().expect("color grading is open");
        let mut grading = Self { rt, id };
        grading.set("highlights", 40.0, 0.5);
        let harmony = ParamValue::Enum(prism_core::params::OptionKey::new(harmony));
        grading.choose("harmony", harmony);
        grading
    }

    fn choose(&mut self, key: &str, value: ParamValue) {
        let (id, path) = (self.id, prism_core::ParamPath::key(key));
        self.rt
            .update(|s, _| crate::set_param_value(s, id, &path, value, Progress::Completed));
        settle_frames(&mut self.rt);
    }

    fn set(&mut self, key: &str, hue: f32, sat: f32) {
        self.choose(key, ParamValue::Wheel(WheelVal { hue, sat, lum: 0.0 }));
    }

    fn rendered(&mut self) {
        settle(&mut self.rt, "a render of the grading", idle);
    }

    fn wheel(&self, key: &str) -> WheelVal {
        let path = prism_core::ParamPath::key(key);
        match current_value(&self.rt.state, self.id, &path) {
            Some(ParamValue::Wheel(w)) => *w,
            v => panic!("{key}: {v:?}"),
        }
    }

    fn wheel_rect(&self) -> [f32; 4] {
        element_rect(&self.rt, &widgets::wheel_group_disc_key(self.id, None))
    }

    fn on_the_wheel(&self, place: impl Fn(WheelFrame) -> [f32; 2]) -> [f32; 2] {
        let wheel = self.wheel_rect();
        let [x, y] = place(WheelFrame::with_a_dial(wheel[2]));
        [wheel[0] + x, wheel[1] + y]
    }

    fn drag(&mut self, [x, y]: [f32; 2], [dx, dy]: [f32; 2]) {
        self.rt.frame(1.0);
        self.rt.pointer_down(x, y);
        for step in 1..=8 {
            let t = step as f32 / 8.0;
            self.rt.pointer_move(x + dx * t, y + dy * t);
            self.rt.frame(1.0 / 60.0);
        }
        self.rt.pointer_up(x + dx, y + dy);
        settle_frames(&mut self.rt);
    }

    fn pick(&mut self, key: &str) {
        let wheel = TONE_KEYS.iter().position(|k| *k == key).expect("a tone");
        tap(
            &mut self.rt,
            &widgets::wheel_swatch_key(self.id, None, wheel),
        );
        settle_frames(&mut self.rt);
    }

    fn picked(&self) -> usize {
        self.rt.state.session.picks.wheel_pick(self.id, "", 4)
    }

    fn drag_the_point_of(&mut self, key: &str, by: [f32; 2]) {
        self.pick(key);
        let value = self.wheel(key);
        let at = self.on_the_wheel(|frame| frame.point(value));
        self.drag(at, by);
    }

    fn balances(&self) -> [f32; 2] {
        BALANCES.map(|key| {
            current_scalar(&self.rt.state, self.id, &ParamPath::key(key)).expect("a balance")
        })
    }

    fn border(&self, balance: &str) -> String {
        widgets::keys::tone_border(self.id, balance)
    }

    fn drag_the_border(&mut self, balance: &str, dx: f32) {
        let border = element_rect(&self.rt, &self.border(balance));
        self.drag(
            [border[0] + border[2] * 0.5, border[1] + border[3] * 0.5],
            [dx, 0.0],
        );
    }

    fn open_the_tone_ranges(&mut self) {
        tap(&mut self.rt, &widgets::keys::tone_ranges(self.id));
        settle_frames(&mut self.rt);
    }

    fn sats(&self) -> [f32; 3] {
        TONE_KEYS.map(|key| self.wheel(key).sat)
    }

    fn lock(&mut self, key: &str, part: WheelPart) {
        let path = prism_core::ParamPath::key(key);
        tap(&mut self.rt, &wheel_hold::keys::lock(self.id, &path, part));
    }
}

#[test]
fn in_a_harmony_dragging_shadows_slides_it_along_its_own_line() {
    let mut grading = Grading::opened("complementary");
    assert_eq!(grading.wheel("shadows").hue, 220.0);
    grading.drag_the_point_of("shadows", [-30.0, 0.0]);
    let shadows = grading.wheel("shadows");
    assert_eq!(shadows.hue, 220.0);
    assert!(shadows.sat > 0.2, "{shadows:?}");
    grading.drag_the_point_of("shadows", [60.0, 0.0]);
    assert_eq!(
        grading.wheel("shadows"),
        WheelVal {
            hue: 220.0,
            sat: 0.0,
            lum: 0.0
        }
    );
}

#[test]
fn a_locked_saturation_or_angle_stays_while_the_wheel_is_dragged() {
    let mut grading = Grading::opened("free");
    grading.set("shadows", 180.0, 0.4);
    grading.lock("shadows", WheelPart::Saturation);
    grading.drag_the_point_of("shadows", [0.0, -40.0]);
    let turned = grading.wheel("shadows");
    assert_eq!(turned.sat, 0.4);
    assert!((60.0..179.0).contains(&turned.hue), "{turned:?}");

    grading.lock("shadows", WheelPart::Saturation);
    grading.lock("shadows", WheelPart::Hue);
    grading.drag_the_point_of("shadows", [0.0, 40.0]);
    let slid = grading.wheel("shadows");
    assert_eq!(slid.hue, turned.hue);
    assert_ne!(slid.sat, turned.sat);
}

#[test]
fn the_handle_on_the_rim_turns_every_tone_of_a_harmony() {
    let mut grading = Grading::opened("triadic");
    grading.set("shadows", 0.0, 0.3);
    let before = TONE_KEYS.map(|k| grading.wheel(k));
    let knob = grading.on_the_wheel(|frame| frame.knob(before[2].hue));
    let to = grading.on_the_wheel(|frame| frame.knob(before[2].hue + 60.0));
    grading.drag(knob, [to[0] - knob[0], to[1] - knob[1]]);
    for (key, was) in TONE_KEYS.iter().zip(before) {
        let now = grading.wheel(key);
        let turned = (now.hue - was.hue).rem_euclid(360.0);
        assert!((turned - 60.0).abs() < 1.0, "{key}: {was:?} -> {now:?}");
        assert_eq!((now.sat, now.lum), (was.sat, was.lum), "{key}");
    }
}

#[test]
fn a_free_wheel_has_no_handle_on_the_rim() {
    let mut grading = Grading::opened("free");
    grading.pick("shadows");
    let highlights = grading.wheel("highlights");
    let knob = grading.on_the_wheel(|frame| frame.knob(highlights.hue));
    grading.drag(knob, [0.0, 30.0]);
    assert_eq!(grading.wheel("highlights"), highlights);
}

#[test]
fn grabbing_a_point_picks_its_tone_and_moves_it() {
    let mut grading = Grading::opened("free");
    grading.pick("shadows");
    let highlights = grading.wheel("highlights");
    let at = grading.on_the_wheel(|frame| frame.point(highlights));
    grading.drag(at, [20.0, -10.0]);
    assert_eq!(grading.picked(), 2);
    assert!(grading.wheel("highlights").sat > highlights.sat);
    assert_eq!(grading.wheel("shadows").sat, 0.0);
}

#[test]
fn the_first_drag_in_an_untinted_harmony_brings_every_tone_out() {
    let mut grading = Grading::opened("complementary");
    grading.set("highlights", 40.0, 0.0);
    let untinted = TONE_KEYS.map(|k| grading.wheel(k));
    grading.drag_the_point_of("shadows", [0.0, -40.0]);
    let [shadows, midtones, highlights] = TONE_KEYS.map(|k| grading.wheel(k));
    assert!(shadows.sat > 0.3, "{shadows:?}");
    assert!(
        midtones.sat < highlights.sat && highlights.sat < shadows.sat,
        "each tone gets its own share: {midtones:?} {highlights:?}"
    );
    assert!(
        (shadows.hue - 90.0).abs() < 1.0,
        "under the finger: {shadows:?}"
    );
    assert!((highlights.hue - 270.0).abs() < 1.0, "{highlights:?}");

    grading.drag_the_point_of("shadows", [0.0, -20.0]);
    assert!(grading.wheel("shadows").sat > shadows.sat);
    assert_eq!(
        grading.wheel("highlights"),
        highlights,
        "alone from then on"
    );

    for _ in 0..2 {
        tap(&mut grading.rt, "undo");
        settle_frames(&mut grading.rt);
    }
    let undone = TONE_KEYS.map(|k| grading.wheel(k));
    assert_eq!(undone, untinted, "each drag is one step to undo");
}

#[test]
fn on_a_phone_the_strip_has_borders_to_drag_only_while_the_tone_ranges_are_open() {
    let mut grading = Grading::opened("free");
    let handles = BALANCES.map(|key| grading.border(key));
    let shown = |g: &Grading| handles.each_ref().map(|key| g.rt.find(key).is_some());
    assert_eq!(shown(&grading), [false; 2]);
    grading.open_the_tone_ranges();
    assert_eq!(shown(&grading), [true; 2]);
    grading.pick("highlights");
    assert_eq!(grading.picked(), 2);
    assert_eq!(shown(&grading), [false; 2], "picking a tone closes them");
}

#[test]
fn each_border_of_the_strip_moves_alone_and_goes_back_on_a_double_tap() {
    let mut grading = Grading::opened("free");
    grading.pick("midtones");
    grading.open_the_tone_ranges();
    grading.drag_the_border("shadow_balance", -20.0);
    let [dark, light] = grading.balances();
    assert!(dark < -20.0 && light == 0.0, "{dark} {light}");
    grading.drag_the_border("highlight_balance", 20.0);
    let [still_dark, light] = grading.balances();
    assert!(still_dark == dark && light > 20.0, "{still_dark} {light}");

    let border = grading.border("shadow_balance");
    grading.rt.frame(1.0);
    tap(&mut grading.rt, &border);
    settle_frames(&mut grading.rt);
    assert_eq!(grading.balances(), [dark, light], "a tap moves nothing");
    grading.rt.frame(1.0);
    let (x, y) = grading.rt.find(&border).unwrap();
    for _ in 0..2 {
        grading.rt.pointer_down(x, y);
        grading.rt.pointer_up(x, y);
    }
    settle_frames(&mut grading.rt);
    assert_eq!(grading.balances(), [0.0, light]);
    assert_eq!(grading.picked(), 1, "a border picks no tone");
    assert!(grading.rt.find(&border).is_some(), "the ranges stay open");
}

#[test]
fn untinted_points_lie_on_each_other_and_the_picked_one_is_grabbed() {
    let mut grading = Grading::opened("free");
    grading.set("highlights", 40.0, 0.0);
    let disc = widgets::wheel_group_disc_key(grading.id, None);
    let center_of = |g: &Grading, tone: &str| {
        let point = widgets::keys::disc_point(&disc, &ParamPath::key(tone));
        let [x, y, w, h] = element_rect(&g.rt, &point);
        [(x + w * 0.5).round(), (y + h * 0.5).round()]
    };
    for tone in TONE_KEYS {
        grading.pick(tone);
        let [shadows, midtones, highlights] = TONE_KEYS.map(|tone| center_of(&grading, tone));
        assert_eq!([shadows, midtones], [highlights; 2]);
    }
    grading.drag_the_point_of("midtones", [30.0, 0.0]);
    let [shadows, midtones, highlights] = grading.sats();
    assert!(midtones > 0.2);
    assert_eq!([shadows, highlights], [0.0; 2]);
}

#[test]
fn one_slider_scales_the_saturation_of_every_tone_of_a_harmony() {
    let mut grading = Grading::opened("complementary");
    grading.set("shadows", 220.0, 0.25);
    let all = param_key(grading.id, &every_tones_saturation());
    let set = |g: &mut Grading, sat: f32, progress| {
        let id = g.id;
        g.rt.update(|s, _| set_param(s, id, every_tones_saturation(), sat, progress));
        settle_frames(&mut g.rt);
    };
    assert!(grading.rt.find(&all).is_some());
    let hues = TONE_KEYS.map(|key| grading.wheel(key).hue);
    set(&mut grading, 0.8, Progress::Completed);
    assert_eq!(grading.sats(), [0.4, 0.0, 0.8]);

    let id = grading.id;
    grading.rt.update(|s, _| {
        for sat in [0.0, 0.6] {
            set_param(s, id, every_tones_saturation(), sat, Progress::GestureStep);
        }
    });
    let [shadows, midtones, highlights] = grading.sats();
    assert_eq!((shadows, midtones, highlights), (0.3, 0.0, 0.6));
    set(&mut grading, 0.0, Progress::Completed);
    grading.rendered();

    set(&mut grading, 0.5, Progress::Completed);
    let [shadows, midtones, highlights] = grading.sats();
    assert_eq!(shadows, 0.5);
    assert!(
        midtones < highlights && highlights < shadows,
        "ideal shares"
    );
    assert_eq!(TONE_KEYS.map(|key| grading.wheel(key).hue), hues);
}

fn every_tones_saturation() -> crate::Field {
    crate::Field::SaturationOfEveryTone(TONE_KEYS.map(ParamPath::key).to_vec())
}

const PHONES: [(f32, f32); 3] = [(360.0, 780.0), (390.0, 844.0), (412.0, 915.0)];

#[test]
fn on_a_phone_every_row_of_free_wheels_shows_without_scrolling() {
    for size in PHONES {
        let mut grading = Grading::opened_at(size, "free");
        let scrolls = |g: &Grading| g.rt.state.panel_scroll.get().max > 0.0;
        assert!(!scrolls(&grading), "{size:?}");
        grading.open_the_tone_ranges();
        assert!(!scrolls(&grading), "{size:?} ranges");
    }
}

#[test]
fn on_a_phone_picking_a_tone_of_a_harmony_scrolls_to_its_sliders_under_the_whole_wheel() {
    for size in PHONES {
        let mut grading = Grading::opened_at(size, "triadic");
        let id = grading.id;
        let is_whole = |g: &Grading, key: &str| {
            let [_, top, _, h] = element_rect(&g.rt, crate::chrome::keys::PANEL);
            let [_, y, _, its_h] = element_rect(&g.rt, key);
            y >= top - 0.5 && y + its_h <= top + h + 0.5
        };
        let fits_its_column = |g: &Grading, slider: &str| {
            const VALUE_PADDING: f32 = 6.0;
            let [panel_x, _, panel_w, _] = element_rect(&g.rt, crate::chrome::keys::PANEL);
            let [x, _, w, _] = element_rect(&g.rt, slider);
            let [value_x, _, value_w, _] = element_rect(&g.rt, &widgets::keys::value(slider));
            x >= panel_x
                && x + w <= panel_x + panel_w
                && value_x + value_w <= x + w + VALUE_PADDING + 0.5
        };
        let wheel = widgets::wheel_group_disc_key(id, None);
        let kind = param_key(id, param_path!("harmony"));
        let widest_values = WheelVal {
            hue: 205.5,
            sat: 1.0,
            lum: -0.15,
        };
        for tone in ["midtones", "highlights", "global"] {
            grading.choose(tone, ParamValue::Wheel(widest_values));
        }
        assert!(is_whole(&grading, &kind) && is_whole(&grading, &wheel));

        for (tone, i) in [("midtones", 1), ("highlights", 2), ("global", 3)] {
            grading.rt.update(|_, tx| {
                tx.scroll_to_y(crate::chrome::keys::PANEL, 0.0);
            });
            settle_frames(&mut grading.rt);
            let (x, y) = (grading.rt)
                .find(&widgets::wheel_swatch_key(id, None, i))
                .expect("the tone is in the picker");
            grading.rt.pointer_down(x, y);
            grading.rt.pointer_up(x, y);
            settle_frames(&mut grading.rt);
            assert_eq!(grading.picked(), i);
            let tone = Field::param(ParamPath::key(tone));
            for part in [1, 2] {
                let slider = param_key(id, &tone.clone().comp(part));
                assert!(is_whole(&grading, &slider), "{size:?}: {slider}");
                assert!(fits_its_column(&grading, &slider), "{size:?}: {slider}");
            }
            assert!(is_whole(&grading, &wheel), "{size:?}: the wheel");
        }
        grading.open_the_tone_ranges();
        assert!(is_whole(&grading, &wheel), "{size:?}: ranges");
        for balance in BALANCES {
            let slider = param_key(id, &ParamPath::key(balance));
            assert!(is_whole(&grading, &slider), "{size:?}: {slider}");
            assert!(fits_its_column(&grading, &slider), "{size:?}: {slider}");
        }
    }
}

#[test]
fn choosing_a_harmony_moves_the_wheel_the_tones_and_the_sliders_from_where_they_were() {
    const FARTHEST_IN_A_FRAME_PT: f32 = 12.0;
    for [from, to] in [["free", "triadic"], ["triadic", "free"]] {
        for with_open_ranges in [false, true] {
            let mut grading = Grading::opened(from);
            let id = grading.id;
            let sliders = match with_open_ranges {
                true => {
                    grading.open_the_tone_ranges();
                    BALANCES.map(|key| param_key(id, &ParamPath::key(key)))
                }
                false => [1, 2].map(|part| {
                    let picked = Field::param(ParamPath::key(TONE_KEYS[grading.picked()]));
                    param_key(id, &picked.comp(part))
                }),
            };
            let moving = [
                widgets::wheel_group_disc_key(id, None),
                widgets::keys::tone_strip(id),
            ];
            let moving: Vec<String> = moving.into_iter().chain(sliders).collect();
            let places = |g: &Grading| -> Vec<[f32; 4]> {
                moving.iter().map(|key| element_rect(&g.rt, key)).collect()
            };
            let harmony = param_path!("harmony");
            tap(
                &mut grading.rt,
                &crate::option_dropdown::keys::button(id, harmony),
            );
            settle_frames(&mut grading.rt);
            let before = places(&grading);
            tap(
                &mut grading.rt,
                &crate::option_dropdown::keys::option(id, harmony, to),
            );
            let started = places(&grading);
            let leaving = (grading.rt.elements().into_iter())
                .filter(|e| e.exiting)
                .filter_map(|e| e.key.map(|key| key.to_string()))
                .filter(|key| moving.contains(key))
                .collect::<Vec<_>>();
            assert_eq!(leaving, Vec::<String>::new(), "{from} to {to}");
            settle_frames(&mut grading.rt);
            let ended = places(&grading);
            for (i, key) in moving.iter().enumerate() {
                let far = |a: [f32; 4], b: [f32; 4]| (a[0] - b[0]).hypot(a[1] - b[1]);
                let jumped = far(before[i], started[i]);
                assert!(
                    jumped < FARTHEST_IN_A_FRAME_PT && jumped < far(before[i], ended[i]),
                    "{from} to {to}, open ranges {with_open_ranges}: {key} jumped {jumped} pt"
                );
            }
        }
    }
}

#[test]
fn global_keeps_its_own_hue_beside_an_untinted_harmony() {
    let mut grading = Grading::opened("triadic");
    grading.set("highlights", 40.0, 0.0);
    let untinted = TONE_KEYS.map(|key| grading.wheel(key));
    grading.set("global", 0.0, 0.3);
    tap(
        &mut grading.rt,
        &widgets::wheel_swatch_key(grading.id, None, 3),
    );
    settle_frames(&mut grading.rt);
    let global = grading.wheel("global");
    let at = grading.on_the_wheel(|frame| frame.point(global));
    grading.drag(at, [0.0, 25.0]);
    assert_ne!(grading.wheel("global").hue, global.hue);
    assert_eq!(TONE_KEYS.map(|key| grading.wheel(key)), untinted);
}

#[test]
fn on_a_phone_the_color_mode_of_the_curves_shows_without_scrolling() {
    let mut rt = opened();
    rt.update(|s, _| add_tool(s, &ToolId::new("bitmvk.tone_curve")));
    settle_frames(&mut rt);
    let id = rt.state.open_tool_id().expect("curves are open");
    let mode = param_path!("color_mode");
    assert_eq!(rt.state.panel_scroll.get().max, 0.0);
    tap(&mut rt, &param_key(id, mode));
    settle_frames(&mut rt);
    let option = crate::option_dropdown::keys::option(id, mode, "per_channel");
    tap(&mut rt, &option);
    settle_frames(&mut rt);
    let chosen = prism_core::params::OptionKey::new("per_channel");
    assert_eq!(
        current_value(&rt.state, id, mode),
        Some(&ParamValue::Enum(chosen))
    );
}

#[test]
fn a_harmony_is_picked_from_a_dropdown_as_wide_as_its_field() {
    let mut grading = Grading::opened("free");
    let (id, path) = (grading.id, prism_core::ParamPath::key("harmony"));
    let rt = &mut grading.rt;
    tap(rt, &param_key(id, &path));
    settle_frames(rt);
    let menu = element_rect(rt, crate::option_dropdown::keys::MENU);
    let (w, h) = (390.0, 844.0);
    assert!(menu[0] >= 0.0 && menu[0] + menu[2] <= w, "{menu:?}");
    assert!(menu[1] >= 0.0 && menu[1] + menu[3] <= h, "{menu:?}");
    let field = element_rect(rt, &crate::option_dropdown::keys::button(id, &path));
    let edges = |r: [f32; 4]| [r[0].round(), (r[0] + r[2]).round()];
    assert_eq!(edges(menu), edges(field), "the menu spans its field");
    tap(
        rt,
        &crate::option_dropdown::keys::option(id, &path, "triadic"),
    );
    settle_frames(rt);
    assert!(rt.state.open_options.is_none());
    assert_eq!(grading.wheel("shadows").hue, 280.0);
    assert_eq!(grading.wheel("midtones").hue, 160.0);
}

struct Harmonizing {
    rt: Runtime<State>,
    id: InstanceId,
}

impl Harmonizing {
    fn opened() -> Self {
        let mut rt = opened();
        rt.update(|s, _| add_tool(s, &ToolId::new("bitmvk.color_harmony")));
        settle_frames(&mut rt);
        let id = rt.state.open_tool_id().expect("color harmony is open");
        Self { rt, id }
    }

    fn zones(&self) -> HueZones {
        match current_value(&self.rt.state, self.id, param_path!("zones")) {
            Some(ParamValue::HueZones(zones)) => *zones,
            v => panic!("{v:?}"),
        }
    }

    fn amount(&self) -> f32 {
        current_scalar(&self.rt.state, self.id, param_path!("amount")).expect("an amount")
    }

    fn zones_key(&self) -> String {
        param_key(self.id, param_path!("zones"))
    }

    fn rendered(&mut self) {
        settle(&mut self.rt, "a render of the harmony", idle);
    }

    fn wheel_rect(&self) -> [f32; 4] {
        element_rect(&self.rt, &widgets::keys::disc(&self.zones_key()))
    }
}

#[test]
fn dragging_the_rim_handle_a_quarter_round_turns_the_zones_and_starts_the_amount() {
    let mut harmony = Harmonizing::opened();
    assert_eq!((harmony.zones().angle, harmony.amount()), (0.0, 0.0));
    let wheel = harmony.wheel_rect();
    let frame = WheelFrame::with_a_dial(wheel[2]);
    let ([x0, y0], [x1, y1]) = (frame.knob(0.0), frame.knob(90.0));
    let rt = &mut harmony.rt;
    rt.pointer_down(wheel[0] + x0, wheel[1] + y0);
    for step in 1..=8 {
        let t = step as f32 / 8.0;
        rt.pointer_move(wheel[0] + x0 + (x1 - x0) * t, wheel[1] + y0 + (y1 - y0) * t);
        rt.frame(1.0 / 60.0);
    }
    rt.pointer_up(wheel[0] + x1, wheel[1] + y1);
    settle_frames(rt);
    assert_eq!(harmony.zones().angle, 90.0);
    assert_eq!(harmony.amount(), 50.0);
    tap(&mut harmony.rt, "undo");
    harmony.rendered();
    assert_eq!((harmony.zones().angle, harmony.amount()), (0.0, 0.0));
}

#[test]
fn a_shape_of_hue_zones_is_picked_from_a_dropdown_and_keeps_the_angle() {
    let mut harmony = Harmonizing::opened();
    let (id, key) = (harmony.id, harmony.zones_key());
    let turned = HueZones {
        angle: 70.0,
        ..harmony.zones()
    };
    let rt = &mut harmony.rt;
    rt.update(|s, _| {
        let turned = ParamValue::HueZones(turned);
        crate::set_param_value(s, id, param_path!("zones"), turned, Progress::Completed)
    });
    settle_frames(rt);
    tap(rt, &key);
    settle_frames(rt);
    let shape = HueZonesShape::Split;
    let option = crate::option_dropdown::keys::option(id, param_path!("zones"), shape.key());
    tap(rt, &option);
    harmony.rendered();
    assert_eq!(harmony.zones(), HueZones { shape, ..turned });
}

#[test]
fn best_fit_turns_the_zones_only_when_it_is_tapped() {
    let mut harmony = Harmonizing::opened();
    let id = harmony.id;
    settle(&mut harmony.rt, "the photo's hues", |s| {
        s.curve_histogram_for(id).is_some() && idle(s)
    });
    let histogram = harmony.rt.state.curve_histogram_for(id).unwrap().clone();
    let hues = widgets::PhotoHues::of(&histogram).expect("the photo has color");
    assert_eq!(harmony.zones().angle, 0.0);
    let best = hues.best_angle_for(harmony.zones().shape);
    assert_ne!(best, 0.0, "a best fit that needs no turn shows nothing");
    let button = widgets::keys::best_fit(&harmony.zones_key());
    tap(&mut harmony.rt, &button);
    harmony.rendered();
    assert_eq!(harmony.zones().angle, best);
}

#[test]
fn on_a_phone_the_whole_harmony_panel_shows_without_scrolling() {
    let mut harmony = Harmonizing::opened();
    harmony.rendered();
    let wheel = harmony.wheel_rect();
    let skin = param_key(harmony.id, param_path!("protect_skin"));
    let skin = element_rect(&harmony.rt, &skin);
    assert!(skin[0] > wheel[0] + wheel[2], "{skin:?} beside {wheel:?}");
    assert_eq!(harmony.rt.state.panel_scroll.get().max, 0.0);
}

fn slider_keys(s: &State, id: InstanceId) -> Vec<String> {
    fn walk(id: InstanceId, specs: &[ParamSpec], path: Option<&ParamPath>, out: &mut Vec<String>) {
        for p in specs.iter().filter(|p| !p.hidden) {
            let at = crate::child(path, &p.key);
            match &p.kind {
                ParamKind::Float { .. } | ParamKind::Int { .. } => out.push(param_key(id, &at)),
                ParamKind::Struct { fields } => walk(id, fields, Some(&at), out),
                _ => {}
            }
        }
    }
    let inst = s.find_instance(id).unwrap();
    let def = s
        .engine
        .get()
        .unwrap()
        .registry()
        .tool(inst.tool())
        .unwrap();
    let mut out = Vec::new();
    walk(id, &def.params, None, &mut out);
    out
}

#[test]
fn plain_panels_size_to_their_rows_and_pack_sliders_to_fit() {
    for size in [(390.0, 844.0), (360.0, 640.0), (320.0, 700.0)] {
        let mut rt = opened_at(size);
        let cap = (size.1 / 3.0).floor();
        for tool in ["bitmvk.grain", "bitmvk.white_balance", "bitmvk.tone"] {
            rt.update(|s, _| add_tool(s, &ToolId::new(tool)));
            settle_frames(&mut rt);
            let PanelView::Tool(id) = panel_view(&rt.state) else {
                panic!("{tool}: {:?}", panel_view(&rt.state));
            };
            let content = crate::tool_panel::keys::panel_tool(id);
            let keys = slider_keys(&rt.state, id);
            let fits = panel_fits(&rt, &content, &keys, cap);
            assert_eq!(fits, tool != "bitmvk.tone", "{size:?}: {tool}");
        }
    }
}

fn settle_frames(rt: &mut Runtime<State>) {
    for _ in 0..40 {
        rt.frame(1.0 / 60.0);
    }
}

#[test]
fn hide_and_delete_apply_at_once_with_whatever_is_pending() {
    let mut rt = opened();
    let id = open_geometry_tab(&mut rt);
    open_guided_panel(&mut rt, id);
    draw_guide(&mut rt, id, 0);
    settle(&mut rt, "first", idle);
    sketch_guide_from(&mut rt, id, 0.6, 0.66);
    settle(&mut rt, "second sketched", idle);
    assert_eq!(guide_count(&rt, id), 1);

    tap(&mut rt, "guide-toggle-0");
    settle(&mut rt, "hidden", idle);
    let g = guides_of(&rt, id);
    assert_eq!(g.len(), 2, "the pending guide is applied with the hide");
    assert!(!g[0].enabled && g[1].enabled);
    assert!(rt.state.session.guides.edits.pending().is_none());
    assert!(rt.find(&done_key(id)).is_none());

    sketch_guide_from(&mut rt, id, 0.4, 0.42);
    settle(&mut rt, "third sketched", idle);
    tap(&mut rt, "guide-delete-0");
    settle(&mut rt, "deleted", idle);
    let g = guides_of(&rt, id);
    assert_eq!(g.len(), 2, "delete applies the pending guide too");
    assert!(rt.state.session.guides.edits.pending().is_none());
}

fn enum_spec(key: &str, options: &[&str]) -> ParamSpec {
    ParamSpec {
        key: key.into(),
        label: key.into(),
        kind: ParamKind::Enum {
            default: options[0].into(),
            options: options
                .iter()
                .map(|o| prism_core::params::EnumOption::new(o, o))
                .collect(),
            icons: Vec::new(),
        },
        hidden: false,
        gesture: true,
    }
}

fn geometry_with_an_aspect_this_app_does_not_know() -> ToolDef {
    let mut def = crate::app_tests::builtin_variant("bitmvk.geometry");
    let mut specs: Vec<ParamSpec> = def.params.iter().cloned().collect();
    let crop = specs.iter_mut().find(|s| s.key == "crop").unwrap();
    let ParamKind::Struct { fields } = &mut crop.kind else {
        panic!("geometry's crop is a struct");
    };
    let aspect = fields.iter_mut().find(|f| f.key == "aspect").unwrap();
    let ParamKind::Enum { options, .. } = &mut aspect.kind else {
        panic!("crop.aspect is an enum");
    };
    options.push(prism_core::params::EnumOption::new("16_9", "16:9"));
    def.params = specs.into();
    def.version += 1;
    let earlier = def.callbacks.clone();
    def.callbacks.set_migrate(prism_core::tool::Migrations {
        steps_from: (1..def.version).collect(),
        run: Arc::new(move |from, p| match earlier.migrate(from, p) {
            prism_core::tool::HookOutcome::Value(migrated) => Ok(migrated),
            prism_core::tool::HookOutcome::Failed(failure) => Err(failure.reason.into()),
            prism_core::tool::HookOutcome::NotDefined => {
                unreachable!("the built-in geometry migrates")
            }
        }),
    });
    def
}

fn opened_with_engine(eng: prism_core::engine::KeyedEngine) -> Runtime<State> {
    let mut rt = opened();
    rt.update(|s, _| s.engine.put(eng));
    rt.frame(0.0);
    rt
}

fn aspect_grid_shown(rt: &Runtime<State>, id: InstanceId) -> bool {
    rt.find(&crate::widgets::keys::grid(&param_key(
        id,
        param_path!("crop.aspect"),
    )))
    .is_some()
}

#[test]
fn a_newer_built_in_geometry_with_an_aspect_its_script_does_not_frame_still_shows_it_in_the_picker()
{
    let mut rt = opened_with_engine(keyed_engine_with(vec![
        geometry_with_an_aspect_this_app_does_not_know(),
    ]));
    rt.update(|s, _| add_tool(s, &ToolId::new("bitmvk.geometry")));
    settle(&mut rt, "geometry added", idle);
    let id = rt.state.open_committed_tool().expect("geometry selected");
    reopen_with_aspect(&mut rt, "16_9");
    assert_eq!(
        rt.state
            .find_instance(id)
            .unwrap()
            .params()
            .at(param_path!("crop.aspect")),
        Some(&ParamValue::Enum("16_9".into()))
    );
    assert!(
        aspect_grid_shown(&rt, id),
        "the picker draws every option the manifest lists"
    );
    let sixteen_by_nine = format!("{}-8", param_key(id, param_path!("crop.aspect")));
    assert!(
        rt.find(&sixteen_by_nine).is_some(),
        "the unframed 16:9 has its cell"
    );
}

#[test]
fn a_third_party_crop_struct_with_other_options_gets_plain_option_controls_and_renders() {
    let crop = ParamSpec {
        key: "crop".into(),
        label: "Crop".into(),
        kind: ParamKind::Struct {
            fields: vec![
                enum_spec("aspect", &["wide", "tall"]),
                enum_spec("orientation", &["up", "down"]),
            ],
        },
        hidden: false,
        gesture: true,
    };
    let tool = ToolId::new("thirdparty.frame");
    let mut rt = opened_with_engine(keyed_engine_with(vec![test_tool(&tool.0, vec![crop])]));
    rt.update(|s, _| add_tool(s, &tool));
    settle(&mut rt, "third-party tool added", idle);
    let id = rt
        .state
        .open_committed_tool()
        .expect("the third-party tool is selected");
    rt.update(|s, _| {
        set_param_value(
            s,
            id,
            param_path!("crop.aspect"),
            ParamValue::Enum("tall".into()),
            Progress::Completed,
        )
    });
    settle(&mut rt, "the third-party aspect rendered", idle);
    rt.frame(1.0 / 60.0);
    assert!(
        !aspect_grid_shown(&rt, id),
        "only the built-in geometry declares the aspect picker"
    );
}

fn with_strings_replaced(v: &mut serde_json::Value, from: &str, to: &str) {
    match v {
        serde_json::Value::String(s) if s == from => *s = to.into(),
        serde_json::Value::Array(items) => items
            .iter_mut()
            .for_each(|i| with_strings_replaced(i, from, to)),
        serde_json::Value::Object(map) => map
            .values_mut()
            .for_each(|i| with_strings_replaced(i, from, to)),
        _ => {}
    }
}

fn reopen_with_aspect(rt: &mut Runtime<State>, saved_aspect: &str) {
    let eng = rt.state.engine.cloned().unwrap();
    let mut json = serde_json::to_value(rt.state.session.doc.rec().unwrap()).unwrap();
    with_strings_replaced(&mut json, "original", saved_aspect);
    let rec = eng
        .admit(prism_core::edit::SavedRecord::from_value(json))
        .unwrap();
    rt.update(|s, _| {
        let open = s.open_committed_tool();
        s.session.doc.open(rec);
        if let Some(id) = open {
            s.open_the_committed_tool(id);
        }
        s.session.doc.redraw();
        s.render(Quality::Final);
    });
    settle(rt, "the saved record rendered", idle);
    rt.frame(1.0 / 60.0);
}

#[test]
fn a_saved_aspect_key_the_installed_geometry_lacks_is_reported_and_its_panel_opens() {
    let mut rt = opened();
    rt.update(|s, _| add_tool(s, &ToolId::new("bitmvk.geometry")));
    settle(&mut rt, "geometry added", idle);
    let id = rt.state.open_committed_tool().expect("geometry selected");
    reopen_with_aspect(&mut rt, "21_9");
    assert_eq!(
        rt.state
            .find_instance(id)
            .unwrap()
            .params()
            .at(param_path!("crop.aspect")),
        Some(&ParamValue::Enum("21_9".into()))
    );
    let (eng, rec) = (
        rt.state.engine.get().unwrap(),
        rt.state.session.doc.rec().unwrap(),
    );
    assert!(
        eng.validate(rec).iter().any(
            |issue| matches!(issue, prism_core::Issue::Error { at: Some(at), .. } if *at == id)
        ),
        "validation reports the key the schema lacks"
    );
    assert!(
        aspect_grid_shown(&rt, id),
        "the picker still draws the options it knows"
    );
}

#[test]
fn an_open_tool_whose_tool_left_the_registry_hides_its_panel_instead_of_drawing_it_empty() {
    let mut rt = opened_with((390.0, 844.0), vec![test_tool("test.leaves", vec![])]);
    rt.update(|s, _| add_tool(s, &ToolId::new("test.leaves")));
    settle(&mut rt, "the tool is in", idle);
    let id = rt
        .state
        .open_committed_tool()
        .expect("the added tool is open");
    assert_eq!(crate::panel_view(&rt.state), PanelView::Tool(id));
    rt.state.engine.put(keyed_engine_with(vec![]));
    rt.update(|_, _| {});
    rt.frame(1.0 / 60.0);
    assert_eq!(crate::panel_view(&rt.state), PanelView::Hidden);
    assert!(
        rt.find(crate::chrome::keys::PANEL).is_none(),
        "no empty panel is drawn"
    );
}

#[test]
fn stopping_the_app_trims_the_ramp_bakes_and_coming_back_bakes_the_ones_on_screen_again() {
    let spec = AppSpec {
        init: State::new::<PhoneTest>,
        view: every_kind_view,
        setup: None,
        poll: None,
        ..phone_app()
    };
    let mut rt = crate::app_hooks(spec).headless_runtime((390.0, 3000.0), Env::new(true, 1.0));
    let eng = keyed_engine_with(vec![every_kind_tool()]);
    rt.update(|s, _| {
        s.engine.put(eng);
        s.session.doc.open(record_of_every_kind(
            InstanceId::for_test(1),
            Pt::new(25.0, 75.0),
            Rect::new(Pt::new(10.0, 10.0), Pt::new(40.0, 40.0)),
        ));
    });
    rt.frame(0.0);
    let on_screen = rt.state.ramps.len();
    assert!(on_screen > 0, "the wheel and its tracks bake ramps");
    rt.update(|s, _| crate::lifecycle::follow_the_app_visibility(s, false));
    assert_eq!(
        rt.state.ramps.len(),
        0,
        "stopping the app trims the ramp bakes"
    );
    rt.update(|s, _| crate::lifecycle::follow_the_app_visibility(s, true));
    rt.frame(1.0 / 60.0);
    assert_eq!(
        rt.state.ramps.len(),
        on_screen,
        "coming back bakes again the ramps on screen"
    );
}

#[test]
fn a_runtime_built_from_a_test_spec_shows_the_popup_menus_the_app_asks_for() {
    let spec = AppSpec {
        setup: None,
        poll: None,
        ..phone_app()
    };
    let mut rt = crate::app_hooks(spec).headless_runtime((390.0, 400.0), Env::new(true, 1.0));
    rt.update(|_, tx| {
        tx.popup_menu(
            rune::PopupMenu::new().item(rune::PopupItem::new("only", "Only")),
            (10.0, 10.0),
            |_: &mut State, _, _| {},
        );
    });
    rt.frame(0.0);
    assert!(
        rt.state.desk.popup_request.is_some(),
        "the popup menu reached the app's popup hook"
    );
}

fn instances_held_by_the_caches_of_the_session(s: &State) -> HashSet<InstanceId> {
    let contexts = s.session.tool_ctx.borrow();
    let signatures = s.session.prefix_sigs.borrow();
    contexts.keys().chain(signatures.keys()).copied().collect()
}

#[test]
fn a_removed_tool_and_a_dropped_pending_one_leave_nothing_in_the_caches_of_the_session() {
    let mut rt = opened();
    rt.update(|s, _| add_tool(s, &ToolId::new("bitmvk.tone_curve")));
    let committed = rt.state.open_committed_tool().expect("it is in the stack");
    settle(&mut rt, "the curve is in", idle);
    assert!(instances_held_by_the_caches_of_the_session(&rt.state).contains(&committed));
    rt.update(|s, _| crate::stack::remove_entry(s, committed));
    settle(&mut rt, "the curve is gone", idle);
    assert!(!instances_held_by_the_caches_of_the_session(&rt.state).contains(&committed));

    rt.update(|s, _| open_tool(s, &ToolId::new("bitmvk.tone_curve")));
    let pending = rt.state.session.doc.pending().expect("it is pending").id();
    settle(&mut rt, "the pending curve", idle);
    assert!(instances_held_by_the_caches_of_the_session(&rt.state).contains(&pending));
    rt.update(|s, _| s.close_panels());
    settle(&mut rt, "the pending curve is dropped", idle);
    assert!(!instances_held_by_the_caches_of_the_session(&rt.state).contains(&pending));
}

fn every_kind_open(id: InstanceId) -> Runtime<State> {
    let spec = AppSpec {
        init: State::new::<PhoneTest>,
        view: every_kind_view,
        setup: None,
        poll: None,
        ..phone_app()
    };
    let mut rt = crate::app_hooks(spec).headless_runtime((390.0, 3000.0), Env::new(true, 1.0));
    let rect = Rect::new(Pt::new(10.0, 10.0), Pt::new(40.0, 40.0));
    rt.update(|s, _| {
        s.engine.put(keyed_engine_with(vec![every_kind_tool()]));
        s.session
            .doc
            .open(record_of_every_kind(id, Pt::new(25.0, 75.0), rect));
    });
    rt.frame(1.0);
    rt
}

fn drag_in_the_color_square(rt: &mut Runtime<State>, to: [f32; 2]) {
    let [x, y, w, h] = element_rect(rt, "square");
    rt.pointer_down(x + w * 0.5, y + h * 0.5);
    rt.frame(1.0 / 60.0);
    rt.pointer_move(x + w * to[0], y + h * to[1]);
    rt.frame(1.0 / 60.0);
}

#[test]
fn each_drag_in_the_color_picker_is_one_undo_step_that_ends_with_the_drag() {
    let id = InstanceId::for_test(1);
    let mut rt = every_kind_open(id);
    let color = |rt: &Runtime<State>| current_value(&rt.state, id, param_path!("color")).cloned();
    let steps = |rt: &Runtime<State>| rt.state.session.doc.history().len(history::Dir::Undo);
    let [x, y, w, h] = element_rect(&rt, "square");
    for (drag, to) in [[0.2, 0.3], [0.7, 0.8]].into_iter().enumerate() {
        drag_in_the_color_square(&mut rt, to);
        rt.pointer_up(x + w * to[0], y + h * to[1]);
        rt.frame(1.0 / 60.0);
        assert_eq!(steps(&rt), drag + 1);
    }
    let kept = color(&rt);
    drag_in_the_color_square(&mut rt, [0.9, 0.1]);
    assert_ne!(color(&rt), kept);
    rt.cancel_pointer();
    rt.frame(1.0 / 60.0);
    assert_eq!(color(&rt), kept, "a cancelled drag puts the color back");
    assert_eq!(steps(&rt), 2, "and leaves no step");
    drag_in_the_color_square(&mut rt, [0.3, 0.4]);
    rt.pointer_up(x + w * 0.3, y + h * 0.4);
    rt.frame(1.0 / 60.0);
    assert_eq!(steps(&rt), 3);
}

#[test]
fn a_finger_that_moves_after_a_double_tap_scrolls_nothing() {
    let id = InstanceId::for_test(1);
    let mut rt = every_kind_open(id);
    let slider = element_rect(&rt, &param_key(id, param_path!("float")));
    let thumb_x =
        slider[0] + 0.3 * (slider[2] - widgets::SLIDER_KNOB_D) + widgets::SLIDER_KNOB_D * 0.5;
    let range = element_rect(
        &rt,
        &widgets::keys::bar(&param_key(id, param_path!("range"))),
    );
    let track = widgets::RangeTrack::of(range[2], prism_core::params::RANGE_TOP_AT_DIFFUSE_WHITE);
    let cell = element_rect(&rt, &format!("{}-0", param_key(id, param_path!("matrix"))));
    for (control, [x, y]) in [
        ("slider", [thumb_x, slider[1] + slider[3] * 0.5]),
        (
            "range",
            [range[0] + track.x_of(0.4), range[1] + range[3] * 0.5],
        ),
        ("matrix", [cell[0] + cell[2] * 0.5, cell[1] + cell[3] * 0.5]),
    ] {
        rt.frame(1.0);
        rt.update(|s, _| {
            s.panel_scroll.set(crate::chrome::PanelScroll {
                offset: 50.0,
                max: 100.0,
            })
        });
        rt.touch(1, rune::TouchPhase::Started, x, y, 0.0);
        rt.touch(1, rune::TouchPhase::Ended, x, y, 0.02);
        rt.frame(1.0 / 60.0);
        rt.touch(1, rune::TouchPhase::Started, x, y, 0.1);
        for step in 1..=6 {
            let time = 0.1 + f64::from(step) / 60.0;
            rt.touch(1, rune::TouchPhase::Moved, x, y - 8.0 * step as f32, time);
            rt.frame(1.0 / 60.0);
        }
        let pans = |lock: &widgets::AxisLock| matches!(lock, widgets::AxisLock::Pan { .. });
        assert!(!rt.state.axis_lock.values().any(pans), "{control}");
        rt.touch(1, rune::TouchPhase::Ended, x, y - 48.0, 0.21);
        rt.frame(1.0 / 60.0);
    }
}
