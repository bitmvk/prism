use crate::common;
use common::*;
use prism_core::host::MlQuality;
use prism_core::param_path;
use prism_core::tool::{BlobData, ToolDef};
use prism_core::{Engine, ParamValue, Size};
use prism_tools::ai_mask::MaskModels;
use std::path::Path;
use std::sync::{Arc, Mutex};

const W: u32 = 640;
const H: u32 = 480;
const ID: &str = "example.subject_vignette";

fn inside(x: u32, y: u32) -> bool {
    let (x, y) = (x as f32 + 0.5, y as f32 + 0.5);
    (x - 320.0).powi(2) + (y - 240.0).powi(2) < 120.0f32.powi(2)
}

fn setup(
    name: &str,
) -> (
    prism_core::engine::KeyedEngine,
    Photo,
    prism_core::edit::InstanceId,
) {
    let dir = Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/subject-vignette");
    let mut def = ToolDef::from_dir(&dir).unwrap();
    prism_tools::attach_hooks(&mut def).unwrap();
    assert!(
        def.callbacks.defines(prism_core::tool::Hook::Bake)
            && def.callbacks.defines(prism_core::tool::Hook::BakeSize)
    );
    let mut reg = registry();
    reg.add_tool(def).unwrap();
    let prism_core::engine::KeyedEngine {
        engine: eng,
        host_data: key,
    } = prism_core::engine::KeyedEngine::new(gpu(), reg);
    let disc = |x, y| [if inside(x, y) { 0.5 } else { 0.1 }; 3];
    let mut rec = add_photo(&eng, rgb_source(name, Size::new(W, H), disc));
    let id = push(&eng, &mut rec, ID, |p| {
        p.set("amount", 100.0f32);
        p.set("size", 100.0f32);
    });
    (
        prism_core::engine::KeyedEngine {
            engine: eng,
            host_data: key,
        },
        rec,
        id,
    )
}

#[test]
fn the_example_bakes_the_subject_and_spares_it() {
    let (
        prism_core::engine::KeyedEngine {
            engine: eng,
            host_data: key,
        },
        mut rec,
        id,
    ) = setup("luau-bake");
    let runner = Arc::new(Threshold(Mutex::default()));
    let mut models = MaskModels::new(runner.clone());
    models.settings.subject_model = Some("gone".into());
    eng.set_ml(Some(std::sync::Arc::new(models)), &key);
    let before = render(&eng, &rec);
    eng.rebake(&mut rec, id).unwrap_or_else(|e| panic!("{e}"));

    let log = runner.0.lock().unwrap().clone();
    assert_eq!(
        log,
        vec![(
            "test.threshold".to_string(),
            MlQuality::Best,
            Size::new(W, H)
        )],
        "the chosen model is not installed, so the first installed runs, at full size since bake_size asks 1024 px"
    );
    let Some(ParamValue::Blob(Some(r))) = rec
        .find(id)
        .unwrap()
        .params()
        .at(param_path!("subject"))
        .cloned()
    else {
        panic!("no subject blob");
    };
    let blob = rec.blobs().get(&r).unwrap();
    assert_eq!((blob.width, blob.height, blob.channels), (W, H, 1));
    let BlobData::U8(v) = &blob.data else {
        panic!("a mask is stored as u8");
    };
    let at = |x: u32, y: u32| v[(y * W + x) as usize];
    assert_eq!(
        (at(320, 240), at(320, 140), at(5, 5), at(320, 100)),
        (255, 255, 0, 0)
    );
    assert!(
        (1..255).contains(&at(320, 120)),
        "soft at the edge: {}",
        at(320, 120)
    );

    let after = render(&eng, &rec);
    let plain = {
        let mut r = rec.clone();
        r.edit(eng.registry(), |r| r.set_stack(Vec::new()));
        render(&eng, &r)
    };
    let centre = (
        px(&before, 320, 300)[0],
        px(&after, 320, 300)[0],
        px(&plain, 320, 300)[0],
    );
    assert!(
        centre.0 < centre.2 - 0.01,
        "before the bake the vignette reaches it: {centre:?}"
    );
    assert!((centre.1 - centre.2).abs() < DRIVER_TOL, "{centre:?}");
    assert!(px(&after, 2, 2)[0] < 0.5 * px(&plain, 2, 2)[0]);
}

#[test]
fn without_models_the_bake_fails_with_why() {
    let (prism_core::engine::KeyedEngine { engine: eng, .. }, mut rec, id) =
        setup("luau-bake-no-models");
    let e = eng.rebake(&mut rec, id).unwrap_err().to_string();
    assert!(e.contains("no subject model installed"), "{e}");
    assert!(matches!(
        rec.find(id).unwrap().params().at(param_path!("subject")),
        Some(ParamValue::Blob(None)) | None
    ));
}

struct KeepsInput(Mutex<Option<prism_core::tool::CpuImage>>);

impl prism_tools::ai_mask::MaskRunner for KeepsInput {
    fn input_size(&self, _: &prism_core::host::ModelId, _: MlQuality) -> Option<u32> {
        Some(MODEL_INPUT)
    }

    fn subject_models(&self) -> Vec<prism_core::host::ModelId> {
        vec!["test.keeps_input".into()]
    }

    fn run(
        &self,
        _: &prism_core::host::ModelId,
        _: MlQuality,
        image: &prism_core::tool::CpuImage,
        _: &prism_core::color::WorkingSpace,
    ) -> Result<prism_tools::ai_mask::MlMask, String> {
        *self.0.lock().unwrap() = Some(image.clone());
        Ok(prism_tools::ai_mask::MlMask {
            size: image.size,
            values: vec![1.0; (image.size.w * image.size.h) as usize],
        })
    }
}

fn baked_input(max_tile: Option<u32>) -> (prism_core::tool::CpuImage, u64) {
    let (
        prism_core::engine::KeyedEngine {
            engine: eng,
            host_data: key,
        },
        mut rec,
        id,
    ) = setup("luau-bake-tiles");
    if let Some(t) = max_tile {
        assert!(t < W.min(H));
        eng.set_max_tile(t);
    }
    push(&eng, &mut rec, "bitmvk.sharpen", |p| {
        p.set("amount", 150.0f32);
        p.set("radius", 2.0f32);
    });
    rec.edit(eng.registry(), |rec| {
        let last = rec
            .remove(prism_core::Place::Stack, rec.stack().len() - 1)
            .unwrap();
        rec.insert(prism_core::Place::Stack, 0, last);
    });
    let runner = Arc::new(KeepsInput(Mutex::default()));
    eng.set_ml(
        Some(std::sync::Arc::new(MaskModels::new(runner.clone()))),
        &key,
    );
    let tiles_before = eng.debug_stats().tiles_run;
    eng.rebake(&mut rec, id)
        .unwrap_or_else(|e| panic!("max tile {max_tile:?}: {e}"));
    let tiles = eng.debug_stats().tiles_run - tiles_before;
    (
        runner
            .0
            .lock()
            .unwrap()
            .take()
            .expect("the bake ran the model"),
        tiles,
    )
}

#[test]
fn a_bake_larger_than_the_tile_limit_sees_the_untiled_input() {
    const TILE: u32 = 160;
    let ((whole, _), (tiled, tiles)) = (baked_input(None), baked_input(Some(TILE)));
    assert!(
        tiles > 1,
        "a bake over the {TILE} px tile limit reads its input in tiles, not {tiles}"
    );
    assert_eq!((whole.size, tiled.size), (Size::new(W, H), Size::new(W, H)));
    let worst = whole
        .data
        .iter()
        .zip(&tiled.data)
        .flat_map(|(a, b)| (0..4).map(move |c| (a[c] - b[c]).abs()))
        .fold(0.0f32, f32::max);
    assert!(
        worst < DRIVER_TOL,
        "a bake read in {TILE} px tiles differs from one read whole by {worst}"
    );
}

#[test]
fn a_bake_whose_render_raises_a_gpu_error_returns_it_and_writes_no_blob() {
    let (
        prism_core::engine::KeyedEngine {
            engine: eng,
            host_data: key,
        },
        mut rec,
        id,
    ) = setup("luau-bake-gpu-error");
    let runner = Arc::new(KeepsInput(Mutex::default()));
    eng.set_ml(
        Some(std::sync::Arc::new(MaskModels::new(runner.clone()))),
        &key,
    );
    eng.fail_next_run_with_a_gpu_error();
    let e = eng.rebake(&mut rec, id).unwrap_err();
    assert!(matches!(e, prism_core::EngineError::Gpu(_)), "{e}");
    assert!(
        runner.0.lock().unwrap().is_none(),
        "the model never sees a render that failed"
    );
    assert!(matches!(
        rec.find(id).unwrap().params().at(param_path!("subject")),
        Some(ParamValue::Blob(None)) | None
    ));
}

#[derive(Default)]
struct Installable {
    subject: Mutex<Vec<prism_core::host::ModelId>>,
    matting: Mutex<Vec<prism_tools::ai_mask::MattingModel>>,
}

impl prism_tools::ai_mask::MaskRunner for Installable {
    fn input_size(&self, model: &prism_core::host::ModelId, _: MlQuality) -> Option<u32> {
        self.subject
            .lock()
            .unwrap()
            .contains(model)
            .then_some(MODEL_INPUT)
    }

    fn subject_models(&self) -> Vec<prism_core::host::ModelId> {
        self.subject.lock().unwrap().clone()
    }

    fn matting_models(&self) -> Vec<prism_tools::ai_mask::MattingModel> {
        self.matting.lock().unwrap().clone()
    }

    fn run(
        &self,
        _: &prism_core::host::ModelId,
        _: MlQuality,
        image: &prism_core::tool::CpuImage,
        _: &prism_core::color::WorkingSpace,
    ) -> Result<prism_tools::ai_mask::MlMask, String> {
        Ok(prism_tools::ai_mask::MlMask {
            size: image.size,
            values: vec![1.0; (image.size.w * image.size.h) as usize],
        })
    }
}

fn hand_the_installed_models_to(
    eng: &Engine,
    key: &prism_core::engine::HostDataKey,
    runner: &Arc<Installable>,
    chosen_model: &'static str,
) {
    let mut models = MaskModels::new(runner.clone());
    models.settings.subject_model = Some(chosen_model.into());
    eng.set_ml(Some(Arc::new(models)), key);
}

fn baked_with(
    runner: &Arc<Installable>,
    chosen_model: &'static str,
) -> (
    prism_core::engine::KeyedEngine,
    prism_core::edit::InstanceId,
    Photo,
) {
    let (
        prism_core::engine::KeyedEngine {
            engine: eng,
            host_data: key,
        },
        mut rec,
        id,
    ) = setup("luau-bake-installs");
    hand_the_installed_models_to(&eng, &key, runner, chosen_model);
    eng.rebake(&mut rec, id).unwrap_or_else(|e| panic!("{e}"));
    (
        prism_core::engine::KeyedEngine {
            engine: eng,
            host_data: key,
        },
        id,
        rec,
    )
}

fn still_current(eng: &Engine, rec: &Photo, id: prism_core::edit::InstanceId) -> bool {
    let inst = rec.find(id).unwrap();
    inst.bake_read()
        .as_ref()
        .expect("the bake recorded its reads")
        .still_hold_for(inst.params(), &eng.host_data())
}

#[test]
fn a_bake_that_ran_the_fallback_model_goes_stale_once_the_chosen_model_is_installed() {
    let runner = Arc::new(Installable::default());
    runner.subject.lock().unwrap().push("test.fallback".into());
    let (
        prism_core::engine::KeyedEngine {
            engine: eng,
            host_data: key,
        },
        id,
        rec,
    ) = baked_with(&runner, "test.chosen");
    let read = rec.find(id).unwrap().bake_read().unwrap();
    assert!(still_current(&eng, &rec, id));
    runner.subject.lock().unwrap().push("test.chosen".into());
    hand_the_installed_models_to(&eng, &key, &runner, "test.chosen");
    assert!(
        !still_current(&eng, &rec, id),
        "the host would now run the chosen model, not the fallback the bake ran: {read:?}"
    );
}

#[test]
fn a_bake_whose_matting_was_skipped_goes_stale_once_a_fitting_matting_model_is_installed() {
    let runner = Arc::new(Installable::default());
    runner.subject.lock().unwrap().push("test.subject".into());
    runner
        .matting
        .lock()
        .unwrap()
        .push(prism_tools::ai_mask::MattingModel {
            id: "test.too_big".into(),
            tile: H + 1,
        });
    let (
        prism_core::engine::KeyedEngine {
            engine: eng,
            host_data: key,
        },
        id,
        rec,
    ) = baked_with(&runner, "test.subject");
    assert!(
        still_current(&eng, &rec, id),
        "no matting model fits, and none was run"
    );
    runner
        .matting
        .lock()
        .unwrap()
        .push(prism_tools::ai_mask::MattingModel {
            id: "test.fits".into(),
            tile: H / 2,
        });
    hand_the_installed_models_to(&eng, &key, &runner, "test.subject");
    assert!(
        !still_current(&eng, &rec, id),
        "the host would now refine the edges, which the bake skipped"
    );
}
