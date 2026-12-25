use crate::common;
use common::*;
use prism_core::engine::KeepWarming;
use prism_core::geom::Pt;
use prism_core::io::Cfa;
use prism_core::params::{Stroke, StrokePoint};
use prism_core::render::{Encoded, Render};
use prism_core::{RenderRequest, RenderScale, Size, ToolId};

const RAW_NOISE_REDUCTION: &str = "bitmvk.raw.noise_reduction";

fn compiled_pipelines(eng: &prism_core::Engine) -> usize {
    eng.debug_stats().pipelines
}

#[test]
fn a_warmed_tool_renders_without_compiling_another_pipeline() {
    let eng = engine();
    let mut rec = pattern_record(&eng, "warmed-tone");
    push(&eng, &mut rec, "bitmvk.tone", |p| {
        set_field(p, "tone", "exposure", 0.5f32)
    });
    let warmed =
        eng.warm_the_pipelines_of(&[ToolId::new("bitmvk.tone")], &[], &|| KeepWarming::Yes);
    assert!(warmed.compiled > 0 && !warmed.stopped_early, "{warmed:?}");
    let before = compiled_pipelines(&eng);
    render(&eng, &rec);
    assert_eq!(
        compiled_pipelines(&eng),
        before,
        "the first render after the warm-up finds every pipeline compiled"
    );
}

#[test]
fn a_warmed_raw_develop_renders_a_mosaic_without_compiling_another_pipeline() {
    let eng = engine();
    let size = Size::new(96, 64);
    let data = (0..size.w * size.h)
        .map(|i| 0.2 + 0.5 * (i % size.w) as f32 / size.w as f32)
        .collect();
    let mut rec = prism_core::testing::add_photo(
        &eng,
        prism_core::testing::mosaic_texels_source("warmed-raw", size, Cfa::bayer("RGGB"), data),
    );
    let noise_reduction = eng
        .registry()
        .tool(&ToolId::new(RAW_NOISE_REDUCTION))
        .expect("the raw noise reduction is built in")
        .clone();
    let inst = rec.instance(&noise_reduction);
    rec.edit(eng.registry(), |rec| {
        rec.raw_mut()
            .expect("a mosaic has a raw block")
            .tools
            .push(inst)
    });
    let demosaic = rec.raw().expect("a raw block").demosaic.tool().clone();
    let warmed =
        eng.warm_the_pipelines_of(&[demosaic, ToolId::new(RAW_NOISE_REDUCTION)], &[], &|| {
            KeepWarming::Yes
        });
    assert!(!warmed.stopped_early);
    let before = compiled_pipelines(&eng);
    render(&eng, &rec);
    let shrunk = Render::final_render(RenderRequest::full(RenderScale::new(0.25)));
    eng.render(&rec, &shrunk, Encoded).unwrap();
    assert_eq!(
        compiled_pipelines(&eng),
        before,
        "the first develop after the warm-up finds every pipeline compiled"
    );
}

#[test]
fn a_warm_up_asked_to_stop_compiles_nothing() {
    let eng = engine();
    let warmed =
        eng.warm_the_pipelines_of(&[ToolId::new("bitmvk.tone")], &[], &|| KeepWarming::StopNow);
    assert_eq!(warmed.compiled, 0);
    assert!(warmed.stopped_early);
    assert_eq!(compiled_pipelines(&eng), 0);
}

const TONE: &str = "bitmvk.tone";
const PRESENCE: &str = "bitmvk.presence";

fn a_photo_with_tone_and_the_pixel_fast_path_of_presence(eng: &prism_core::Engine) -> Photo {
    let mut rec = pattern_record(eng, "warmed-tone-and-presence");
    push(eng, &mut rec, TONE, |p| {
        set_field(p, "tone", "exposure", 0.5f32)
    });
    push(eng, &mut rec, PRESENCE, |p| {
        set_field(p, "presence", "vibrance", 30.0f32)
    });
    rec
}

#[test]
fn two_consecutive_pixel_tools_warmed_together_render_without_compiling_another_pipeline() {
    let eng = engine();
    let rec = a_photo_with_tone_and_the_pixel_fast_path_of_presence(&eng);
    let edited_together = [vec![ToolId::new(TONE), ToolId::new(PRESENCE)]];
    let warmed = eng.warm_the_pipelines_of(&[], &edited_together, &|| KeepWarming::Yes);
    assert_eq!(warmed.panicked, 0);
    assert!(!warmed.stopped_early);
    let before = compiled_pipelines(&eng);
    render(&eng, &rec);
    assert_eq!(
        compiled_pipelines(&eng),
        before,
        "the first render of the two tools finds their fused pipeline compiled"
    );
}

#[test]
fn two_consecutive_pixel_tools_warmed_only_alone_compile_their_fused_pipeline_on_the_first_render()
{
    let eng = engine();
    let rec = a_photo_with_tone_and_the_pixel_fast_path_of_presence(&eng);
    let alone = [ToolId::new(TONE), ToolId::new(PRESENCE)];
    eng.warm_the_pipelines_of(&alone, &[], &|| KeepWarming::Yes);
    let before = compiled_pipelines(&eng);
    render(&eng, &rec);
    assert_eq!(
        compiled_pipelines(&eng) - before,
        1,
        "the fused pipeline of the two tools is its own pipeline"
    );
}

#[test]
fn tools_that_do_not_fuse_into_one_pixel_run_are_not_warmed_together() {
    let eng = engine();
    let internal_only = eng.warm_the_pipelines_of(&[], &[], &|| KeepWarming::Yes);
    let before = compiled_pipelines(&eng);
    let a_run_of_one = vec![ToolId::new(TONE)];
    let with_a_tool_that_reads_the_mosaic =
        vec![ToolId::new(TONE), ToolId::new(RAW_NOISE_REDUCTION)];
    let with_an_unknown_tool = vec![ToolId::new(TONE), ToolId::new("bitmvk.no_such_tool")];
    let warmed = eng.warm_the_pipelines_of(
        &[],
        &[
            a_run_of_one,
            with_a_tool_that_reads_the_mosaic,
            with_an_unknown_tool,
        ],
        &|| KeepWarming::Yes,
    );
    assert_eq!(warmed, internal_only);
    assert_eq!(compiled_pipelines(&eng), before);
}

#[test]
fn a_warm_up_on_a_lost_gpu_compiles_nothing_and_stops() {
    let gpu = prism_core::GpuContext::headless().expect("a GPU adapter of the test's own");
    let eng = prism_core::engine::KeyedEngine::new(gpu.clone(), registry()).engine;
    gpu.mark_lost();
    let warmed = eng.warm_the_pipelines_of(&[ToolId::new(TONE)], &[], &|| KeepWarming::Yes);
    assert_eq!(warmed.compiled, 0);
    assert_eq!(warmed.panicked, 0);
    assert!(warmed.stopped_early);
    assert_eq!(compiled_pipelines(&eng), 0);
}

#[test]
fn a_warmed_mask_renders_without_compiling_another_pipeline_for_its_source() {
    const BRUSH: &str = "bitmvk.mask.brush";
    let stroke = Stroke {
        points: vec![StrokePoint {
            at: Pt::new(0.5, 0.5),
            pressure: 1.0,
        }],
        radius: 0.2,
        hardness: 0.5,
        flow: 1.0,
        erase: false,
    };
    for source in ["bitmvk.mask.linear", "bitmvk.mask.luminance", BRUSH] {
        let compiled_by_a_render_after_warming = |tools: &[ToolId]| {
            let eng = engine();
            let mut rec = pattern_record(&eng, "warmed-mask");
            let source = inst(&eng, &mut rec, source, |p| {
                if source == BRUSH {
                    p.set("strokes", vec![stroke.clone()])
                }
            });
            let inside = inst(&eng, &mut rec, TONE, |p| {
                set_field(p, "tone", "exposure", 0.5f32)
            });
            let stack = masked(
                &mut rec,
                "mask",
                vec![layer(source, prism_core::Combine::Add)],
                vec![prism_core::edit::StackEntry::Tool(inside)],
            );
            rec.edit(eng.registry(), |rec| {
                rec.push(
                    prism_core::Place::Stack,
                    prism_core::edit::StackEntry::Masked(stack),
                )
            });
            eng.warm_the_pipelines_of(tools, &[], &|| KeepWarming::Yes);
            let before = compiled_pipelines(&eng);
            render(&eng, &rec);
            compiled_pipelines(&eng) - before
        };
        let cold = compiled_by_a_render_after_warming(&[]);
        let warmed = compiled_by_a_render_after_warming(&[ToolId::new(source)]);
        assert_eq!(cold - warmed, 1, "{source}");
    }
}
