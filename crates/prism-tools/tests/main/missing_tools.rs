use crate::common;
use common::*;
use prism_core::RenderScale;
use prism_core::edit::{EditRecord, StackEntry};
use prism_core::param_path;
use prism_core::render::{Encoded, Render};
use prism_core::tool::Caller;
use prism_core::tool::ToolId;
use prism_core::{Combine, Issue, Problem, RenderRequest};
use prism_core::{Skip, Skipped};

fn records(eng: &prism_core::Engine) -> (Photo, Photo) {
    let mut plain = pattern_record(eng, "missing");
    push(eng, &mut plain, "builtin.vignette", |p| {
        p.set("amount", -30.0f32)
    });
    let mut rec = plain.clone();
    let vignette = inst(eng, &mut rec, "builtin.vignette", |p| {
        p.set("amount", -50.0f32)
    });
    let missing = vignette
        .as_saved_for_tool(ToolId::new("ann.glow"))
        .as_saved_at_version(vignette.tool_version(), |p| p.set("glow", 3.0f32));
    rec.edit(eng.registry(), |rec| {
        rec.push(prism_core::Place::Stack, StackEntry::Tool(missing))
    });
    let newer = inst(eng, &mut rec, "builtin.grain", |p| p.set("amount", 80.0f32))
        .as_saved_at_version(99, |_| ());
    let source = inst(eng, &mut rec, "builtin.mask.radial", |_| {})
        .as_saved_for_tool(ToolId::new("ann.shape"));
    let ms = masked(
        &mut rec,
        "m",
        vec![layer(source, Combine::Add)],
        vec![StackEntry::Tool(newer)],
    );
    rec.edit(eng.registry(), |rec| {
        rec.push(prism_core::Place::Stack, StackEntry::Masked(ms))
    });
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
            (
                "builtin.grain",
                Skip::Newer {
                    saved: 99,
                    loaded: 1
                }
            ),
        ]
    );
    let issues = eng.validate(&rec);
    assert!(
        issues.iter().all(|i| !matches!(i, Issue::Error { .. })),
        "skipped instances are not validation errors: {issues:?}"
    );
    let got = render(&eng, &rec);
    let want = render(&eng, &plain);
    assert!(max_diff(&got, &want) < 1e-6, "{}", max_diff(&got, &want));
    assert_eq!(
        eng.render_size(
            Caller::Plan,
            &rec,
            RenderRequest::full(RenderScale::new(0.5))
        )
        .unwrap(),
        eng.render_size(
            Caller::Plan,
            &plain,
            RenderRequest::full(RenderScale::new(0.5))
        )
        .unwrap()
    );
    assert!(
        eng.render(
            &rec,
            &Render::preview(
                RenderRequest::full(RenderScale::new(0.25)),
                prism_core::render::NEVER_STALE
            ),
            Encoded
        )
        .is_ok()
    );
}

#[test]
fn skipped_instances_survive_a_save_round_trip_untouched() {
    let eng = engine();
    let (rec, _) = records(&eng);
    let before = rec.clone();
    let back = reopen(&eng, &rec);
    assert_eq!(back, before.rec);
    let glow = back
        .instances()
        .into_iter()
        .find(|i| i.tool().0 == "ann.glow")
        .unwrap();
    assert_eq!(glow.params().at_as::<f32>(param_path!("glow")), Some(3.0));
    assert_eq!(eng.skipped(&back).len(), 3);
}

#[test]
fn a_missing_demosaic_is_still_an_error() {
    let eng = engine();
    let mut rec = pattern_record(&eng, "demosaic");
    let demosaic = inst(&eng, &mut rec, "builtin.demosaic.bilinear", |_| {})
        .as_saved_for_tool(ToolId::new("ann.demosaic"));
    rec.edit(eng.registry(), |rec| {
        rec.set_raw(Some(prism_core::edit::RawBlock {
            demosaic,
            tools: vec![],
        }))
    });
    let skipped: Vec<Skipped> = eng.skipped(&rec);
    assert!(skipped.is_empty());
    assert!(eng.validate(&rec).iter().any(
        |i| matches!(i, Issue::Error { problem: Problem::UnknownTool(t), .. } if t.0 == "ann.demosaic")
    ));
}

fn registry_with_grain_v2_that_refuses_strong_grain() -> prism_core::registry::Registry {
    let mut grain = common::builtin_variant("builtin.grain");
    grain.version = 2;
    grain.luau = Some(prism_core::tool::LuauScript {
        needs: Vec::new(),
        source: "return { migrate = { [1] = function(p)\n\
                   if p.amount > 50 then error('too strong for v2') end\n\
                   return { amount = p.amount / 2 }\n\
                 end } }"
            .into(),
    });
    prism_luau::attach(&mut grain, &prism_luau::Host::without_capabilities()).unwrap();
    let mut reg = registry();
    reg.replace_tool(grain).unwrap();
    reg
}

#[test]
fn an_instance_whose_migrate_fails_is_skipped() {
    let eng = prism_core::engine::KeyedEngine::new(
        gpu(),
        registry_with_grain_v2_that_refuses_strong_grain(),
    )
    .engine;

    let mut rec = pattern_record(&eng, "migrate-fails");
    push(&eng, &mut rec, "builtin.grain", |p| {
        p.set("amount", 80.0f32)
    });
    push(&eng, &mut rec, "builtin.grain", |p| {
        p.set("amount", 40.0f32)
    });
    rec.edit_as_an_older_app_saved_it(|rec| {
        rec.walk_mut(|i, _| {
            *i = i.as_saved_at_version(1, |_| ());
            std::ops::ControlFlow::<()>::Continue(())
        });
    });
    let saved = rec.clone();
    rec.rec = reopen(&eng, &rec);
    let insts = rec.instances();
    assert_eq!(
        *insts[0],
        *saved.instances()[0],
        "the failed one stays as saved"
    );
    assert_eq!(
        (
            insts[1].tool_version(),
            insts[1].params().at_as::<f32>(param_path!("amount"))
        ),
        (2, Some(20.0))
    );
    let whys: Vec<Skip> = eng.skipped(&rec).iter().map(|s| s.why).collect();
    assert_eq!(
        whys,
        [Skip::Unmigrated {
            saved: 1,
            loaded: 2
        }]
    );
    let issues = eng.validate(&rec);
    assert!(
        issues.iter().all(|i| !matches!(i, Issue::Error { .. })),
        "{issues:?}"
    );
    let mut plain = rec.clone();
    plain.edit(eng.registry(), |plain| {
        plain.remove(prism_core::Place::Stack, 0)
    });
    assert!(max_diff(&render(&eng, &rec), &render(&eng, &plain)) < 1e-6);
    let again = eng
        .with_registry(registry_with_grain_v2_that_refuses_strong_grain())
        .engine;
    assert!(
        again
            .skipped(&rec)
            .iter()
            .any(|s| matches!(s.why, Skip::Unmigrated { .. })),
        "a new engine for the same open record keeps skipping it"
    );
    let grain = again
        .registry()
        .tool(&prism_core::ToolId("builtin.grain".into()))
        .unwrap();
    match grain
        .callbacks
        .migrate(1, saved.instances()[0].params().clone())
    {
        prism_core::tool::HookOutcome::Failed(failure) => {
            assert!(failure.reason.contains("too strong for v2"), "{failure}")
        }
        other => panic!("the strong grain's migrate must fail, got {other:?}"),
    }
}

#[test]
fn a_failed_migration_travels_with_every_copy_of_the_record() {
    let eng = prism_core::engine::KeyedEngine::new(
        gpu(),
        registry_with_grain_v2_that_refuses_strong_grain(),
    )
    .engine;
    let mut rec = pattern_record(&eng, "migrate-fails-copies");
    push(&eng, &mut rec, "builtin.grain", |p| {
        p.set("amount", 80.0f32)
    });
    rec.edit_as_an_older_app_saved_it(|rec| {
        rec.walk_mut(|i, _| {
            *i = i.as_saved_at_version(1, |_| ());
            std::ops::ControlFlow::<()>::Continue(())
        });
    });
    let rec = reopen(&eng, &rec);
    let unmigrated = |copy: &EditRecord| {
        eng.skipped(copy).iter().any(|s| {
            s.tool.0 == "builtin.grain"
                && matches!(
                    s.why,
                    Skip::Unmigrated {
                        saved: 1,
                        loaded: 2
                    }
                )
        })
    };
    assert!(unmigrated(&rec), "reopened");
    assert!(unmigrated(&rec.clone()), "cloned");
    assert!(unmigrated(&reopen(&eng, &rec)), "saved and loaded again");
    let mut pasted = EditRecord::new(rec.source().clone());
    pasted.edit(eng.registry(), |pasted| {
        pasted.paste_stack(rec.stack(), rec.blobs())
    });
    assert!(unmigrated(&pasted), "adopted into another record");
}
