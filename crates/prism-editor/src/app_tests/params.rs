use super::*;
use prism_core::tool::Caller;

#[test]
fn nested_bool_params_toggle_on_and_off() {
    let mut s = State::new::<PhoneTest>();
    let id = InstanceId::for_test(1);
    let band = ParamValue::Struct(
        [("enabled".to_string(), ParamValue::Bool(false))]
            .into_iter()
            .collect(),
    );
    let bands = Instance::for_test(id, ToolId::new("test.bands")).with_saved_params(|params| {
        *params = Params::default()
            .with("bands", ParamValue::List(vec![band]))
            .with("horizontal", ParamValue::Bool(false));
    });
    let rec = EditRecord::assembled_for_test(
        SourceRef {
            id: SourceId("t".into()),
            content_hash: 0,
        },
        None,
        vec![StackEntry::Tool(bands)],
    );
    let spec = |key: &str, kind: ParamKind| ParamSpec {
        key: key.into(),
        label: key.into(),
        kind,
        hidden: false,
        gesture: true,
    };
    let bool_kind = ParamKind::Bool { default: false };
    s.engine
        .put(crate::app_tests::keyed_engine_with(vec![test_tool(
            "test.bands",
            vec![
                spec(
                    "bands",
                    ParamKind::List {
                        item: Box::new(ParamKind::Struct {
                            fields: vec![spec("enabled", bool_kind.clone())],
                        }),
                        default_len: 1,
                        max_len: None,
                    },
                ),
                spec("horizontal", bool_kind),
            ],
        )]));
    s.session.doc.open(rec);
    let nested = param_path!("bands.0.enabled").clone();
    let top = param_path!("horizontal").clone();
    let flip = |s: &mut State, path: &ParamPath| {
        let next = if current_bool(s, id, path) { 0.0 } else { 1.0 };
        set_param(s, id, path, next, Progress::Completed);
    };
    assert!(!current_bool(&s, id, &nested));
    flip(&mut s, &nested);
    assert!(current_bool(&s, id, &nested), "nested Bool turns on");
    flip(&mut s, &nested);
    assert!(
        !current_bool(&s, id, &nested),
        "nested Bool turns off again"
    );
    assert!(!current_bool(&s, id, &top));
    flip(&mut s, &top);
    assert!(current_bool(&s, id, &top), "top-level Bools keep working");
}

fn tool_whose_on_change_fails(id: &str) -> ToolDef {
    let mut def = test_tool(
        id,
        vec![ParamSpec {
            key: "amount".into(),
            label: "Amount".into(),
            kind: ParamKind::Float {
                default: 0.0,
                min: 0.0,
                max: 100.0,
                unit: ParamUnit::Plain,
            },
            hidden: false,
            gesture: true,
        }],
    );
    def.callbacks
        .set_on_change(Arc::new(|_, _, _, _, _| Err("the hook broke".into())));
    def
}

#[test]
fn a_refused_write_to_a_pending_tool_leaves_it_pending_and_adds_no_undo_step() {
    let tool = ToolId::new("test.refuses");
    let mut rt = opened_with((390.0, 844.0), vec![tool_whose_on_change_fails(&tool.0)]);
    rt.update(|s, _| crate::stack::tap_tool(s, &tool));
    rt.frame(0.0);
    let id = rt
        .state
        .session
        .doc
        .pending()
        .map(|p| p.id())
        .expect("tapping a tool opens it pending");
    let before = rt.state.session.doc.rec().cloned();
    rt.update(|s, _| {
        set_param_value(
            s,
            id,
            param_path!("amount"),
            ParamValue::Float(40.0),
            Progress::Completed,
        )
    });
    rt.frame(0.0);
    assert_eq!(
        rt.state.session.doc.pending().map(|p| p.id()),
        Some(id),
        "the tool is still pending"
    );
    assert_eq!(
        rt.state.session.doc.rec().cloned(),
        before,
        "the record did not take the tool"
    );
    assert_eq!(
        rt.state.session.doc.history().len(history::Dir::Undo),
        0,
        "no undo step"
    );
}

#[test]
fn a_choice_written_into_the_record_runs_the_same_follow_ups_as_a_slider() {
    let mut rt = opened();
    rt.update(|s, _| add_tool(s, &ToolId::new("builtin.white_balance")));
    settle(&mut rt, "white balance added", idle);
    let id = rt
        .state
        .open_committed_tool()
        .expect("white balance selected");
    let eng = rt.state.engine.cloned().unwrap();
    let mut rec = rt.state.session.doc.rec().cloned().unwrap();
    let def = eng
        .registry()
        .tool(&ToolId::new("builtin.white_balance"))
        .unwrap();
    let ctx = eng.tool_ctx(Caller::Plan, &rec, id).unwrap();
    let (as_shot_temperature, _) = crate::white_balance::as_shot(def, &ctx);
    let mode = |rec: &EditRecord| {
        rec.find(id)
            .unwrap()
            .params()
            .at_as::<prism_core::params::OptionKey>(param_path!("mode"))
            .unwrap()
    };
    let choose = |rec: &mut EditRecord, path: &ParamPath, v: ParamValue| {
        rec.edit(eng.registry(), |rec| {
            crate::choose_in_record(&eng, rec, id, path, v)
        })
        .unwrap();
    };
    choose(
        &mut rec,
        param_path!("temperature"),
        ParamValue::Float(as_shot_temperature + 500.0),
    );
    assert_eq!(
        mode(&rec).as_str(),
        "custom",
        "moving off as-shot switches to custom"
    );
    choose(
        &mut rec,
        param_path!("temperature"),
        ParamValue::Float(as_shot_temperature),
    );
    assert_eq!(
        mode(&rec).as_str(),
        "as_shot",
        "white balance settles back to as-shot"
    );
}

#[test]
fn choices_land_together_or_not_at_all() {
    let float = |key: &str| ParamSpec {
        key: key.into(),
        label: key.into(),
        kind: ParamKind::Float {
            default: 0.0,
            min: 0.0,
            max: 1.0,
            unit: prism_core::params::ParamUnit::Plain,
        },
        hidden: false,
        gesture: true,
    };
    let mut def = test_tool("t.pair", vec![float("a"), float("b")]);
    def.luau = Some(prism_core::tool::LuauScript {
        needs: Vec::new(),
        source: "return { on_change = function(p, ctx, path)\n\
                   if path == 'b' then error('b is refused') end\n\
                   return { b = p.a / 2 }\n\
                 end }"
            .into(),
    });
    prism_tools::luau::attach(&mut def, &prism_tools::luau::Host::without_capabilities()).unwrap();
    let ctx =
        prism_core::tool::Ctx::new(1.0, prism_core::geom::Size::new(10, 10), Default::default());
    let mut params = def.default_params();
    let both = [
        (prism_core::ParamPath::key("a"), ParamValue::Float(0.5)),
        (prism_core::ParamPath::key("b"), ParamValue::Float(0.75)),
    ];
    let refused = crate::params::apply_choices(&def, &mut params, &both, Some(&ctx));
    assert!(refused.is_err(), "the second choice is refused");
    assert_eq!(
        params,
        def.default_params(),
        "so the first, though accepted, does not land"
    );
    crate::params::apply_choices(&def, &mut params, &both[..1], Some(&ctx)).unwrap();
    assert_eq!(
        (
            params.at_as::<f32>(param_path!("a")),
            params.at_as::<f32>(param_path!("b"))
        ),
        (Some(0.5), Some(0.25))
    );
}

#[cfg(debug_assertions)]
#[test]
fn a_slider_drag_copies_only_the_dragged_tools_params_even_while_a_render_holds_the_record() {
    let mut rt = opened();
    for tool in [
        "builtin.white_balance",
        "builtin.color_grading",
        "builtin.tone",
    ] {
        rt.update(|s, _| add_tool(s, &ToolId::new(tool)));
    }
    settle(&mut rt, "tools added", idle);
    let tone = rt.state.open_committed_tool().expect("the tone just added");
    let untouched =
        |s: &State| -> usize { s.session.doc.rec().map_or(0, |rec| rec.stack().len()) - 1 };
    assert!(untouched(&rt.state) >= 2, "other tools sit in the stack");
    const DRAG_FRAMES: u64 = 10;
    let before = prism_core::cost::paid_by_this_thread(prism_core::cost::Cost::ParamsCopiedOnWrite);
    let instances_before =
        prism_core::cost::paid_by_this_thread(prism_core::cost::Cost::InstanceCopiedOnWrite);
    for frame in 0..DRAG_FRAMES {
        rt.update(|s, _| {
            let held_by_a_render = s.session.doc.snapshot();
            let exposure = ParamValue::Float(0.05 * (frame + 1) as f32);
            set_param_value(
                s,
                tone,
                param_path!("tone.exposure"),
                exposure,
                Progress::GestureStep,
            );
            drop(held_by_a_render);
        });
    }
    let copied =
        prism_core::cost::paid_by_this_thread(prism_core::cost::Cost::ParamsCopiedOnWrite) - before;
    assert_eq!(
        copied, DRAG_FRAMES,
        "one params copy per frame, of the dragged tone only"
    );
    let instances =
        prism_core::cost::paid_by_this_thread(prism_core::cost::Cost::InstanceCopiedOnWrite)
            - instances_before;
    assert_eq!(
        instances, DRAG_FRAMES,
        "one instance copy per frame, of the dragged tone only"
    );
}

#[cfg(debug_assertions)]
#[test]
fn building_an_open_tools_panel_copies_no_param_value() {
    let mut rt = opened();
    let tools = [
        "builtin.tone",
        "builtin.color_grading",
        "builtin.tone_curve",
        "builtin.hsl",
        "builtin.white_balance",
        "builtin.channel_mixer",
        "builtin.geometry",
        "builtin.vignette",
    ];
    for tool in tools {
        rt.update(|s, _| add_tool(s, &ToolId::new(tool)));
        settle(&mut rt, tool, idle);
        let id = rt
            .state
            .open_committed_tool()
            .expect("the tool just added is open");
        let eng = rt.state.engine.get().expect("an engine").clone();
        let before =
            prism_core::cost::paid_by_this_thread(prism_core::cost::Cost::ParamValueCopied);
        let panel = crate::tool_panel(&rt.state, &eng, id, &Kit::neutral(true), 350.0, 3.0);
        let copied =
            prism_core::cost::paid_by_this_thread(prism_core::cost::Cost::ParamValueCopied)
                - before;
        drop(panel);
        assert_eq!(copied, 0, "building the {tool} panel copies no param value");
    }
}

#[test]
fn the_curve_panel_shares_the_kept_histogram_with_its_graph() {
    let mut rt = opened();
    rt.update(|s, _| add_tool(s, &ToolId::new("builtin.tone_curve")));
    let id = rt
        .state
        .open_committed_tool()
        .expect("the curve tool just added");
    settle(&mut rt, "its histogram", |s| {
        s.curve_histogram_for(id).is_some() && idle(s)
    });
    let eng = rt.state.engine.get().expect("an engine").clone();
    let kept = std::sync::Arc::strong_count(rt.state.curve_histogram_for(id).unwrap());
    let panel = crate::tool_panel(&rt.state, &eng, id, &Kit::neutral(true), 350.0, 3.0);
    let shared = std::sync::Arc::strong_count(rt.state.curve_histogram_for(id).unwrap());
    drop(panel);
    assert!(
        shared > kept,
        "the graph holds the kept histogram, not a copy"
    );
}
