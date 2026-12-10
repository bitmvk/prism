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

/// An instance whose `migrate` fails (a Luau hook here) is kept as saved and skipped, like a
/// missing tool; the other instances of the tool migrate and run.
#[test]
fn an_instance_whose_migrate_fails_is_skipped() {
    let mut grain = prism_tools::tools().into_iter().find(|t| t.id.0 == "builtin.grain").unwrap();
    grain.version = 2;
    grain.luau = Some(prism_core::tool::LuauScript {
        api: 1,
        source: "return { migrate = function(from, p)\n\
                   if p.amount > 50 then error('too strong for v2') end\n\
                   p.amount = p.amount / 2\n\
                   return p\n\
                 end }"
            .into(),
    });
    prism_luau::attach(&mut grain).unwrap();
    let mut reg = registry();
    reg.replace_tool(grain).unwrap();
    let eng = prism_core::Engine::new(gpu(), reg);

    let mut rec = pattern_record(&eng, "migrate-fails");
    push(&eng, &mut rec, "builtin.grain", |p| p.set("amount", 80.0f32));
    push(&eng, &mut rec, "builtin.grain", |p| p.set("amount", 40.0f32));
    for i in rec.instances_mut() {
        i.tool_version = 1;
    }
    let saved = rec.clone();
    eng.upgrade(&mut rec);
    let insts = rec.instances();
    assert_eq!(*insts[0], *saved.instances()[0], "the failed one stays as saved");
    assert_eq!((insts[1].tool_version, insts[1].params.get::<f32>("amount")), (2, Some(20.0)));
    let whys: Vec<Skip> = eng.skipped(&rec).iter().map(|s| s.why).collect();
    assert_eq!(whys, [Skip::MigrateFailed]);
    let issues = eng.validate(&rec);
    assert!(issues.iter().all(|i| !matches!(i, Issue::Error { .. })), "{issues:?}");
    let mut plain = rec.clone();
    plain.stack.remove(0);
    assert!(max_diff(&render(&eng, &rec), &render(&eng, &plain)) < 1e-6);
    // A new engine for the same open record (tools installed meanwhile) keeps skipping it.
    let again = eng.with_registry(registry());
    assert!(again.skipped(&rec).iter().any(|s| s.why == Skip::MigrateFailed));
    let errors = prism_luau::take_errors();
    assert!(errors.iter().any(|e| e.message.contains("too strong for v2")), "{errors:?}");
}
