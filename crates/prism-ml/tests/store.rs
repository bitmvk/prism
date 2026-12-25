use prism_core::RenderScale;
use prism_core::color::WorkingSpace;
use prism_core::edit::{Mask, MaskLayer, SourceId, StackEntry};
use prism_core::host::{MlQuality, ModelId};
use prism_core::io::{SourceImage, SourcePixels};
use prism_core::registry::Registry;
use prism_core::render::{Coverage, Render};
use prism_core::tool::CpuImage;
use prism_core::{Combine, DeviceLimits, ParamValue, Primaries, RenderRequest, Size, ToolId};
use prism_ml::{
    Accelerator, Catalog, CatalogEntry, Device, Format, InstallError, Manifest, MlError,
    ModelStore, RunsOn, Target,
};
use prism_tools::ai_mask::{MaskModels, MaskRunner, SUBJECT};
use std::sync::Arc;
use std::sync::atomic::AtomicBool;

const MODEL: &[u8] = include_bytes!("fixtures/brightness.onnx");
const SHA: &str = "5e162e658f4fc6e3806d5c8b0b8d8d727f95e13c0dd5b52b3f1408c777ed405f";
const CPU: &[Accelerator] = &[Accelerator::Cpu];
const OLDER_BUILDS_SIDECAR: &str = concat!(
    "{\n",
    "  \"id\": \"test.brightness\",\n",
    "  \"name\": \"Brightness\",\n",
    "  \"kind\": \"subject\",\n",
    "  \"description\": \"\",\n",
    "  \"license\": \"\",\n",
    "  \"input\": {\n",
    "    \"name\": \"input\",\n",
    "    \"sizes\": [\n",
    "      32,\n",
    "      64\n",
    "    ],\n",
    "    \"aspect\": {\n",
    "      \"type\": \"stretch\"\n",
    "    },\n",
    "    \"layout\": \"nchw\",\n",
    "    \"mean\": [\n",
    "      0.0,\n",
    "      0.0,\n",
    "      0.0\n",
    "    ],\n",
    "    \"std\": [\n",
    "      1.0,\n",
    "      1.0,\n",
    "      1.0\n",
    "    ],\n",
    "    \"scale\": 1.0\n",
    "  },\n",
    "  \"output\": {\n",
    "    \"name\": null,\n",
    "    \"index\": 0,\n",
    "    \"channel\": 0,\n",
    "    \"activation\": \"sigmoid\",\n",
    "    \"normalize\": \"none\"\n",
    "  }\n",
    "}",
);

fn installed_file(s: &prism_ml::ModelStore, id: &'static str) -> prism_ml::ModelFile {
    s.get(&ModelId::new(id))
        .expect("the model is installed")
        .manifest
        .file()
}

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

fn install(s: &ModelStore, m: &Manifest, sha: &str) -> Result<(), InstallError> {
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
    assert!(matches!(
        install(&s, &m, &bad),
        Err(InstallError::BeforeTheInstalledModelWasTouched(
            MlError::Checksum
        ))
    ));
    assert!(s.installed().is_empty(), "nothing kept from a bad download");
    install(&s, &m, SHA).unwrap();
    let got = s.installed();
    assert_eq!(got.len(), 1);
    assert_eq!(
        (got[0].manifest.clone(), got[0].bytes),
        (m, MODEL.len() as u64)
    );
    s.remove(&ModelId::new("test.brightness")).unwrap();
    assert!(s.installed().is_empty());
}

#[test]
fn a_download_that_goes_past_its_listed_size_is_stopped_there() {
    let s = store("oversized");
    let read = std::cell::Cell::new(0);
    struct Endless<'a>(&'a std::cell::Cell<u64>);
    impl std::io::Read for Endless<'_> {
        fn read(&mut self, buf: &mut [u8]) -> std::io::Result<usize> {
            const ENOUGH_TO_FAIL_THE_TEST: u64 = 64 << 20;
            if self.0.get() > ENOUGH_TO_FAIL_THE_TEST {
                return Ok(0);
            }
            self.0.set(self.0.get() + buf.len() as u64);
            Ok(buf.len())
        }
    }
    let listed = MODEL.len() as u64;
    let r = s.install_from(
        &manifest(r#"{"type":"stretch"}"#),
        SHA,
        &mut Endless(&read),
        listed,
        &|done, _| assert!(done <= listed, "{done} of {listed}"),
        &AtomicBool::new(false),
    );
    assert!(
        matches!(
            r,
            Err(InstallError::BeforeTheInstalledModelWasTouched(
                MlError::LargerThanListed
            ))
        ),
        "{r:?} after {} bytes",
        read.get()
    );
    assert_eq!(
        std::fs::read_dir(s.dir()).unwrap().count(),
        0,
        "no part file is left"
    );
}

#[test]
fn removing_everything_empties_the_store_and_leaves_it_ready_to_install_into() {
    let s = store("remove-everything");
    let m = manifest(r#"{"type":"stretch"}"#);
    install(&s, &m, SHA).unwrap();
    std::fs::write(s.dir().join("photo"), b"a test photo").unwrap();
    s.remove_everything().unwrap();
    assert!(s.installed().is_empty() && s.get(&m.id).is_none());
    assert!(!s.dir().exists());
    s.remove_everything().unwrap();
    install(&s, &m, SHA).unwrap();
    assert_eq!(s.installed().len(), 1);
}

#[test]
fn a_failed_reinstall_keeps_the_installed_model_and_a_good_one_leaves_only_its_folder() {
    let s = store("reinstall");
    let m = manifest(r#"{"type":"stretch"}"#);
    install(&s, &m, SHA).unwrap();
    assert!(
        matches!(
            install(&s, &m, &"0".repeat(64)),
            Err(InstallError::BeforeTheInstalledModelWasTouched(
                MlError::Checksum
            ))
        ),
        "a checksum failure says the installed model was not touched"
    );
    assert_eq!(
        s.installed().len(),
        1,
        "a bad download leaves the installed model in place"
    );
    install(&s, &m, SHA).unwrap();
    assert_eq!(s.installed().len(), 1);
    let left: Vec<String> = std::fs::read_dir(s.dir())
        .unwrap()
        .map(|e| e.unwrap().file_name().to_string_lossy().into_owned())
        .collect();
    assert_eq!(
        left,
        ["test.brightness"],
        "no part file or half-built folder is left behind"
    );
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
    assert!(matches!(
        r,
        Err(InstallError::BeforeTheInstalledModelWasTouched(
            MlError::Cancelled
        ))
    ));
    assert!(s.installed().is_empty());
}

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
    assert_eq!(
        s.input_size(&ModelId::new("test.brightness"), MlQuality::Fast),
        Some(32)
    );
    assert_eq!(
        s.input_size(&ModelId::new("test.brightness"), MlQuality::Best),
        Some(64)
    );
    let mask = s
        .run(
            &ModelId::new("test.brightness"),
            MlQuality::Best,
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

    let k = store("run-keep");
    let mut m = manifest(r#"{"type":"keep","multiple":8}"#);
    m.input.sizes = vec![64];
    install(&k, &m, SHA).unwrap();
    let mask = k
        .run_model(
            &ModelId::new("test.brightness"),
            MlQuality::Balanced,
            CPU,
            &image,
            &WorkingSpace::default(),
        )
        .unwrap();
    assert_eq!(
        mask.size,
        Size::new(64, 32),
        "a model keeping the frame's aspect gets a 2:1 input directly"
    );
    assert!(
        s.run(
            &ModelId::new("missing"),
            MlQuality::Fast,
            &image,
            &WorkingSpace::default()
        )
        .is_err()
    );
}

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
        s.run_model(
            &ModelId::new("test.brightness"),
            MlQuality::Fast,
            CPU,
            &image,
            &ws
        ),
        Err(MlError::Cancelled)
    ));
    s.set_cancel(Arc::new(AtomicBool::new(false)));
    assert!(
        s.run_model(
            &ModelId::new("test.brightness"),
            MlQuality::Fast,
            CPU,
            &image,
            &ws
        )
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

#[test]
fn engine_bakes_a_subject_mask_with_the_store() {
    let s = Arc::new(store("engine"));
    install(&s, &manifest(r#"{"type":"stretch"}"#), SHA).unwrap();
    let gpu = prism_core::testing::gpu();
    let mut reg = Registry::new(DeviceLimits::MOBILE);
    reg.install(&prism_tools::Builtins).unwrap();
    let prism_core::engine::KeyedEngine {
        engine: eng,
        host_data: key,
    } = prism_core::engine::KeyedEngine::new(gpu, reg);
    eng.set_ml(Some(std::sync::Arc::new(MaskModels::new(s.clone()))), &key);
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
    let (_source, mut rec) = eng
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
    src.params_checked_on_drop(eng.registry())
        .set("model", ParamValue::Text("test.brightness".into()));
    let src_id = src.id();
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
    let ms_id = ms.id();
    rec.edit(eng.registry(), |rec| {
        rec.push(prism_core::Place::Stack, StackEntry::Masked(ms))
    });
    let blobs = eng.bake(&rec, src_id, Default::default()).unwrap().value;
    rec.edit(eng.registry(), |rec| {
        assert!(
            rec.set_baked(
                &def,
                src_id,
                Vec::new(),
                prism_core::tool::Recorded::reading_everything(blobs)
            )
            .unwrap()
        )
    });
    let ((size, m), _) = eng
        .render(
            &rec,
            &Render::preview(
                RenderRequest::full(RenderScale::SOURCE),
                prism_core::render::NEVER_STALE,
            ),
            Coverage(ms_id),
        )
        .unwrap();
    assert_eq!(size, Size::new(w, h));
    let at = |x: u32| m[(60 * w + x) as usize];
    assert!(
        at(68) > 0.95 && at(72) < 0.1 && at(85) < 0.01,
        "at 32 px (Balanced) a mask texel is 6 px: the edge falls on the photo's and the \
         texel it crosses fades out within two texels: {} {} {}",
        at(68),
        at(72),
        at(85)
    );
}

#[test]
#[ignore]
fn real_model() {
    let path = std::env::var("PRISM_ML_MODEL").expect("PRISM_ML_MODEL");
    let m: Manifest = serde_json::from_slice(
        &std::fs::read(std::env::var("PRISM_ML_MANIFEST").unwrap()).unwrap(),
    )
    .unwrap();
    let bytes = std::fs::read(&path).unwrap();
    let sha = prism_tools::sha256::sha256_of(&bytes);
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
            .run_model(&m.id, MlQuality::Balanced, CPU, &img, &ws)
            .unwrap();
        let mean = mask.values.iter().sum::<f32>() / mask.values.len() as f32;
        println!(
            "run {i}: {:?}, {}x{}, mean {mean:.3}",
            t.elapsed(),
            mask.size.w,
            mask.size.h
        );
    }
    let _ = std::fs::remove_dir_all(s.dir());
}

#[test]
fn every_catalog_entry_reads_back_the_same_from_what_it_writes() {
    let raw: serde_json::Value =
        serde_json::from_slice(include_bytes!("../../../models/catalog.json")).unwrap();
    for entry in raw["models"].as_array().unwrap() {
        let read: CatalogEntry = serde_json::from_value(entry.clone()).unwrap();
        let written = serde_json::to_value(&read).unwrap();
        assert_eq!(
            written["id"], entry["id"],
            "the id is written as the bare string it was"
        );
        assert_eq!(
            serde_json::from_value::<CatalogEntry>(written).unwrap(),
            read
        );
    }
}

#[test]
fn an_installed_model_s_manifest_is_written_as_older_builds_wrote_it() {
    let s = store("sidecar-bytes");
    install(&s, &manifest(r#"{"type":"stretch"}"#), SHA).unwrap();
    let written =
        std::fs::read_to_string(s.dir().join("test.brightness").join("manifest.json")).unwrap();
    assert_eq!(written, OLDER_BUILDS_SIDECAR);
    let _ = std::fs::remove_dir_all(s.dir());
}

#[test]
fn the_published_catalog_is_valid() {
    let json = include_bytes!("../../../models/catalog.json");
    let all: serde_json::Value = serde_json::from_slice(json).unwrap();
    let here = (all["models"].as_array().unwrap().iter())
        .filter(|m| m["format"].as_str().unwrap_or("onnx") == "onnx")
        .count();
    let c = Catalog::parse(json).unwrap();
    assert_eq!(c.models.len(), here);
    for m in all["models"].as_array().unwrap() {
        let e: CatalogEntry = serde_json::from_value(m.clone())
            .expect("every entry parses here, the phone's included");
        e.manifest
            .validate()
            .expect("every entry is valid here, the phone's included");
    }
}

#[test]
fn a_download_larger_than_the_free_space_is_refused() {
    let s = store("space");
    let free = prism_ml::free_bytes(&std::env::temp_dir()).expect("statvfs works here");
    let m = manifest(r#"{"type":"stretch"}"#);
    let mut src: &[u8] = MODEL;
    let r = s.install_from(&m, SHA, &mut src, free, &|_, _| {}, &AtomicBool::new(false));
    assert!(
        matches!(
            r,
            Err(InstallError::BeforeTheInstalledModelWasTouched(
                MlError::NoSpace { .. }
            ))
        ),
        "{r:?}"
    );
    assert!(s.installed().is_empty());
}

#[test]
fn the_published_bench_spec_is_valid() {
    let spec =
        prism_ml::bench::BenchSpec::parse(include_bytes!("../../../models/bench.json")).unwrap();
    let mut models: Vec<&str> = spec.cases.iter().map(|c| c.group.as_str()).collect();
    models.dedup();
    for model in models {
        for format in [prism_ml::Format::Onnx, prism_ml::Format::Tflite] {
            let refs = (spec.cases.iter())
                .filter(|c| c.group == model && c.reference && c.entry.manifest.format == format)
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
    assert_eq!(spec.groups(), ["A", "B"]);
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
            MODEL.len() as u64,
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
    let b = run("B");
    assert_eq!(b.len(), 1);
    assert!(b[0].label.starts_with("b.ref"));
    assert_eq!(
        b[0].result.as_ref().unwrap().iou,
        None,
        "B's reference is its own run, not A's"
    );
    let _ = std::fs::remove_dir_all(s.dir());
}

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
    assert!(
        BenchSpec::parse(br#"{"version":1,"cases":[]}"#).is_err(),
        "the spec itself must still be whole"
    );
    let newer = br#"{"version":2,"photo":{"url":"-","sha256":"-","bytes":7},"cases":[]}"#;
    assert!(BenchSpec::parse(newer).is_err());
}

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
    assert!(
        !s.adopt(&[entry("Brightness", MODEL.len() as u64)]),
        "unchanged"
    );
    assert!(
        !s.adopt(&[entry("Other file", 7)]),
        "another file: Update downloads it"
    );
    assert!(s.adopt(&[entry("Brightness 16-bit", MODEL.len() as u64)]));
    assert_eq!(s.installed()[0].manifest.name, "Brightness 16-bit");
    let _ = std::fs::remove_dir_all(s.dir());
}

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
    assert_eq!(onnx.targets_on(desktop), [Target::on(Cpu)]);
    assert!(
        gpu.targets_on(desktop).is_empty(),
        "not this build's format"
    );
    assert!(onnx.targets_on(phone(true, true)).is_empty());
    assert_eq!(
        gpu.targets_on(phone(false, false)),
        [Target::on(Gpu), Target::on(Cpu)]
    );
    assert_eq!(
        gpu.targets_on(phone(true, false)),
        [Target::on(Gpu), Target::on(Cpu), Target::off(Npu)]
    );
    assert_eq!(npu.targets_on(phone(true, true)), [Target::on(Npu)]);
    assert!(npu.targets_on(phone(true, false)).is_empty());
    assert!(npu.targets_on(phone(false, false)).is_empty());
    let files = [onnx.file(), gpu.file(), npu.file()];
    assert!(
        files[0] != files[1] && files[1] != files[2],
        "each file has its own key"
    );
}

#[test]
fn a_model_runs_on_the_targets_it_is_given() {
    let s = store("targets");
    install(&s, &manifest(r#"{"type":"stretch"}"#), SHA).unwrap();
    let image = CpuImage {
        size: Size::new(8, 8),
        data: vec![[0.5, 0.5, 0.5, 1.0]; 64],
    };
    let ws = WorkingSpace::default();
    let e = (s.run_model(
        &ModelId::new("test.brightness"),
        MlQuality::Fast,
        &[],
        &image,
        &ws,
    ))
    .unwrap_err();
    assert!(e.to_string().contains("can't run Brightness"), "{e}");
    assert!(
        s.run(
            &ModelId::new("test.brightness"),
            MlQuality::Fast,
            &image,
            &ws
        )
        .is_ok()
    );
    s.set_targets(installed_file(&s, "test.brightness"), Vec::new());
    assert!(
        s.run(
            &ModelId::new("test.brightness"),
            MlQuality::Fast,
            &image,
            &ws
        )
        .is_err()
    );
}

#[test]
fn a_store_opened_over_a_leftover_unfinished_folder_or_download_removes_them_and_lists_the_same_models()
 {
    let s = store("leftovers");
    install(&s, &manifest(r#"{"type":"stretch"}"#), SHA).unwrap();
    let listed = s.installed();
    let unfinished = s.dir().join(".test.brightness.new");
    std::fs::create_dir_all(&unfinished).unwrap();
    std::fs::write(unfinished.join("model.onnx"), MODEL).unwrap();
    std::fs::write(s.dir().join(".test.other.part"), MODEL).unwrap();
    let reopened = ModelStore::new(s.dir());
    let left: Vec<String> = std::fs::read_dir(reopened.dir())
        .unwrap()
        .map(|e| e.unwrap().file_name().to_string_lossy().into_owned())
        .collect();
    assert_eq!(
        left,
        ["test.brightness"],
        "no unfinished folder or download is left"
    );
    assert_eq!(reopened.installed(), listed);
}
