//! Tool panels: every control kind, sliders, wheels, curves and value entry.

use super::*;

#[test]
fn every_offered_tool_has_an_icon_and_builds_controls() {
    let mut rt = opened();
    let eng = rt.state.engine.clone().unwrap();
    let tools: Vec<ToolId> = tool_order(&eng).iter().map(|d| d.id.clone()).collect();
    // White Balance, Tone and Presence among them: at least 12 offered image tools.
    assert!(tools.len() >= 12, "{tools:?}");
    assert!(tools.contains(&ToolId::new("builtin.white_balance")));
    for t in &tools {
        assert!(
            rt.state.icons.contains_key(&t.0),
            "{t} has no rasterized icon"
        );
    }
    // Open every tool through its icon handler (pending, stack stays empty), build its panel,
    // and also verify explicit insertion renders cleanly with no panics.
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
            rt.state.toast.is_none(),
            "{t}: unexpected error toast {:?}",
            rt.state.toast
        );
        assert!(rt.state.has_preview);
        rt.frame(0.0);
    }
    assert_eq!(instances(&rt.state).len(), tools.len());
}

fn every_kind_tool() -> ToolDef {
    let mut def = test_tool("test.every_kind", vec![]);
    let temperature = prism_tools::tools()
        .into_iter()
        .find(|d| d.id.0 == "builtin.white_balance")
        .and_then(|d| d.params.into_iter().find(|p| p.key == "temperature"))
        .unwrap();
    let spec = |key: &str, kind: ParamKind| ParamSpec {
        key: key.into(),
        label: key.into(),
        kind,
        group: None,
        hidden: false,
        gesture: true,
    };
    let float = ParamKind::Float {
        default: 2.5,
        min: -10.0,
        max: 10.0,
        soft: None,
        unit: Unit::None,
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
        spec("angle", ParamKind::Angle { default: 12.0 }),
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
            },
        ),
        spec(
            "rect",
            ParamKind::Rect {
                default: Rect::new(Pt::new(60.0, 60.0), Pt::new(90.0, 90.0)),
            },
        ),
    ];
    def
}

/// The panel's controls for [`every_kind_tool`], under a 200×200 pt stand-in for the photo
/// (a 100×100 frame) carrying the on-canvas handles: the app's widgets without a GPU.
fn every_kind_view(s: &State, _: &mut Cx<State>) -> El {
    let k = Kit::neutral(true);
    let def = every_kind_tool();
    let rec = s.rec.as_ref().unwrap();
    let inst = rec.find(InstanceId(1)).unwrap();
    let ctl = Ctl {
        k: &k,
        id: inst.id,
        width: 330.0,
        scale: 1.0,
        track_h: widgets::SLIDER_TRACK_H,
        state: s,
    };
    let frame = Rect::new(Pt::new(0.0, 0.0), Pt::new(100.0, 100.0));
    let (handles_vis, handles_in) = widgets::on_canvas(
        inst,
        &def,
        &def.params,
        frame,
        1.0,
        &widgets::LineLayer::at_rest([200.0, 200.0], [0.0, 0.0, 200.0, 200.0]),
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

/// One test tool with Point parameters, for the mid-drag tool-switch regression.
fn canvas_tool(id: &str, keys: &[&str]) -> ToolDef {
    let params = keys
        .iter()
        .map(|k| ParamSpec {
            key: (*k).into(),
            label: (*k).into(),
            kind: ParamKind::Point {
                default: Pt::new(50.0, 50.0),
            },
            group: None,
            hidden: false,
            gesture: true,
        })
        .collect();
    test_tool(id, params)
}

/// Shows only the selected instance's on-canvas overlay: switching tools replaces the
/// overlay exactly like the real panel does.
fn canvas_switch_view(s: &State, _: &mut Cx<State>) -> El {
    let id = s.selected.unwrap_or(InstanceId(0));
    let def = if id == InstanceId(1) {
        canvas_tool("test.canvas_a", &["p1", "p2"])
    } else {
        canvas_tool("test.canvas_b", &["p1"])
    };
    let mut c = col().w_full().h_full();
    if let Some(inst) = s.rec.as_ref().and_then(|r| r.find(id))
        && let Some((vis, input)) = widgets::on_canvas(
            inst,
            &def,
            &def.params,
            Rect::new(Pt::new(0.0, 0.0), Pt::new(100.0, 100.0)),
            1.0,
            &widgets::LineLayer::at_rest([200.0, 200.0], [0.0, 0.0, 200.0, 200.0]),
            false,
        )
    {
        c = c.child(el().size(200.0, 200.0).child(vis).child(input));
    }
    c
}

#[test]
fn switching_tools_mid_canvas_drag_does_not_panic_or_write_the_new_tool() {
    let (a, b) = (InstanceId(1), InstanceId(2));
    let mut rec = EditRecord::new(SourceRef {
        id: SourceId("canvas-switch".into()),
        content_hash: 0,
    });
    let mut put = |id, tool: &str, points: &[(&str, Pt)]| {
        let params = points
            .iter()
            .fold(Params::default(), |p, (k, at)| p.with(k, *at));
        rec.stack.push(StackEntry::Tool(Instance {
            id,
            tool: ToolId::new(tool),
            tool_version: 1,
            enabled: true,
            params,
            opacity: 1.0,
            blend: Blend::default(),
            name: None,
        }));
    };
    put(
        a,
        "test.canvas_a",
        &[("p1", Pt::new(30.0, 30.0)), ("p2", Pt::new(70.0, 70.0))],
    );
    put(b, "test.canvas_b", &[("p1", Pt::new(50.0, 50.0))]);

    let spec = AppSpec {
        init: State::new::<PhoneTest>,
        view: canvas_switch_view,
        setup: None,
        poll: None,
        ..phone_app()
    };
    let mut rt = App::new(spec).headless_runtime((390.0, 400.0), Env::new(true, 1.0));
    let eng = engine_with(vec![
        canvas_tool("test.canvas_a", &["p1", "p2"]),
        canvas_tool("test.canvas_b", &["p1"]),
    ]);
    rt.update(|s, _| {
        s.engine = Some(eng);
        s.rec = Some(rec);
        s.set_selected(Some(a));
    });
    rt.frame(0.0);

    let (cx, cy) = rt
        .find(&format!("on-canvas-{}", a.0))
        .expect("tool A overlay");
    let (ox, oy) = (cx - 100.0, cy - 100.0);
    // Tool A's second Point is at (70, 70) in a 100×100 frame over a 200×200 overlay.
    let (hx, hy) = (ox + 140.0, oy + 140.0);
    rt.frame(1.0);
    rt.pointer_down(hx, hy);
    rt.pointer_move(hx + 4.0, hy + 4.0);
    rt.frame(1.0 / 60.0);

    // Switch to tool B mid-drag: its overlay has only one target, so a stale target index
    // would be out of bounds (or, with matching paths, write B's value).
    rt.update(|s, _| s.set_selected(Some(b)));
    rt.frame(0.0);
    rt.pointer_move(hx + 20.0, hy + 20.0);
    rt.pointer_up(hx + 20.0, hy + 20.0);
    rt.frame(1.0 / 60.0);

    let b_point = rt
        .state
        .rec
        .as_ref()
        .unwrap()
        .find(b)
        .unwrap()
        .params
        .get::<Pt>("p1");
    assert_eq!(
        b_point,
        Some(Pt::new(50.0, 50.0)),
        "tool B was never written"
    );
}

#[test]
fn double_tap_defaults_come_from_each_param_kind() {
    use ParamValue as V;
    let id = InstanceId(1);
    let key = |k: &str| Seg::Key(k.into());
    let range = |lo, hi, feather| V::Range(RangeVal { lo, hi, feather });
    let wheel = |hue, sat, lum| V::Wheel(WheelVal { hue, sat, lum });

    // Every parameter starts away from its default.
    let mut rec = record_with(id, "test.every_kind");
    let point = Pt::new(25.0, 75.0);
    let rect = Rect::new(Pt::new(10.0, 10.0), Pt::new(40.0, 40.0));
    rec.find_mut(id).unwrap().params = Params::default()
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
        .with("rect", V::Rect(rect));
    let spec = AppSpec {
        init: State::new::<PhoneTest>,
        view: every_kind_view,
        setup: None,
        poll: None,
        ..phone_app()
    };
    let mut rt = App::new(spec).headless_runtime((390.0, 3000.0), Env::new(true, 1.0));
    let eng = engine_with(vec![every_kind_tool()]);
    rt.update(|s, _| {
        s.engine = Some(eng);
        s.rec = Some(rec);
    });

    // Two quick taps at `(x, y)`; the value at `path` must become `want`.
    let resets_at =
        |rt: &mut Runtime<State>, element: &str, x: f32, y: f32, path: &[Seg], want: ParamValue| {
            // Let any earlier tap age out, so clicks are counted from one again.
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
    let at = |path: &[Seg]| param_key(id, path);

    // Scalar sliders reset ONLY when double-tap lands on the thumb.
    rt.frame(0.0);
    for (path, cur, (lo, hi), want) in [
        (
            vec![key("temperature")],
            4000.0f32,
            (2000.0f32, 50000.0f32),
            V::Float(6500.0),
        ),
        (vec![key("float")], -4.0, (-10.0, 10.0), V::Float(2.5)),
        (vec![key("int")], 8.0, (0.0, 9.0), V::Int(3)),
        (vec![key("angle")], -90.0, (-180.0, 180.0), V::Float(12.0)),
        (
            vec![key("nest"), key("inner")],
            -4.0,
            (-10.0, 10.0),
            V::Float(2.5),
        ),
        (
            vec![key("range"), Seg::Comp(2)],
            0.3,
            (0.0, 0.5),
            range(0.4, 0.6, 0.1),
        ),
        (
            vec![key("wheel"), Seg::Comp(2)],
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
    // Range bar resets when double-tap lands on a handle (lo = 0.4).
    let path = [key("range")];
    let bar_k = format!("{}-bar", at(&path));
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
    // Wheel resets when double-tap lands on the puck (hue = 10°, sat = 0.9).
    let path = [key("wheel")];
    let disc_k = format!("{}-disc", at(&path));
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
    // Curve resets on double-tap on empty graph space; matrix cell resets on double-tap.
    let path = [key("curve")];
    let graph_k = format!("{}-graph", at(&path));
    let (gx, gy) = rt.find(&graph_k).unwrap();
    resets_at(
        &mut rt,
        &graph_k,
        gx,
        gy,
        &path,
        V::Curve(Curve::flat(0.35)),
    );
    let path = [key("matrix")];
    let mat_k = format!("{}-4", at(&path));
    let (mx, my) = rt.find(&mat_k).unwrap();
    // Double-tapping cell 4 ([1][1]) resets ONLY that cell to its schema default (1.0),
    // leaving the other modified cells (0.5) intact.
    resets_at(
        &mut rt,
        &mat_k,
        mx,
        my,
        &path,
        V::Matrix3(Mat3([[0.5, 0.5, 0.5], [0.5, 1.0, 0.5], [0.5, 0.5, 0.5]])),
    );
    let mut resets = |element: String, offset: [f32; 2], path: &[Seg], want: ParamValue| {
        let (x, y) = rt
            .find(&element)
            .unwrap_or_else(|| panic!("no element `{element}`"));
        resets_at(&mut rt, &element, x + offset[0], y + offset[1], path, want);
    };
    let centre = [0.0, 0.0];
    // The colour control resets from its button.
    let path = [key("color")];
    resets(
        format!("{}-reset", at(&path)),
        centre,
        &path,
        V::Color([0.25, 0.5, 0.75]),
    );
    // On-canvas handles sit at twice their frame position from the stand-in's top left.
    let handle = |p: Pt| [p.x * 2.0 - 100.0, p.y * 2.0 - 100.0];
    resets(
        format!("on-canvas-{}", id.0),
        handle(point),
        &[key("point")],
        V::Point(Pt::new(50.0, 50.0)),
    );
    resets(
        format!("on-canvas-{}", id.0),
        handle(rect.min),
        &[key("rect")],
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

/// OKLab distance ×100 between two encoded sRGB colours.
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
    // docs/research/reference-wheel-samples.json: 144 5×5 averages from the reference wheel,
    // as [hue°, radius fraction, sRGB bytes]. Hue is counter-clockwise from +x.
    let samples: Vec<(f32, f32, [u8; 3])> = serde_json::from_str(include_str!(
        "../../../../docs/research/reference-wheel-samples.json"
    ))
    .expect("the reference sample fixture parses");
    assert_eq!(samples.len(), 144);
    let mut total = 0.0f32;
    let mut worst = 0.0f32;
    for &(hue, radius, want) in &samples {
        let want = want.map(|v| v as f32 / 255.0);
        let de = oklab_distance(widgets::wheel_srgb(hue, radius), want);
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

/// HSV hue in degrees of an encoded sRGB colour with some chroma.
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

/// Signed shortest turn from `b` to `a`, in degrees.
fn hue_difference(a: f32, b: f32) -> f32 {
    (a - b + 180.0).rem_euclid(360.0) - 180.0
}

#[test]
fn wheel_hue_is_the_angle() {
    // Even hue spacing: the colour baked at any screen angle (counter-clockwise from +x) has
    // that angle as its HSV hue, which is the number the tool stores.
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
                // The angle of the sampled pixel's centre, not the requested one.
                let (dx, dy) = (x as f32 + 0.5 - r, y as f32 + 0.5 - r);
                let angle = (-dy).atan2(dx).to_degrees();
                worst = worst.max(hue_difference(hsv_hue(rgb), angle).abs());
            }
        }
    });
    assert!(read.is_some(), "baked pixels are readable");
    assert!(worst < 1.5, "a baked hue is {worst:.2}° off its angle");
}

/// OKLab of an encoded sRGB colour.
fn oklab_of(srgb: [f32; 3]) -> [f32; 3] {
    let [r, g, b] = srgb.map(rune::color::srgb_decode);
    let [l, a, b, _] = rune::Color { r, g, b, a: 1.0 }.to_oklab();
    [l, a, b]
}

/// OKLab hue of an encoded sRGB colour, in degrees.
fn oklab_hue(srgb: [f32; 3]) -> f32 {
    let [_, a, b] = oklab_of(srgb);
    b.atan2(a).to_degrees()
}

#[test]
fn wheel_hue_ramp_is_the_applied_tint() {
    // Colour under the puck = applied tint, measured through the engine: a grey photo graded
    // with a wheel at `hue` moves toward the OKLab hue of the wheel's saturated colour there.
    let eng = make_engine(gpu_context().unwrap()).expect("GPU");
    let mut rec = eng
        .add_source(prism_core::io::SourceImage::new(
            SourceId("grey".into()),
            1,
            prism_core::Size::new(16, 16),
            prism_core::Primaries::REC709,
            prism_core::io::SourcePixels::Rgb(vec![[0.2, 0.2, 0.2, 1.0]; 16 * 16]),
        ))
        .unwrap();
    rec.output = prism_core::OutputTarget {
        bit_depth: prism_core::BitDepth::U16,
        ..Default::default()
    };
    let rendered = |rec: &EditRecord| {
        let pixels = eng.render_pixels(rec, RenderRequest::full(1.0)).unwrap().0;
        let [r, g, b, _] = pixels.data[0];
        oklab_of([r, g, b])
    };
    let [_, base_a, base_b] = rendered(&rec);
    let def = eng
        .registry()
        .tool(&ToolId::new("builtin.color_grading"))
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
        inst.params.set("midtones", wheel);
        rec.stack = vec![StackEntry::Tool(inst)];
        let [_, a, b] = rendered(&rec);
        let applied = (b - base_b).atan2(a - base_a).to_degrees();
        let drawn = oklab_hue(widgets::hue_srgb(hue));
        assert!(
            hue_difference(applied, drawn).abs() < 0.1,
            "at {hue}° the wheel shows {drawn:.2}° and the tool applies {applied:.2}°"
        );
    }
}

#[test]
fn wheel_rim_stays_near_the_applied_tint() {
    // The rim is that saturated colour under the fitted saturation and value, which leave the
    // HSV hue alone. The value hardly moves the OKLab hue, but a saturation below 1 mixes in
    // white in encoded sRGB, which bends it: about 1° on average, and up to 6° in azure-blue.
    let mut total = 0.0f32;
    let mut worst = 0.0f32;
    for degrees in 0..360 {
        let hue = degrees as f32;
        let rim = widgets::wheel_srgb(hue, 1.0);
        let ramp = widgets::hue_srgb(hue);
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
    // A plain HSV ramp turns sharply every 60°, which shows as spokes from the centre. Colour
    // against angle has to bend gently instead: the second difference over 1° steps stays small.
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
    // The rounded ramp peaks at 1/900 per channel; a plain HSV corner gives 1/60.
    let ramp = sharpest(&widgets::hue_srgb);
    assert!(ramp < 0.0015, "the hue ramp bends by {ramp} per degree²");
    // On the disc the sharpest bend left is 0.004, where the fitted saturation clips at 1; the
    // plain ramp reached 0.014 on the rim.
    for radius in [0.25, 0.5, 0.75, 1.0] {
        let disc = sharpest(&|hue| widgets::wheel_srgb(hue, radius));
        assert!(disc < 0.005, "the disc bends by {disc} at radius {radius}");
    }
}

#[test]
fn wheel_centre_is_white_and_colours_stay_in_gamut() {
    // The centre is white, which makes the puck's dark dot legible there at any hue.
    for hue in [0.0, 90.0, 210.0, 359.0] {
        let [l, a, b, _] = widgets::wheel_color(hue, 0.0).to_oklab();
        assert!(l > 0.999, "centre lightness at {hue}°: {l}");
        assert!(
            a.abs() < 1e-4 && b.abs() < 1e-4,
            "centre is neutral: {a} {b}"
        );
        assert_eq!(widgets::wheel_srgb(hue, 0.0), [1.0; 3]);
    }

    // HSV with S,V in 0..1 cannot leave sRGB, but sweep anyway so a future fit change
    // cannot start clipping flats into the rim.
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
    // Bake at the 224 pt disc's 3× physical size and check every right/down neighbour inside
    // the antialiased rim. The Bayer dither adds at most an LSB; the rest is the fitted
    // gradient, which changes by under two levels per pixel everywhere, the centre included.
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
    rt.update(|s, _| add_tool(s, &ToolId::new("builtin.color_grading")));
    settle(&mut rt, "color grading", idle);
    let id = rt.state.selected.expect("color grading selected");
    for _ in 0..30 {
        rt.frame(1.0 / 60.0);
    }
    let shadows = [Seg::Key("shadows".into())];
    let hue = [Seg::Key("shadows".into()), Seg::Comp(0)];
    let wheel = |rt: &Runtime<State>| match current_value(&rt.state, id, &shadows) {
        Some(ParamValue::Wheel(w)) => *w,
        v => panic!("shadows wheel: {v:?}"),
    };

    // In a phone's panel (a third of the window) the Hue slider sits beside the wheel.
    let h = element_rect(&rt, &param_key(id, &hue));
    let disc = element_rect(&rt, &format!("p{}-shadows-disc", id.0));
    assert!(h[0] > disc[0] + disc[2], "beside the wheel: {h:?} {disc:?}");

    // Its value, in degrees, can be typed exactly; the disc's saturation stays.
    rt.update(|s, _| {
        set_param(
            s,
            id,
            &[Seg::Key("shadows".into()), Seg::Comp(1)],
            0.4,
            Quality::Final,
        )
    });
    tap(&mut rt, &format!("{}-value", param_key(id, &hue)));
    let field = rt.state.value_entry.clone().expect("dialog open");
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

    // A tap right of the thumb steps the hue up.
    rt.frame(1.0);
    reveal_in_panel(&mut rt, &param_key(id, &hue));
    let h = element_rect(&rt, &param_key(id, &hue));
    let (x, y) = (h[0] + h[2] - 4.0, h[1] + h[3] * 0.5);
    rt.pointer_down(x, y);
    rt.pointer_up(x, y);
    rt.frame(1.0 / 60.0);
    assert!(wheel(&rt).hue > 200.0, "{:?}", wheel(&rt));

    // 360° is stored as 0°, the default: applied without an error toast.
    rt.frame(1.0);
    tap(&mut rt, &format!("{}-value", param_key(id, &hue)));
    type_value(&mut rt, "360");
    tap(&mut rt, "value-entry-ok");
    settle(&mut rt, "hue 360", idle);
    assert_eq!(wheel(&rt).hue, 0.0);
    assert!(rt.state.toast.is_none(), "{:?}", rt.state.toast);
    rt.update(|s, _| set_param(s, id, &hue, 360.0, Quality::Final));
    assert_eq!(wheel(&rt).hue, 0.0, "a drag to the end too");

    // Dimmed while saturation is 0, where the hue does nothing.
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
            &[Seg::Key("shadows".into()), Seg::Comp(1)],
            0.0,
            Quality::Final,
        )
    });
    assert!((opacity(&mut rt) - widgets::HUE_IDLE_OPACITY).abs() < 1e-3);

    // Each wheel has its own.
    tap(&mut rt, &widgets::wheel_swatch_key(id, &[], 1));
    let mid_hue = [Seg::Key("midtones".into()), Seg::Comp(0)];
    assert!(rt.find(&param_key(id, &mid_hue)).is_some());
    assert!(rt.find(&param_key(id, &hue)).is_none());
}

#[test]
fn wheel_double_tap_resets_to_default() {
    let mut rt = opened();
    rt.update(|s, _| add_tool(s, &ToolId::new("builtin.color_grading")));
    settle(&mut rt, "color grading", idle);
    let id = rt.state.selected.expect("color grading selected");
    rt.frame(0.0);
    let (cx, cy) = rt
        .find(&format!("p{}-shadows-disc", id.0))
        .expect("shadows disc");
    let path = [Seg::Key("shadows".into())];
    // Single tap off-centre must NOT jump the puck.
    let (tx, ty) = (cx + 50.0, cy - 30.0);
    rt.pointer_down(tx, ty);
    rt.pointer_up(tx, ty);
    rt.frame(1.0 / 60.0);
    assert_eq!(
        current_value(&rt.state, id, &path),
        Some(&ParamValue::Wheel(WheelVal::default())),
        "a single tap on the wheel disc does not jump the puck"
    );

    // Drag off-centre so hue and sat move relatively away from default.
    rt.frame(1.0);
    rt.pointer_down(cx, cy);
    rt.pointer_move(cx + 50.0, cy - 30.0);
    rt.pointer_up(cx + 50.0, cy - 30.0);
    rt.frame(1.0 / 60.0);
    let Some(ParamValue::Wheel(moved)) = current_value(&rt.state, id, &path).cloned() else {
        panic!("shadows wheel value missing");
    };
    assert!(moved.sat > 0.2, "drag moved the puck: {moved:?}");

    // Double-tap off-centre: tap 1 must not jump, and tap 2 resets to default.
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
fn range_and_on_canvas_math_maps_values() {
    let track = widgets::range_track(200.0);
    assert_eq!(widgets::range_value_at(track.0, track), 0.0);
    assert_eq!(widgets::range_value_at(track.1, track), 1.0);
    assert!((widgets::range_value_at((track.0 + track.1) * 0.5, track) - 0.5).abs() < 1e-5);

    let v = RangeVal {
        lo: 0.2,
        hi: 0.8,
        feather: 0.1,
    };
    let lo_x = track.0 + 0.2 * (track.1 - track.0);
    let hi_x = track.0 + 0.8 * (track.1 - track.0);
    assert_eq!(widgets::nearest_range_handle(v, lo_x, track), 0);
    assert_eq!(widgets::nearest_range_handle(v, hi_x, track), 1);

    let img = widgets::image_fit_rect(200.0, 100.0, 2.0);
    assert_eq!(img, [0.0, 0.0, 200.0, 100.0]);
    let img = widgets::image_fit_rect(100.0, 200.0, 2.0);
    assert_eq!(img, [0.0, 75.0, 100.0, 50.0]);

    let frame = Rect::new(Pt::new(0.0, 0.0), Pt::new(2.0, 1.0));
    let img = [0.0, 0.0, 100.0, 50.0];
    let p = Pt::new(0.5, 0.25);
    let local = widgets::image_to_local(p, frame, img);
    assert_eq!(local, [25.0, 12.5]);
    let back = widgets::local_to_image(local[0], local[1], frame, img);
    assert!((back.x - p.x).abs() < 1e-5 && (back.y - p.y).abs() < 1e-5);
    let clamped = widgets::local_to_image(-100.0, 500.0, frame, img);
    assert_eq!(clamped, Pt::new(0.0, 1.0));
}

#[test]
fn slider_tap_on_the_thumb_does_nothing() {
    let mut rt = opened();
    rt.update(|s, _| add_tool(s, &ToolId::new("builtin.tone")));
    settle(&mut rt, "exposure added", idle);
    let id = rt.state.selected.expect("exposure selected");
    let path = [Seg::Key("tone".into()), Seg::Key("exposure".into())];
    // The default 0 EV puts the thumb at the centre of the track.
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
    // Exposure is -5..5, so the continuous slider's tap step is 0.1.
    assert_eq!(
        widgets::slider_tap_value(4.95, 200.0, 100.0, (-5.0, 5.0), 0.0),
        Some(5.0),
        "right tap clamps at the maximum"
    );
    assert_eq!(
        widgets::slider_tap_value(-4.95, 0.0, 100.0, (-5.0, 5.0), 0.0),
        Some(-5.0),
        "left tap clamps at the minimum"
    );
    assert_eq!(
        widgets::slider_tap_value(0.0, 100.0, 100.0, (-5.0, 5.0), 0.0),
        None,
        "a tap on the thumb does not step"
    );
    // Tap within the generous 24 dp phone thumb hit radius (|300 - 280| = 20 <= 24) is ignored;
    // tap cleanly outside it (|310 - 280| = 30 > 24) steps by the integer schema step of 1.
    assert_eq!(
        widgets::slider_tap_value(8.0, 300.0, 280.0, (0.0, 9.0), 1.0),
        None
    );
    assert_eq!(
        widgets::slider_tap_value(8.0, 310.0, 280.0, (0.0, 9.0), 1.0),
        Some(9.0)
    );
}

#[test]
fn color_grading_saturation_slider_and_fourth_global_wheel() {
    // 1. Unit-check Lightroom wheel ordering: Global always moves to the 4th tab even if
    //    listed first in the schema.
    let make = |k: &str, l: &str| widgets::WheelEntry {
        label: l.into(),
        value: WheelVal::default(),
        default: WheelVal::default(),
        path: vec![Seg::Key(k.into())],
    };
    let mut wheels = vec![
        make("global", "Global"),
        make("shadows", "Shadows"),
        make("midtones", "Midtones"),
        make("highlights", "Highlights"),
    ];
    widgets::order_wheels(&mut wheels);
    let labels: Vec<&str> = wheels.iter().map(|w| w.label.as_str()).collect();
    assert_eq!(labels, ["Shadows", "Midtones", "Highlights", "Global"]);

    // 2. End-to-end with the real builtin.color_grading panel (4 wheels + Sat & Lum sliders).
    let mut rt = opened();
    rt.update(|s, _| add_tool(s, &ToolId::new("builtin.color_grading")));
    settle(&mut rt, "color grading", idle);
    let id = rt.state.selected.expect("color grading selected");
    rt.frame(0.0);

    // All 4 swatches exist and sit on one horizontal row.
    let mut ys = Vec::new();
    for i in 0..4 {
        let (_, y) = rt
            .find(&widgets::wheel_swatch_key(id, &[], i))
            .unwrap_or_else(|| panic!("missing swatch {i}"));
        ys.push(y);
    }
    assert!(
        ys.iter().all(|&y| (y - ys[0]).abs() < 2.0),
        "4 swatches sit neatly on one row: {ys:?}"
    );

    // Select the 4th (Global) swatch and verify its disc + Saturation + Luminance sliders render.
    tap(&mut rt, &widgets::wheel_swatch_key(id, &[], 3));
    rt.frame(0.0);
    let global_path = [Seg::Key("global".into())];
    let sat_path = [Seg::Key("global".into()), Seg::Comp(1)];
    let lum_path = [Seg::Key("global".into()), Seg::Comp(2)];
    assert!(rt.find(&format!("p{}-global-disc", id.0)).is_some());
    assert!(rt.find(&param_key(id, &sat_path)).is_some());
    assert!(rt.find(&param_key(id, &lum_path)).is_some());

    // Two-way binding: drag the wheel puck first to set hue + sat, then adjust via Sat slider.
    let (cx, cy) = rt.find(&format!("p{}-global-disc", id.0)).unwrap();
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

    // Drag the Saturation slider right -> wheel sat increases while hue stays preserved.
    reveal_in_panel(&mut rt, &param_key(id, &sat_path));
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

    // Double-tapping the Saturation thumb resets sat to 0.0 without altering hue/lum.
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
    rt.update(|s, _| add_tool(s, &ToolId::new("builtin.geometry")));
    settle(&mut rt, "geometry added", idle);
    let id = rt.state.selected.expect("geometry selected");
    let path = |k: &str| [Seg::Key("geometry".into()), Seg::Key(k.into())];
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
            set_param(s, id, &path(key), value, Quality::Final);
        }
    });
    settle(&mut rt, "uncoverable transform", idle);
    let constrain = [Seg::Key("geometry".into()), Seg::Key("constrain".into())];
    assert!(
        !current_bool(&rt.state, id, &constrain),
        "Constrain is off for uncoverable settings"
    );
    let key = param_key(id, &constrain);
    // Switch to the Geometry tab where Constrain crop now lives.
    tap(&mut rt, &format!("tab-{}-geometry", id.0));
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

    // Once the transform is coverable again, the same switch is enabled.
    rt.update(|s, _| {
        for (key, _) in extremes {
            set_param(s, id, &path(key), 0.0, Quality::Final);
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
    rt.update(|s, _| add_tool(s, &ToolId::new("builtin.tone")));
    settle(&mut rt, "exposure added", idle);
    let id = rt.state.selected.expect("exposure selected");
    let path = [Seg::Key("tone".into()), Seg::Key("exposure".into())];
    rt.update(|s, _| set_param(s, id, &path, 1.5, Quality::Final));
    settle(&mut rt, "exposure set", idle);
    rt.frame(0.0);
    let (cx, cy) = rt.find(&param_key(id, &path)).expect("exposure slider");
    let start_x = cx - 80.0; // off the thumb, so the press is a drag, not a tap on it

    // The value follows the finger from the press (`widgets::axis_move`), so the press is
    // where it is back at its start.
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
    let id = InstanceId(1);
    let path = [Seg::Key("range".into())];
    let mut rec = record_with(id, "test.every_kind");
    rec.find_mut(id).unwrap().params = every_kind_tool().default_params().with(
        "range",
        ParamValue::Range(RangeVal {
            lo: 0.2,
            hi: 0.8,
            feather: 0.1,
        }),
    );
    let spec = AppSpec {
        init: State::new::<PhoneTest>,
        view: every_kind_view,
        setup: None,
        poll: None,
        ..phone_app()
    };
    let mut rt = App::new(spec).headless_runtime((390.0, 3000.0), Env::new(true, 1.0));
    let eng = engine_with(vec![every_kind_tool()]);
    rt.update(|s, _| {
        s.engine = Some(eng);
        s.rec = Some(rec);
    });
    rt.frame(0.0);
    let key = format!("{}-bar", param_key(id, &path));
    let (cx, cy) = rt.find(&key).expect("range bar");
    // Right of the 0.8 handle (near the right end of the 330 pt bar) and off it, so a
    // release there without the drag would step it like a tap.
    let hi_x = cx + 91.0 + 20.0;

    // Back where the value started: at the press (`widgets::axis_move`).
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
    let id = InstanceId(1);
    let path = [Seg::Key("range".into())];
    let mut rec = record_with(id, "test.every_kind");
    rec.find_mut(id).unwrap().params = every_kind_tool().default_params().with(
        "range",
        ParamValue::Range(RangeVal {
            lo: 0.2,
            hi: 0.8,
            feather: 0.1,
        }),
    );
    let spec = AppSpec {
        init: State::new::<PhoneTest>,
        view: every_kind_view,
        setup: None,
        poll: None,
        ..phone_app()
    };
    let mut rt = App::new(spec).headless_runtime((390.0, 3000.0), Env::new(true, 1.0));
    let eng = engine_with(vec![every_kind_tool()]);
    rt.update(|s, _| {
        s.engine = Some(eng);
        s.rec = Some(rec);
    });
    rt.frame(0.0);
    let key = format!("{}-bar", param_key(id, &path));
    let (cx, cy) = rt.find(&key).expect("range bar");
    let before = current_value(&rt.state, id, &path).cloned();
    // On the 0.8 handle, first sideways (Rune hands such a finger to the bar), then up.
    let (x, y) = (cx + 91.0, cy);
    let mut t = 10.0;
    rt.touch(1, rune::TouchPhase::Started, x, y, t);
    for (dx, dy) in [(9.0, -2.0), (11.0, -10.0), (13.0, -18.0), (16.0, -30.0), (19.0, -42.0)] {
        t += 1.0 / 60.0;
        rt.touch(1, rune::TouchPhase::Moved, x + dx, y + dy, t);
        rt.frame(1.0 / 60.0);
    }
    rt.touch(1, rune::TouchPhase::Ended, x + 19.0, y - 42.0, t + 0.01);
    rt.frame(1.0);
    assert_eq!(current_value(&rt.state, id, &path).cloned(), before);
}

#[test]
fn slider_labels_are_whole_for_whole_unitless_ranges() {
    // Lightroom-style: unitless -100..100 and 0..100 sliders show an integer, not "22.00".
    assert_eq!(slider_text(22.0, Unit::None, (-100.0, 100.0), 0.0), "22");
    assert_eq!(slider_text(-5.0, Unit::None, (0.0, 100.0), 0.0), "-5");
    assert_eq!(slider_text(4.0, Unit::None, (1.0, 64.0), 0.0), "4");
    // An integral step is whole even in a narrow range (Int sliders pass step 1).
    assert_eq!(slider_text(2.0, Unit::None, (0.0, 3.0), 1.0), "2");
    // Narrow continuous ranges keep decimals (0..1 blends, 0.5..10 radii).
    assert_eq!(slider_text(0.25, Unit::None, (0.0, 1.0), 0.0), "0.25");
    assert_eq!(slider_text(1.5, Unit::None, (0.5, 10.0), 0.0), "1.50");
    // Units keep their own precision.
    assert_eq!(slider_text(0.35, Unit::Stops, (-5.0, 5.0), 0.0), "+0.35 EV");
    assert_eq!(
        slider_text(12.0, Unit::Degrees, (-45.0, 45.0), 0.0),
        "12.0°"
    );
    assert_eq!(
        slider_text(6500.0, Unit::Kelvin, (2000.0, 12000.0), 0.0),
        "6500 K"
    );
    assert_eq!(slider_text(100.0, Unit::Percent, (0.0, 100.0), 0.0), "100%");
    assert_eq!(
        slider_text(20.0, Unit::SourcePixels, (1.0, 64.0), 0.0),
        "20.0 px"
    );
}

/// Tone and Presence are separate tools: Tone shows its Tone and Levels sections as one
/// scrolling list (no tabs), Presence its five sliders; each edits only its own instance.
#[test]
fn tone_and_presence_show_their_sections_and_edit_via_set_param() {
    let mut rt = opened();

    // Tapping Tone opens it pending as one scrolling list with divided sections (NO tabs).
    tap(&mut rt, "tool-builtin.tone");
    rt.frame(0.0);
    let id = rt.state.pending.as_ref().expect("tone opens pending").id;
    assert!(instances(&rt.state).is_empty());
    for section in ["tone", "levels"] {
        assert!(
            rt.find(&format!("tab-{}-{section}", id.0)).is_none(),
            "no {section} tab"
        );
    }
    assert!(rt.find(&format!("divider-{}-tone", id.0)).is_none());
    assert!(
        rt.find(&format!("divider-{}-levels", id.0)).is_some(),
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
            rt.find(&format!("p{}-{k}", id.0)).is_some(),
            "Tone's list must mount {k}"
        );
    }
    assert!(rt.find(&format!("p{}-presence.texture", id.0)).is_none());

    // Editing through set_param promotes Tone into rec.stack and updates the preview.
    let before = rt.state.preview.with_rgba(|_, _, b| b.to_vec()).unwrap();
    rt.update(|s, _| {
        set_param(
            s,
            id,
            &[Seg::Key("tone".into()), Seg::Key("exposure".into())],
            1.2,
            Quality::Final,
        )
    });
    settle(&mut rt, "tone edit", idle);
    assert_eq!(instances(&rt.state), [("builtin.tone".to_string(), true)]);
    assert_eq!(rt.state.selected, Some(id));
    assert!(rt.state.pending.is_none());
    let after = rt.state.preview.with_rgba(|_, _, b| b.to_vec()).unwrap();
    assert_ne!(after, before, "Tone's exposure changed the preview");

    // Double-tap on Exposure thumb resets Exposure back to 0.0 (at the top of Tone).
    let exp_key = format!("p{}-tone.exposure", id.0);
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
            .rec
            .as_ref()
            .unwrap()
            .find(id)
            .unwrap()
            .params
            .get_at_as::<f32>("tone.exposure"),
        Some(0.0)
    );

    // Presence is its own layer, added right after Tone.
    tap(&mut rt, "tool-builtin.presence");
    rt.frame(0.0);
    let pid = rt.state.pending.as_ref().expect("presence opens pending").id;
    for k in [
        "presence.texture",
        "presence.clarity",
        "presence.dehaze",
        "presence.vibrance",
        "presence.saturation",
    ] {
        assert!(
            rt.find(&format!("p{}-{k}", pid.0)).is_some(),
            "Presence's list must mount {k}"
        );
    }
    rt.update(|s, _| {
        for (k, v) in [("texture", 35.0), ("clarity", 20.0), ("dehaze", 40.0)] {
            set_param(
                s,
                pid,
                &[Seg::Key("presence".into()), Seg::Key(k.into())],
                v,
                Quality::Final,
            );
        }
    });
    settle(&mut rt, "presence edit", idle);
    assert_eq!(
        instances(&rt.state),
        [
            ("builtin.tone".to_string(), true),
            ("builtin.presence".to_string(), true)
        ]
    );
    let params = &rt.state.rec.as_ref().unwrap().find(pid).unwrap().params;
    assert_eq!(params.get_at_as::<f32>("presence.texture"), Some(35.0));
    assert_eq!(params.get_at_as::<f32>("presence.clarity"), Some(20.0));
    assert_eq!(params.get_at_as::<f32>("presence.dehaze"), Some(40.0));
}

/// A double-tap on a slider's thumb resets it however the first tap went: with the finger
/// wobbling a few points (which used to nudge the value and break Rune's click run), or held
/// a moment before lifting. The first tap never changes the value; two taps too far apart in
/// time are two taps, a long hold is not a double-tap's first tap, and a nudge past the tap
/// slop moves the value.
#[test]
fn a_wobbly_or_slow_first_thumb_tap_still_double_taps_to_reset() {
    let id = InstanceId(1);
    let fp = [Seg::Key("float".into())];
    let mut rec = record_with(id, "test.every_kind");
    // The on-canvas handles need their point and rect.
    rec.find_mut(id).unwrap().params = Params::default()
        .with("float", ParamValue::Float(4.0)) // default 2.5, range -10..10
        .with("point", ParamValue::Point(Pt::new(50.0, 50.0)))
        .with(
            "rect",
            ParamValue::Rect(Rect::new(Pt::new(10.0, 10.0), Pt::new(40.0, 40.0))),
        );
    let spec = AppSpec {
        init: State::new::<PhoneTest>,
        view: every_kind_view,
        setup: None,
        poll: None,
        ..phone_app()
    };
    let mut rt = App::new(spec).headless_runtime((390.0, 3000.0), Env::new(true, 1.0));
    let eng = engine_with(vec![every_kind_tool()]);
    rt.update(|s, _| {
        s.engine = Some(eng);
        s.rec = Some(rec);
    });
    rt.frame(0.0);
    let fk = param_key(id, &fp);
    let fr = rt
        .elements()
        .into_iter()
        .find(|e| e.key.as_deref() == Some(fk.as_str()))
        .unwrap()
        .rect;
    let cy = fr[1] + fr[3] * 0.5;
    // Value 4.0 of -10..10: the thumb is at t = 0.7.
    let thumb_x = fr[0] + 0.7 * (fr[2] - widgets::SLIDER_KNOB_D) + widgets::SLIDER_KNOB_D * 0.5;
    let reset_to_4 = |rt: &mut Runtime<State>| {
        rt.update(|s, _| {
            s.rec.as_mut().unwrap().find_mut(id).unwrap().params.set("float", 4.0f32)
        });
        rt.frame(1.0);
    };
    let value = |rt: &Runtime<State>| current_scalar(&rt.state, id, &fp).unwrap();

    // 1. A first tap that wobbles 5 pt sideways (past the drag slop, inside the tap slop).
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

    // 2. A first tap held 0.3 s before lifting, then a quick second tap.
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
    assert_eq!(value(&rt), 2.5, "a quick second tap after a held first one resets");

    // 2b. A long hold (reading the value), then a tap, is not a double-tap.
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

    // 2c. A deliberate 8 pt nudge from the thumb (past the tap slop, short of the axis
    // decision) moves the value.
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

    // 3. Two thumb taps further apart than the double-tap window are two plain taps.
    reset_to_4(&mut rt);
    rt.pointer_down(thumb_x, cy);
    rt.pointer_up(thumb_x, cy);
    rt.frame(1.0 / 60.0);
    rt.frame(DOUBLE_TAP_WINDOW_SECS + 0.2);
    rt.pointer_down(thumb_x, cy);
    rt.pointer_up(thumb_x, cy);
    rt.frame(1.0 / 60.0);
    assert_eq!(value(&rt), 4.0, "slow taps do not reset");

    // 4. A real drag from the thumb still moves the value, and is not a double-tap's first tap.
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
    assert_eq!(value(&rt), dragged, "a tap right after a drag is a single tap");
}

#[test]
fn thumb_handle_and_puck_only_double_tap_reset_for_slider_range_and_wheel() {
    use ParamValue as V;
    let id = InstanceId(1);
    let key = |k: &str| Seg::Key(k.into());
    let range = |lo, hi, feather| V::Range(RangeVal { lo, hi, feather });
    let wheel = |hue, sat, lum| V::Wheel(WheelVal { hue, sat, lum });

    let mut rec = record_with(id, "test.every_kind");
    rec.find_mut(id).unwrap().params = Params::default()
        .with("float", V::Float(4.0)) // default 2.5, range -10..10
        .with("range", range(0.35, 0.65, 0.1)) // default 0.2..0.8
        .with("wheel", wheel(45.0, 0.75, 0.0)) // default 120, 0.4, -0.2
        .with("point", V::Point(Pt::new(50.0, 50.0)))
        .with(
            "rect",
            V::Rect(Rect::new(Pt::new(10.0, 10.0), Pt::new(40.0, 40.0))),
        );
    let spec = AppSpec {
        init: State::new::<PhoneTest>,
        view: every_kind_view,
        setup: None,
        poll: None,
        ..phone_app()
    };
    let mut rt = App::new(spec).headless_runtime((390.0, 3000.0), Env::new(true, 1.0));
    let eng = engine_with(vec![every_kind_tool()]);
    rt.update(|s, _| {
        s.engine = Some(eng);
        s.rec = Some(rec);
    });
    rt.frame(0.0);

    let elem_rect = |rt: &Runtime<State>, k: &str| -> [f32; 4] {
        rt.elements()
            .into_iter()
            .find(|e| e.key.as_deref() == Some(k))
            .unwrap()
            .rect
    };

    // 1. Scalar slider: off-thumb double-tap = two step-taps (no reset); on-thumb = reset.
    let fp = [key("float")];
    let fk = param_key(id, &fp);
    let fr = elem_rect(&rt, &fk);
    let fcy = fr[1] + fr[3] * 0.5;
    // 1a. A first tap just outside the thumb steps the value and moves the thumb under
    // the same pointer x; the quick second tap must step again, not reset.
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
        s.rec
            .as_mut()
            .unwrap()
            .find_mut(id)
            .unwrap()
            .params
            .set("float", 4.0f32)
    });
    rt.frame(0.0);
    // Value 4.0 -> thumb at t = 0.7; tap far left at t = 0.15 -> steps down twice by 0.2.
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

    // 2. Range bar: off-handle double-tap steps instead of resetting; on-handle resets.
    let rp = [key("range")];
    let rk = format!("{}-bar", param_key(id, &rp));
    let rr = elem_rect(&rt, &rk);
    let rcy = rr[1] + rr[3] * 0.5;
    let span = rr[2] - 32.0;
    // Tap far left (0.05) away from lo handle (0.35): steps lo down twice without resetting.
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
    // Double-tap on the hi handle (0.65): resets range to schema default (0.2..0.8).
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

    // 3. Color wheel: off-puck double-tap leaves wheel unchanged; on-puck resets.
    let wp = [key("wheel")];
    let wk = format!("{}-disc", param_key(id, &wp));
    let wr = elem_rect(&rt, &wk);
    let radius = wr[2].min(wr[3]) * 0.5;
    let cx = wr[0] + wr[2] * 0.5;
    let cy = wr[1] + wr[3] * 0.5;
    let angle = 45.0f32.to_radians();
    let puck_x = cx + angle.cos() * 0.75 * radius;
    let puck_y = cy - angle.sin() * 0.75 * radius;
    // Opposite side of the wheel from the puck (far outside 24 dp puck hit radius).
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
    rt.update(|s, _| add_tool(s, &ToolId::new("builtin.tone_curve")));
    settle(&mut rt, "tone_curve added", idle);
    let id = rt.state.selected.unwrap();

    // 1. Standard curve (`master`): add an interior point, then drag it far off-graph -> clamps,
    //    NEVER deletes the point!
    let master_path = [Seg::Key("master".into())];
    rt.update(|s, _| {
        set_param_value(
            s,
            id,
            &master_path,
            ParamValue::Curve(Curve {
                points: vec![Pt::new(0.0, 0.0), Pt::new(0.5, 0.5), Pt::new(1.0, 1.0)],
            }),
            Quality::Final,
        )
    });
    settle(&mut rt, "master interior point", idle);
    let gk = format!("{}-graph", param_key(id, &master_path));
    reveal_in_panel(&mut rt, &gk);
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
    // Drag way above the top and past the right edge of the graph.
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

    // 2. Double-tap on endpoints NEVER deletes them; double-tap on an interior point deletes ONLY it.
    rt.update(|s, _| {
        set_param_value(
            s,
            id,
            &master_path,
            ParamValue::Curve(Curve {
                points: vec![Pt::new(0.0, 0.0), Pt::new(0.5, 0.65), Pt::new(1.0, 1.0)],
            }),
            Quality::Final,
        )
    });
    settle(&mut rt, "3-point curve", idle);
    // Double-tap left endpoint (0, 0) -> bottom-left of graph.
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
    // Double-tap the interior point (0.5, 0.65) -> deletes ONLY that point.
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

    // 3. Periodic hue curve (`hue_hue`): dragging past X > 1 wraps X into [0, 1) and never deletes.
    rt.update(|s, _| s.select_curve(id, "", 6)); // hue_hue
    rt.frame(0.0);
    let hh_path = [Seg::Key("hue_hue".into())];
    rt.update(|s, _| {
        set_param_value(
            s,
            id,
            &hh_path,
            ParamValue::Curve(Curve {
                points: vec![Pt::new(0.1, 0.5), Pt::new(0.85, 0.5)],
            }),
            Quality::Final,
        )
    });
    settle(&mut rt, "periodic hue_hue points", idle);
    let hgk = format!("{}-graph", param_key(id, &hh_path));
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
    // Drag right by 0.30 of inner graph width -> 0.85 + 0.30 = 1.15 -> wraps to ~0.15!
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

    // 4. A vertical drag on the right-seam handle keeps it at x = 1.0 instead of folding it
    // onto the left seam twin at x = 0.0 (which made the right handle vanish).
    rt.update(|s, _| {
        set_param_value(
            s,
            id,
            &hh_path,
            ParamValue::Curve(Curve {
                points: vec![Pt::new(0.0, 0.5), Pt::new(1.0, 0.5)],
            }),
            Quality::Final,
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

/// A press on the curve's line adds a point there at once, on the curve, and the drag moves
/// it; a press off the line adds nothing until it drags. A double-tap on a point of the
/// default puts it back where the default has it (its seam twin too on a hue curve), while one
/// on any other interior point still removes it.
#[test]
fn a_press_on_the_curve_line_adds_a_point_and_a_double_tap_restores_a_default_point() {
    let mut rt = opened();
    rt.update(|s, _| add_tool(s, &ToolId::new("builtin.tone_curve")));
    settle(&mut rt, "tone_curve added", idle);
    let id = rt.state.selected.unwrap();
    let curve_of = |rt: &Runtime<State>, path: &[Seg]| match current_value(&rt.state, id, path) {
        Some(ParamValue::Curve(c)) => c.clone(),
        other => panic!("expected curve, got {other:?}"),
    };
    let graph = |rt: &mut Runtime<State>, path: &[Seg]| {
        let gk = format!("{}-graph", param_key(id, path));
        reveal_in_panel(rt, &gk);
        element_rect(rt, &gk)
    };
    // Window point of curve-space `(x, y)` on graph `gr`.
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
    let master = [Seg::Key("master".into())];
    let gr = graph(&mut rt, &master);

    // Off the line (the identity diagonal), a press alone adds nothing, nor does its tap.
    let (x, y) = at(gr, 0.25, 0.9);
    rt.frame(1.0);
    rt.pointer_down(x, y);
    rt.frame(1.0 / 60.0);
    assert_eq!(curve_of(&rt, &master).points.len(), 2);
    rt.pointer_up(x, y);
    settle(&mut rt, "tap off the line", idle);
    assert_eq!(curve_of(&rt, &master).points.len(), 2);

    // A few points off the line still counts as on it: a point at once, on the curve.
    let (x, y) = at(gr, 0.25, 0.25);
    let y = y + 6.0;
    rt.frame(1.0);
    rt.pointer_down(x, y);
    rt.frame(1.0 / 60.0);
    let c = curve_of(&rt, &master);
    assert_eq!(c.points.len(), 3, "{:?}", c.points);
    let p = c.points[2];
    assert!((p.x - p.y).abs() < 1e-3 && (0.2..0.3).contains(&p.x), "on the line: {p:?}");
    // The drag moves it.
    rt.pointer_move(x, y - 40.0);
    rt.frame(1.0 / 60.0);
    rt.pointer_up(x, y - 40.0);
    settle(&mut rt, "added point dragged", idle);
    let c = curve_of(&rt, &master);
    assert_eq!(c.points.len(), 3, "{:?}", c.points);
    assert!(c.points[2].y > c.points[2].x + 0.1, "dragged up: {:?}", c.points);

    // A tap on the line keeps the point it added, where it was.
    let (x, y) = at(gr, 0.8, curve_of(&rt, &master).eval(0.8, false));
    rt.frame(1.0);
    rt.pointer_down(x, y);
    rt.pointer_up(x, y);
    settle(&mut rt, "tap on the line", idle);
    assert_eq!(curve_of(&rt, &master).points.len(), 4);

    // A moved default endpoint goes back on a double-tap; another interior point goes.
    let moved = Curve {
        points: vec![Pt::new(0.0, 0.3), Pt::new(1.0, 1.0), Pt::new(0.5, 0.75)],
    };
    rt.update(|s, _| set_param_value(s, id, &master, ParamValue::Curve(moved), Quality::Final));
    settle(&mut rt, "moved endpoint", idle);
    double_tap(&mut rt, at(gr, 0.0, 0.3));
    let c = curve_of(&rt, &master);
    assert_eq!(c.points, vec![Pt::new(0.0, 0.0), Pt::new(1.0, 1.0), Pt::new(0.5, 0.75)]);
    double_tap(&mut rt, at(gr, 0.5, 0.75));
    assert_eq!(curve_of(&rt, &master).points, Curve::identity().points);

    // A hue curve's default seam point goes back to its flat default, with its twin.
    rt.update(|s, _| s.select_curve(id, "", 6)); // hue_hue
    rt.frame(0.0);
    let hue = [Seg::Key("hue_hue".into())];
    let raised = Curve {
        points: vec![Pt::new(0.0, 0.8), Pt::new(1.0, 0.8), Pt::new(0.5, 0.3)],
    };
    rt.update(|s, _| set_param_value(s, id, &hue, ParamValue::Curve(raised), Quality::Final));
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
    rt.update(|s, _| add_tool(s, &ToolId::new("builtin.tone_curve")));
    settle(&mut rt, "tone_curve added", idle);
    let id = rt.state.selected.unwrap();
    rt.frame(0.0);

    // All 9 curves in `builtin.tone_curve` appear as schema-driven tabs, with ONLY 1 graph mounted.
    for i in 0..9 {
        assert!(
            rt.find(&widgets::curve_tab_key(id, &[], i)).is_some(),
            "curve tab {i} visible"
        );
    }
    let graphs_at_start = rt
        .elements()
        .into_iter()
        .filter(|e| e.key.as_deref().is_some_and(|k| k.ends_with("-graph")))
        .count();
    assert_eq!(graphs_at_start, 1, "only one curve editor shown at a time");

    // Tapping a visible tab (`red`, index 1) switches to Red curve.
    tap(&mut rt, &widgets::curve_tab_key(id, &[], 1));
    rt.frame(0.0);
    let red_path = [Seg::Key("red".into())];
    assert!(
        rt.find(&format!("{}-graph", param_key(id, &red_path)))
            .is_some(),
        "Red graph shown after tapping R tab"
    );

    // Select a periodic hue curve (`hue_sat`, index 7): mounts OKLCH hue strip underneath.
    rt.update(|s, _| s.select_curve(id, "", 7));
    rt.frame(0.0);
    let hs_path = [Seg::Key("hue_sat".into())];
    assert!(
        rt.find(&format!("{}-graph", param_key(id, &hs_path)))
            .is_some(),
        "Hue vs Sat graph shown"
    );
    assert!(
        rt.find(&format!("{}-hue-strip", param_key(id, &hs_path)))
            .is_some(),
        "periodic hue curve draws hue gradient strip underneath"
    );

    // Close and reopen the panel -> remembers Hue vs Sat selection per instance.
    close_panel(&mut rt);
    rt.frame(0.0);
    // Its cell is past the right edge: scroll the tool row to its end first.
    let (tx, ty) = rt.find("tools").expect("tool row");
    rt.wheel_xy(tx, ty, -1000.0, 0.0);
    rt.frame(1.0);
    tap(&mut rt, "tool-builtin.tone_curve");
    rt.frame(0.0);
    assert!(
        rt.find(&format!("{}-graph", param_key(id, &hs_path)))
            .is_some(),
        "curve tab selection remembered per instance"
    );

    // Schema-driven check: a synthetic tool with 3 curves automatically renders 3 tabs.
    let spec_curve = |k: &str, periodic: bool| ParamSpec {
        key: k.into(),
        label: k.into(),
        kind: ParamKind::Curve {
            default: Curve::identity(),
            periodic,
        },
        group: None,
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
    let eng = engine_with(vec![custom]);
    let cid = InstanceId(9);
    let rec = record_with(cid, "test.custom_curves");
    let app_spec = AppSpec {
        init: State::new::<PhoneTest>,
        view: |s: &State, cx: &mut Cx<State>| {
            let k = Kit::neutral(true);
            let eng = s.engine.as_ref().unwrap();
            tool_panel(s, eng, InstanceId(9), &k, 350.0, cx.env().scale).whole()
        },
        setup: None,
        poll: None,
        ..phone_app()
    };
    let mut crt = App::new(app_spec).headless_runtime((390.0, 600.0), Env::new(true, 1.0));
    crt.update(|s, _| {
        s.engine = Some(eng);
        s.rec = Some(rec);
    });
    crt.frame(0.0);
    for i in 0..3 {
        assert!(crt.find(&widgets::curve_tab_key(cid, &[], i)).is_some());
    }
    assert!(crt.find(&widgets::curve_tab_key(cid, &[], 3)).is_none());
}

#[test]
fn hsl_panel_renders_color_swatches_gradient_sliders_and_remembers_band_selection() {
    let mut rt = opened();
    rt.update(|s, _| add_tool(s, &ToolId::new("builtin.hsl")));
    settle(&mut rt, "hsl added", idle);
    let id = rt.state.selected.unwrap();
    rt.frame(0.0);

    let parent = [Seg::Key("bands".into())];
    // 8 round colour swatch buttons (Red..Magenta) and one band's 3 sliders shown at a time.
    for i in 0..8 {
        assert!(
            rt.find(&widgets::band_swatch_key(id, &parent, i)).is_some(),
            "HSL swatch {i} visible"
        );
    }
    let band_name_key = format!("band-name-{}-bands", id.0);
    let name_text = |rt: &Runtime<State>| {
        rt.elements()
            .into_iter()
            .find(|e| e.key.as_deref() == Some(band_name_key.as_str()))
            .and_then(|e| e.text)
    };
    assert_eq!(name_text(&rt).as_deref(), Some("Red"));
    for f in ["hue", "sat", "lum"] {
        let p = [Seg::Key("bands".into()), Seg::Index(0), Seg::Key(f.into())];
        assert!(
            rt.find(&param_key(id, &p)).is_some(),
            "Red {f} slider visible"
        );
    }
    let green_hue = [
        Seg::Key("bands".into()),
        Seg::Index(3),
        Seg::Key("hue".into()),
    ];
    assert!(
        rt.find(&param_key(id, &green_hue)).is_none(),
        "only selected band's sliders are mounted"
    );

    // Select Green swatch (index 3): switches header to "Green", shows Green's Hue/Sat/Lum,
    // and edits Green's Hue cleanly.
    tap(&mut rt, &widgets::band_swatch_key(id, &parent, 3));
    rt.frame(0.0);
    assert_eq!(name_text(&rt).as_deref(), Some("Green"));
    assert!(rt.find(&param_key(id, &green_hue)).is_some());
    rt.update(|s, _| set_param(s, id, &green_hue, 12.0, Quality::Final));
    settle(&mut rt, "hsl green hue edit", idle);
    assert_eq!(current_scalar(&rt.state, id, &green_hue), Some(12.0));

    // Close and reopen HSL -> remembers Green selection per instance.
    close_panel(&mut rt);
    rt.frame(0.0);
    tap(&mut rt, "tool-builtin.hsl");
    rt.frame(0.0);
    assert_eq!(
        name_text(&rt).as_deref(),
        Some("Green"),
        "HSL band selection remembered per instance"
    );

    // Schema-driven check: synthetic List<Struct> with 3 bands automatically renders 3 swatches.
    let f = |k: &str, l: &str| ParamSpec {
        key: k.into(),
        label: l.into(),
        kind: ParamKind::Float {
            default: 0.0,
            min: -100.0,
            max: 100.0,
            soft: None,
            unit: Unit::None,
        },
        group: None,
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
            },
            group: None,
            hidden: false,
            gesture: true,
        }],
    );
    let eng = engine_with(vec![custom]);
    let cid = InstanceId(10);
    let rec = record_with(cid, "test.custom_bands");
    let app_spec = AppSpec {
        init: State::new::<PhoneTest>,
        view: |s: &State, cx: &mut Cx<State>| {
            let k = Kit::neutral(true);
            let eng = s.engine.as_ref().unwrap();
            tool_panel(s, eng, InstanceId(10), &k, 350.0, cx.env().scale).whole()
        },
        setup: None,
        poll: None,
        ..phone_app()
    };
    let mut brt = App::new(app_spec).headless_runtime((390.0, 600.0), Env::new(true, 1.0));
    brt.update(|s, _| {
        s.engine = Some(eng);
        s.rec = Some(rec);
    });
    brt.frame(0.0);
    let bp = [Seg::Key("tones".into())];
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
        group: None,
        hidden: false,
        gesture: true,
    };
    let custom = test_tool(
        "test.wide_curve_tabs",
        vec![spec_curve("long", "WWWWW"), spec_curve("short", "RGB")],
    );
    let eng = engine_with(vec![custom]);
    let cid = InstanceId(9);
    let mut rec = record_with(cid, "test.wide_curve_tabs");
    rec.find_mut(cid).unwrap().params = Params::default()
        .with(
            "long",
            ParamValue::Curve(Curve {
                points: vec![Pt::new(0.0, 0.1), Pt::new(1.0, 0.9)],
            }),
        )
        .with("short", ParamValue::Curve(Curve::identity()));
    let app_spec = AppSpec {
        init: State::new::<PhoneTest>,
        view: |s: &State, cx: &mut Cx<State>| {
            let k = Kit::neutral(true);
            let eng = s.engine.as_ref().unwrap();
            tool_panel(s, eng, InstanceId(9), &k, 350.0, cx.env().scale).whole()
        },
        setup: None,
        poll: None,
        ..phone_app()
    };
    let mut crt = App::new(app_spec).headless_runtime((390.0, 600.0), Env::new(true, 1.0));
    crt.update(|s, _| {
        s.engine = Some(eng);
        s.rec = Some(rec);
    });
    crt.frame(0.0);
    let rect_of = |k: String| {
        crt.elements()
            .into_iter()
            .find(|e| e.key.as_deref() == Some(k.as_str()))
            .unwrap_or_else(|| panic!("no element {k}"))
            .rect
    };
    let tab = rect_of(widgets::curve_tab_key(cid, &[], 0));
    let dot = rect_of(widgets::curve_modified_key(cid, &[], 0));
    assert!(tab[2] > 48.5, "wide label must grow the tab: {tab:?}");
    assert!(
        (dot[0] - (tab[0] + tab[2] - 10.0)).abs() < 1.0 && (dot[1] - (tab[1] + 5.0)).abs() < 1.0,
        "modified dot must sit 5 pt from the tab's top-right, not at a fixed x: dot {dot:?} tab {tab:?}"
    );
    assert!(
        crt.find(&widgets::curve_modified_key(cid, &[], 1))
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
            soft: None,
            unit: Unit::None,
        },
        group: None,
        hidden: false,
        gesture: true,
    };
    let boolean = ParamSpec {
        key: "enabled".into(),
        label: "Enabled".into(),
        kind: ParamKind::Bool { default: true },
        group: None,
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
        },
        group: None,
        hidden: false,
        gesture: true,
    };
    let custom = test_tool("test.mixed_bands", vec![list]);
    let eng = engine_with(vec![custom]);
    let cid = InstanceId(9);
    let mut rec = record_with(cid, "test.mixed_bands");
    let item = |hue: f32, enabled: bool| {
        ParamValue::Struct(std::collections::BTreeMap::from([
            ("hue".to_string(), ParamValue::Float(hue)),
            ("enabled".to_string(), ParamValue::Bool(enabled)),
        ]))
    };
    rec.find_mut(cid).unwrap().params = Params::default().with(
        "items",
        ParamValue::List(vec![item(0.1, true), item(0.2, false)]),
    );

    let app_spec = AppSpec {
        init: State::new::<PhoneTest>,
        view: |s: &State, cx: &mut Cx<State>| {
            let k = Kit::neutral(true);
            let eng = s.engine.as_ref().unwrap();
            tool_panel(s, eng, InstanceId(9), &k, 350.0, cx.env().scale).whole()
        },
        setup: None,
        poll: None,
        ..phone_app()
    };
    let mut crt = App::new(app_spec).headless_runtime((390.0, 900.0), Env::new(true, 1.0));
    crt.update(|s, _| {
        s.engine = Some(eng);
        s.rec = Some(rec);
    });
    crt.frame(0.0);

    // Not the HSL colour-band UI (a bool field would silently disappear there).
    assert!(
        crt.find(&widgets::band_swatch_key(
            cid,
            &[Seg::Key("items".into())],
            0
        ))
        .is_none(),
        "non-float list struct must not use colour-band swatches"
    );
    // The generic editor renders every field of every item.
    for i in 0..2 {
        for (field, key) in [("hue", "hue"), ("enabled", "enabled")] {
            let p = [
                Seg::Key("items".into()),
                Seg::Index(i),
                Seg::Key(key.into()),
            ];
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
    rt.update(|s, _| add_tool(s, &ToolId::new("builtin.channel_mixer")));
    settle(&mut rt, "channel mixer added", idle);
    let id = rt.state.selected.expect("channel mixer selected");
    let mat_path = [Seg::Key("matrix".into())];
    let modified = Mat3([[1.4, 0.2, 0.0], [0.0, 0.6, 0.0], [0.0, 0.0, 1.0]]);
    rt.update(|s, _| {
        set_param_value(
            s,
            id,
            &mat_path,
            ParamValue::Matrix3(modified),
            Quality::Final,
        );
    });
    settle(&mut rt, "matrix edited", idle);
    rt.frame(1.0);

    // Double-tap cell [1][1] (comp 4) with 18 pt finger offset (> 4 pt CLICK_SLOP):
    // must reset ONLY [1][1] to 1.0 while keeping [0][0] == 1.4 and [0][1] == 0.2.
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

    // Dragging cell [0][0] followed immediately by a single tap must NOT reset it.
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
    // 0.01 a point, all 25 since the press.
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

    // A wheel's Saturation shows a percent of a 0..1 value: typed percent converts back.
    rt.update(|s, _| add_tool(s, &ToolId::new("builtin.color_grading")));
    settle(&mut rt, "color grading", idle);
    let cg = rt.state.selected.expect("color grading");
    let sat = [Seg::Key("shadows".into()), Seg::Comp(1)];
    tap(&mut rt, &format!("{}-value", param_key(cg, &sat)));
    assert_eq!(rt.state.value_text.text, "0");
    type_value(&mut rt, "140");
    assert!(
        value_entry::check(&rt.state, rt.state.value_entry.as_ref().unwrap(), "140")
            .is_err_and(|e| e == "Must be between 0 and 100%")
    );
    type_value(&mut rt, "40%");
    tap(&mut rt, "value-entry-ok");
    settle(&mut rt, "typed saturation", idle);
    let got = current_scalar(&rt.state, cg, &sat).unwrap();
    assert!((got - 0.4).abs() < 1e-6, "40% is 0.4, got {got}");

    // Int controls take whole numbers only.
    let whole = value_entry::ValueField {
        id: cg,
        path: sat.to_vec(),
        label: "Saturation".into(),
        range: (0.0, 1.0),
        units: value_entry::Units::PERCENT_OF_ONE,
        whole: true,
    };
    assert_eq!(
        value_entry::check(&rt.state, &whole, "12.5").unwrap_err(),
        "Enter a whole number"
    );

    // A matrix cell: a single tap (no second tap within the double-tap window) opens the
    // dialog for that coefficient; the double-tap reset still works as before.
    rt.update(|s, _| add_tool(s, &ToolId::new("builtin.channel_mixer")));
    settle(&mut rt, "channel mixer", idle);
    let cm = rt.state.selected.expect("channel mixer");
    let mat = [Seg::Key("matrix".into())];
    let cell = format!("{}-1", param_key(cm, &mat));
    tap(&mut rt, &cell);
    assert!(
        rt.state.value_entry.is_none(),
        "the dialog waits out the double-tap window"
    );
    rt.frame(0.5);
    rt.frame(1.0 / 60.0);
    let field = rt.state.value_entry.clone().expect("matrix cell dialog");
    assert_eq!(field.label, "Red from green");
    assert_eq!(rt.state.value_text.text, "0");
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

/// Asserts that every mounted slider's value ends at its track's right edge, on its name's
/// centre line, with the name starting at the track's left edge. Returns how many it checked.
fn check_slider_heads(rt: &Runtime<State>) -> usize {
    let els = rt.elements();
    let mut checked = 0;
    for value in els.iter().filter(|e| !e.exiting) {
        let Some(key) = value.key.as_deref().and_then(|k| k.strip_suffix("-value")) else {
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
        // The thumb sits on the track's centre line, 26 dp under the name's.
        assert!(
            (centre(track)
                - centre(name_rect)
                - (widgets::CONTROL_LABEL_H + widgets::SLIDER_TRACK_H) * 0.5)
                .abs()
                < 0.5,
            "{key}: track {track:?} under {name_rect:?}"
        );
        checked += 1;
    }
    checked
}

#[test]
fn slider_values_share_the_right_edge_and_the_names_line() {
    let mut rt = opened();
    // Plain sliders, short ("22") and long ("+0.35 EV") values.
    rt.update(|s, _| add_tool(s, &ToolId::new("builtin.tone")));
    let id = rt.state.selected.unwrap();
    let tone = |k: &str| [Seg::Key("tone".into()), Seg::Key(k.into())];
    rt.update(|s, _| {
        set_param(s, id, &tone("exposure"), 0.35, Quality::Final);
        set_param(s, id, &tone("contrast"), 22.0, Quality::Final);
    });
    settle(&mut rt, "tone", idle);
    rt.frame(0.5);
    // Tone's six sliders and Levels' two.
    assert_eq!(check_slider_heads(&rt), 8);
    // Percent and wheel sliders, then gradient tracks.
    rt.update(|s, _| add_tool(s, &ToolId::new("builtin.color_grading")));
    settle(&mut rt, "color grading", idle);
    rt.frame(0.5);
    // Hue, Saturation, Luminance, Balance.
    assert_eq!(check_slider_heads(&rt), 4);
    rt.update(|s, _| add_tool(s, &ToolId::new("builtin.hsl")));
    settle(&mut rt, "hsl", idle);
    rt.frame(0.5);
    assert_eq!(check_slider_heads(&rt), 3);
}

#[test]
fn taps_between_adjacent_sliders_reach_the_right_control() {
    let mut rt = opened();
    rt.update(|s, _| add_tool(s, &ToolId::new("builtin.tone")));
    let id = rt.state.selected.unwrap();
    let exposure = [Seg::Key("tone".into()), Seg::Key("exposure".into())];
    let contrast = [Seg::Key("tone".into()), Seg::Key("contrast".into())];
    // Both thumbs at the right end, under the value labels.
    rt.update(|s, _| {
        set_param(s, id, &exposure, 5.0, Quality::Final);
        set_param(s, id, &contrast, 100.0, Quality::Final);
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
    // One tap, far enough in time from the last that no pair makes a double-tap.
    let tap_at = |rt: &mut Runtime<State>, x: f32, y: f32| {
        rt.frame(1.0);
        rt.pointer_down(x, y);
        rt.pointer_up(x, y);
        rt.frame(1.0 / 60.0);
    };

    // Value labels win over both neighbouring tracks, even under a thumb, edge to edge.
    for (path, name) in [(&exposure, "Exposure"), (&contrast, "Contrast")] {
        let label = element_rect(&rt, &format!("{}-value", param_key(id, path)));
        assert!((label[3] - widgets::VALUE_HIT_H).abs() < 0.1, "{label:?}");
        for dy in [1.0, label[3] * 0.5, label[3] - 1.0] {
            tap_at(&mut rt, thumb_x, label[1] + dy);
            let field = rt.state.value_entry.clone().unwrap_or_else(|| {
                panic!("{name}: a tap {dy} into its value label opens the dialog")
            });
            assert_eq!(field.label, name);
            assert_eq!(values(&rt), (5.0, 100.0));
            rt.update(|s, _| s.value_entry = None);
        }
    }

    // A thumb's visible part is never covered by a label: double-tapping its edges resets it.
    for dy in [-9.0, 9.0] {
        rt.update(|s, _| set_param(s, id, &exposure, 5.0, Quality::Final));
        rt.frame(1.0);
        for _ in 0..2 {
            rt.pointer_down(thumb_x, mid + dy);
            rt.pointer_up(thumb_x, mid + dy);
            rt.frame(1.0 / 60.0);
        }
        assert!(rt.state.value_entry.is_none());
        assert_eq!(
            values(&rt),
            (0.0, 100.0),
            "double-tap {dy} off the thumb's centre"
        );
    }

    // Off the thumb, the track zone steps its own slider...
    let left_x = track[0] + 30.0;
    for (n, dy) in [-15.0, 15.0].into_iter().enumerate() {
        tap_at(&mut rt, left_x, mid + dy);
        let (e, c) = values(&rt);
        assert!(
            (e + 0.1 * (n + 1) as f32).abs() < 1e-4 && c == 100.0,
            "{dy}: {e} {c}"
        );
    }
    // ...but the overhang over either name line does nothing, for taps and drags.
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
    assert!(rt.state.value_entry.is_none());

    // The thumb itself drags from its whole 48 dp, over the name lines too.
    for dy in [-22.0, 22.0] {
        rt.update(|s, _| set_param(s, id, &exposure, 0.0, Quality::Final));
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
    rt.update(|s, _| add_tool(s, &ToolId::new("builtin.geometry")));
    settle(&mut rt, "geometry added", idle);
    let id = rt.state.selected.expect("geometry selected");
    let constrain_path = [Seg::Key("geometry".into()), Seg::Key("constrain".into())];
    let toggle_key = param_key(id, &constrain_path);

    // Crop & Rotate is the initial tab: Constrain crop switch must NOT appear here.
    rt.frame(1.0 / 60.0);
    assert!(
        rt.find(&toggle_key).is_none(),
        "Constrain switch must not appear on Crop & Rotate"
    );
    assert!(
        !texts(&rt).iter().any(|t| t == "Constrain crop"),
        "Crop & Rotate has no Constrain crop switch"
    );

    // Geometry tab: Constrain crop switch appears here and defaults to ON.
    tap(&mut rt, &format!("tab-{}-geometry", id.0));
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
    rt.update(|s, _| add_tool(s, &ToolId::new("builtin.geometry")));
    settle(&mut rt, "geometry added", idle);
    let id = rt.state.selected.expect("geometry selected");
    let aspect_path = [Seg::Key("crop".into()), Seg::Key("aspect".into())];
    let orient_path = [Seg::Key("crop".into()), Seg::Key("orientation".into())];
    let aspect_base = param_key(id, &aspect_path);
    let orient_base = param_key(id, &orient_path);

    rt.frame(1.0 / 60.0);

    // Accessibility: grid is radio-group, cells are radio-button with "Aspect <name>" labels.
    fn find_a11y<'a>(v: &'a serde_json::Value, key: &str) -> Option<&'a serde_json::Value> {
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

    let (grid_role, grid_label, _) = a11y_node(&rt, &format!("{aspect_base}-grid"));
    assert_eq!(grid_role, "radio-group");
    assert_eq!(grid_label.as_deref(), Some("Aspect"));

    let (og_role, og_label, _) = a11y_node(&rt, &format!("{orient_base}-group"));
    assert_eq!(og_role, "radio-group");
    assert_eq!(og_label.as_deref(), Some("Orientation"));

    // All 8 aspect cells fit inside a 320 dp viewport without horizontal overflow, in 2 rows of 4.
    let expected_labels = [
        "Original", "Free", "1:1", "4:5", "5:7", "3:4", "2:3", "9:16",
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
    // 4×2 grid: row 0 (0..4) shares y, row 1 (4..8) sits below row 0.
    assert!((rects[0][1] - rects[3][1]).abs() < 1.0);
    assert!(rects[4][1] > rects[0][1] + rects[0][3] - 1.0);

    // Orientation defaults to Auto (0) and fits inside 320 dp.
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

    // Tapping "4:5" (index 3) selects it; tapping "Portrait" (index 2) updates orientation.
    tap(&mut rt, &format!("{aspect_base}-3"));
    settle(&mut rt, "aspect 4:5", idle);
    assert_eq!(
        rt.state
            .find_instance(id)
            .unwrap()
            .params
            .get_at_as::<usize>("crop.aspect"),
        Some(3)
    );
    let (_, _, st3) = a11y_node(&rt, &format!("{aspect_base}-3"));
    assert!(st3.contains(&"checked".to_string()), "{st3:?}");

    tap(&mut rt, &format!("{orient_base}-2"));
    settle(&mut rt, "orientation portrait", idle);
    assert_eq!(
        rt.state
            .find_instance(id)
            .unwrap()
            .params
            .get_at_as::<usize>("crop.orientation"),
        Some(2)
    );
    let (_, _, stp) = a11y_node(&rt, &format!("{orient_base}-2"));
    assert!(stp.contains(&"checked".to_string()), "{stp:?}");

    // Drawn box proportions flip between Landscape and Portrait for non-square ratios.
    let land = prism_tools::geometry_target_aspect(3, 1, [320.0, 200.0]);
    let port = prism_tools::geometry_target_aspect(3, 2, [320.0, 200.0]);
    let (lw, lh) = widgets::aspect_box_dims(land, true, 20.0);
    let (pw, ph) = widgets::aspect_box_dims(port, false, 20.0);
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
            soft: None,
            unit: Unit::None,
        },
        group: None,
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
                group: None,
                hidden: false,
                gesture: true,
            },
        ],
    );
    let eng = engine_with(vec![custom]);
    let cid = InstanceId(11);
    let rec = record_with(cid, "test.hidden_ui");
    let app_spec = AppSpec {
        init: State::new::<PhoneTest>,
        view: |s: &State, cx: &mut Cx<State>| {
            let k = Kit::neutral(true);
            let eng = s.engine.as_ref().unwrap();
            tool_panel(s, eng, InstanceId(11), &k, 350.0, cx.env().scale).whole()
        },
        setup: None,
        poll: None,
        ..phone_app()
    };
    let mut rt = App::new(app_spec).headless_runtime((390.0, 600.0), Env::new(true, 1.0));
    rt.update(|s, _| {
        s.engine = Some(eng);
        s.rec = Some(rec);
    });
    rt.frame(0.0);

    assert!(
        rt.find(&param_key(cid, &[Seg::Key("visible_top".into())]))
            .is_some()
    );
    assert!(
        rt.find(&param_key(cid, &[Seg::Key("hidden_top".into())]))
            .is_none()
    );
    assert!(
        rt.find(&param_key(
            cid,
            &[Seg::Key("grp".into()), Seg::Key("shown_field".into())]
        ))
        .is_some()
    );
    assert!(
        rt.find(&param_key(
            cid,
            &[Seg::Key("grp".into()), Seg::Key("hidden_field".into())]
        ))
        .is_none()
    );
}

/// Constrain crop switches off on the Geometry tab without touching a slider; Crop &
/// Rotate then straightens without zooming, and a later Geometry edit leaves it off.
#[test]
fn constrain_switches_off_before_any_geometry_edit_and_stays_off() {
    let mut rt = opened();
    let id = open_geometry_tab(&mut rt);
    let toggle = param_key(id, &[Seg::Key("geometry".into()), Seg::Key("constrain".into())]);
    assert!(switch_on(&mut rt, &toggle), "on by default");
    tap(&mut rt, &toggle);
    settle(&mut rt, "off", idle);
    assert!(!switch_on(&mut rt, &toggle));
    rt.update(|s, _| {
        let straighten = [Seg::Key("crop".into()), Seg::Key("straighten".into())];
        set_param(s, id, &straighten, 10.0, Quality::Final);
    });
    settle(&mut rt, "straighten", idle);
    let scale = |rt: &Runtime<State>| {
        rt.state
            .find_instance(id)
            .unwrap()
            .params
            .get_at_as::<f32>("geometry.scale")
            .unwrap()
    };
    assert_eq!(scale(&rt), 100.0, "straighten leaves empty corners");
    let vertical = [Seg::Key("geometry".into()), Seg::Key("vertical".into())];
    reveal_in_panel(&mut rt, &param_key(id, &vertical));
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
    let p = &rt.state.find_instance(id).unwrap().params;
    assert_ne!(p.get_at_as::<f32>("geometry.vertical"), Some(0.0), "Vertical moved");
    assert_eq!(p.get_at_as::<bool>("geometry.constrain"), Some(false));
    assert_eq!(scale(&rt), 100.0);
    assert!(!switch_on(&mut rt, &toggle), "still off");
}

/// Color Grading's wheel group and Tone Curve's curve group show whole, without scrolling, in a
/// panel capped at a third of the window, with every touch target at least 48 points.
#[test]
fn wheel_and_curve_groups_fit_a_third_of_phone_windows() {
    for size in [(390.0, 844.0), (360.0, 640.0), (320.0, 700.0)] {
        let mut rt = opened_at(size);
        let cap = (size.1 / 3.0).floor() + 0.5;
        let inside = |rt: &Runtime<State>, what: &str, top: f32, bottom: f32| {
            let shell = element_rect(rt, "panel-shell");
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

        tap(&mut rt, "tool-builtin.color_grading");
        settle_frames(&mut rt);
        let id = open_id(&rt);
        for i in 0..4 {
            let r = target(&rt, &widgets::wheel_swatch_key(id, &[], i));
            inside(&rt, "a swatch", r[1], r[1] + r[3]);
        }
        let shadows = [Seg::Key("shadows".into())];
        let disc = element_rect(&rt, &format!("{}-disc", param_key(id, &shadows)));
        inside(&rt, "the disc", disc[1], disc[1] + disc[3]);
        for c in 0..3 {
            let mut path = shadows.to_vec();
            path.push(Seg::Comp(c));
            let key = param_key(id, &path);
            let r = target(&rt, &key);
            // The control's hit area overhangs its row; its thumb (centred) must show.
            let mid = r[1] + r[3] * 0.5;
            let knob = widgets::SLIDER_KNOB_D * 0.5;
            inside(&rt, &key, mid - knob, mid + knob);
            let label = element_rect(&rt, &format!("{key}-value"));
            inside(
                &rt,
                "a value label",
                label[1] + 2.0,
                label[1] + label[3] - 2.0,
            );
        }
        close_panel(&mut rt);

        tap(&mut rt, "tool-builtin.tone_curve");
        settle_frames(&mut rt);
        let id = open_id(&rt);
        let r = target(&rt, &widgets::curve_tab_key(id, &[], 0));
        inside(&rt, "a curve tab", r[1], r[1] + r[3]);
        let graph = element_rect(
            &rt,
            &format!("{}-graph", param_key(id, &[Seg::Key("master".into())])),
        );
        assert!(graph[3] >= 79.5, "{size:?}: graph {graph:?}");
        inside(&rt, "the graph", graph[1], graph[1] + graph[3]);
        close_panel(&mut rt);
    }
}

/// The keys of tool `id`'s shown slider parameters (Float, Int and Angle, in structs too), in
/// panel order.
fn slider_keys(s: &State, id: InstanceId) -> Vec<String> {
    fn walk(id: InstanceId, specs: &[ParamSpec], path: &[Seg], out: &mut Vec<String>) {
        for p in specs.iter().filter(|p| !p.hidden) {
            let mut at = path.to_vec();
            at.push(Seg::Key(p.key.clone()));
            match &p.kind {
                ParamKind::Float { .. } | ParamKind::Int { .. } | ParamKind::Angle { .. } => {
                    out.push(param_key(id, &at))
                }
                ParamKind::Struct { fields } => walk(id, fields, &at, out),
                _ => {}
            }
        }
    }
    let inst = s.find_instance(id).unwrap();
    let def = s
        .engine
        .as_ref()
        .unwrap()
        .registry()
        .tool(&inst.tool)
        .unwrap();
    let mut out = Vec::new();
    walk(id, &def.params, &[], &mut out);
    out
}

/// Plain slider panels are as tall as their rows, up to a third of the window; slider rows pack
/// to fit when that makes them fit whole, else the panel scrolls full-size rows. Tone stays at
/// `PANEL_H` and scrolls (accepted: its sections aren't modelled and it has too many rows).
#[test]
fn plain_panels_size_to_their_rows_and_pack_sliders_to_fit() {
    for size in [(390.0, 844.0), (360.0, 640.0), (320.0, 700.0)] {
        let mut rt = opened_at(size);
        let cap = (size.1 / 3.0).floor();
        for tool in ["builtin.vignette", "builtin.white_balance", "builtin.tone"] {
            rt.update(|s, _| add_tool(s, &ToolId::new(tool)));
            settle_frames(&mut rt);
            let PanelView::Tool(id) = panel_view(&rt.state) else {
                panic!("{tool}: {:?}", panel_view(&rt.state));
            };
            let content = format!("panel-tool-{}", id.0);
            let keys = slider_keys(&rt.state, id);
            let fits = panel_fits(&rt, &content, &keys, cap);
            assert_eq!(fits, tool != "builtin.tone", "{size:?}: {tool}");
        }
    }
}

fn settle_frames(rt: &mut Runtime<State>) {
    for _ in 0..40 {
        rt.frame(1.0 / 60.0);
    }
}

/// Hiding, showing or deleting a guide applies at once, together with any unapplied
/// guides.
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
    assert!(rt.state.guides_pending.is_none());
    assert!(rt.find(&done_key(id)).is_none());

    sketch_guide_from(&mut rt, id, 0.4, 0.42);
    settle(&mut rt, "third sketched", idle);
    tap(&mut rt, "guide-delete-0");
    settle(&mut rt, "deleted", idle);
    let g = guides_of(&rt, id);
    assert_eq!(g.len(), 2, "delete applies the pending guide too");
    assert!(rt.state.guides_pending.is_none());
}
