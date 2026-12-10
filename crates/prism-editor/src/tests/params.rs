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
    rec.stack.push(StackEntry::Tool(Instance {
        id,
        tool: ToolId::new("test.bands"),
        tool_version: 1,
        enabled: true,
        params: Params::default()
            .with("bands", ParamValue::List(vec![band]))
            .with("horizontal", ParamValue::Bool(false)),
        opacity: 1.0,
        blend: Blend::default(),
        name: None,
    }));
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
    let nested = ParamPath::from("bands.0.enabled");
    let top = ParamPath::from("horizontal");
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

