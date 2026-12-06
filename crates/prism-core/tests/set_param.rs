//! CPU-only tests for the single-value write path: `ToolDef::apply_param` (which
//! `Engine::set_param` runs for instances in a record) and the `on_change` callback.

use prism_core::geom::{Mat3, Pt, Rect};
use prism_core::params::{
    BezierPath, ColorRamp, Curve, ParamError, ParamKind, ParamPath, ParamSpec, ParamValue, Params,
    PathPoint, RangeVal, Stroke, StrokePoint, WheelVal,
};
use prism_core::tool::{
    Callbacks, Ctx, Icon, InputKind, OnChangeFn, Placement, ToolDef, ToolKind, ToolOutput,
};
use prism_core::{Size, ToolId};
use std::sync::{Arc, Mutex};

fn spec(key: &str, kind: ParamKind) -> ParamSpec {
    ParamSpec {
        key: key.into(),
        label: key.into(),
        kind,
        group: None,
        hidden: false,
        gesture: true,
    }
}

fn float(default: f32, min: f32, max: f32) -> ParamKind {
    ParamKind::Float {
        default,
        min,
        max,
        soft: None,
        unit: Default::default(),
    }
}

/// `a` (-10..10), `b` (0..100), `mode` (3 options), `group.{x, y}` (-1..1), `list` of floats.
fn tool(on_change: Option<OnChangeFn>) -> ToolDef {
    ToolDef {
        id: ToolId::new("test.linked"),
        version: 1,
        name: "Linked".into(),
        icon: Icon::Svg("<svg/>".into()),
        input: InputKind::Rgb,
        output: ToolOutput::Image,
        placement: Placement::Middle,
        category: None,
        gesture: true,
        advisories: vec![],
        identity_at_default: false,
        option_icons: Default::default(),
        icon_from: None,
        params: vec![
            spec("a", float(0.0, -10.0, 10.0)),
            spec("b", float(0.0, 0.0, 100.0)),
            spec(
                "mode",
                ParamKind::Enum {
                    default: 0,
                    options: vec!["one".into(), "two".into(), "three".into()],
                    icons: Vec::new(),
                },
            ),
            spec(
                "group",
                ParamKind::Struct {
                    fields: vec![
                        spec("x", float(0.0, -1.0, 1.0)),
                        spec("y", float(0.0, -1.0, 1.0)),
                    ],
                },
            ),
            spec(
                "list",
                ParamKind::List {
                    item: Box::new(float(0.0, 0.0, 1.0)),
                    default_len: 2,
                },
            ),
        ],
        kind: ToolKind::Pixel {
            wgsl: "fn apply(px: vec4f, ctx: PixelCtx, p: Params) -> vec4f { return px; }".into(),
            reads_image: false,
        },
        callbacks: Callbacks {
            on_change,
            ..Default::default()
        },
    }
}

/// One parameter of every compound kind that carries floats, plus an integer at the edge of
/// f32's exact range.
fn compound_tool() -> ToolDef {
    let mut def = tool(None);
    def.id = ToolId::new("test.compound");
    def.params = vec![
        spec(
            "point",
            ParamKind::Point {
                default: Pt::new(0.0, 0.0),
            },
        ),
        spec(
            "rect",
            ParamKind::Rect {
                default: Rect::new(Pt::new(0.0, 0.0), Pt::new(1.0, 1.0)),
            },
        ),
        spec(
            "color",
            ParamKind::Color {
                default: [0.0; 3],
                picker: false,
            },
        ),
        spec(
            "wheel",
            ParamKind::Wheel {
                default: WheelVal::default(),
            },
        ),
        spec(
            "range",
            ParamKind::Range {
                default: RangeVal {
                    lo: 0.0,
                    hi: 1.0,
                    feather: 0.1,
                },
            },
        ),
        spec(
            "curve",
            ParamKind::Curve {
                default: Curve::identity(),
                periodic: false,
            },
        ),
        spec(
            "gradient",
            ParamKind::Gradient {
                default: ColorRamp::default(),
            },
        ),
        spec(
            "matrix",
            ParamKind::Matrix3 {
                default: Mat3::IDENTITY,
            },
        ),
        spec("path", ParamKind::Path),
        spec("strokes", ParamKind::Strokes),
        spec(
            "count",
            ParamKind::Int {
                default: 0,
                min: 0,
                max: 16_777_216,
            },
        ),
    ];
    def
}

fn ctx() -> Ctx {
    Ctx::new(
        1.0,
        Size::new(64, 48),
        Rect::new(Pt::new(0.0, 0.0), Pt::new(1.0, 0.75)),
    )
}

fn path(s: &str) -> ParamPath {
    ParamPath::parse(s)
}

#[test]
fn param_paths_parse_and_print_in_dotted_form() {
    let p = path("bands.3.sat");
    assert_eq!(p.to_string(), "bands.3.sat");
    assert!(p.is("bands.3.sat") && p.is_under("bands") && !p.is_under("band"));
    // A numeric first segment is still a key (top-level keys are names).
    assert_eq!(path("0").0, vec![prism_core::PathSeg::Key("0".into())]);
}

#[test]
fn apply_param_validates_against_the_schema() {
    let def = tool(None);
    let mut p = def.default_params();
    let before = p.clone();
    let err = |path_s: &str, v: ParamValue| {
        def.apply_param(&mut p.clone(), &ctx(), &path(path_s), v)
            .unwrap_err()
    };
    assert!(matches!(
        err("nope", ParamValue::Float(1.0)),
        ParamError::UnknownPath(_)
    ));
    assert!(matches!(
        err("group.z", ParamValue::Float(0.0)),
        ParamError::UnknownPath(_)
    ));
    assert!(matches!(
        err("a", ParamValue::Bool(true)),
        ParamError::WrongKind { .. }
    ));
    assert!(matches!(
        err("mode", ParamValue::Enum(3)),
        ParamError::WrongKind { .. }
    ));
    assert!(matches!(
        err("a", ParamValue::Float(10.5)),
        ParamError::OutOfRange {
            min: -10.0,
            max: 10.0,
            ..
        }
    ));
    assert!(matches!(
        err("a", ParamValue::Float(f32::NAN)),
        ParamError::NotFinite { .. }
    ));
    assert!(matches!(
        err("group.y", ParamValue::Float(-2.0)),
        ParamError::OutOfRange { .. }
    ));
    assert!(matches!(
        err("list.1", ParamValue::Float(2.0)),
        ParamError::OutOfRange { .. }
    ));
    // A whole struct is checked field by field.
    let bad_group = ParamValue::Struct(
        [("x", 0.5f32), ("y", 5.0)]
            .into_iter()
            .map(|(k, v)| (k.to_string(), ParamValue::Float(v)))
            .collect(),
    );
    assert!(
        matches!(err("group", bad_group), ParamError::OutOfRange { path, .. } if path == "group.y")
    );
    // Failed writes leave the params alone; good ones land at the path, range ends included.
    def.apply_param(&mut p, &ctx(), &path("a"), ParamValue::Float(-10.0))
        .unwrap();
    def.apply_param(&mut p, &ctx(), &path("list.1"), ParamValue::Float(1.0))
        .unwrap();
    assert_eq!(p.get_at_as::<f32>("a"), Some(-10.0));
    assert_eq!(p.get_at_as::<f32>("list.1"), Some(1.0));
    assert_eq!(p.get_at("b"), before.get_at("b"));
}

#[test]
fn partial_struct_values_fail_without_panicking() {
    let def = tool(None);
    let mut p = def.default_params();
    let before = p.clone();
    // A struct value missing one of the kind's declared fields is an error, not a panic.
    let partial = ParamValue::Struct(
        [("x", 0.5f32)]
            .into_iter()
            .map(|(k, v)| (k.to_string(), ParamValue::Float(v)))
            .collect(),
    );
    let err = def
        .apply_param(&mut p, &ctx(), &path("group"), partial)
        .unwrap_err();
    assert!(
        matches!(err, ParamError::MissingField { ref path } if path == "group.y"),
        "{err:?}"
    );
    assert_eq!(p, before, "a failed write changes nothing");

    // An on_change that removes a field is caught the same way and rolled back.
    let bad = tool(Some(Arc::new(|p: &mut Params, _: &Ctx, _: &ParamPath| {
        if let Some(ParamValue::Struct(m)) = p.0.get_mut("group") {
            m.remove("y");
        }
    })));
    let mut p = bad.default_params();
    let before = p.clone();
    let err = bad
        .apply_param(&mut p, &ctx(), &path("a"), ParamValue::Float(1.0))
        .unwrap_err();
    assert!(
        matches!(err, ParamError::Callback { ref at, .. } if at == "group.y"),
        "{err:?}"
    );
    assert_eq!(p, before, "a bad on_change leaves params unchanged");
}

#[test]
fn compound_float_values_must_be_finite() {
    let def = compound_tool();
    let nan = f32::NAN;
    let p = Pt::new(nan, 0.0);
    let mut bad = vec![
        ("point", ParamValue::Point(p)),
        ("rect", ParamValue::Rect(Rect::new(p, Pt::new(1.0, 1.0)))),
        ("color", ParamValue::Color([0.0, nan, 0.0])),
        (
            "wheel",
            ParamValue::Wheel(WheelVal {
                hue: nan,
                ..WheelVal::default()
            }),
        ),
        (
            "range",
            ParamValue::Range(RangeVal {
                lo: 0.0,
                hi: 1.0,
                feather: nan,
            }),
        ),
        (
            "curve",
            ParamValue::Curve(Curve {
                points: vec![Pt::new(0.0, 0.0), p],
            }),
        ),
        (
            "gradient",
            ParamValue::Gradient(ColorRamp {
                stops: vec![prism_core::params::RampStop {
                    pos: nan,
                    color: [0.0; 3],
                }],
            }),
        ),
        (
            "matrix",
            ParamValue::Matrix3(Mat3([
                [f64::NAN, 0.0, 0.0],
                [0.0, 1.0, 0.0],
                [0.0, 0.0, 1.0],
            ])),
        ),
        (
            "path",
            ParamValue::Path(BezierPath {
                closed: false,
                points: vec![PathPoint {
                    at: p,
                    handle_in: Pt::default(),
                    handle_out: Pt::default(),
                }],
            }),
        ),
        (
            "strokes",
            ParamValue::Strokes(vec![Stroke {
                points: vec![StrokePoint {
                    at: Pt::new(0.0, 0.0),
                    pressure: nan,
                }],
                radius: 1.0,
                hardness: 1.0,
                flow: 1.0,
                erase: false,
            }]),
        ),
    ];
    for path_s in [
        "point", "rect", "color", "wheel", "range", "curve", "gradient", "matrix", "path",
        "strokes",
    ] {
        let v = bad.remove(0).1;
        let err = def.check_param(&path(path_s), &v).unwrap_err();
        assert!(
            matches!(err, ParamError::NotFinite { .. }),
            "{path_s}: {err:?}"
        );
    }
    // The same failure through `apply_param` leaves the params untouched (a NaN rect used to
    // reach `effective_crop` and panic in `clamp`).
    let mut params = def.default_params();
    let before = params.clone();
    let err = def
        .apply_param(
            &mut params,
            &ctx(),
            &path("rect"),
            ParamValue::Rect(Rect::new(p, Pt::new(1.0, 1.0))),
        )
        .unwrap_err();
    assert!(matches!(err, ParamError::NotFinite { .. }));
    assert_eq!(params, before, "a rejected NaN rect changes nothing");
}

#[test]
fn integer_bounds_compare_without_losing_precision() {
    let def = compound_tool();
    let mut params = def.default_params();
    let err = def
        .apply_param(
            &mut params,
            &ctx(),
            &path("count"),
            ParamValue::Int(16_777_217),
        )
        .unwrap_err();
    assert!(
        matches!(err, ParamError::OutOfRange { .. }),
        "2^24 + 1 must not round down to the maximum: {err:?}"
    );
    def.apply_param(
        &mut params,
        &ctx(),
        &path("count"),
        ParamValue::Int(16_777_216),
    )
    .unwrap();
    assert_eq!(params.get_at_as::<i32>("count"), Some(16_777_216));
}

#[test]
fn on_change_that_deletes_the_changed_list_item_rolls_back() {
    let def = tool(Some(Arc::new(|p: &mut Params, _: &Ctx, _: &ParamPath| {
        p.set("list", Vec::<ParamValue>::new());
    })));
    let mut p = def.default_params();
    let before = p.clone();
    let err = def
        .apply_param(&mut p, &ctx(), &path("list.1"), ParamValue::Float(0.5))
        .unwrap_err();
    assert!(
        matches!(err, ParamError::Callback { ref at, .. } if at == "list.1"),
        "{err:?}"
    );
    assert_eq!(p, before, "a deleted changed path fails the whole write");
}

#[test]
fn on_change_runs_exactly_once_with_the_changed_path_and_does_not_cascade() {
    let calls = Arc::new(Mutex::new(Vec::<String>::new()));
    let seen = calls.clone();
    // Links `a` → `b` (b = 10 a) and `b` → `a`: a cascade would loop or run twice.
    let def = tool(Some(Arc::new(
        move |p: &mut Params, cx: &Ctx, changed: &ParamPath| {
            seen.lock().unwrap().push(changed.to_string());
            assert_eq!(cx.frame.height(), 0.75, "on_change gets the caller's ctx");
            if changed.is("a") {
                let a = p.get::<f32>("a").unwrap();
                p.set("b", (a * 10.0).abs());
            } else if changed.is("b") {
                let b = p.get::<f32>("b").unwrap();
                p.set("a", b / 10.0);
            }
        },
    )));
    let mut p = def.default_params();
    def.apply_param(&mut p, &ctx(), &path("a"), ParamValue::Float(4.0))
        .unwrap();
    assert_eq!(*calls.lock().unwrap(), vec!["a".to_string()]);
    assert_eq!(
        p.get::<f32>("b"),
        Some(40.0),
        "the linked value was written"
    );

    def.apply_param(&mut p, &ctx(), &path("group.x"), ParamValue::Float(0.5))
        .unwrap();
    assert_eq!(
        *calls.lock().unwrap(),
        vec!["a".to_string(), "group.x".to_string()],
        "one call per write, nested paths passed as written"
    );
    // A failed validation never reaches on_change.
    let _ = def.apply_param(&mut p, &ctx(), &path("a"), ParamValue::Float(99.0));
    assert_eq!(calls.lock().unwrap().len(), 2);
}

#[test]
fn on_change_cannot_rewrite_the_changed_value_or_leave_invalid_values() {
    // Tries to overwrite the changed value and also links `mode`.
    let def = tool(Some(Arc::new(
        |p: &mut Params, _: &Ctx, changed: &ParamPath| {
            if changed.is("a") {
                p.set("a", 0.0f32);
                p.set("mode", 2usize);
            }
        },
    )));
    let mut p = def.default_params();
    def.apply_param(&mut p, &ctx(), &path("a"), ParamValue::Float(3.0))
        .unwrap();
    assert_eq!(p.get::<f32>("a"), Some(3.0), "the written value stands");
    assert_eq!(p.get::<usize>("mode"), Some(2), "other writes are kept");

    // A callback that leaves an out-of-range value fails the whole write.
    let bad = tool(Some(Arc::new(|p: &mut Params, _: &Ctx, _: &ParamPath| {
        p.set("b", 1000.0f32);
    })));
    let mut p = bad.default_params();
    let before = p.clone();
    let e = bad
        .apply_param(&mut p, &ctx(), &path("a"), ParamValue::Float(1.0))
        .unwrap_err();
    assert!(
        matches!(e, ParamError::Callback { ref at, .. } if at == "b"),
        "{e:?}"
    );
    assert_eq!(
        p, before,
        "nothing is written when on_change breaks the schema"
    );
}

#[test]
fn tools_without_on_change_just_write() {
    let def = tool(None);
    let mut p = def.default_params();
    def.apply_param(&mut p, &ctx(), &path("mode"), ParamValue::Enum(1))
        .unwrap();
    assert_eq!(p.get::<usize>("mode"), Some(1));
}
