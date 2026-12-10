use super::*;

#[test]
fn nested_bool_params_toggle_on_and_off() {
    let mut s = State::new::<PhoneTest>();
    let id = InstanceId::for_test(1);
    let mut rec = EditRecord::new(SourceRef {
        id: SourceId("t".into()),
        content_hash: 0,
    });
    let band = ParamValue::Struct(
        [("enabled".to_string(), ParamValue::Bool(false))]
            .into_iter()
            .collect(),
    );
    rec.stack.push(StackEntry::Tool(Instance::for_test(id, ToolId::new("test.bands")).with_params(Params::default()
            .with("bands", ParamValue::List(vec![band]))
            .with("horizontal", ParamValue::Bool(false)))));
    let spec = |key: &str, kind: ParamKind| ParamSpec {
        key: key.into(),
        label: key.into(),
        kind,
        hidden: false,
        gesture: true,
    };
    let bool_kind = ParamKind::Bool { default: false };
    s.engine = Some(engine_with(vec![test_tool(
        "test.bands",
        vec![
            spec(
                "bands",
                ParamKind::List {
                    item: Box::new(ParamKind::Struct {
                        fields: vec![spec("enabled", bool_kind.clone())],
                    }),
                    default_len: 1,
                },
            ),
            spec("horizontal", bool_kind),
        ],
    )]));
    s.rec = Some(rec);
    let nested = param_path!("bands.0.enabled").clone();
    let top = param_path!("horizontal").clone();
    let flip = |s: &mut State, path: &ParamPath| {
        let next = if current_bool(s, id, path) { 0.0 } else { 1.0 };
        set_param(s, id, path, next, Quality::Final);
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
            kind: ParamKind::Float { default: 0.0, min: 0.0, max: 100.0, unit: Unit::None },
            hidden: false,
            gesture: true,
        }],
    );
    def.callbacks.on_change = Some(Arc::new(|_, _, _| Err("the hook broke".into())));
    def
}

#[test]
fn a_refused_write_to_a_pending_tool_leaves_it_pending_and_adds_no_undo_step() {
    let tool = ToolId::new("test.refuses");
    let mut rt = opened_with((390.0, 844.0), vec![tool_whose_on_change_fails(&tool.0)]);
    rt.update(|s, _| crate::stack::tap_tool(s, &tool));
    rt.frame(0.0);
    let id = rt.state.pending.as_ref().map(|p| p.id()).expect("tapping a tool opens it pending");
    let before = rt.state.rec.clone();
    rt.update(|s, _| set_param_value(s, id, param_path!("amount"), ParamValue::Float(40.0), Quality::Final));
    rt.frame(0.0);
    assert_eq!(rt.state.pending.as_ref().map(|p| p.id()), Some(id), "the tool is still pending");
    assert_eq!(rt.state.rec, before, "the record did not take the tool");
    assert_eq!(rt.state.history.len(history::Dir::Undo), 0, "no undo step");
}
