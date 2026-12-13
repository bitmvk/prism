use prism_core::geom::{Pt, Rect, Size};
use prism_core::param_path;
use prism_core::tool::Caller;
use prism_core::tool::{Ctx, HandleShape};
use prism_tools::installed::{Files, Store, pack};
use prism_tools::sources::{Entry, Requires};
use std::path::Path;

fn files() -> Files {
    let dir = Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/spotlight");
    ["tool.toml", "icon.svg", "shader.wgsl", "tool.luau"]
        .into_iter()
        .map(|n| (n.to_string(), std::fs::read(dir.join(n)).unwrap()))
        .collect()
}

#[test]
fn the_spotlight_example_installs_and_its_hooks_run() {
    let (zip, sha256) = pack(&files());
    let entry = Entry {
        id: "example.spotlight".into(),
        rev: 1,
        name: "Spotlight".into(),
        category: Some("effects".into()),
        zip: "https://example.com/example.spotlight.zip".into(),
        sha256,
        bytes: zip.len() as u64,
        requires: Requires {
            package: Some(prism_core::package::PACKAGE_FORMAT),
            app: None,
        },
        notes: None,
        released: None,
    };
    assert!(entry.runs_here());
    let dir = std::env::temp_dir().join(format!("prism-luau-example-{}", std::process::id()));
    let store = Store::new(&dir);
    store
        .install("example", &entry, &zip, prism_core::DeviceLimits::MOBILE)
        .unwrap();
    let loaded = store.load(&|_| true);
    let _ = std::fs::remove_dir_all(&dir);
    let tool = loaded.into_iter().next().unwrap().1.unwrap();
    let def = tool.def();
    let cb = &def.callbacks;

    let ctx = Ctx::new(0.25, Size::new(6000, 4000), Rect::from_size(1.0, 2.0 / 3.0));
    let mut p = def.default_params();
    let handles = cb
        .handles(Caller::Gesture, &p, &ctx)
        .defined()
        .unwrap()
        .unwrap();
    let c = Pt::new(0.5, 1.0 / 3.0);
    assert_eq!(handles.len(), 2);
    assert_eq!((handles[0].id.as_str(), handles[0].at), ("center", c));
    let r = 0.3 * 2.0 / 3.0;
    assert!(matches!(handles[0].shape, HandleShape::Ellipse { rx, .. } if (rx - r).abs() < 1e-6));
    assert_eq!(handles[1].shape, HandleShape::Line(c));

    let drag = |p: &mut prism_core::params::Params, c: &Ctx, id: &str, at: Pt| {
        def.drag(Caller::Gesture, p, c, id, at)
            .defined()
            .unwrap()
            .unwrap()
    };
    drag(&mut p, &ctx, "center", Pt::new(0.25, 0.5));
    let center = p.at_as::<Pt>(param_path!("center")).unwrap();
    assert!(center.dist(Pt::new(0.25, 0.75)) < 1e-6, "{center:?}");
    drag(&mut p, &ctx, "edge", Pt::new(0.25 + 1.0 / 3.0, 0.5));
    assert!((p.at_as::<f32>(param_path!("radius")).unwrap() - 0.5).abs() < 1e-6);
    drag(&mut p, &ctx, "edge", Pt::new(5.0, 0.5));
    assert_eq!(
        p.at_as::<f32>(param_path!("radius")),
        Some(1.0),
        "clamped to its max"
    );

    let v1 = prism_core::params::Params::default().with("strength", 0.4f32);
    let v2 = cb.migrate(1, v1).defined().unwrap().unwrap();
    assert_eq!(v2.at_as::<f32>(param_path!("amount")), Some(40.0));
    assert!(v2.at(param_path!("strength")).is_none());
}
