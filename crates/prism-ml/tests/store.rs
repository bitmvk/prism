//! The model store with a tiny real ONNX model (`fixtures/brightness.onnx`: logits that are
//! positive where the photo is bright): installing checks the sha256, and a subject mask
//! baked through the engine follows the photo.

use prism_core::color::WorkingSpace;
use prism_core::edit::{Mask, MaskLayer, SourceId, StackEntry};
use prism_core::io::{SourceImage, SourcePixels};
use prism_core::registry::Registry;
use prism_core::tool::CpuImage;
use prism_core::{
    Combine, DeviceLimits, Engine, ParamValue, Primaries, RenderRequest, Size, ToolId,
};
use prism_ml::{Catalog, Manifest, MlError, ModelStore};
use prism_tools::ai_mask::{MaskModels, MaskRunner, Quality, SUBJECT};
use std::sync::Arc;
use std::sync::atomic::AtomicBool;

const MODEL: &[u8] = include_bytes!("fixtures/brightness.onnx");
const SHA: &str = "5e162e658f4fc6e3806d5c8b0b8d8d727f95e13c0dd5b52b3f1408c777ed405f";

fn manifest(aspect: &str) -> Manifest {
    serde_json::from_str(&format!(
        r#"{{"id":"test.brightness","name":"Brightness","kind":"subject",
            "input":{{"name":"input","sizes":[32,64],"aspect":{aspect}}},
            "output":{{"activation":"sigmoid"}}}}"#
    ))
    .unwrap()
}

fn store(name: &str) -> ModelStore {
    let dir = std::env::temp_dir().join(format!("prism-ml-{}-{name}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    ModelStore::new(dir)
}

fn install(s: &ModelStore, m: &Manifest, sha: &str) -> Result<(), MlError> {
    let mut src = MODEL;
    s.install_from(
        m,
        sha,
        &mut src,
        MODEL.len() as u64,
        &|_, _| {},
        &AtomicBool::new(false),
    )
}

#[test]
fn install_checks_the_sha256_and_remove_deletes() {
    let s = store("install");
    let m = manifest(r#"{"type":"stretch"}"#);
    let bad = "0".repeat(64);
    assert!(matches!(install(&s, &m, &bad), Err(MlError::Checksum)));
    assert!(s.installed().is_empty(), "nothing kept from a bad download");
    install(&s, &m, SHA).unwrap();
    let got = s.installed();
    assert_eq!(got.len(), 1);
    assert_eq!(
        (got[0].manifest.clone(), got[0].bytes),
        (m, MODEL.len() as u64)
    );
    s.remove("test.brightness").unwrap();
    assert!(s.installed().is_empty());
}

#[test]
fn cancelling_stops_the_install() {
    let s = store("cancel");
    let mut src = MODEL;
    let r = s.install_from(
        &manifest(r#"{"type":"stretch"}"#),
        SHA,
        &mut src,
        0,
        &|_, _| {},
        &AtomicBool::new(true),
    );
    assert!(matches!(r, Err(MlError::Cancelled)));
    assert!(s.installed().is_empty());
}

/// A bright left half and dark right half: the mask selects the left half, at the size
/// quality picks, with the frame's aspect kept.
#[test]
fn runs_the_model_at_the_quality_size() {
    let s = store("run");
    install(&s, &manifest(r#"{"type":"stretch"}"#), SHA).unwrap();
    let size = Size::new(96, 48);
    let image = CpuImage {
        size,
        data: (0..size.h)
            .flat_map(|_| {
                (0..size.w).map(|x| {
                    if x < 48 {
                        [0.8, 0.8, 0.8, 1.0]
                    } else {
                        [0.01, 0.01, 0.01, 1.0]
                    }
                })
            })
            .collect(),
    };
    assert_eq!(s.input_size("test.brightness", Quality::Fast), Some(32));
    assert_eq!(s.input_size("test.brightness", Quality::Best), Some(64));
    let mask = s
        .run(
            "test.brightness",
            Quality::Best,
            &image,
            &WorkingSpace::default(),
        )
        .unwrap();
    assert_eq!(
        mask.size,
        Size::new(64, 32),
        "the squeezed 64² output back to 2:1"
    );
    let at = |x: u32, y: u32| mask.values[(y * mask.size.w + x) as usize];
    assert!(
        at(5, 16) > 0.99 && at(58, 16) < 0.01,
        "{} {}",
        at(5, 16),
        at(58, 16)
    );

    // A model taking the frame's aspect gets a 2:1 input directly.
    let k = store("run-keep");
    let mut m = manifest(r#"{"type":"keep","multiple":8}"#);
    m.input.sizes = vec![64];
    install(&k, &m, SHA).unwrap();
    let mask = k
        .run_model(
            "test.brightness",
            Quality::Balanced,
            &image,
            &WorkingSpace::default(),
        )
        .unwrap();
    assert_eq!(mask.size, Size::new(64, 32));
    assert!(
        s.run("missing", Quality::Fast, &image, &WorkingSpace::default())
            .is_err()
    );
}

#[test]
fn catalog_keeps_the_entries_this_build_can_run() {
    let json = format!(
        r#"{{"version":1,"models":[
            {{"id":"a","name":"A","kind":"subject","input":{{"sizes":[1024]}},"output":{{}},
              "url":"https://x/a.onnx","sha256":"{SHA}","bytes":5}},
            {{"id":"b","name":"B","kind":"sky","input":{{"sizes":[1024]}},"output":{{}},
              "url":"https://x/b.onnx","sha256":"{SHA}","bytes":5}},
            {{"id":"c","name":"C","kind":"subject","input":{{"sizes":[]}},"output":{{}},
              "url":"https://x/c.onnx","sha256":"{SHA}","bytes":5}}
        ]}}"#
    );
    let c = Catalog::parse(json.as_bytes()).unwrap();
    assert_eq!(
        c.models
            .iter()
            .map(|e| e.manifest.id.as_str())
            .collect::<Vec<_>>(),
        ["a"]
    );
    assert!(Catalog::parse(br#"{"version":2,"models":[]}"#).is_err());
}

/// The whole path: the engine bakes a subject layer through the store's model.
#[test]
fn engine_bakes_a_subject_mask_with_the_store() {
    let s = Arc::new(store("engine"));
    install(&s, &manifest(r#"{"type":"stretch"}"#), SHA).unwrap();
    let gpu = prism_core::GpuContext::headless().unwrap();
    let mut reg = Registry::new(DeviceLimits::MOBILE);
    reg.install(&prism_tools::Builtins).unwrap();
    let eng = Engine::new(gpu, reg);
    eng.set_tool_data(MaskModels(s.clone()));
    let (w, h) = (200u32, 120u32);
    let data = (0..h)
        .flat_map(|_| {
            (0..w).map(|x| {
                if x < 70 {
                    [0.6, 0.6, 0.6, 1.0]
                } else {
                    [0.02, 0.02, 0.02, 1.0]
                }
            })
        })
        .collect();
    let mut rec = eng
        .add_source(SourceImage::new(
            SourceId("ml-engine".into()),
            7,
            Size::new(w, h),
            Primaries::REC709,
            SourcePixels::Rgb(data),
        ))
        .unwrap();
    let def = eng.registry().tool(&ToolId::new(SUBJECT)).unwrap().clone();
    let mut src = rec.instance(&def);
    src.params
        .set("model", ParamValue::Text("test.brightness".into()));
    let src_id = src.id;
    let ms = rec.mask_stack(
        "",
        Mask {
            layers: vec![MaskLayer {
                source: src,
                combine: Combine::Add,
                density: 1.0,
                invert: false,
            }],
            modifiers: vec![],
            invert: false,
        },
    );
    let ms_id = ms.id;
    rec.stack.push(StackEntry::Masked(ms));
    let blobs = eng.bake(&rec, src_id).unwrap();
    assert!(rec.set_baked(src_id, blobs));
    let (size, m, _) = eng
        .render_mask(&rec, ms_id, RenderRequest::full(1.0))
        .unwrap();
    assert_eq!(size, Size::new(w, h));
    let at = |x: u32| m[(60 * w + x) as usize];
    // The model runs at 32 px (Balanced), so a mask texel is 6 px: the edge falls where
    // the photo's is, and the few percent the model gave the texel the edge crosses fade
    // out within two texels.
    assert!(
        at(68) > 0.95 && at(72) < 0.1 && at(85) < 0.01,
        "{} {} {}",
        at(68),
        at(72),
        at(85)
    );
}
