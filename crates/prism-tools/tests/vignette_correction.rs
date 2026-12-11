mod common;

use prism_core::RenderScale;
use prism_core::render::{Encoded, Render};
use common::{Photo, add_photo, engine, mosaic_texels_source, px, raw_vignette_status, render, srgb_decode};
use prism_core::io::{GainGrid, GainMap, LensInfo, SourceImage};
use prism_core::tool::{FrameProbe, ProbeValue};
use prism_core::{EditRecord, Engine, Size, ToolId};
use prism_tools::vignette_correction::falloff_at;
use std::sync::Arc;

const W: u32 = 120;
const H: u32 = 80;

fn radius(x: f32, y: f32) -> f32 {
    let (w, h) = (W as f32, H as f32);
    let (dx, dy) = (x - w * 0.5, y - h * 0.5);
    (dx * dx + dy * dy).sqrt() / (0.5 * (w * w + h * h).sqrt())
}

fn record(
    eng: &Engine,
    name: &str,
    k: [f32; 3],
    meta: impl FnOnce(&mut SourceImage),
) -> Photo {
    let data = (0..H)
        .flat_map(|y| (0..W).map(move |x| (x, y)))
        .map(|(x, y)| 0.3 * falloff_at(k, radius(x as f32 + 0.5, y as f32 + 0.5)))
        .collect();
    let mut img = mosaic_texels_source(name, Size::new(W, H), prism_core::io::Cfa::bayer("RGGB"), data);
    meta(&mut img);
    add_photo(eng, img)
}

fn with_tool(eng: &Engine, mut rec: Photo) -> Photo {
    let def = eng
        .registry()
        .tool(&ToolId::new("builtin.raw.vignette"))
        .unwrap()
        .clone();
    let inst = rec.instance(&def);
    rec.raw.as_mut().unwrap().tools.push(inst);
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
    let k = prism_tools::lensfun::profile(&info, None).unwrap().k_r1_at_photo_corners;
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
        .map(|site| GainGrid::new([nx, ny], [0.0, 0.0], [1.0 / (nx - 1) as f32, 1.0 / (ny - 1) as f32], (0..ny)
                .flat_map(|j| (0..nx).map(move |i| (i, j)))
                .map(|(i, j)| {
                    1.0 / shading_falloff(
                        site,
                        i as f32 / (nx - 1) as f32,
                        j as f32 / (ny - 1) as f32,
                    )
                })
                .collect()).unwrap())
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
    let mut img = mosaic_texels_source(name, Size::new(W, H), prism_core::io::Cfa::bayer("RGGB"), data);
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
    assert!(
        prism_tools::vignette_correction::encode_gain_map(&shading_map()).is_some(),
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

    let inst = rec.raw.as_ref().unwrap().tools[0].id();
    let value = eng.frame_probe_value(&rec, inst).unwrap().unwrap();
    assert_eq!(value.stat[3], 2.0);
    assert_eq!(
        Some(value.data.clone()),
        prism_tools::vignette_correction::encode_gain_map(&shading_map())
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
    let inst = rec.raw.as_ref().unwrap().tools[0].id();
    assert_eq!(
        eng.frame_probe_value(&rec, inst).unwrap(),
        None,
        "cache only: nothing until a render has computed it, and asking develops nothing"
    );
    assert_eq!(eng.debug_stats().probe_inputs, 0);
    render(&eng, &rec);
    let value = eng.frame_probe_value(&rec, inst).unwrap().unwrap();
    assert_eq!(value.stat, [0.0; 4]);
    let ctx = eng.tool_ctx(&rec, inst).unwrap();
    assert_eq!(raw_vignette_status(&ctx, Some(&value)).as_deref(), Some("Unavailable"));

    let rec = with_tool(&eng, record(&eng, "vig-some", K, |_| {}));
    let inst = rec.raw.as_ref().unwrap().tools[0].id();
    render(&eng, &rec);
    let value = eng.frame_probe_value(&rec, inst).unwrap().unwrap();
    assert_eq!(value.stat[3], 1.0);
    let ctx = eng.tool_ctx(&rec, inst).unwrap();
    assert_eq!(raw_vignette_status(&ctx, Some(&value)).as_deref(), Some("Estimated"));

    let demosaic = rec.raw.as_ref().unwrap().demosaic.id();
    assert_eq!(eng.frame_probe_value(&rec, demosaic).unwrap(), None);
}

fn engine_with_probe(name: &str, compute: prism_core::tool::ProbeComputeFn) -> (Engine, Photo, prism_core::InstanceId) {
    let mut def = prism_tools::builtin_variant("builtin.raw.vignette");
    def.id = ToolId::new(&format!("test.raw.{name}"));
    def.callbacks.set_frame_probe(FrameProbe { needed: None, compute });
    let mut reg = common::registry();
    reg.add_tool(def.clone()).unwrap();
    let eng = Engine::new(common::gpu(), reg);
    let mut rec = record(&eng, name, [0.0; 3], |_| {});
    let inst = rec.instance(&def);
    let id = inst.id();
    rec.raw.as_mut().unwrap().tools.push(inst);
    (eng, rec, id)
}

fn failure_reported(eng: &Engine, rec: &prism_core::EditRecord, id: prism_core::InstanceId) -> Option<prism_core::ToolFailure> {
    eng.validate(rec).into_iter().find_map(|i| match i {
        prism_core::Issue::Advisory { at, advice: prism_core::Advice::Failed { failure, .. } } if at == id => Some(failure),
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
    eng.render(&rec, &Render::preview(prism_core::RenderRequest::full(RenderScale::SOURCE), prism_core::render::NEVER_STALE), Encoded)
        .unwrap_or_else(|e| panic!("a failed probe does not fail the render: {e}"));
    assert_eq!(eng.frame_probe_value(&rec, id).unwrap(), None, "a failed probe is never cached");
    assert_eq!(
        failure_reported(&eng, &rec, id),
        Some(prism_core::ToolFailure::ProbeTooLarge { got: ProbeValue::MAX_DATA + 1, limit: ProbeValue::MAX_DATA })
    );
}

fn counted_probe(calls: &Arc<std::sync::atomic::AtomicU32>, answer: impl Fn(u32) -> prism_core::tool::HookResult<ProbeValue> + Send + Sync + 'static) -> prism_core::tool::ProbeComputeFn {
    let counted = calls.clone();
    Arc::new(move |_, _| prism_core::tool::Recorded::reading_everything(answer(counted.fetch_add(1, std::sync::atomic::Ordering::SeqCst))))
}

fn probe_failure(reason: &str, fault: prism_core::tool::HookFault) -> Option<prism_core::ToolFailure> {
    let hook = prism_core::tool::Hook::Probe;
    Some(prism_core::ToolFailure::Hook(prism_core::tool::HookFailure { hook, reason: reason.into(), fault }))
}

#[test]
fn a_failed_probe_is_cached_as_a_failure_until_the_record_changes() {
    let calls = Arc::new(std::sync::atomic::AtomicU32::new(0));
    let (eng, mut rec, id) = engine_with_probe("broken-probe", counted_probe(&calls, |_| Err("the estimate broke".into())));
    let full = Render::preview(prism_core::RenderRequest::full(RenderScale::SOURCE), prism_core::render::NEVER_STALE);
    for _ in 0..3 {
        eng.render(&rec, &full, Encoded).unwrap_or_else(|e| panic!("a failed probe does not fail the render: {e}"));
    }
    let mut without_the_tool = (*rec).clone();
    without_the_tool.raw.as_mut().unwrap().tools.retain(|t| t.id() != id);
    assert_eq!(
        eng.render(&rec, &full, Encoded).unwrap().0.data,
        eng.render(&without_the_tool, &full, Encoded).unwrap().0.data,
        "a tool whose probe failed is left out, never run with a zero probe"
    );
    assert_eq!(calls.load(std::sync::atomic::Ordering::SeqCst), 1, "the failure is cached under the probe's key");
    assert_eq!(eng.frame_probe_value(&rec, id).unwrap(), None, "a failure is never read as the probe's value");
    assert_eq!(failure_reported(&eng, &rec, id), probe_failure("the estimate broke", prism_core::tool::HookFault::Errored));
    rec.raw.as_mut().unwrap().tools.iter_mut().find(|t| t.id() == id).unwrap().params.set("chromatic_aberration", false);
    eng.render(&rec, &full, Encoded).unwrap();
    assert_eq!(calls.load(std::sync::atomic::Ordering::SeqCst), 2, "a changed record changes the key and so runs the probe again");
}

#[test]
fn a_probe_stopped_by_the_backstop_is_not_cached_and_runs_again() {
    let calls = Arc::new(std::sync::atomic::AtomicU32::new(0));
    let backstop = || prism_core::tool::HookError {
        reason: "ran longer than the 120 s backstop".into(),
        fault: prism_core::tool::HookFault::TimedOut,
    };
    let (eng, rec, id) = engine_with_probe("backstop-probe", counted_probe(&calls, move |_| Err(backstop())));
    let full = Render::preview(prism_core::RenderRequest::full(RenderScale::SOURCE), prism_core::render::NEVER_STALE);
    for _ in 0..3 {
        eng.render(&rec, &full, Encoded).unwrap();
    }
    assert_eq!(calls.load(std::sync::atomic::Ordering::SeqCst), 3, "the backstop is not a function of the probe's reads");
    assert!(eng.debug_stats().cache_entries == 0, "nothing rendered without the tool is kept for a later render");
    assert_eq!(failure_reported(&eng, &rec, id), probe_failure("ran longer than the 120 s backstop", prism_core::tool::HookFault::TimedOut));
}

#[test]
fn closing_the_source_drops_its_probe_failures() {
    let calls = Arc::new(std::sync::atomic::AtomicU32::new(0));
    let (eng, rec, id) = engine_with_probe("closed-probe", counted_probe(&calls, |_| Err("the estimate broke".into())));
    eng.render(&rec, &Render::preview(prism_core::RenderRequest::full(RenderScale::SOURCE), prism_core::render::NEVER_STALE), Encoded).unwrap();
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
    let k = prism_tools::lensfun::profile(&info, None).unwrap().k_r1_at_photo_corners;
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
    use prism_tools::lensfun::{Db, set_lens_profiles};
    let eng = engine();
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
    let inst = rec.raw.as_ref().unwrap().tools[0].id();
    let status = |eng: &Engine| {
        let value = eng.frame_probe_value(&rec, inst).unwrap();
        raw_vignette_status(&eng.tool_ctx(&rec, inst).unwrap(), value.as_deref()).unwrap()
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
    set_lens_profiles(&eng, &[Db::from_xml(&xml).unwrap()]);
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

    set_lens_profiles(&eng, &[]);
    render(&eng, &rec);
    assert_eq!(status(&eng), "Estimated");
}

fn counting_the_real_probe(
    calls: &Arc<std::sync::atomic::AtomicU32>,
    last_reads: &Arc<std::sync::Mutex<Option<prism_core::tool::ParamReads>>>,
) -> prism_core::tool::ProbeComputeFn {
    let vignette = prism_tools::builtin("builtin.raw.vignette").def();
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
    let (eng, mut rec, id) = engine_with_probe("toggles", counting_the_real_probe(&calls, &last_reads));
    let probes = |eng: &Engine, rec: &Photo| {
        render(eng, rec);
        calls.load(std::sync::atomic::Ordering::SeqCst)
    };
    assert_eq!(probes(&eng, &rec), 1);
    let read = last_reads.lock().unwrap().clone();
    let read_paths = |reads: &Option<prism_core::tool::ParamReads>| match reads {
        Some(prism_core::tool::ParamReads::Paths(paths)) => paths.iter().map(ToString::to_string).collect::<Vec<_>>(),
        other => panic!("the Luau probe records the paths it reads, got {other:?}"),
    };
    assert_eq!(read_paths(&read), ["vignetting"]);
    let tool = rec.raw.as_mut().unwrap().tools.iter_mut().find(|t| t.id() == id).unwrap();
    tool.params.set("distortion", prism_core::ParamValue::Bool(false));
    assert_eq!(probes(&eng, &rec), 1, "the probe never read `distortion`");
}
