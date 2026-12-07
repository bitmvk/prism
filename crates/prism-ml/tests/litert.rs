//! LiteRT on the host with a tiny real model (`fixtures/brightness.tflite`, the twin of
//! `brightness.onnx`). Needs the host's `libLiteRt.so`: `PRISM_LITERT_LIB`, or the one
//! `scripts/fetch-litert.sh` puts under `target/litert/linux_x86_64/`; without it the tests
//! say so and pass.

use prism_ml::litert::{Accelerator, Model};
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::AtomicBool;

fn fixture() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/brightness.tflite")
}

/// Points LiteRT at the host library; false when there is none.
fn have_litert() -> bool {
    if std::env::var_os("PRISM_LITERT_LIB").is_none() {
        let lib = Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("../../target/litert/linux_x86_64/libLiteRt.so");
        if !lib.exists() {
            eprintln!("no host libLiteRt.so: run scripts/fetch-litert.sh");
            return false;
        }
        // SAFETY: set before any thread reads the environment (LiteRT loads once, lazily).
        unsafe { std::env::set_var("PRISM_LITERT_LIB", lib) };
    }
    true
}

#[test]
fn runs_on_the_cpu() {
    if !have_litert() {
        return;
    }
    let mut m = Model::open(&fixture(), Accelerator::Cpu, None).unwrap();
    assert_eq!(m.input_shape(), [1, 64, 64, 3]);
    // Bright left half, dark right half.
    let input: Vec<f32> = (0..64 * 64)
        .flat_map(|i| {
            let v = if i % 64 < 32 { 0.9 } else { 0.1 };
            [v; 3]
        })
        .collect();
    let (shape, out) = m.run(&input, 0).unwrap();
    assert_eq!(shape, [1, 64, 64, 1]);
    assert!((out[0] - 8.0).abs() < 1e-4, "{}", out[0]);
    assert!((out[63] + 8.0).abs() < 1e-4, "{}", out[63]);
}

#[test]
fn a_cancelled_run_answers_cancelled() {
    if !have_litert() {
        return;
    }
    let mut m = Model::open(&fixture(), Accelerator::Cpu, None).unwrap();
    m.set_cancel(Some(Arc::new(AtomicBool::new(true))));
    let r = m.run(&vec![0.5; 64 * 64 * 3], 0);
    assert!(matches!(r, Err(prism_ml::MlError::Cancelled)), "{r:?}");
}

#[test]
fn a_wrong_size_input_is_refused() {
    if !have_litert() {
        return;
    }
    let mut m = Model::open(&fixture(), Accelerator::Cpu, None).unwrap();
    assert!(m.run(&[0.0; 3], 0).is_err());
}

/// The store runs a `.tflite` model through LiteRT: a bright left half is selected.
#[test]
fn the_store_runs_a_tflite_model() {
    use prism_core::color::WorkingSpace;
    use prism_core::geom::Size;
    use prism_core::tool::CpuImage;
    use prism_tools::ai_mask::{MaskRunner, Quality};
    if !have_litert() {
        return;
    }
    const MODEL: &[u8] = include_bytes!("fixtures/brightness.tflite");
    let m: prism_ml::Manifest = serde_json::from_str(
        r#"{"id":"test.brightness","name":"Brightness","kind":"subject","format":"tflite",
            "input":{"sizes":[64],"layout":"nhwc"},"output":{"activation":"sigmoid"}}"#,
    )
    .unwrap();
    let dir = std::env::temp_dir().join(format!("prism-ml-{}-litert", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    let s = prism_ml::ModelStore::new(dir);
    let mut src = MODEL;
    let none = AtomicBool::new(false);
    s.install_from(
        &m,
        "2cedaf7f66cf46fe71d56ad0c74dbf9458b58c5d194ee6496223ab6d0147141c",
        &mut src,
        MODEL.len() as u64,
        &|_, _| {},
        &none,
    )
    .unwrap();
    assert_eq!(s.installed().len(), 1);
    let size = Size::new(64, 64);
    let image = CpuImage {
        size,
        data: (0..64 * 64)
            .map(|i| {
                if i % 64 < 32 {
                    [0.8, 0.8, 0.8, 1.0]
                } else {
                    [0.01, 0.01, 0.01, 1.0]
                }
            })
            .collect(),
    };
    // The GPU too: without a GPU here (no GPU accelerator library), it runs on the CPU.
    for accel in [Accelerator::Cpu, Accelerator::Gpu] {
        s.set_accelerator(accel);
        let mask = s
            .run(
                "test.brightness",
                Quality::Best,
                &image,
                &WorkingSpace::default(),
            )
            .unwrap();
        assert_eq!(mask.size, size);
        assert!(
            mask.values[0] > 0.9 && mask.values[63] < 0.1,
            "{accel:?}: {:?}",
            &mask.values[..64]
        );
    }
    let _ = std::fs::remove_dir_all(s.dir());
}

/// The performance test runs the ONNX reference on the CPU and the `.tflite` on the CPU,
/// times both, and finds the same mask.
#[test]
fn the_performance_test_times_and_compares() {
    use prism_ml::bench::{BenchRow, BenchSpec};
    if !have_litert() {
        return;
    }
    let spec = BenchSpec::parse(
        br#"{"version":1,"photo":{"url":"-","sha256":"-","bytes":1},"cases":[
          {"id":"b.onnx","name":"Brightness ONNX","kind":"subject",
           "input":{"sizes":[64]},"output":{"activation":"sigmoid"},
           "url":"-","sha256":"5e162e658f4fc6e3806d5c8b0b8d8d727f95e13c0dd5b52b3f1408c777ed405f","bytes":1,"accelerators":["cpu"],"reference":true},
          {"id":"b.tflite","name":"Brightness","kind":"subject","format":"tflite",
           "input":{"sizes":[64],"layout":"nhwc"},"output":{"activation":"sigmoid"},
           "url":"-","sha256":"2cedaf7f66cf46fe71d56ad0c74dbf9458b58c5d194ee6496223ab6d0147141c","bytes":1,"accelerators":["cpu"]}]}"#,
    )
    .unwrap();
    let dir = std::env::temp_dir().join(format!("prism-ml-{}-bench", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    let store = prism_ml::ModelStore::new(&dir);
    let none = AtomicBool::new(false);
    for (c, bytes) in spec.cases.iter().zip([
        &include_bytes!("fixtures/brightness.onnx")[..],
        &include_bytes!("fixtures/brightness.tflite")[..],
    ]) {
        let mut src = bytes;
        let e = &c.entry;
        store
            .install_from(&e.manifest, &e.sha256, &mut src, 1, &|_, _| {}, &none)
            .unwrap();
    }
    // A photo with a bright left half.
    let img = image::RgbImage::from_fn(80, 60, |x, _| {
        image::Rgb([if x < 40 { 230 } else { 10 }; 3])
    });
    img.save_with_format(dir.join("photo"), image::ImageFormat::Png)
        .unwrap();
    let mut rows: Vec<BenchRow> = Vec::new();
    spec.run(&store, &mut |r| rows.push(r)).unwrap();
    assert_eq!(rows.len(), 2);
    assert_eq!(rows[0].label, "Brightness ONNX · CPU");
    let t = rows[1].result.as_ref().unwrap();
    assert!(t.median > 0.0 && t.load > 0.0);
    assert!(t.iou.unwrap() > 0.99 && t.mae.unwrap() < 0.01, "{t:?}");
}

/// The performance test on real files, on the host's CPU (no GPU or NPU here): IS-Net's
/// ONNX (the reference) and `.tflite` files. Run with
/// `PRISM_BENCH_PHOTO=<jpg> PRISM_BENCH_ONNX=<onnx> PRISM_BENCH_TFLITE=<a.tflite>:<b.tflite>
/// cargo test --release -p prism-ml --test litert real_bench -- --ignored --nocapture`.
#[test]
#[ignore]
fn real_bench() {
    use prism_ml::bench::BenchSpec;
    use sha2::Digest;
    assert!(have_litert());
    let var = |k: &str| std::env::var(k).unwrap_or_else(|_| panic!("set {k}"));
    let mut files = vec![("onnx", PathBuf::from(var("PRISM_BENCH_ONNX")))];
    for f in var("PRISM_BENCH_TFLITE").split(':') {
        files.push(("tflite", PathBuf::from(f)));
    }
    let dir = std::env::temp_dir().join(format!("prism-ml-{}-real-bench", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    let store = prism_ml::ModelStore::new(&dir);
    let mut cases = Vec::new();
    for (i, (format, path)) in files.iter().enumerate() {
        let bytes = std::fs::read(path).unwrap();
        let sha: String = sha2::Sha256::digest(&bytes)
            .iter()
            .map(|b| format!("{b:02x}"))
            .collect();
        let name = path.file_name().unwrap().to_string_lossy();
        cases.push(format!(
            r#"{{"id":"case{i}","name":"{name}","kind":"subject","format":"{format}",
               "input":{{"sizes":[1024],"mean":[0.5,0.5,0.5],"std":[1.0,1.0,1.0]}},
               "output":{{"normalize":"min_max"}},"url":"-","sha256":"{sha}","bytes":1,
               "accelerators":["cpu"],"reference":{}}}"#,
            i == 0
        ));
        let spec_case: prism_ml::CatalogEntry = serde_json::from_str(&format!(
            r#"{{"id":"case{i}","name":"{name}","kind":"subject","format":"{format}",
               "input":{{"sizes":[1024],"mean":[0.5,0.5,0.5],"std":[1.0,1.0,1.0]}},
               "output":{{"normalize":"min_max"}},"url":"-","sha256":"{sha}","bytes":1}}"#
        ))
        .unwrap();
        let mut src = &bytes[..];
        store
            .install_from(
                &spec_case.manifest,
                &sha,
                &mut src,
                1,
                &|_, _| {},
                &AtomicBool::new(false),
            )
            .unwrap();
    }
    std::fs::copy(var("PRISM_BENCH_PHOTO"), dir.join("photo")).unwrap();
    let spec = BenchSpec::parse(
        format!(
            r#"{{"version":1,"photo":{{"url":"-","sha256":"-","bytes":1}},"cases":[{}]}}"#,
            cases.join(",")
        )
        .as_bytes(),
    )
    .unwrap();
    spec.run(&store, &mut |r| println!("{}: {:?}", r.label, r.result))
        .unwrap();
    // The model copies are large, and /tmp may be memory.
    let _ = std::fs::remove_dir_all(&dir);
}
