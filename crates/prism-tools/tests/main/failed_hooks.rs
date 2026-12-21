use crate::common;

use common::*;
use prism_core::edit::StackEntry;
use prism_core::tool::{Caller, ToolDef};
use prism_core::{Engine, ParamValue};

const MANIFEST_BODY: &str = r#"
id = "test.halo_fails_above_half"
version = 1
name = "Halo fails above half"
icon = "icon.svg"


[[params]]
key = "amount"
label = "Amount"
kind = { float = { default = 0.0, min = 0.0, max = 1.0, unit = "plain" } }

[kind]
type = "filter"
output = "out"

[[kind.passes]]
name = "out"
wgsl = "out.wgsl"
reach = { hook = true }
writes = { name = "out", format = "rgba16f" }
"#;

fn manifest() -> &'static str {
    static STATED: std::sync::LazyLock<String> =
        std::sync::LazyLock::new(|| prism_core::package::in_this_package_format(MANIFEST_BODY));
    &STATED
}

const HALVES_THE_IMAGE: &str = "fn run(ctx: PassCtx, p: Params) -> vec4f { let c = textureLoad(core_input, ctx.px, 0); return vec4f(c.rgb * 0.5, c.a); }";

const HOOKS: &str = r#"
return {
  reach = function(p) if p.amount > 0.5 then error("no reach above half") end return { render_px = 2 } end,
  handles = function() error("no handles for this crop") end,
}
"#;

fn halo_fails_above_half() -> ToolDef {
    tool_from(manifest(), HOOKS)
}

fn tool_from(manifest: &str, hooks: &str) -> ToolDef {
    let files: Vec<(&str, &[u8])> = vec![
        ("tool.toml", manifest.as_bytes()),
        ("icon.svg", b"<svg/>"),
        ("out.wgsl", HALVES_THE_IMAGE.as_bytes()),
        ("tool.luau", hooks.as_bytes()),
    ];
    let mut def =
        ToolDef::from_files(&|n| files.iter().find(|(f, _)| *f == n).map(|(_, b)| b.to_vec()))
            .unwrap();
    prism_tools::attach_hooks(&mut def).unwrap();
    def
}

fn engine_with(def: &ToolDef) -> Engine {
    let mut reg = registry();
    reg.add_tool(def.clone()).unwrap();
    prism_core::engine::KeyedEngine::new(gpu(), reg).engine
}

fn set_amount(eng: &Engine, rec: &mut prism_core::EditRecord, amount: f32) {
    let last = rec.stack().last().expect("the tool is the last entry").id();
    rec.edit(eng.registry(), |rec| {
        rec.find_mut(last)
            .unwrap()
            .params_checked_on_drop(eng.registry())
            .set("amount", ParamValue::Float(amount))
    });
}

#[test]
fn a_filter_whose_halo_fails_is_left_out_of_the_render_and_reported() {
    let def = halo_fails_above_half();
    let eng = engine_with(&def);
    let mut rec = pattern_record(&eng, "halo-fails");
    let without = render(&eng, &rec);
    let inst = rec.instance(&def);
    let id = inst.id();
    rec.edit(eng.registry(), |rec| {
        rec.push(prism_core::Place::Stack, StackEntry::Tool(inst))
    });
    set_amount(&eng, &mut rec, 0.25);
    assert!(
        max_diff(&render(&eng, &rec), &without) > 0.1,
        "below half the tool runs"
    );
    assert_eq!(eng.remembered_failure(&rec, id), None);

    set_amount(&eng, &mut rec, 0.75);
    let failed = render(&eng, &rec);
    assert_eq!(
        max_diff(&failed, &without),
        0.0,
        "the photo renders as if the tool were not there"
    );
    let reason = eng
        .remembered_failure(&rec, id)
        .expect("the failure is reported on the tool's row")
        .to_string();
    assert!(reason.contains("no reach above half"), "{reason}");

    set_amount(&eng, &mut rec, 0.25);
    render(&eng, &rec);
    assert_eq!(
        eng.remembered_failure(&rec, id),
        None,
        "a render where the tool runs clears its failure"
    );
}

#[test]
fn a_canvas_hook_that_keeps_failing_does_not_stop_the_tool_rendering() {
    let def = halo_fails_above_half();
    let eng = engine_with(&def);
    let mut rec = pattern_record(&eng, "handles-fail");
    let without = render(&eng, &rec);
    let inst = rec.instance(&def);
    let id = inst.id();
    rec.edit(eng.registry(), |rec| {
        rec.push(prism_core::Place::Stack, StackEntry::Tool(inst))
    });
    set_amount(&eng, &mut rec, 0.25);
    for _ in 0..10 {
        eng.handles(Caller::Plan, &rec, id).unwrap_err();
    }
    assert!(
        max_diff(&render(&eng, &rec), &without) > 0.1,
        "the tool still renders"
    );
}

#[test]
fn a_tool_whose_reach_failed_many_times_runs_again_as_soon_as_its_value_allows() {
    let def = halo_fails_above_half();
    let eng = engine_with(&def);
    let mut rec = pattern_record(&eng, "halo-recovers");
    let without = render(&eng, &rec);
    let inst = rec.instance(&def);
    rec.edit(eng.registry(), |rec| {
        rec.push(prism_core::Place::Stack, StackEntry::Tool(inst))
    });
    for drag in 0..12 {
        set_amount(&eng, &mut rec, 0.6 + drag as f32 * 0.01);
        assert_eq!(
            max_diff(&render(&eng, &rec), &without),
            0.0,
            "above half the tool is left out"
        );
    }
    set_amount(&eng, &mut rec, 0.25);
    assert!(
        max_diff(&render(&eng, &rec), &without) > 0.1,
        "back below half the tool runs at once"
    );
}

#[test]
fn a_render_with_a_failing_tool_asks_its_reach_once() {
    let mut def = halo_fails_above_half();
    let calls = std::sync::Arc::new(std::sync::atomic::AtomicU32::new(0));
    let counted = calls.clone();
    def.callbacks
        .set_reach(std::sync::Arc::new(move |_, p, _, _| {
            counted.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
            match p.at_as::<f32>(prism_core::param_path!("amount")) {
                Some(amount) if amount > 0.5 => Err("no reach above half".to_string().into()),
                _ => Ok(prism_core::tool::Length::RenderPx(2.0)),
            }
        }));
    let eng = engine_with(&def);
    let mut rec = pattern_record(&eng, "halo-once");
    let inst = rec.instance(&def);
    rec.edit(eng.registry(), |rec| {
        rec.push(prism_core::Place::Stack, StackEntry::Tool(inst))
    });
    set_amount(&eng, &mut rec, 0.75);
    render(&eng, &rec);
    assert_eq!(
        calls.load(std::sync::atomic::Ordering::SeqCst),
        1,
        "planned once, no render restarted without the tool"
    );
}

#[test]
fn a_canvas_call_after_a_failed_render_leaves_the_row_failed() {
    let def = halo_fails_above_half();
    let eng = engine_with(&def);
    let mut rec = pattern_record(&eng, "row-stays-failed");
    let inst = rec.instance(&def);
    let id = inst.id();
    rec.edit(eng.registry(), |rec| {
        rec.push(prism_core::Place::Stack, StackEntry::Tool(inst))
    });
    set_amount(&eng, &mut rec, 0.75);
    render(&eng, &rec);
    eng.handles(Caller::Plan, &rec, id).unwrap_err();
    eng.screen_to_tool(Caller::Plan, &rec, id, prism_core::Pt::new(0.5, 0.5))
        .unwrap();
    assert!(
        eng.remembered_failure(&rec, id).is_some(),
        "calls that never asked the failing hook do not clear it"
    );
}

#[test]
fn dragging_another_tools_slider_through_abandoned_frames_leaves_the_failed_row_failed() {
    let def = halo_fails_above_half();
    let eng = engine_with(&def);
    let mut rec = pattern_record(&eng, "abandoned-frames");
    let failing = rec.instance(&def);
    let failing_id = failing.id();
    rec.edit(eng.registry(), |rec| {
        rec.push(prism_core::Place::Stack, StackEntry::Tool(failing))
    });
    set_amount(&eng, &mut rec, 0.75);
    let dragged = rec.instance(&def);
    let dragged_id = dragged.id();
    rec.edit(eng.registry(), |rec| {
        rec.push(prism_core::Place::Stack, StackEntry::Tool(dragged))
    });
    render(&eng, &rec);
    assert!(
        eng.remembered_failure(&rec, failing_id).is_some(),
        "the failing tool's row is marked"
    );

    let always_stale: prism_core::render::Cancel<'static> = &|| true;
    for drag in 0..6 {
        set_amount(&eng, &mut rec, 0.1 + drag as f32 * 0.03);
        let abandoned = prism_core::render::Render::live_preview(
            prism_core::RenderRequest::full(prism_core::RenderScale::SOURCE),
            dragged_id,
            always_stale,
        );
        assert!(
            eng.render(&rec, &abandoned, prism_core::render::Encoded)
                .is_err(),
            "a newer frame abandons this one"
        );
        assert!(
            eng.remembered_failure(&rec, failing_id).is_some(),
            "an abandoned frame settles nothing"
        );
    }
}

#[test]
fn a_render_abandoned_at_any_point_settles_nothing_and_only_a_finished_one_clears_the_mark() {
    let def = halo_fails_above_half();
    let eng = engine_with(&def);
    let mut rec = pattern_record(&eng, "abandoned-anywhere");
    let inst = rec.instance(&def);
    let id = inst.id();
    rec.edit(eng.registry(), |rec| {
        rec.push(prism_core::Place::Stack, StackEntry::Tool(inst))
    });
    set_amount(&eng, &mut rec, 0.75);
    render(&eng, &rec);
    assert!(
        eng.remembered_failure(&rec, id).is_some(),
        "the failing tool's row is marked"
    );
    set_amount(&eng, &mut rec, 0.25);
    const MORE_CANCEL_CHECKS_THAN_A_RENDER_MAKES: usize = 10_000;
    for checks_before_abandoning in 0..MORE_CANCEL_CHECKS_THAN_A_RENDER_MAKES {
        let checks = std::sync::atomic::AtomicUsize::new(0);
        let abandon =
            || checks.fetch_add(1, std::sync::atomic::Ordering::SeqCst) >= checks_before_abandoning;
        let render = prism_core::render::Render::preview(
            prism_core::RenderRequest::full(prism_core::RenderScale::SOURCE),
            &abandon,
        );
        if eng
            .render(&rec, &render, prism_core::render::Encoded)
            .is_ok()
        {
            assert_eq!(
                eng.remembered_failure(&rec, id),
                None,
                "the finished render clears the mark"
            );
            return;
        }
        assert!(
            eng.remembered_failure(&rec, id).is_some(),
            "a render abandoned after {checks_before_abandoning} checks settles nothing"
        );
    }
    panic!("no render finished within {MORE_CANCEL_CHECKS_THAN_A_RENDER_MAKES} cancel checks");
}

#[test]
fn an_export_in_which_a_tool_failed_is_refused_and_names_the_tool() {
    let mut def = halo_fails_above_half();
    def.callbacks
        .set_reach(std::sync::Arc::new(|_, _, ctx, _| match ctx.scale {
            s if s > 0.9 => Err("no reach at full resolution".to_string().into()),
            _ => Ok(prism_core::tool::Length::RenderPx(2.0)),
        }));
    let eng = engine_with(&def);
    let mut rec = pattern_record(&eng, "export-fails");
    let inst = rec.instance(&def);
    rec.edit(eng.registry(), |rec| {
        rec.push(prism_core::Place::Stack, StackEntry::Tool(inst))
    });
    let half = prism_core::render::Render::preview(
        prism_core::RenderRequest::full(prism_core::RenderScale::new(0.5)),
        prism_core::render::NEVER_STALE,
    );
    eng.render(&rec, &half, prism_core::render::Encoded)
        .expect("the preview runs the tool");
    let exported = eng.export_image(
        &rec,
        prism_core::ExportEncoder::Format(prism_core::ExportFormat::Png8),
        prism_core::ExportSize::Original,
        None,
    );
    let Err(prism_core::EngineError::ToolsFailedInExport(failed)) = exported else {
        panic!("the export is refused, got {:?}", exported.map(|_| ()))
    };
    let reason = failed.to_string();
    assert!(
        reason.contains("test.halo_fails_above_half")
            && reason.contains("no reach at full resolution"),
        "{reason}"
    );
}

#[test]
fn a_tool_whose_identity_hook_fails_is_left_out_marked_on_its_row_and_refuses_export() {
    let def = tool_from(
        &manifest().replace(
            "icon = \"icon.svg\"",
            "icon = \"icon.svg\"\nidentity = \"hook\"",
        ),
        &HOOKS.replace(
            "return {",
            "return {\n  identity = function() error(\"no identity for this tool\") end,",
        ),
    );
    let eng = engine_with(&def);
    let mut rec = pattern_record(&eng, "identity-fails");
    let without = render(&eng, &rec);
    let inst = rec.instance(&def);
    let id = inst.id();
    rec.edit(eng.registry(), |rec| {
        rec.push(prism_core::Place::Stack, StackEntry::Tool(inst))
    });
    set_amount(&eng, &mut rec, 0.25);
    assert_eq!(
        max_diff(&render(&eng, &rec), &without),
        0.0,
        "the tool is left out"
    );
    let row = eng
        .remembered_failure(&rec, id)
        .expect("the row is marked")
        .to_string();
    assert!(row.contains("no identity for this tool"), "{row}");
    let advised = eng
        .validate(&rec)
        .into_iter()
        .filter(|i| matches!(i, prism_core::Issue::Advisory { at, .. } if *at == id))
        .count();
    assert_eq!(
        advised, 1,
        "the row's advice comes from the one failed set, once"
    );
    let refusal = export_refusal(&eng, &rec);
    assert!(refusal.contains("no identity for this tool"), "{refusal}");
}

fn export_refusal(eng: &Engine, rec: &prism_core::EditRecord) -> String {
    let exported = eng.export_image(
        rec,
        prism_core::ExportEncoder::Format(prism_core::ExportFormat::Png8),
        prism_core::ExportSize::Original,
        None,
    );
    let Err(prism_core::EngineError::ToolsFailedInExport(failed)) = exported else {
        panic!("the export is refused, got {:?}", exported.map(|_| ()))
    };
    failed.to_string()
}

fn quarter_preview() -> prism_core::render::Render<'static> {
    prism_core::render::Render::preview(
        prism_core::RenderRequest::full(prism_core::RenderScale::new(0.25)),
        prism_core::render::NEVER_STALE,
    )
}

#[test]
fn a_demosaic_whose_reach_fails_only_at_source_scale_fails_the_plan_not_a_tile() {
    let mut def = common::builtin_variant("bitmvk.demosaic.bilinear");
    def.id = prism_core::ToolId::new("test.demosaic_reach_fails_at_source_scale");
    let prism_core::tool::ToolKind::Demosaic(demosaic) = &mut def.kind else {
        panic!("bilinear is a demosaic")
    };
    for pass in &mut demosaic.graph.passes {
        pass.reach = Some(prism_core::tool::Reach {
            length: prism_core::tool::ReachLength::Hook,
            along: Default::default(),
        });
    }
    const SOURCE_SCALE: f32 = 1.0;
    def.callbacks
        .set_reach(std::sync::Arc::new(|_, _, ctx, _| match ctx.scale {
            s if s >= SOURCE_SCALE => Err("no reach at source scale".to_string().into()),
            _ => Ok(prism_core::tool::Length::RenderPx(2.0)),
        }));
    let eng = engine_with(&def);
    let sensor = |x: u32, y: u32| ((x * 7 + y * 3) % 16) as f32 / 16.0;
    let mut rec = add_photo(
        &eng,
        mosaic_source(
            "raw-reach",
            prism_core::Size::new(64, 48),
            prism_core::io::Cfa::bayer("RGGB"),
            sensor,
        ),
    );
    let demosaic = rec.instance(&def);
    let id = demosaic.id();
    rec.edit(eng.registry(), |rec| {
        rec.raw_mut().expect("a mosaic photo is developed").demosaic = demosaic
    });
    let failed = |r: prism_core::Result<()>| match r {
        Err(e @ prism_core::EngineError::DemosaicFailed { at, .. }) => {
            let said = e.to_string();
            at == id
                && said.contains("no reach at source scale")
                && said.starts_with(&def.name)
                && !said.contains(&def.id.0)
        }
        _ => false,
    };
    let preview = eng
        .render(&rec, &quarter_preview(), prism_core::render::Encoded)
        .map(drop);
    assert!(
        failed(preview),
        "a demosaic cannot be left out, so the plan refuses the render and names it"
    );
    let exported = eng.export_image(
        &rec,
        prism_core::ExportEncoder::Format(prism_core::ExportFormat::Png8),
        prism_core::ExportSize::Original,
        None,
    );
    assert!(
        failed(exported.map(drop)),
        "the export is refused the same way"
    );
}

#[test]
fn a_raw_filter_writes_a_mosaic_and_a_raw_pixel_tool_reaches_nothing() {
    let mosaic_filter = |format: &str| {
        manifest()
            .replace(
                "icon = \"icon.svg\"",
                "icon = \"icon.svg\"\ninput = \"mosaic\"",
            )
            .replace("format = \"rgba16f\"", &format!("format = \"{format}\""))
    };
    let added = |manifest: String| {
        let files: Vec<(&str, &[u8])> = vec![
            ("tool.toml", manifest.as_bytes()),
            ("icon.svg", b"<svg/>"),
            ("out.wgsl", HALVES_THE_IMAGE.as_bytes()),
            ("tool.luau", HOOKS.as_bytes()),
        ];
        let mut def =
            ToolDef::from_files(&|n| files.iter().find(|(f, _)| *f == n).map(|(_, b)| b.to_vec()))
                .unwrap();
        prism_tools::attach_hooks(&mut def).unwrap();
        registry()
            .add_tool(def)
            .map(drop)
            .map_err(|e| e.to_string())
    };
    let refused = added(mosaic_filter("rgba16f")).unwrap_err();
    assert!(refused.contains("r32f for masks and mosaics"), "{refused}");
    added(mosaic_filter("r32f")).expect("a filter of the mosaic writes one sample per site");
    let ceiling = common::mosaic_ceiling_tool();
    for scale in [0.25, 1.0] {
        assert_eq!(
            ceiling
                .reach(Caller::Plan, &ceiling.default_params(), &hook_ctx(scale))
                .unwrap(),
            prism_core::tool::ReachPx::NONE,
            "a pixel tool reaches nothing"
        );
    }
}

#[test]
fn a_geometry_tool_whose_inverse_map_errors_is_skipped_and_marked_and_refuses_export() {
    let mut def = common::builtin_variant("bitmvk.geometry");
    def.id = prism_core::ToolId::new("test.geometry_without_a_map");
    def.callbacks.set_inverse(std::sync::Arc::new(|_, _, _| {
        Err("no inverse map".to_string().into())
    }));
    let eng = engine_with(&def);
    let mut rec = pattern_record(&eng, "geometry-without-a-map");
    let without = render(&eng, &rec);
    let mut inst = rec.instance(&def);
    set_field(
        &mut inst.params_checked_on_drop(eng.registry()),
        "geometry",
        "rotate",
        5.0f32,
    );
    let id = inst.id();
    rec.edit(eng.registry(), |rec| {
        rec.push(prism_core::Place::Stack, StackEntry::Tool(inst))
    });
    assert_eq!(
        max_diff(&render(&eng, &rec), &without),
        0.0,
        "the photo renders as if the tool were not there"
    );
    let reason = eng
        .remembered_failure(&rec, id)
        .expect("the row is marked")
        .to_string();
    assert!(reason.contains("no inverse map"), "{reason}");
    assert!(export_refusal(&eng, &rec).contains("no inverse map"));
}

#[test]
fn a_handle_drag_over_a_tool_whose_bounds_never_return_waits_one_gesture_ceiling_and_the_next_move_does_not_ask_again()
 {
    use prism_core::tool::{HookError, HookFault};
    use std::sync::atomic::{AtomicU32, Ordering};
    use std::time::{Duration, Instant};
    const A_PLAN_WAITS_THIS_LONG_FOR_THE_HOOK: Duration = Duration::from_secs(5);
    const A_MOVE_THAT_CALLS_NO_SLOW_HOOK_TAKES_LESS: Duration = Duration::from_secs(2);
    let gesture_calls = std::sync::Arc::new(AtomicU32::new(0));
    let mut def = common::builtin_variant("bitmvk.geometry");
    def.id = prism_core::ToolId::new("test.geometry_whose_bounds_never_return");
    let counted = gesture_calls.clone();
    def.callbacks
        .set_bounds(std::sync::Arc::new(move |caller, _, _, _| match caller {
            Caller::Gesture => {
                counted.fetch_add(1, Ordering::SeqCst);
                Err(HookError {
                    reason: "ran longer than the gesture ceiling".into(),
                    fault: HookFault::TimedOut,
                })
            }
            Caller::Plan => {
                std::thread::sleep(A_PLAN_WAITS_THIS_LONG_FOR_THE_HOOK);
                Err(HookError {
                    reason: "ran longer than the plan ceiling".into(),
                    fault: HookFault::TimedOut,
                })
            }
        }));
    let eng = engine_with(&def);
    let mut rec = pattern_record(&eng, "bounds-never-return");
    let mut inst = rec.instance(&def);
    set_field(
        &mut inst.params_checked_on_drop(eng.registry()),
        "geometry",
        "rotate",
        5.0f32,
    );
    let id = inst.id();
    rec.edit(eng.registry(), |rec| {
        rec.push(prism_core::Place::Stack, StackEntry::Tool(inst))
    });
    let first_move = Instant::now();
    let _ = eng.handles(Caller::Gesture, &rec, id);
    let _ = eng.screen_to_tool(Caller::Gesture, &rec, id, prism_core::Pt::new(0.5, 0.5));
    assert!(
        first_move.elapsed() < A_MOVE_THAT_CALLS_NO_SLOW_HOOK_TAKES_LESS,
        "the drag's layout asks the hook as a gesture, never under the plan ceiling"
    );
    assert_eq!(
        gesture_calls.load(Ordering::SeqCst),
        1,
        "the first move asks the hook once and stalls it"
    );
    let _ = eng.handles(Caller::Gesture, &rec, id);
    let _ = eng.screen_to_tool(Caller::Gesture, &rec, id, prism_core::Pt::new(0.5, 0.5));
    assert_eq!(
        gesture_calls.load(Ordering::SeqCst),
        1,
        "the next move does not ask the stalled hook again"
    );
}

#[test]
fn a_point_map_built_for_a_gesture_runs_under_the_caller_of_each_call() {
    use std::sync::{Arc, Mutex};
    let callers_of_points = Arc::new(Mutex::new(Vec::new()));
    let mut def = common::builtin_variant("bitmvk.geometry");
    def.id = prism_core::ToolId::new("test.geometry_that_notes_its_callers");
    let noted = callers_of_points.clone();
    def.callbacks.set_inverse(Arc::new(move |_, _, _| {
        let noted = noted.clone();
        let identity: prism_core::tool::PointMap =
            Arc::new(move |caller, points: &[prism_core::Pt]| {
                noted.lock().unwrap().push(caller);
                Ok(points.to_vec())
            });
        Ok(identity)
    }));
    let eng = engine_with(&def);
    let mut rec = pattern_record(&eng, "point-map-callers");
    let mut inst = rec.instance(&def);
    set_field(
        &mut inst.params_checked_on_drop(eng.registry()),
        "geometry",
        "rotate",
        5.0f32,
    );
    let id = inst.id();
    rec.edit(eng.registry(), |rec| {
        rec.push(prism_core::Place::Stack, StackEntry::Tool(inst))
    });
    let _ = eng.handles(Caller::Gesture, &rec, id);
    callers_of_points.lock().unwrap().clear();
    render(&eng, &rec);
    let callers = callers_of_points.lock().unwrap().clone();
    assert!(
        !callers.is_empty(),
        "the render maps its region through the tool"
    );
    assert!(
        callers.iter().all(|c| *c == Caller::Plan),
        "a render's points run under the plan, whoever built the layout: {callers:?}"
    );
}

fn out_of_memory_once() -> impl Fn() -> Result<(), prism_core::tool::HookError> {
    let already_failed = std::sync::atomic::AtomicBool::new(false);
    move || match already_failed.swap(true, std::sync::atomic::Ordering::SeqCst) {
        true => Ok(()),
        false => Err(prism_core::tool::HookError {
            reason: "the script's memory is full".into(),
            fault: prism_core::tool::HookFault::OutOfMemory,
        }),
    }
}

fn assert_left_out_once_then_runs(def: &ToolDef, source: &str) {
    let eng = engine_with(def);
    let mut rec = pattern_record(&eng, source);
    let without = render(&eng, &rec);
    let inst = rec.instance(def);
    rec.edit(eng.registry(), |rec| {
        rec.push(prism_core::Place::Stack, StackEntry::Tool(inst))
    });
    set_amount(&eng, &mut rec, 0.25);
    assert_eq!(
        max_diff(&render(&eng, &rec), &without),
        0.0,
        "the render in which the hook ran out of memory leaves the tool out"
    );
    assert!(
        max_diff(&render(&eng, &rec), &without) > 0.1,
        "the next render of the same edit runs the tool"
    );
}

#[test]
fn a_tool_whose_reach_ran_out_of_memory_once_runs_in_the_next_render_of_the_same_edit() {
    let mut def = halo_fails_above_half();
    let fails_once = out_of_memory_once();
    def.callbacks
        .set_reach(std::sync::Arc::new(move |_, _, _, _| {
            fails_once().map(|()| prism_core::tool::Length::RenderPx(2.0))
        }));
    assert_left_out_once_then_runs(&def, "reach-out-of-memory-once");
}

#[test]
fn a_tool_whose_identity_ran_out_of_memory_once_runs_in_the_next_render_of_the_same_edit() {
    let mut def = halo_fails_above_half();
    let fails_once = out_of_memory_once();
    def.identity = prism_core::tool::Identity::ByHook;
    def.callbacks.set_identity(std::sync::Arc::new(move |_, _| {
        fails_once().map(|()| false)
    }));
    assert_left_out_once_then_runs(&def, "identity-out-of-memory-once");
}
