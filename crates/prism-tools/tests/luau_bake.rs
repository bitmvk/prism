mod common;
use prism_core::param_path;
use common::*;
use prism_core::edit::{EditRecord, SourceId};
use prism_core::io::{SourceImage, SourcePixels};
use prism_core::tool::{BlobData, ToolDef};
use prism_core::{Engine, ParamValue, Primaries, Size};
use prism_tools::ai_mask::{MaskModels, Quality};
use std::path::Path;
use std::sync::{Arc, Mutex};

const W: u32 = 640;
const H: u32 = 480;
const ID: &str = "example.subject_vignette";

fn inside(x: u32, y: u32) -> bool {
    let (x, y) = (x as f32 + 0.5, y as f32 + 0.5);
    (x - 320.0).powi(2) + (y - 240.0).powi(2) < 120.0f32.powi(2)
}

fn setup(name: &str) -> (Engine, EditRecord, prism_core::edit::InstanceId) {
    let dir = Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/subject-vignette");
    let mut def = ToolDef::from_dir(&dir).unwrap();
    prism_tools::attach_hooks(&mut def).unwrap();
    assert!(def.callbacks.bake.is_some() && def.callbacks.bake_size.is_some());
    let mut reg = registry();
    reg.add_tool(def).unwrap();
    let eng = Engine::new(gpu(), reg);
    let data = (0..H)
        .flat_map(|y| (0..W).map(move |x| (x, y)))
        .map(|(x, y)| {
            let v = if inside(x, y) { 0.5 } else { 0.1 };
            [v, v, v, 1.0]
        })
        .collect();
    let mut rec = eng
        .add_source(SourceImage::new(
            SourceId(name.into()),
            prism_core::util::hash_bytes(name.as_bytes()),
            Size::new(W, H),
            Primaries::REC709,
            SourcePixels::Rgb(data),
        ))
        .unwrap();
    let id = push(&eng, &mut rec, ID, |p| {
        p.set("amount", 100.0f32);
        p.set("size", 100.0f32);
    });
    (eng, rec, id)
}

#[test]
fn the_example_bakes_the_subject_and_spares_it() {
    let (eng, mut rec, id) = setup("luau-bake");
    let runner = Arc::new(Threshold(Mutex::default()));
    let mut models = MaskModels::new(runner.clone());
    models.settings_subject_model = Some("gone".into());
    eng.set_tool_data(models);
    let before = render(&eng, &rec);
    eng.rebake(&mut rec, id).unwrap_or_else(|e| panic!("{e}"));

    let log = runner.0.lock().unwrap().clone();
    assert_eq!(log, vec![("test.threshold".to_string(), Quality::Best, Size::new(W, H))], "the chosen model is not installed, so the first installed runs, at full size since bake_size asks 1024 px");
    let Some(ParamValue::Blob(Some(r))) = rec.find(id).unwrap().params.at(param_path!("subject")).cloned() else {
        panic!("no subject blob");
    };
    let blob = rec.blobs().get(&r).unwrap();
    assert_eq!((blob.width, blob.height, blob.channels), (W, H, 1));
    let BlobData::U8(v) = &blob.data else {
        panic!("a mask is stored as u8");
    };
    let at = |x: u32, y: u32| v[(y * W + x) as usize];
    assert_eq!((at(320, 240), at(320, 140), at(5, 5), at(320, 100)), (255, 255, 0, 0));
    assert!((1..255).contains(&at(320, 120)), "soft at the edge: {}", at(320, 120));

    let after = render(&eng, &rec);
    let plain = {
        let mut r = rec.clone();
        r.stack.clear();
        render(&eng, &r)
    };
    let centre = (px(&before, 320, 300)[0], px(&after, 320, 300)[0], px(&plain, 320, 300)[0]);
    assert!(centre.0 < centre.2 - 0.01, "before the bake the vignette reaches it: {centre:?}");
    assert!((centre.1 - centre.2).abs() < DRIVER_TOL, "{centre:?}");
    assert!(px(&after, 2, 2)[0] < 0.5 * px(&plain, 2, 2)[0]);
}

#[test]
fn without_models_the_bake_fails_with_why() {
    let (eng, mut rec, id) = setup("luau-bake-no-models");
    let e = eng.rebake(&mut rec, id).unwrap_err().to_string();
    assert!(e.contains("no subject model installed"), "{e}");
    assert!(matches!(rec.find(id).unwrap().params.at(param_path!("subject")), Some(ParamValue::Blob(None)) | None));
}

struct KeepsInput(Mutex<Option<prism_core::tool::CpuImage>>);

impl prism_tools::ai_mask::MaskRunner for KeepsInput {
    fn input_size(&self, _: &str, _: Quality) -> Option<u32> {
        Some(MODEL_INPUT)
    }

    fn subject_models(&self) -> Vec<String> {
        vec!["test.keeps_input".into()]
    }

    fn run(
        &self,
        _: &str,
        _: Quality,
        image: &prism_core::tool::CpuImage,
        _: &prism_core::color::WorkingSpace,
    ) -> Result<prism_tools::ai_mask::ModelMask, String> {
        *self.0.lock().unwrap() = Some(image.clone());
        Ok(prism_tools::ai_mask::ModelMask {
            size: image.size,
            values: vec![1.0; (image.size.w * image.size.h) as usize],
        })
    }
}

fn baked_input(max_tile: Option<u32>) -> (prism_core::tool::CpuImage, u64) {
    let (eng, mut rec, id) = setup("luau-bake-tiles");
    if let Some(t) = max_tile {
        assert!(t < W.min(H));
        eng.set_max_tile(t);
    }
    push(&eng, &mut rec, "builtin.sharpen", |p| {
        p.set("amount", 150.0f32);
        p.set("radius", 2.0f32);
    });
    rec.stack.rotate_right(1);
    let runner = Arc::new(KeepsInput(Mutex::default()));
    eng.set_tool_data(MaskModels::new(runner.clone()));
    let tiles_before = eng.debug_stats().tiles_run;
    eng.rebake(&mut rec, id).unwrap_or_else(|e| panic!("max tile {max_tile:?}: {e}"));
    let tiles = eng.debug_stats().tiles_run - tiles_before;
    (runner.0.lock().unwrap().take().expect("the bake ran the model"), tiles)
}

#[test]
fn a_bake_larger_than_the_tile_limit_sees_the_untiled_input() {
    const TILE: u32 = 160;
    let ((whole, _), (tiled, tiles)) = (baked_input(None), baked_input(Some(TILE)));
    assert!(tiles > 1, "a bake over the {TILE} px tile limit reads its input in tiles, not {tiles}");
    assert_eq!((whole.size, tiled.size), (Size::new(W, H), Size::new(W, H)));
    let worst = whole
        .data
        .iter()
        .zip(&tiled.data)
        .flat_map(|(a, b)| (0..4).map(move |c| (a[c] - b[c]).abs()))
        .fold(0.0f32, f32::max);
    assert!(worst < DRIVER_TOL, "a bake read in {TILE} px tiles differs from one read whole by {worst}");
}

#[test]
fn a_bake_whose_render_raises_a_gpu_error_returns_it_and_writes_no_blob() {
    let (eng, mut rec, id) = setup("luau-bake-gpu-error");
    let runner = Arc::new(KeepsInput(Mutex::default()));
    eng.set_tool_data(MaskModels::new(runner.clone()));
    eng.fail_next_run_with_a_gpu_error();
    let e = eng.rebake(&mut rec, id).unwrap_err();
    assert!(matches!(e, prism_core::EngineError::Gpu(_)), "{e}");
    assert!(runner.0.lock().unwrap().is_none(), "the model never sees a render that failed");
    assert!(matches!(rec.find(id).unwrap().params.at(param_path!("subject")), Some(ParamValue::Blob(None)) | None));
}
