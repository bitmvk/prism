use prism_core::geom::{Mat3, Pt, Rect};
use prism_core::param_path;
use prism_core::params::{
    ColorRamp, Curve, EnumOption, OptionKey, ParamError, ParamKind, ParamPath, ParamSpec,
    ParamValue, ParamWrites, Params, PathError, RangeVal, Stroke, StrokePoint, WheelVal,
};
use prism_core::tool::{
    Callbacks, Caller, Ctx, Icon, InputKind, OnChangeFn, Placement, ToolDef, ToolKind, ToolOutput,
};
use prism_core::{Size, ToolId};
use std::sync::{Arc, Mutex};

fn spec(key: &str, kind: ParamKind) -> ParamSpec {
    ParamSpec {
        key: key.into(),
        label: key.into(),
        kind,
        hidden: false,
        gesture: true,
    }
}

fn float(default: f32, min: f32, max: f32) -> ParamKind {
    ParamKind::Float {
        default,
        min,
        max,
        unit: prism_core::params::ParamUnit::Plain,
    }
}

fn tool_with_a_b_mode_group_and_list(on_change: Option<OnChangeFn>) -> ToolDef {
    let mut callbacks = Callbacks::default();
    if let Some(on_change) = on_change {
        callbacks.set_on_change(on_change);
    }
    ToolDef {
        tool: prism_core::tool::Tool {
            id: ToolId::new("test.linked"),
            version: 1,
            name: "Linked".into(),
            icon: Icon::Svg("<svg/>".into()),
            input: InputKind::Rgb,
            output: ToolOutput::Image,
            matte: false,
            placement: Placement::Middle,
            category: None,
            gesture: true,
            advisories: vec![],
            identity: prism_core::tool::Identity::Never,
            option_icons: Default::default(),
            icon_from: None,
            loop_budget: prism_core::wgsl::budget::DEFAULT_LOOP_BUDGET,
            luau: None,
            bake: None,
            pick: None,
            params: vec![
                spec("a", float(0.0, -10.0, 10.0)),
                spec("b", float(0.0, 0.0, 100.0)),
                spec(
                    "mode",
                    ParamKind::Enum {
                        default: "one".into(),
                        options: vec![
                            EnumOption::new("one", "One"),
                            EnumOption::new("two", "Two"),
                            EnumOption::new("three", "Three"),
                        ],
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
                        max_len: None,
                    },
                ),
            ]
            .into(),
            kind: ToolKind::Pixel {
                wgsl: "fn apply(px: vec4f, ctx: PixelCtx, p: Params) -> vec4f { return px; }"
                    .into(),
            },
        },
        callbacks,
    }
}

fn tool_with_every_float_compound_kind_and_an_int_at_the_f32_exact_limit() -> ToolDef {
    let mut def = tool_with_a_b_mode_group_and_list(None);
    def.id = ToolId::new("test.compound");
    def.params = vec![
        spec(
            "point",
            ParamKind::Point {
                default: Pt::new(0.0, 0.0),
                unit: prism_core::params::ParamUnit::Plain,
            },
        ),
        spec(
            "rect",
            ParamKind::Rect {
                default: Rect::new(Pt::new(0.0, 0.0), Pt::new(1.0, 1.0)),
                unit: prism_core::params::ParamUnit::Plain,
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
                picker: false,
                max: prism_core::params::RANGE_TOP_AT_DIFFUSE_WHITE,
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
                interpolation: Default::default(),
            },
        ),
        spec(
            "matrix",
            ParamKind::Matrix3 {
                default: Mat3::IDENTITY,
            },
        ),
        spec("strokes", ParamKind::Strokes),
        spec(
            "count",
            ParamKind::Int {
                default: 0,
                min: 0,
                max: 16_777_216,
            },
        ),
    ]
    .into();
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
    ParamPath::parse(s).unwrap()
}

#[test]
fn malformed_paths_are_errors_at_run_time_and_refused_when_written_in_code() {
    use prism_core::params::{PathError, is_well_formed_path};
    assert_eq!(ParamPath::parse(""), Err(PathError::Empty));
    assert_eq!(
        ParamPath::parse("a..b"),
        Err(PathError::EmptySegment("a..b".into()))
    );
    for malformed in ["", ".a", "a.", "a..b"] {
        assert!(!is_well_formed_path(malformed), "{malformed:?}");
    }
    assert!(is_well_formed_path("bands.3.sat"));
    assert!(
        std::ptr::eq(param_path_once(), param_path_once()),
        "a path written in code is built once"
    );
}

fn param_path_once() -> &'static ParamPath {
    param_path!("bands.3.sat")
}

#[test]
fn param_paths_parse_and_print_in_dotted_form() {
    let p = path("bands.3.sat");
    assert_eq!(p.to_string(), "bands.3.sat");
    assert!(
        &p == param_path!("bands.3.sat")
            && p.is_under(param_path!("bands"))
            && !p.is_under(param_path!("band"))
    );
    assert_eq!(
        path("0").segments(),
        [prism_core::PathSeg::Key("0".into())],
        "a numeric first segment is still a key, because top-level keys are names"
    );
}

#[test]
fn a_param_path_with_an_empty_segment_does_not_parse() {
    assert_eq!(ParamPath::parse(""), Err(PathError::Empty));
    for dotted in ["a..b", ".a", "a."] {
        assert_eq!(
            ParamPath::parse(dotted),
            Err(PathError::EmptySegment(dotted.into())),
            "{dotted}"
        );
    }
}

#[test]
fn apply_param_validates_against_the_schema() {
    let def = tool_with_a_b_mode_group_and_list(None);
    let mut p = def.default_params();
    let before = p.clone();
    let err = |path_s: &str, v: ParamValue| {
        def.apply_param(Caller::Plan, &mut p.clone(), &ctx(), &path(path_s), v)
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
        err("mode", ParamValue::Enum("four".into())),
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
    let bad_group = ParamValue::Struct(
        [("x", 0.5f32), ("y", 5.0)]
            .into_iter()
            .map(|(k, v)| (k.to_string(), ParamValue::Float(v)))
            .collect(),
    );
    assert!(
        matches!(err("group", bad_group), ParamError::OutOfRange { path, .. } if path == "group.y")
    );
    def.apply_param(
        Caller::Plan,
        &mut p,
        &ctx(),
        &path("a"),
        ParamValue::Float(-10.0),
    )
    .expect("range ends are included");
    def.apply_param(
        Caller::Plan,
        &mut p,
        &ctx(),
        &path("list.1"),
        ParamValue::Float(1.0),
    )
    .unwrap();
    assert_eq!(p.at_as::<f32>(param_path!("a")), Some(-10.0));
    assert_eq!(p.at_as::<f32>(param_path!("list.1")), Some(1.0));
    assert_eq!(
        p.at(param_path!("b")),
        before.at(param_path!("b")),
        "failed writes left the params alone"
    );
}

#[test]
fn partial_struct_values_fail_without_panicking() {
    let def = tool_with_a_b_mode_group_and_list(None);
    let mut p = def.default_params();
    let before = p.clone();
    let partial = ParamValue::Struct(
        [("x", 0.5f32)]
            .into_iter()
            .map(|(k, v)| (k.to_string(), ParamValue::Float(v)))
            .collect(),
    );
    let err = def
        .apply_param(Caller::Plan, &mut p, &ctx(), &path("group"), partial)
        .unwrap_err();
    assert!(
        matches!(err, ParamError::MissingField { ref path } if path == "group.y"),
        "{err:?}"
    );
    assert_eq!(p, before, "a failed write changes nothing");

    let bad_on_change_writes_a_partial_group = tool_with_a_b_mode_group_and_list(Some(Arc::new(
        |_: Caller, p: &Params, _: &Ctx, _: &ParamPath, _: Option<&ParamValue>| {
            let Some(ParamValue::Struct(mut group)) = p.at(param_path!("group")).cloned() else {
                unreachable!("the tool has a group")
            };
            group.remove("y");
            Ok(ParamWrites::new().with(path("group"), ParamValue::Struct(group)))
        },
    )));
    let mut p = bad_on_change_writes_a_partial_group.default_params();
    let before = p.clone();
    let err = bad_on_change_writes_a_partial_group
        .apply_param(
            Caller::Plan,
            &mut p,
            &ctx(),
            &path("a"),
            ParamValue::Float(1.0),
        )
        .unwrap_err();
    assert!(
        matches!(err, ParamError::OnChangeWrote { ref write, .. } if matches!(**write, ParamError::MissingField { ref path } if path == "group.y")),
        "{err:?}"
    );
    assert_eq!(p, before, "a bad on_change leaves params unchanged");
}

#[test]
fn compound_float_values_must_be_finite() {
    let def = tool_with_every_float_compound_kind_and_an_int_at_the_f32_exact_limit();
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
            "strokes",
            ParamValue::from(vec![Stroke {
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
        "point", "rect", "color", "wheel", "range", "curve", "gradient", "matrix", "strokes",
    ] {
        let v = bad.remove(0).1;
        let err = def.check_param(&path(path_s), &v).unwrap_err();
        assert!(
            matches!(err, ParamError::NotFinite { .. }),
            "{path_s}: {err:?}"
        );
    }
    let mut params = def.default_params();
    let before = params.clone();
    let err = def
        .apply_param(
            Caller::Plan,
            &mut params,
            &ctx(),
            &path("rect"),
            ParamValue::Rect(Rect::new(p, Pt::new(1.0, 1.0))),
        )
        .unwrap_err();
    assert!(matches!(err, ParamError::NotFinite { .. }));
    assert_eq!(
        params, before,
        "a rejected NaN rect changes nothing, so it never reaches effective_crop's clamp"
    );
}

#[test]
fn integer_bounds_compare_without_losing_precision() {
    let def = tool_with_every_float_compound_kind_and_an_int_at_the_f32_exact_limit();
    let mut params = def.default_params();
    let err = def
        .apply_param(
            Caller::Plan,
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
        Caller::Plan,
        &mut params,
        &ctx(),
        &path("count"),
        ParamValue::Int(16_777_216),
    )
    .unwrap();
    assert_eq!(params.at_as::<i32>(param_path!("count")), Some(16_777_216));
}

#[test]
fn an_on_change_write_past_a_lists_end_refuses_the_choice_and_its_other_writes() {
    let def = tool_with_a_b_mode_group_and_list(Some(Arc::new(
        |_: Caller, _: &Params, _: &Ctx, _: &ParamPath, _: Option<&ParamValue>| {
            Ok(ParamWrites::new()
                .with(path("b"), 2.0f32)
                .with(path("list.7"), 0.25f32))
        },
    )));
    let mut p = def.default_params();
    let before = p.clone();
    let err = def
        .apply_param(
            Caller::Plan,
            &mut p,
            &ctx(),
            &path("list.1"),
            ParamValue::Float(0.5),
        )
        .unwrap_err();
    assert!(
        matches!(err, ParamError::OnChangeWrote { ref write, .. } if matches!(**write, ParamError::UnknownPath(ref at) if at == "list.7")),
        "{err:?}"
    );
    assert_eq!(p, before, "the writes land all together or not at all");
}

#[test]
fn writes_that_overlap_are_refused() {
    let def = tool_with_a_b_mode_group_and_list(Some(Arc::new(
        |_: Caller, p: &Params, _: &Ctx, _: &ParamPath, _: Option<&ParamValue>| {
            let group = p
                .at(param_path!("group"))
                .cloned()
                .expect("the tool has a group");
            Ok(ParamWrites::new()
                .with(path("group"), group)
                .with(path("group.x"), 0.25f32))
        },
    )));
    let mut p = def.default_params();
    let err = def
        .apply_param(
            Caller::Plan,
            &mut p,
            &ctx(),
            &path("a"),
            ParamValue::Float(1.0),
        )
        .unwrap_err();
    assert!(
        matches!(err, ParamError::OnChangeWrote { ref write, .. } if matches!(**write, ParamError::OverlappingWrites { .. })),
        "{err:?}"
    );
}

#[test]
fn on_change_runs_exactly_once_with_the_changed_path_and_does_not_cascade() {
    let calls = Arc::new(Mutex::new(Vec::<String>::new()));
    let held_before = Arc::new(Mutex::new(Vec::<Option<ParamValue>>::new()));
    let seen = calls.clone();
    let seen_before = held_before.clone();
    let def = tool_with_a_b_mode_group_and_list(Some(Arc::new(
        move |_: Caller, p: &Params, cx: &Ctx, changed: &ParamPath, was: Option<&ParamValue>| {
            seen.lock().unwrap().push(changed.to_string());
            seen_before.lock().unwrap().push(was.cloned());
            assert_eq!(cx.frame.height(), 0.75, "on_change gets the caller's ctx");
            let mut writes = ParamWrites::new();
            if changed == param_path!("a") {
                let a = p.at_as::<f32>(param_path!("a")).unwrap();
                writes.push(path("b"), (a * 10.0).abs());
            } else if changed == param_path!("b") {
                let b = p.at_as::<f32>(param_path!("b")).unwrap();
                writes.push(path("a"), b / 10.0);
            }
            Ok(writes)
        },
    )));
    let mut p = def.default_params();
    def.apply_param(
        Caller::Plan,
        &mut p,
        &ctx(),
        &path("a"),
        ParamValue::Float(4.0),
    )
    .unwrap();
    assert_eq!(*calls.lock().unwrap(), vec!["a".to_string()]);
    assert_eq!(
        held_before.lock().unwrap()[0].as_ref(),
        def.default_params().at(param_path!("a")),
        "on_change is told what the path held before the write"
    );
    assert_eq!(
        p.at_as::<f32>(param_path!("b")),
        Some(40.0),
        "the linked value was written"
    );

    def.apply_param(
        Caller::Plan,
        &mut p,
        &ctx(),
        &path("group.x"),
        ParamValue::Float(0.5),
    )
    .unwrap();
    assert_eq!(
        *calls.lock().unwrap(),
        vec!["a".to_string(), "group.x".to_string()],
        "one call per write, nested paths passed as written"
    );
    let _ = def.apply_param(
        Caller::Plan,
        &mut p,
        &ctx(),
        &path("a"),
        ParamValue::Float(99.0),
    );
    assert_eq!(
        calls.lock().unwrap().len(),
        2,
        "a failed validation never reaches on_change"
    );
}

#[test]
fn on_change_may_rewrite_the_changed_value_and_an_out_of_range_write_refuses_the_choice() {
    let def = tool_with_a_b_mode_group_and_list(Some(Arc::new(
        |_: Caller, _: &Params, _: &Ctx, changed: &ParamPath, _: Option<&ParamValue>| {
            let mut writes = ParamWrites::new();
            if changed == param_path!("a") {
                writes.push(path("a"), 0.0f32);
                writes.push(path("mode"), OptionKey::new("three"));
            }
            Ok(writes)
        },
    )));
    let mut p = def.default_params();
    def.apply_param(
        Caller::Plan,
        &mut p,
        &ctx(),
        &path("a"),
        ParamValue::Float(3.0),
    )
    .unwrap();
    assert_eq!(
        p.at_as::<f32>(param_path!("a")),
        Some(0.0),
        "the hook's write to the changed value wins"
    );
    assert_eq!(
        p.at_as::<OptionKey>(param_path!("mode")),
        Some("three".into()),
        "other writes are kept"
    );

    let bad_on_change_writes_b_out_of_range = tool_with_a_b_mode_group_and_list(Some(Arc::new(
        |_: Caller, _: &Params, _: &Ctx, _: &ParamPath, _: Option<&ParamValue>| {
            Ok(ParamWrites::new().with(path("b"), 1000.0f32))
        },
    )));
    let mut p = bad_on_change_writes_b_out_of_range.default_params();
    let before = p.clone();
    let e = bad_on_change_writes_b_out_of_range
        .apply_param(
            Caller::Plan,
            &mut p,
            &ctx(),
            &path("a"),
            ParamValue::Float(1.0),
        )
        .unwrap_err();
    assert!(
        matches!(e, ParamError::OnChangeWrote { ref write, .. } if matches!(**write, ParamError::OutOfRange { ref path, .. } if path == "b")),
        "{e:?}"
    );
    assert_eq!(
        p, before,
        "nothing is written when on_change breaks the schema"
    );
}

#[test]
fn a_failing_on_change_refuses_the_write_and_leaves_params_untouched() {
    let failing = tool_with_a_b_mode_group_and_list(Some(Arc::new(
        |_: Caller, _: &Params, _: &Ctx, _: &ParamPath, _: Option<&ParamValue>| {
            Err("the hook could not run".into())
        },
    )));
    let mut p = failing.default_params();
    let before = p.clone();
    let err = failing
        .apply_param(
            Caller::Plan,
            &mut p,
            &ctx(),
            &path("a"),
            ParamValue::Float(1.0),
        )
        .unwrap_err();
    assert!(
        matches!(err, ParamError::HookFailed { ref reason, .. } if reason == "the hook could not run"),
        "{err:?}"
    );
    assert_eq!(p, before, "the user's write is refused too");
}

#[test]
fn tools_without_on_change_just_write() {
    let def = tool_with_a_b_mode_group_and_list(None);
    let mut p = def.default_params();
    def.apply_param(
        Caller::Plan,
        &mut p,
        &ctx(),
        &path("mode"),
        ParamValue::Enum("two".into()),
    )
    .unwrap();
    assert_eq!(
        p.at_as::<OptionKey>(param_path!("mode")),
        Some("two".into())
    );
}
