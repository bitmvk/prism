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
use prism_ml::{
    Accelerator, Catalog, CatalogEntry, Device, Format, Manifest, MlError, ModelStore, RunsOn,
};
use prism_tools::ai_mask::{MaskModels, MaskRunner, Quality, SUBJECT};
use std::sync::Arc;
use std::sync::atomic::AtomicBool;

const MODEL: &[u8] = include_bytes!("fixtures/brightness.onnx");
const SHA: &str = "5e162e658f4fc6e3806d5c8b0b8d8d727f95e13c0dd5b52b3f1408c777ed405f";
/// Where an ONNX model runs.
const CPU: &[Accelerator] = &[Accelerator::Cpu];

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
            CPU,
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

/// A cancelled token stops the runs it guards; a fresh token lets them run again.
#[test]
fn a_cancelled_run_answers_cancelled() {
    let s = store("run-cancelled");
    install(&s, &manifest(r#"{"type":"stretch"}"#), SHA).unwrap();
    let image = CpuImage {
        size: Size::new(8, 8),
        data: vec![[0.5, 0.5, 0.5, 1.0]; 64],
    };
    let ws = WorkingSpace::default();
    let token = Arc::new(AtomicBool::new(false));
    s.set_cancel(token.clone());
    s.cancel(&token);
    assert!(matches!(
        s.run_model("test.brightness", Quality::Fast, CPU, &image, &ws),
        Err(MlError::Cancelled)
    ));
    s.set_cancel(Arc::new(AtomicBool::new(false)));
    assert!(
        s.run_model("test.brightness", Quality::Fast, CPU, &image, &ws)
            .is_ok()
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

/// An entry of a kind this build doesn't know is skipped, and the rest of the catalog
/// still loads: how apps from 0.10.139 read the `matting` entries (they know only
/// `subject`), and how this one will read the next new kind.
#[test]
fn a_catalog_entry_of_an_unknown_kind_is_skipped() {
    let entry = |id: &str, kind: &str| {
        format!(
            r#"{{"id":"{id}","name":"{id}","kind":"{kind}","input":{{"sizes":[1024]}},
                "output":{{}},"url":"https://x/{id}.onnx","sha256":"{SHA}","bytes":5}}"#
        )
    };
    let json = format!(
        r#"{{"version":1,"models":[{},{},{}]}}"#,
        entry("before", "subject"),
        entry("new", "depth"),
        entry("after", "subject")
    );
    let c = Catalog::parse(json.as_bytes()).unwrap();
    let ids: Vec<&str> = c.models.iter().map(|e| e.manifest.id.as_str()).collect();
    assert_eq!(ids, ["before", "after"]);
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
    eng.set_tool_data(MaskModels::new(s.clone()));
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
    let blobs = eng.bake(&rec, src_id, Default::default()).unwrap();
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

/// Runs a real model through this build's ONNX Runtime and prints its time and mask
/// coverage: `PRISM_ML_MODEL=<model.onnx> PRISM_ML_MANIFEST=<manifest.json> cargo test -p
/// prism-ml --release -- --ignored real_model --nocapture`. Checks that the runtime has
/// every operator the model uses on this platform.
#[test]
#[ignore]
fn real_model() {
    use sha2::Digest;
    let path = std::env::var("PRISM_ML_MODEL").expect("PRISM_ML_MODEL");
    let m: Manifest = serde_json::from_slice(
        &std::fs::read(std::env::var("PRISM_ML_MANIFEST").unwrap()).unwrap(),
    )
    .unwrap();
    let bytes = std::fs::read(&path).unwrap();
    let sha = format!("{:x}", sha2::Sha256::digest(&bytes));
    let s = store("real");
    let mut src = bytes.as_slice();
    s.install_from(
        &m,
        &sha,
        &mut src,
        bytes.len() as u64,
        &|_, _| {},
        &AtomicBool::new(false),
    )
    .unwrap();
    // A bright disc on a dark field: a subject any model should find.
    let (w, h) = (1200u32, 800u32);
    let mut data = Vec::with_capacity((w * h) as usize);
    for y in 0..h {
        for x in 0..w {
            let d = ((x as f32 - 600.0).powi(2) + (y as f32 - 400.0).powi(2)).sqrt();
            let v = if d < 250.0 { 0.8 } else { 0.05 };
            data.push([v, v * 0.6, v * 0.3, 1.0]);
        }
    }
    let img = CpuImage {
        size: Size { w, h },
        data,
    };
    let ws = WorkingSpace::default();
    for i in 0..2 {
        let t = std::time::Instant::now();
        let mask = s
            .run_model(&m.id, Quality::Balanced, CPU, &img, &ws)
            .unwrap();
        let mean = mask.values.iter().sum::<f32>() / mask.values.len() as f32;
        println!(
            "run {i}: {:?}, {}x{}, mean {mean:.3}",
            t.elapsed(),
            mask.size.w,
            mask.size.h
        );
    }
    // The model copy is large, and /tmp may be memory.
    let _ = std::fs::remove_dir_all(s.dir());
}

/// The catalog the app downloads (`models/catalog.json`) parses with every entry in this
/// device's format kept.
#[test]
fn the_published_catalog_is_valid() {
    let json = include_bytes!("../../../models/catalog.json");
    let all: serde_json::Value = serde_json::from_slice(json).unwrap();
    let here = (all["models"].as_array().unwrap().iter())
        .filter(|m| m["format"].as_str().unwrap_or("onnx") == "onnx")
        .count();
    let c = Catalog::parse(json).unwrap();
    assert_eq!(c.models.len(), here);
    // Every entry parses and is valid here too, the phone's included.
    for m in all["models"].as_array().unwrap() {
        let e: CatalogEntry = serde_json::from_value(m.clone()).unwrap();
        e.manifest.validate().unwrap();
    }
}

/// A download that would leave the disk too full is refused before anything is written.
#[test]
fn a_download_larger_than_the_free_space_is_refused() {
    let s = store("space");
    let free = prism_ml::free_bytes(&std::env::temp_dir()).expect("statvfs works here");
    let m = manifest(r#"{"type":"stretch"}"#);
    let mut src: &[u8] = MODEL;
    let r = s.install_from(&m, SHA, &mut src, free, &|_, _| {}, &AtomicBool::new(false));
    assert!(matches!(r, Err(MlError::NoSpace { .. })), "{r:?}");
    assert!(s.installed().is_empty());
}

/// The performance test's spec (`models/bench.json`) parses; each model has a `.tflite`
/// reference (Android) and at most one reference per format (desktop runs ONNX).
#[test]
fn the_published_bench_spec_is_valid() {
    let spec =
        prism_ml::bench::BenchSpec::parse(include_bytes!("../../../models/bench.json")).unwrap();
    let mut models: Vec<&str> = spec.cases.iter().map(|c| c.model.as_str()).collect();
    models.dedup();
    for model in models {
        for format in [prism_ml::Format::Onnx, prism_ml::Format::Tflite] {
            let refs = (spec.cases.iter())
                .filter(|c| c.model == model && c.reference && c.entry.manifest.format == format)
                .count();
            assert!(refs <= 1, "{model} {format:?}");
            if format == prism_ml::Format::Tflite {
                assert_eq!(refs, 1, "{model} has no .tflite reference");
            }
        }
    }
    assert!(
        spec.cases
            .iter()
            .all(|c| c.entry.manifest.validate().is_ok())
    );
}

/// The performance test runs one model at a time: it downloads only that model's files, and
/// compares its runs with that model's own reference.
#[test]
fn the_performance_test_runs_one_model_against_its_own_reference() {
    use prism_ml::bench::{BenchRow, BenchSpec};
    let case = |model: &str, id: &str, bytes: usize, reference: bool| {
        format!(
            r#"{{"model":"{model}","id":"{id}","name":"{id}","kind":"subject",
               "input":{{"sizes":[64]}},"output":{{"activation":"sigmoid"}},"url":"-",
               "sha256":"{SHA}","bytes":{bytes},"accelerators":["cpu"],"reference":{reference}}}"#
        )
    };
    let spec = BenchSpec::parse(
        format!(
            r#"{{"version":1,"photo":{{"url":"-","sha256":"-","bytes":7}},"cases":[{},{},{}]}}"#,
            case("A", "a.ref", 100, true),
            case("A", "a.other", 200, false),
            case("B", "b.ref", 4000, true)
        )
        .as_bytes(),
    )
    .unwrap();
    assert_eq!(spec.models(), ["A", "B"]);
    let s = store("bench-models");
    assert_eq!(spec.missing_bytes(&s, "A"), 7 + 100 + 200);
    assert_eq!(spec.missing_bytes(&s, "B"), 7 + 4000);
    for c in &spec.cases {
        let mut src: &[u8] = MODEL;
        let e = &c.entry;
        (s.install_from(
            &e.manifest,
            &e.sha256,
            &mut src,
            1,
            &|_, _| {},
            &AtomicBool::new(false),
        ))
        .unwrap();
    }
    let img = image::RgbImage::from_fn(80, 60, |x, _| {
        image::Rgb([if x < 40 { 230 } else { 10 }; 3])
    });
    img.save_with_format(s.dir().join("photo"), image::ImageFormat::Png)
        .unwrap();
    assert_eq!(spec.missing_bytes(&s, "B"), 0);
    let run = |model: &str| {
        let mut rows: Vec<BenchRow> = Vec::new();
        spec.run(&s, model, &mut |r| rows.push(r)).unwrap();
        rows
    };
    let a = run("A");
    assert_eq!(a.len(), 2);
    assert!(a[0].label.starts_with("a.ref"));
    assert!(a[1].result.as_ref().unwrap().iou.is_some());
    // B's reference is its own run, not A's.
    let b = run("B");
    assert_eq!(b.len(), 1);
    assert!(b[0].label.starts_with("b.ref"));
    assert_eq!(b[0].result.as_ref().unwrap().iou, None);
    let _ = std::fs::remove_dir_all(s.dir());
}

/// The performance test's spec skips a case it can't read (an unknown kind, say), as the
/// catalog skips entries, so an app keeps its test working with a newer spec.
#[test]
fn the_bench_spec_skips_cases_it_cannot_read() {
    use prism_ml::bench::BenchSpec;
    let case = |id: &str, kind: &str| {
        format!(
            r#"{{"model":"A","id":"{id}","name":"{id}","kind":"{kind}","input":{{"sizes":[64]}},
               "output":{{}},"url":"-","sha256":"{SHA}","bytes":1,"accelerators":["cpu"]}}"#
        )
    };
    let spec = BenchSpec::parse(
        format!(
            r#"{{"version":1,"photo":{{"url":"-","sha256":"-","bytes":7}},"cases":[{},{},{}]}}"#,
            case("a", "subject"),
            case("b", "depth"),
            r#"{"model":"A","id":"c"}"#
        )
        .as_bytes(),
    )
    .unwrap();
    let ids: Vec<&str> = (spec.cases.iter())
        .map(|c| c.entry.manifest.id.as_str())
        .collect();
    assert_eq!(ids, ["a"]);
    assert_eq!(spec.mask, None);
    // The spec itself must still be whole.
    assert!(BenchSpec::parse(br#"{"version":1,"cases":[]}"#).is_err());
}

/// The catalog's manifest replaces an installed copy's when the file is the same (format
/// and size), so a rename or a new setting arrives without a download.
#[test]
fn adopt_takes_the_catalog_manifest_for_the_same_file() {
    let s = store("adopt");
    let m = manifest(r#"{"type":"stretch"}"#);
    install(&s, &m, SHA).unwrap();
    let entry = |name: &str, bytes: u64| CatalogEntry {
        manifest: Manifest {
            name: name.into(),
            ..m.clone()
        },
        url: String::new(),
        sha256: SHA.into(),
        bytes,
    };
    assert!(!s.adopt(&[entry("Brightness", MODEL.len() as u64)]), "unchanged");
    assert!(!s.adopt(&[entry("Other file", 7)]), "another file: Update downloads it");
    assert!(s.adopt(&[entry("Brightness 16-bit", MODEL.len() as u64)]));
    assert_eq!(s.installed()[0].manifest.name, "Brightness 16-bit");
    let _ = std::fs::remove_dir_all(s.dir());
}

/// An NPU-only file says so in its manifest and never runs where the NPU can't take it
/// (here: a desktop, with no NPU); a GPU file is the default.
#[test]
fn npu_only_models_need_a_capable_npu() {
    let m = manifest(r#"{"type":"stretch"}"#);
    assert_eq!(m.runs_on, RunsOn::Gpu);
    assert!(!serde_json::to_string(&m).unwrap().contains("runs_on"));
    let npu: Manifest = serde_json::from_str(
        &serde_json::to_string(&Manifest {
            runs_on: RunsOn::Npu,
            ..m.clone()
        })
        .unwrap(),
    )
    .unwrap();
    assert_eq!(npu.runs_on, RunsOn::Npu);
    assert!(m.can_run());
    assert!(!npu.can_run());
}

/// Each kind of file lists only the targets it can run on, in the default order with the
/// default switches: ONNX on the CPU; a GPU `.tflite` on the GPU then the CPU, with the NPU
/// listed off where the phone has one; an 8-bit `.tflite` only on an NPU that runs it.
#[test]
fn each_file_lists_the_targets_it_runs_on() {
    use Accelerator::*;
    let onnx = manifest(r#"{"type":"stretch"}"#);
    let gpu = Manifest {
        format: Format::Tflite,
        ..onnx.clone()
    };
    let npu = Manifest {
        runs_on: RunsOn::Npu,
        ..gpu.clone()
    };
    let phone = |npu, npu_a16w8| Device {
        format: Format::Tflite,
        npu,
        npu_a16w8,
    };
    let desktop = Device {
        format: Format::Onnx,
        npu: false,
        npu_a16w8: false,
    };
    assert_eq!(onnx.targets_on(desktop), [(Cpu, true)]);
    assert!(
        gpu.targets_on(desktop).is_empty(),
        "not this build's format"
    );
    assert!(onnx.targets_on(phone(true, true)).is_empty());
    assert_eq!(
        gpu.targets_on(phone(false, false)),
        [(Gpu, true), (Cpu, true)]
    );
    assert_eq!(
        gpu.targets_on(phone(true, false)),
        [(Gpu, true), (Cpu, true), (Npu, false)]
    );
    assert_eq!(npu.targets_on(phone(true, true)), [(Npu, true)]);
    assert!(npu.targets_on(phone(true, false)).is_empty());
    assert!(npu.targets_on(phone(false, false)).is_empty());
    // Each file has its own key.
    let keys = [onnx.file_key(), gpu.file_key(), npu.file_key()];
    assert_eq!(keys[0], "test.brightness:onnx:gpu");
    assert!(keys[0] != keys[1] && keys[1] != keys[2]);
}

/// A model given no target can't run, and says so. The runner runs a model on the targets
/// set for it, else on its defaults.
#[test]
fn a_model_runs_on_the_targets_it_is_given() {
    let s = store("targets");
    install(&s, &manifest(r#"{"type":"stretch"}"#), SHA).unwrap();
    let image = CpuImage {
        size: Size::new(8, 8),
        data: vec![[0.5, 0.5, 0.5, 1.0]; 64],
    };
    let ws = WorkingSpace::default();
    let e = (s.run_model("test.brightness", Quality::Fast, &[], &image, &ws)).unwrap_err();
    assert!(e.to_string().contains("can't run Brightness"), "{e}");
    assert!(s.run("test.brightness", Quality::Fast, &image, &ws).is_ok());
    s.set_targets("test.brightness", Vec::new());
    assert!(
        s.run("test.brightness", Quality::Fast, &image, &ws)
            .is_err()
    );
}
