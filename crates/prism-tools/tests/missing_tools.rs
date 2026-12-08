//! Instances whose tool isn't loaded, or is older than the edit: render and validation skip
//! them, and the record keeps them as saved.

mod common;
use common::*;
use prism_core::edit::{EditRecord, StackEntry};
use prism_core::engine::{Skip, Skipped};
use prism_core::tool::ToolId;
use prism_core::{Combine, Issue, RenderRequest};

/// A record with a vignette, plus a missing tool and a too-new one at the top level and
/// inside a mask; and the same record without them.
fn records(eng: &prism_core::Engine) -> (EditRecord, EditRecord) {
    let mut plain = pattern_record(eng, "missing");
    push(eng, &mut plain, "builtin.vignette", |p| p.set("amount", -30.0f32));
    let mut rec = plain.clone();
    let mut missing = inst(eng, &mut rec, "builtin.vignette", |p| p.set("amount", -50.0f32));
    missing.tool = ToolId::new("ann.glow");
    missing.params.set("glow", 3.0f32);
    rec.stack.push(StackEntry::Tool(missing));
    let mut newer = inst(eng, &mut rec, "builtin.grain", |p| p.set("amount", 80.0f32));
    newer.tool_version = 99;
    let mut source = inst(eng, &mut rec, "builtin.mask.radial", |_| {});
    source.tool = ToolId::new("ann.shape");
    let ms = masked(&mut rec, "m", vec![layer(source, Combine::Add)], vec![StackEntry::Tool(newer)]);
    rec.stack.push(StackEntry::Masked(ms));
    (rec, plain)
}

#[test]
fn render_skips_missing_and_too_new_tools() {
    let eng = engine();
    let (rec, plain) = records(&eng);
    let skipped = eng.skipped(&rec);
    let whys: Vec<(&str, Skip)> = skipped.iter().map(|s| (s.tool.0.as_str(), s.why)).collect();
    assert_eq!(
        whys,
        vec![
            ("ann.glow", Skip::Missing),
            ("ann.shape", Skip::Missing),
            ("builtin.grain", Skip::Newer { saved: 99, loaded: 1 }),
        ]
    );
    // Not validation errors: the instances only sit out.
    let issues = eng.validate(&rec);
    assert!(issues.iter().all(|i| !matches!(i, Issue::Error { .. })), "{issues:?}");
    // The render is the record's without them (the mask, now empty, changes nothing).
    let got = render(&eng, &rec);
    let want = render(&eng, &plain);
    assert!(max_diff(&got, &want) < 1e-6, "{}", max_diff(&got, &want));
    assert_eq!(
        eng.render_size(&rec, RenderRequest::full(0.5)).unwrap(),
        eng.render_size(&plain, RenderRequest::full(0.5)).unwrap()
    );
    assert!(eng.histogram(&rec, prism_core::ProbePoint::Final, 0.25).is_ok());
}

#[test]
fn skipped_instances_survive_a_save_round_trip_untouched() {
    let eng = engine();
    let (mut rec, _) = records(&eng);
    let before = rec.clone();
    eng.upgrade(&mut rec);
    assert_eq!(rec, before, "upgrade leaves skipped instances alone");
    let json = serde_json::to_string(&rec).unwrap();
    let back: EditRecord = serde_json::from_str(&json).unwrap();
    assert_eq!(back, before);
    let glow = back.instances().into_iter().find(|i| i.tool.0 == "ann.glow").unwrap();
    assert_eq!(glow.params.get::<f32>("glow"), Some(3.0));
    assert_eq!(eng.skipped(&back).len(), 3);
}

#[test]
fn a_missing_demosaic_is_still_an_error() {
    let eng = engine();
    let mut rec = pattern_record(&eng, "demosaic");
    let demosaic = inst(&eng, &mut rec, "builtin.demosaic.bilinear", |_| {});
    rec.raw = Some(prism_core::edit::RawBlock {
        demosaic: prism_core::Instance {
            tool: ToolId::new("ann.demosaic"),
            ..demosaic
        },
        tools: vec![],
    });
    let skipped: Vec<Skipped> = eng.skipped(&rec);
    assert!(skipped.is_empty());
    assert!(eng.validate(&rec).iter().any(
        |i| matches!(i, Issue::Error { msg, .. } if msg.contains("unknown tool `ann.demosaic`"))
    ));
}
