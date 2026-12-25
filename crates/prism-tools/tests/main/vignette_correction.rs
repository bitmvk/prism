use crate::common;
mod vignette_reference;

use common::{
    Photo, add_photo, engine, mosaic_texels_source, px, raw_vignette_status, render, srgb_decode,
};
use prism_core::RenderScale;
use prism_core::io::{GainGrid, GainMap, LensInfo, SourceImage};
use prism_core::render::{Encoded, Render};
use prism_core::tool::Caller;
use prism_core::tool::{FrameProbe, ProbeValue};
use prism_core::{EditRecord, Engine, Size, ToolId};
use std::sync::Arc;
use vignette_reference::falloff_at;

const W: u32 = 120;
const H: u32 = 80;

fn radius(x: f32, y: f32) -> f32 {
    let (w, h) = (W as f32, H as f32);
    let (dx, dy) = (x - w * 0.5, y - h * 0.5);
    (dx * dx + dy * dy).sqrt() / (0.5 * (w * w + h * h).sqrt())
}

fn record(eng: &Engine, name: &str, k: [f32; 3], meta: impl FnOnce(&mut SourceImage)) -> Photo {
    let data = (0..H)
        .flat_map(|y| (0..W).map(move |x| (x, y)))
        .map(|(x, y)| 0.3 * falloff_at(k, radius(x as f32 + 0.5, y as f32 + 0.5)))
        .collect();
    let mut img = mosaic_texels_source(
        name,
        Size::new(W, H),
        prism_core::io::Cfa::bayer("RGGB"),
        data,
    );
    meta(&mut img);
    add_photo(eng, img)
}

fn with_tool(eng: &Engine, mut rec: Photo) -> Photo {
    let def = eng
        .registry()
        .tool(&ToolId::new("bitmvk.raw.vignette"))
        .unwrap()
        .clone();
    let inst = rec.instance(&def);
    rec.edit(eng.registry(), |rec| {
        rec.raw_mut().unwrap().tools.push(inst)
    });
    rec
}

fn corner_ratio(eng: &Engine, rec: &EditRecord) -> f32 {
    let p = render(eng, rec);
    let lin = |x, y| srgb_decode(px(&p, x, y)[1]);
    lin(2, 2) / lin(W / 2, H / 2)
}

const K: [f32; 3] = [-0.45, 0.0, 0.0];

fn check(eng: &Engine, rec: Photo, tolerance: f32) {
    let before = corner_ratio(eng, &rec);
    assert!(before < 0.7, "the test mosaic is vignetted: {before}");
    let after = corner_ratio(eng, &with_tool(eng, rec));
    assert!(
        (after - 1.0).abs() < tolerance,
        "corner / centre after: {after}"
    );
}

#[test]
fn camera_gain_map_flattens_the_falloff() {
    let eng = engine();
    let (nx, ny) = (9u32, 7u32);
    let gains = (0..ny)
        .flat_map(|j| (0..nx).map(move |i| (i, j)))
        .map(|(i, j)| {
            let (u, v) = (i as f32 / (nx - 1) as f32, j as f32 / (ny - 1) as f32);
            1.0 / falloff_at(K, radius(u * W as f32, v * H as f32))
        })
        .collect();
    let rec = record(&eng, "vig-camera", K, |img| {
        let spacing = [1.0 / (nx - 1) as f32, 1.0 / (ny - 1) as f32];
        let grid = GainGrid::new([nx, ny], [0.0, 0.0], spacing, gains).unwrap();
        img.shading = Some(Arc::new(GainMap::single(grid)));
    });
    check(&eng, rec, 0.04);
}

#[test]
fn lens_profile_flattens_the_falloff() {
    let eng = engine();
    let info = LensInfo {
        camera_make: "Sony".into(),
        camera_model: "NEX-7".into(),
        lens_make: "Sony".into(),
        lens_model: "E 16mm F2.8".into(),
        focal_length: Some(16.0),
        f_number: Some(4.5),
        crop_factor: None,
    };
    let k = prism_tools::lensfun::profile(&info, &[])
        .unwrap()
        .k_r1_at_photo_corners;
    let rec = record(&eng, "vig-lens", k, |img| img.lens = Some(Arc::new(info)));
    check(&eng, rec, 0.04);
}

#[test]
fn estimate_flattens_a_plain_vignetted_frame() {
    let eng = engine();
    let rec = record(&eng, "vig-estimate", K, |_| {});
    check(&eng, rec, 0.15);
}

#[test]
fn an_unvignetted_frame_without_metadata_is_left_alone() {
    let eng = engine();
    let rec = record(&eng, "vig-flat", [0.0; 3], |_| {});
    let after = corner_ratio(&eng, &with_tool(&eng, rec));
    assert!((after - 1.0).abs() < 0.01, "{after}");
}

fn shading_falloff(site: (u32, u32), u: f32, v: f32) -> f32 {
    let strength = match site {
        (0, 0) => 0.6,
        (1, 1) => 0.5,
        _ => 0.35,
    };
    let (dx, dy) = ((u - 0.35) * 1.5, v - 0.45);
    1.0 - strength * (dx * dx + dy * dy)
}

fn shading_map() -> GainMap {
    let (nx, ny) = (41u32, 31u32);
    let grids = [(0, 0), (1, 0), (0, 1), (1, 1)]
        .into_iter()
        .map(|site| {
            GainGrid::new(
                [nx, ny],
                [0.0, 0.0],
                [1.0 / (nx - 1) as f32, 1.0 / (ny - 1) as f32],
                (0..ny)
                    .flat_map(|j| (0..nx).map(move |i| (i, j)))
                    .map(|(i, j)| {
                        1.0 / shading_falloff(
                            site,
                            i as f32 / (nx - 1) as f32,
                            j as f32 / (ny - 1) as f32,
                        )
                    })
                    .collect(),
            )
            .unwrap()
        })
        .collect();
    GainMap::new([2, 2], grids).unwrap()
}

fn shaded_record(eng: &Engine, name: &str) -> Photo {
    let data = (0..H)
        .flat_map(|y| (0..W).map(move |x| (x, y)))
        .map(|(x, y)| {
            let (u, v) = ((x as f32 + 0.5) / W as f32, (y as f32 + 0.5) / H as f32);
            0.3 * shading_falloff((x % 2, y % 2), u, v)
        })
        .collect();
    let mut img = mosaic_texels_source(
        name,
        Size::new(W, H),
        prism_core::io::Cfa::bayer("RGGB"),
        data,
    );
    img.shading = Some(Arc::new(shading_map()));
    add_photo(eng, img)
}

fn rgb(p: &prism_core::render::Pixels<prism_core::render::EncodedIn>, x: u32, y: u32) -> [f32; 3] {
    let c = px(p, x, y);
    [srgb_decode(c[0]), srgb_decode(c[1]), srgb_decode(c[2])]
}

#[test]
fn camera_gain_maps_remove_colour_shading_and_off_centre_falloff() {
    let eng = engine();
    let rec = shaded_record(&eng, "vig-colour");
    let before = render(&eng, &rec);
    let (l, r) = (rgb(&before, 3, H / 2), rgb(&before, W - 4, H / 2));
    let mut camera = common::hook_ctx(1.0);
    camera.shading = Some(Arc::new(shading_map()));
    assert_eq!(
        raw_vignette_status(&camera, None).as_deref(),
        Some("Camera data"),
        "the radial estimate would not take this map's place: it is a valid camera map"
    );
    assert!(
        l[1] > r[1] * 1.15,
        "off-centre: the right edge is darker {l:?} {r:?}"
    );
    assert!(
        r[1] > r[0] * 1.1,
        "colour shading: the right edge is not neutral {r:?}"
    );

    let rec = with_tool(&eng, rec);
    let after = render(&eng, &rec);
    let centre = rgb(&after, W / 2, H / 2);
    for y in (3..H - 3).step_by(7) {
        for x in (3..W - 3).step_by(7) {
            let c = rgb(&after, x, y);
            for ch in 0..3 {
                assert!(
                    (c[ch] / centre[1] - 1.0).abs() < 0.03,
                    "({x},{y}) channel {ch}: {c:?} vs centre {centre:?}"
                );
            }
        }
    }

    let inst = rec.raw().unwrap().tools[0].id();
    let value = eng.frame_probe_value(&rec, inst).unwrap().unwrap();
    assert_eq!(value.stat[3], 2.0);
    let gains: Vec<f32> = shading_map()
        .grids()
        .iter()
        .flat_map(|g| g.gains().to_vec())
        .collect();
    assert_eq!(value.data[..2], [2.0, 2.0], "the period");
    assert_eq!(
        value.data[value.data.len() - gains.len()..],
        gains[..],
        "every grid's gains follow the headers"
    );

    eng.set_max_tile(48);
    let tiled = render(&eng, &rec);
    eng.set_max_tile(4096);
    assert!(common::max_diff(&after, &tiled) < 1e-5);
}

#[test]
fn frame_probe_value_reports_an_empty_estimate_as_unavailable() {
    let eng = engine();
    let rec = with_tool(&eng, record(&eng, "vig-none", [0.0; 3], |_| {}));
    let inst = rec.raw().unwrap().tools[0].id();
    assert_eq!(
        eng.frame_probe_value(&rec, inst).unwrap(),
        None,
        "cache only: nothing until a render has computed it, and asking develops nothing"
    );
    assert_eq!(eng.debug_stats().probe_inputs, 0);
    render(&eng, &rec);
    let value = eng.frame_probe_value(&rec, inst).unwrap().unwrap();
    assert_eq!(value.stat, [0.0; 4]);
    let ctx = eng.tool_ctx(Caller::Plan, &rec, inst).unwrap();
    assert_eq!(
        raw_vignette_status(&ctx, Some(&value)).as_deref(),
        Some("Unavailable")
    );

    let rec = with_tool(&eng, record(&eng, "vig-some", K, |_| {}));
    let inst = rec.raw().unwrap().tools[0].id();
    render(&eng, &rec);
    let value = eng.frame_probe_value(&rec, inst).unwrap().unwrap();
    assert_eq!(value.stat[3], 1.0);
    let ctx = eng.tool_ctx(Caller::Plan, &rec, inst).unwrap();
    assert_eq!(
        raw_vignette_status(&ctx, Some(&value)).as_deref(),
        Some("Estimated")
    );

    let demosaic = rec.raw().unwrap().demosaic.id();
    assert_eq!(eng.frame_probe_value(&rec, demosaic).unwrap(), None);
}

fn engine_with_probe(
    name: &str,
    compute: prism_core::tool::ProbeComputeFn,
) -> (Engine, Photo, prism_core::InstanceId) {
    let mut def = common::builtin_variant("bitmvk.raw.vignette");
    def.id = ToolId::new(&format!("test.raw.{name}"));
    def.callbacks.set_frame_probe(FrameProbe {
        needed: None,
        compute,
    });
    let mut reg = common::registry();
    reg.add_tool(def.clone()).unwrap();
    let eng = common::engine_on(common::gpu_whose_driver_never_swaps_a_running_shader(), reg);
    let mut rec = record(&eng, name, [0.0; 3], |_| {});
    let inst = rec.instance(&def);
    let id = inst.id();
    rec.edit(eng.registry(), |rec| {
        rec.raw_mut().unwrap().tools.push(inst)
    });
    (eng, rec, id)
}

fn failure_reported(
    eng: &Engine,
    rec: &prism_core::EditRecord,
    id: prism_core::InstanceId,
) -> Option<prism_core::ToolFailure> {
    eng.validate(rec).into_iter().find_map(|i| match i {
        prism_core::Issue::Advisory {
            at,
            advice: prism_core::Advice::Failed { failure, .. },
        } if at == id => Some(failure),
        _ => None,
    })
}

#[test]
fn probe_data_over_the_limit_renders_without_the_probe_and_is_reported() {
    let (eng, rec, id) = engine_with_probe(
        "big-probe",
        Arc::new(|_, _| {
            prism_core::tool::Recorded::reading_everything(Ok(ProbeValue {
                stat: [1.0; 4],
                data: vec![1.0; ProbeValue::MAX_DATA + 1],
            }))
        }),
    );
    eng.render(
        &rec,
        &Render::preview(
            prism_core::RenderRequest::full(RenderScale::SOURCE),
            prism_core::render::NEVER_STALE,
        ),
        Encoded,
    )
    .unwrap_or_else(|e| panic!("a failed probe does not fail the render: {e}"));
    assert_eq!(
        eng.frame_probe_value(&rec, id).unwrap(),
        None,
        "a failed probe is never cached"
    );
    assert_eq!(
        failure_reported(&eng, &rec, id),
        Some(prism_core::ToolFailure::ProbeTooLarge {
            got: ProbeValue::MAX_DATA + 1,
            limit: ProbeValue::MAX_DATA
        })
    );
}

fn counted_probe(
    calls: &Arc<std::sync::atomic::AtomicU32>,
    answer: impl Fn(u32) -> prism_core::tool::HookResult<ProbeValue> + Send + Sync + 'static,
) -> prism_core::tool::ProbeComputeFn {
    let counted = calls.clone();
    Arc::new(move |_, _| {
        prism_core::tool::Recorded::reading_everything(answer(
            counted.fetch_add(1, std::sync::atomic::Ordering::SeqCst),
        ))
    })
}

fn probe_failure(
    reason: &str,
    fault: prism_core::tool::HookFault,
) -> Option<prism_core::ToolFailure> {
    let hook = prism_core::tool::Hook::Probe;
    Some(prism_core::ToolFailure::Hook(
        prism_core::tool::HookFailure {
            hook,
            reason: reason.into(),
            fault,
        },
    ))
}

#[test]
fn a_failed_probe_is_cached_as_a_failure_until_the_record_changes() {
    let calls = Arc::new(std::sync::atomic::AtomicU32::new(0));
    let (eng, mut rec, id) = engine_with_probe(
        "broken-probe",
        counted_probe(&calls, |_| Err("the estimate broke".into())),
    );
    let full = Render::preview(
        prism_core::RenderRequest::full(RenderScale::SOURCE),
        prism_core::render::NEVER_STALE,
    );
    for _ in 0..3 {
        eng.render(&rec, &full, Encoded)
            .unwrap_or_else(|e| panic!("a failed probe does not fail the render: {e}"));
    }
    let mut without_the_tool = (*rec).clone();
    without_the_tool.edit(eng.registry(), |without_the_tool| {
        without_the_tool
            .raw_mut()
            .unwrap()
            .tools
            .retain(|t| t.id() != id)
    });
    assert_eq!(
        eng.render(&rec, &full, Encoded).unwrap().0.data,
        eng.render(&without_the_tool, &full, Encoded)
            .unwrap()
            .0
            .data,
        "a tool whose probe failed is left out, never run with a zero probe"
    );
    assert_eq!(
        calls.load(std::sync::atomic::Ordering::SeqCst),
        1,
        "the failure is cached under the probe's key"
    );
    assert_eq!(
        eng.frame_probe_value(&rec, id).unwrap(),
        None,
        "a failure is never read as the probe's value"
    );
    assert_eq!(
        failure_reported(&eng, &rec, id),
        probe_failure("the estimate broke", prism_core::tool::HookFault::Errored)
    );
    rec.edit(eng.registry(), |rec| {
        rec.raw_mut()
            .unwrap()
            .tools
            .iter_mut()
            .find(|t| t.id() == id)
            .unwrap()
            .params_checked_on_drop(eng.registry())
            .set("chromatic_aberration", false)
    });
    eng.render(&rec, &full, Encoded).unwrap();
    assert_eq!(
        calls.load(std::sync::atomic::Ordering::SeqCst),
        2,
        "a changed record changes the key and so runs the probe again"
    );
}

#[test]
fn a_probe_stopped_by_its_time_limit_is_not_cached_and_runs_again() {
    let calls = Arc::new(std::sync::atomic::AtomicU32::new(0));
    let stopped = || prism_core::tool::HookError {
        reason: "ran longer than 120000 ms".into(),
        fault: prism_core::tool::HookFault::TimedOut,
    };
    let (eng, rec, id) = engine_with_probe(
        "time-limited-probe",
        counted_probe(&calls, move |_| Err(stopped())),
    );
    let full = Render::preview(
        prism_core::RenderRequest::full(RenderScale::SOURCE),
        prism_core::render::NEVER_STALE,
    );
    for _ in 0..3 {
        eng.render(&rec, &full, Encoded).unwrap();
    }
    assert_eq!(
        calls.load(std::sync::atomic::Ordering::SeqCst),
        3,
        "the time limit is not a function of the probe's reads"
    );
    assert!(
        eng.debug_stats().cache_entries == 0,
        "nothing rendered without the tool is kept for a later render"
    );
    assert_eq!(
        failure_reported(&eng, &rec, id),
        probe_failure(
            "ran longer than 120000 ms",
            prism_core::tool::HookFault::TimedOut
        )
    );
}

#[test]
fn closing_the_source_drops_its_probe_failures() {
    let calls = Arc::new(std::sync::atomic::AtomicU32::new(0));
    let (eng, rec, id) = engine_with_probe(
        "closed-probe",
        counted_probe(&calls, |_| Err("the estimate broke".into())),
    );
    eng.render(
        &rec,
        &Render::preview(
            prism_core::RenderRequest::full(RenderScale::SOURCE),
            prism_core::render::NEVER_STALE,
        ),
        Encoded,
    )
    .unwrap();
    assert!(eng.remembered_failure(&rec, id).is_some());
    let Photo { handle, rec } = rec;
    drop(handle);
    assert_eq!(eng.remembered_failure(&rec, id), None);
}

#[test]
fn metadata_corrections_skip_the_probe_develop() {
    let eng = engine();
    let rec = with_tool(&eng, shaded_record(&eng, "vig-no-develop-camera"));
    render(&eng, &rec);
    assert_eq!(eng.debug_stats().probe_inputs, 0, "camera data");

    let info = LensInfo {
        camera_make: "Sony".into(),
        camera_model: "NEX-7".into(),
        lens_make: "Sony".into(),
        lens_model: "E 16mm F2.8".into(),
        focal_length: Some(16.0),
        f_number: Some(4.5),
        crop_factor: None,
    };
    let k = prism_tools::lensfun::profile(&info, &[])
        .unwrap()
        .k_r1_at_photo_corners;
    let rec = with_tool(
        &eng,
        record(&eng, "vig-no-develop-lens", k, |img| {
            img.lens = Some(Arc::new(info))
        }),
    );
    render(&eng, &rec);
    assert_eq!(eng.debug_stats().probe_inputs, 0, "lens profile");

    let rec = with_tool(&eng, record(&eng, "vig-develop-estimate", K, |_| {}));
    render(&eng, &rec);
    assert_eq!(
        eng.debug_stats().probe_inputs,
        1,
        "the estimate develops its input once"
    );
    render(&eng, &rec);
    assert_eq!(eng.debug_stats().probe_inputs, 1, "and reuses it");
}

#[test]
fn user_lens_profiles_replace_the_estimate_after_set() {
    use prism_tools::lensfun::{IndexedDb, set_lens_profiles};
    let prism_core::engine::KeyedEngine {
        engine: eng,
        host_data: key,
    } = common::keyed_engine();
    let info = LensInfo {
        camera_make: "Testmaker".into(),
        camera_model: "TC-1".into(),
        lens_make: "Testmaker".into(),
        lens_model: "TM 50mm f/2".into(),
        focal_length: Some(50.0),
        f_number: Some(2.0),
        crop_factor: None,
    };
    let rec = with_tool(
        &eng,
        record(&eng, "vig-user", K, |img| img.lens = Some(Arc::new(info))),
    );
    let inst = rec.raw().unwrap().tools[0].id();
    let status = |eng: &Engine| {
        let value = eng.frame_probe_value(&rec, inst).unwrap();
        raw_vignette_status(
            &eng.tool_ctx(Caller::Plan, &rec, inst).unwrap(),
            value.as_deref(),
        )
        .unwrap()
    };
    render(&eng, &rec);
    assert_eq!(status(&eng), "Estimated");

    let xml = format!(
        r#"<lensdatabase>
            <camera><maker>Testmaker</maker><model>TC-1</model><mount>Test Mount</mount>
                <cropfactor>1.5</cropfactor></camera>
            <lens><maker>Testmaker</maker><model>TM 50mm f/2</model><mount>Test Mount</mount>
                <cropfactor>1.5</cropfactor><calibration>
                <vignetting model="pa" focal="50" aperture="2" distance="1000"
                    k1="{}" k2="{}" k3="{}"/>
            </calibration></lens>
        </lensdatabase>"#,
        K[0], K[1], K[2]
    );
    set_lens_profiles(
        &eng,
        &key,
        vec![std::sync::Arc::new(IndexedDb::from_xml(&xml).unwrap())],
    );
    assert_eq!(
        eng.frame_probe_value(&rec, inst).unwrap(),
        None,
        "probes were dropped"
    );
    assert_eq!(
        status(&eng),
        "Lens profile: Testmaker TM 50mm f/2 (imported)"
    );
    let after = corner_ratio(&eng, &rec);
    assert!(
        (after - 1.0).abs() < 0.04,
        "the exact profile flattens it: {after}"
    );
    let value = eng.frame_probe_value(&rec, inst).unwrap().unwrap();
    assert_eq!(value.stat, [K[0], K[1], K[2], 1.0]);

    set_lens_profiles(&eng, &key, Vec::new());
    render(&eng, &rec);
    assert_eq!(status(&eng), "Estimated");
}

fn counting_the_real_probe(
    calls: &Arc<std::sync::atomic::AtomicU32>,
    last_reads: &Arc<std::sync::Mutex<Option<prism_core::tool::ParamReads>>>,
) -> prism_core::tool::ProbeComputeFn {
    let vignette = prism_tools::builtin("bitmvk.raw.vignette").def();
    let real = vignette.callbacks.frame_probe().unwrap().compute.clone();
    let (counted, noted) = (calls.clone(), last_reads.clone());
    Arc::new(move |p, pc| {
        counted.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
        let recorded = real(p, pc);
        *noted.lock().unwrap() = Some(recorded.reads.clone());
        recorded
    })
}

#[test]
fn the_probe_does_not_rerun_when_distortion_toggles() {
    let calls = Arc::new(std::sync::atomic::AtomicU32::new(0));
    let last_reads = Arc::new(std::sync::Mutex::new(None));
    let (eng, mut rec, id) =
        engine_with_probe("toggles", counting_the_real_probe(&calls, &last_reads));
    let probes = |eng: &Engine, rec: &Photo| {
        render(eng, rec);
        calls.load(std::sync::atomic::Ordering::SeqCst)
    };
    assert_eq!(probes(&eng, &rec), 1);
    let read = last_reads.lock().unwrap().clone();
    let read_paths = |reads: &Option<prism_core::tool::ParamReads>| match reads {
        Some(prism_core::tool::ParamReads::Paths(paths)) => {
            paths.iter().map(ToString::to_string).collect::<Vec<_>>()
        }
        other => panic!("the Luau probe records the paths it reads, got {other:?}"),
    };
    assert_eq!(read_paths(&read), ["vignetting"]);
    rec.edit(eng.registry(), |rec| {
        let tool = rec
            .raw_mut()
            .unwrap()
            .tools
            .iter_mut()
            .find(|t| t.id() == id)
            .unwrap();
        tool.params_checked_on_drop(eng.registry())
            .set("distortion", prism_core::ParamValue::Bool(false));
    });
    assert_eq!(probes(&eng, &rec), 1, "the probe never read `distortion`");
}

const VIGNETTE: &str = "bitmvk.raw.vignette";
const PROBE_MODE_RADIAL: f32 = 1.0;
const PROBE_MODE_CAMERA_GRIDS: f32 = 2.0;
const AN_ESTIMATE_BRIGHTENS_THE_CORNERS_BY_AT_MOST_ONE_STOP: f32 = 2.0;

fn probed(ctx: &prism_core::tool::Ctx, input: prism_core::tool::CpuImage) -> ProbeValue {
    let def = prism_tools::builtin(VIGNETTE).def();
    let probe = def
        .callbacks
        .frame_probe()
        .expect("the vignette tool probes the frame");
    let pc = prism_core::tool::ProbeCtx {
        input,
        working: Default::default(),
        ctx: ctx.clone(),
    };
    probe
        .compute(&def.default_params(), &pc)
        .value
        .unwrap_or_else(|e| panic!("the probe failed: {e}"))
}

fn scene(x: f32, y: f32) -> f32 {
    let hash = |i: i32, j: i32| {
        let h = (i.wrapping_mul(73_856_093) ^ j.wrapping_mul(19_349_663)) as u32;
        let h = h.wrapping_mul(2_654_435_761);
        (h >> 8) as f32 / (1 << 24) as f32
    };
    let (u, v) = (x * 0.9 + y * 0.25, y * 0.95 - x * 0.2);
    let cell = 0.6;
    let (fi, fj) = (u / cell, v / cell);
    let (i, j) = (fi.floor() as i32, fj.floor() as i32);
    let soft = |t: f32| (t.fract() * 2.0 - 1.0).abs().powf(0.15);
    let level = (hash(i, j) * 3.0 - 1.5) * soft(fi).min(soft(fj));
    let texture = 0.03 * ((x * 40.0).sin() + (y * 47.0).cos());
    0.18 * (level + texture).exp2()
}

const PROBE_W: u32 = 128;
const PROBE_H: u32 = 85;

fn probe_radius(x: f32, y: f32) -> f32 {
    let (w, h) = (PROBE_W as f32, PROBE_H as f32);
    let (dx, dy) = (x - w * 0.5, y - h * 0.5);
    (dx * dx + dy * dy).sqrt() / (0.5 * (w * w + h * h).sqrt())
}

fn probe_image(f: impl Fn(f32, f32) -> f32) -> prism_core::tool::CpuImage {
    let data = (0..PROBE_H)
        .flat_map(|y| (0..PROBE_W).map(move |x| (x, y)))
        .map(|(x, y)| {
            let v = f(x as f32 + 0.5, y as f32 + 0.5);
            [v, v, v, 1.0]
        })
        .collect();
    prism_core::tool::CpuImage {
        size: Size::new(PROBE_W, PROBE_H),
        data,
    }
}

fn estimated_corner_gain(f: impl Fn(f32, f32) -> f32) -> f32 {
    let v = probed(&common::hook_ctx(1.0), probe_image(f));
    match v.stat[3] {
        PROBE_MODE_RADIAL => 1.0 / falloff_at([v.stat[0], v.stat[1], v.stat[2]], 1.0),
        _ => 1.0,
    }
}

#[test]
fn the_estimate_finds_most_of_a_synthetic_vignette_and_never_more() {
    for k1 in [-0.3f32, -0.5] {
        let k = [k1, 0.0, 0.0];
        let got = estimated_corner_gain(|x, y| {
            scene(x / 40.0, y / 40.0) * falloff_at(k, probe_radius(x, y))
        });
        let want = 1.0 / (1.0 + k1);
        assert!(
            got > 1.0 + 0.6 * (want - 1.0) && got < want * 1.1,
            "k1 {k1}: corner gain {got}, true {want}"
        );
    }
}

#[test]
fn the_estimate_leaves_an_unvignetted_scene_nearly_alone_and_stays_weak_on_its_gradients() {
    let plain = estimated_corner_gain(|x, y| scene(x / 40.0, y / 40.0));
    assert!(plain < 1.05, "plain texture: {plain}");
    type Gradient = Box<dyn Fn(f32, f32) -> f32>;
    let h = PROBE_H as f32;
    let cases: [(&str, Gradient); 3] = [
        ("brighter top", Box::new(move |_, y| (-1.5 * y / h).exp())),
        ("brighter bottom", Box::new(move |_, y| (1.5 * y / h).exp())),
        (
            "horizon band",
            Box::new(move |_, y| (-3.0 * ((y / h) - 0.5).powi(2) * 4.0).exp()),
        ),
    ];
    for (name, gradient) in cases {
        let g = estimated_corner_gain(|x, y| 0.5 * scene(x / 40.0, y / 40.0) * gradient(x, y));
        assert!(g < 1.12, "{name}: corner gain {g}");
    }
}

#[test]
fn the_estimate_never_overcorrects_a_vignette_under_a_sky_and_is_bounded() {
    let k = [-0.4f32, 0.0, 0.0];
    for dir in [-1.5f32, 1.5] {
        let g = estimated_corner_gain(|x, y| {
            0.5 * scene(x / 40.0, y / 40.0)
                * (dir * y / PROBE_H as f32).exp()
                * falloff_at(k, probe_radius(x, y))
        });
        assert!(g <= 1.1 / (1.0 + k[0]), "sky {dir}: {g}");
    }
    let g = estimated_corner_gain(|x, y| {
        let r = probe_radius(x, y);
        scene(x / 40.0, y / 40.0) * (1.0 - 0.85 * r * r)
    });
    assert!(
        g <= AN_ESTIMATE_BRIGHTENS_THE_CORNERS_BY_AT_MOST_ONE_STOP + 1e-3 && g > 1.3,
        "{g}"
    );
}

#[test]
fn camera_gain_grids_reach_the_shader_as_period_headers_then_gains_and_bad_ones_are_refused() {
    let grid = |g: f32| GainGrid::new([2, 1], [0.25, 0.5], [0.5, 1.0], vec![g, 2.0 * g]).unwrap();
    let with_map = |map: GainMap| {
        let mut c = common::hook_ctx(1.0);
        c.shading = Some(Arc::new(map));
        c
    };
    let good = with_map(GainMap::new([2, 1], vec![grid(1.0), grid(1.5)]).unwrap());
    let v = probed(&good, probe_image(|_, _| 0.3));
    const FIRST_GAINS_AT: f32 = 16.0;
    assert_eq!(v.stat[3], PROBE_MODE_CAMERA_GRIDS);
    assert_eq!(
        v.data,
        [
            vec![2.0, 1.0],
            vec![2.0, 1.0, 0.25, 0.5, 0.5, 1.0, FIRST_GAINS_AT],
            vec![2.0, 1.0, 0.25, 0.5, 0.5, 1.0, FIRST_GAINS_AT + 2.0],
            vec![1.0, 2.0, 1.5, 3.0],
        ]
        .concat()
    );
    for v in [f32::NAN, 9.0, 0.2, 0.0] {
        let bad = GainGrid::new([2, 1], [0.25, 0.5], [0.5, 1.0], vec![v, 3.0]).unwrap();
        let refused = with_map(GainMap::new([2, 1], vec![grid(1.0), bad]).unwrap());
        assert_ne!(
            probed(&refused, probe_image(|_, _| 0.3)).stat[3],
            PROBE_MODE_CAMERA_GRIDS,
            "a gain of {v} refuses the map"
        );
        assert_ne!(
            raw_vignette_status(&refused, None).as_deref(),
            Some("Camera data")
        );
    }
    let dense = GainGrid::new(
        [300, 300],
        [0.0, 0.0],
        [1.0 / 299.0, 1.0 / 299.0],
        vec![1.0; 90_000],
    )
    .unwrap();
    let oversized = with_map(GainMap::new([2, 1], vec![dense, grid(1.5)]).unwrap());
    assert_ne!(
        probed(&oversized, probe_image(|_, _| 0.3)).stat[3],
        PROBE_MODE_CAMERA_GRIDS,
        "over the probe data limit"
    );
}

fn sony_16mm() -> LensInfo {
    LensInfo {
        camera_make: "Sony".into(),
        camera_model: "NEX-7".into(),
        lens_make: "Sony".into(),
        lens_model: "E 16mm F2.8".into(),
        focal_length: Some(16.0),
        f_number: Some(2.8),
        crop_factor: None,
    }
}

#[test]
fn the_status_names_the_correction_by_priority_camera_then_lens_then_estimate() {
    let mut c = common::hook_ctx(1.0);
    assert_eq!(
        raw_vignette_status(&c, None),
        None,
        "an estimate not yet made says nothing"
    );
    assert_eq!(
        raw_vignette_status(&c, Some(&ProbeValue::default())).as_deref(),
        Some("Unavailable")
    );
    assert_eq!(
        raw_vignette_status(&c, Some(&ProbeValue::from([-0.3, 0.0, 0.0, 1.0]))).as_deref(),
        Some("Estimated")
    );
    c.lens = Some(Arc::new(sony_16mm()));
    assert_eq!(
        raw_vignette_status(&c, Some(&ProbeValue::default())).as_deref(),
        Some("Lens profile: Sony E 16mm f/2.8")
    );
    c.shading = Some(Arc::new(
        GainMap::new(
            [1, 1],
            vec![GainGrid::new([3, 1], [0.0, 0.5], [0.5, 1.0], vec![1.5, 1.0, 1.5]).unwrap()],
        )
        .unwrap(),
    ));
    assert_eq!(
        raw_vignette_status(&c, None).as_deref(),
        Some("Camera data")
    );
}

#[test]
fn each_switch_turns_its_own_correction_off_and_v1_corrected_vignetting_only() {
    let def = common::builtin_variant(VIGNETTE);
    let switched = |vignetting: bool, distortion: bool, chromatic_aberration: bool| {
        def.default_params()
            .with("vignetting", vignetting)
            .with("distortion", distortion)
            .with("chromatic_aberration", chromatic_aberration)
    };
    for bits in 0..8u32 {
        let (v, d, ca) = (bits & 1 != 0, bits & 2 != 0, bits & 4 != 0);
        let p = switched(v, d, ca);
        let parts = common::value(def.callbacks.lens_warp(Caller::Plan, &p));
        assert_eq!(
            (parts.distortion, parts.chromatic_aberration),
            (d, ca),
            "{p:?}"
        );
        assert_eq!(
            common::value(def.callbacks.identity(Caller::Plan, &p)),
            !v,
            "only vignetting changes pixels in place"
        );
    }
    let v1 = prism_core::Params::default();
    assert_eq!(
        common::value(def.callbacks.migrate(1, v1)),
        switched(true, false, false)
    );
    let v2 = switched(false, true, false);
    assert_eq!(
        common::value(def.callbacks.migrate(2, v2.clone())),
        v2,
        "a v2 edit is left alone"
    );
}
