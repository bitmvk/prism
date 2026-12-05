//! Writing parameters.

use super::*;

#[test]
fn nested_bool_params_toggle_on_and_off() {
    let mut s = State::new::<PhoneTest>();
    let id = InstanceId(1);
    let mut rec = EditRecord::new(SourceRef {
        id: SourceId("t".into()),
        content_hash: 0,
    });
    // A Bool inside a List of Structs (like per-band controls) and one at the top level.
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
        group: None,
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
    let nested = vec![
        Seg::Key("bands".into()),
        Seg::Index(0),
        Seg::Key("enabled".into()),
    ];
    let top = vec![Seg::Key("horizontal".into())];
    // The Switch handler's exact logic: read, invert, write — twice, so the value
    // toggles both on and off.
    let flip = |s: &mut State, path: &[Seg]| {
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

#[test]
fn set_at_reaches_nested_values() {
    let mut v = ParamValue::List(vec![ParamValue::Struct(
        [("sat".to_string(), ParamValue::Float(0.0))]
            .into_iter()
            .collect(),
    )]);
    set_at(&mut v, &[Seg::Index(0), Seg::Key("sat".into())], 0.5);
    let ParamValue::List(items) = &v else {
        panic!()
    };
    let ParamValue::Struct(m) = &items[0] else {
        panic!()
    };
    assert_eq!(m["sat"], ParamValue::Float(0.5));
}
