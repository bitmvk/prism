//! LiteRT on the host with tiny real models (`fixtures/brightness.tflite`, the twin of
//! `brightness.onnx`, the two-input `fixtures/matting.tflite` and the one-input
//! `fixtures/matting-image.tflite`). Needs the host's `libLiteRt.so`: `PRISM_LITERT_LIB`, or the one
//! `scripts/fetch-litert.sh` puts under `target/litert/linux_x86_64/`; without it the tests
//! say so and pass.

use prism_core::color::WorkingSpace;
use prism_core::geom::Size;
use prism_core::tool::CpuImage;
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
    // A `.tflite` has no default target on the host (`Manifest::targets`).
    s.set_targets("test.brightness", vec![Accelerator::Cpu]);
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
    // On the CPU, as set above.
    {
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
            "{:?}",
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
          {"model":"Brightness","id":"b.onnx","name":"Brightness ONNX","kind":"subject",
           "input":{"sizes":[64]},"output":{"activation":"sigmoid"},
           "url":"-","sha256":"5e162e658f4fc6e3806d5c8b0b8d8d727f95e13c0dd5b52b3f1408c777ed405f","bytes":1,"accelerators":["cpu"],"reference":true},
          {"model":"Brightness","id":"b.tflite","name":"Brightness","kind":"subject","format":"tflite",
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
    spec.run(&store, "Brightness", &mut |r| rows.push(r))
        .unwrap();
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
            r#"{{"model":"IS-Net","id":"case{i}","name":"{name}","kind":"subject","format":"{format}",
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
    spec.run(&store, "IS-Net", &mut |r| {
        println!("{}: {:?}", r.label, r.result)
    })
    .unwrap();
    // The model copies are large, and /tmp may be memory.
    let _ = std::fs::remove_dir_all(&dir);
}

/// A real `.tflite` model through Prism's own path on the host CPU (photo → input tensor →
/// LiteRT → mask), checked against the original model's mask from the export script
/// (`models/export/<model>_litert.py reference`, raw little-endian f32 at the model's
/// output size). Run with `PRISM_ML_MODEL=<x.tflite> PRISM_ML_MANIFEST=<manifest.json>
/// PRISM_ML_PHOTO=<jpg> PRISM_ML_REFERENCE=<mask.f32> cargo test --release -p prism-ml --test
/// litert real_tflite_model -- --ignored --nocapture`. The input resampling differs from the
/// script's (box filter here, PIL bilinear there), so the masks agree closely, not exactly.
#[test]
#[ignore]
fn real_tflite_model() {
    use prism_core::color::{Primaries, WorkingSpace};
    use prism_core::geom::Size;
    use prism_core::tool::CpuImage;
    use prism_tools::ai_mask::Quality;
    use sha2::Digest;
    assert!(have_litert());
    let var = |k: &str| std::env::var(k).unwrap_or_else(|_| panic!("set {k}"));
    let m: prism_ml::Manifest =
        serde_json::from_slice(&std::fs::read(var("PRISM_ML_MANIFEST")).unwrap()).unwrap();
    assert_eq!(m.format, prism_ml::Format::Tflite);
    let bytes = std::fs::read(var("PRISM_ML_MODEL")).unwrap();
    let sha = format!("{:x}", sha2::Sha256::digest(&bytes));
    let dir = std::env::temp_dir().join(format!("prism-ml-{}-real-tflite", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    let s = prism_ml::ModelStore::new(&dir);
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
    drop(bytes);
    let photo = image::open(var("PRISM_ML_PHOTO")).unwrap().to_rgb8();
    let linear = |v: u8| {
        let v = v as f32 / 255.0;
        if v <= 0.04045 {
            v / 12.92
        } else {
            ((v + 0.055) / 1.055).powf(2.4)
        }
    };
    let img = CpuImage {
        size: Size::new(photo.width(), photo.height()),
        data: (photo.pixels())
            .map(|p| [linear(p[0]), linear(p[1]), linear(p[2]), 1.0])
            .collect(),
    };
    let ws = WorkingSpace {
        primaries: Primaries::REC709,
    };
    let reference: Vec<f32> = (std::fs::read(var("PRISM_ML_REFERENCE")).unwrap())
        .as_chunks::<4>()
        .0
        .iter()
        .map(|b| f32::from_le_bytes(*b))
        .collect();
    for i in 0..2 {
        let t = std::time::Instant::now();
        let targets = [Accelerator::Gpu, Accelerator::Cpu];
        let mask = s
            .run_model(&m.id, Quality::Best, &targets, &img, &ws)
            .unwrap();
        let took = t.elapsed();
        assert_eq!(mask.values.len(), reference.len(), "{:?}", mask.size);
        let (mut inter, mut union, mut diff) = (0u64, 0u64, 0f64);
        for (a, b) in mask.values.iter().zip(&reference) {
            let (p, q) = (*a >= 0.5, *b >= 0.5);
            inter += (p && q) as u64;
            union += (p || q) as u64;
            diff += (a - b).abs() as f64;
        }
        let iou = inter as f64 / union.max(1) as f64;
        let mae = diff / reference.len() as f64;
        println!("run {i}: {took:?}, IoU {iou:.4}, mean diff {mae:.4}");
        assert!(iou > 0.95 && mae < 0.03, "IoU {iou}, mean diff {mae}");
    }
    // The model copy is large, and /tmp may be memory.
    let _ = std::fs::remove_dir_all(&dir);
}

/// `fixtures/matting.tflite` (`make_matting_tflite.py`): a stand-in for FBA's tile files,
/// 64 px tiles, inputs `dist` then `image` (FBA's order reversed), output `matte` with
/// alpha = d_bg / (d_bg + d_fg).
fn matting_fixture() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/matting.tflite")
}
const MATTING_SHA: &str = "6b22f70397fd6aacd914c4f0009e5be10349e13c8ecf25d743694b20436c0633";
/// `fixtures/matting-image.tflite` (`make_matting_image_tflite.py`): a stand-in for MODNet's
/// tile file, input `image` only, alpha = the mean of its channels.
const MATTING_IMAGE_SHA: &str = "17eedffd5a18279e0052afe170ac4ba0c498ac8203416483fbfe94be13ea8a98";
const T: usize = 64;

/// `dist` with every pixel `bg` px from the background and `fg` from the foreground.
fn dist(bg: f32, fg: f32) -> Vec<f32> {
    let mut d = vec![bg; 2 * T * T];
    d[T * T..].fill(fg);
    d
}

/// Inputs are fed by their names in the model's signature, whatever their order.
#[test]
fn a_two_input_model_is_fed_by_name() {
    if !have_litert() {
        return;
    }
    let mut m = Model::open(&matting_fixture(), Accelerator::Cpu, None).unwrap();
    assert_eq!(m.input_names(), ["dist", "image"]);
    let image = vec![0.5; 3 * T * T];
    let d = dist(1.0, 3.0);
    let (shape, out) = m
        .run_named(&[("image", &image), ("dist", &d)], 0)
        .unwrap();
    assert_eq!(shape, [1, 4, T, T]);
    assert!((out[0] - 0.25).abs() < 1e-5, "alpha {}", out[0]);
    assert!((out[T * T] - 0.5).abs() < 1e-5, "F {}", out[T * T]);
}

/// A wrong name, a missing input and a wrong size are refused before the model runs.
#[test]
fn named_inputs_are_checked() {
    if !have_litert() {
        return;
    }
    let mut m = Model::open(&matting_fixture(), Accelerator::Cpu, None).unwrap();
    let image = vec![0.5; 3 * T * T];
    let d = dist(1.0, 1.0);
    let err = |r: prism_ml::Result<(Vec<usize>, Vec<f32>)>| r.unwrap_err().to_string();
    let e = err(m.run_named(&[("image", &image), ("trimap", &d)], 0));
    assert!(e.contains("no input `trimap`"), "{e}");
    let e = err(m.run_named(&[("image", &image)], 0));
    assert!(e.contains("takes inputs"), "{e}");
    let e = err(m.run_named(&[("image", &image), ("dist", &d[..10])], 0));
    assert!(e.contains("given 10 values"), "{e}");
    assert!(m.run_named(&[("image", &image), ("dist", &d)], 0).is_ok());
}

/// A matting manifest for the fixture: kind `matting`, 64 px tiles.
fn matting_manifest(id: &str) -> prism_ml::Manifest {
    serde_json::from_str(&format!(
        r#"{{"id":"{id}","name":"Matting","kind":"matting","format":"tflite",
            "input":{{"name":"image","sizes":[64]}},"output":{{"channel":0}}}}"#
    ))
    .unwrap()
}

/// The store runs an installed matting file on a tile and returns its alpha; a file that
/// isn't installed is refused.
#[test]
fn the_store_runs_a_matting_tile() {
    if !have_litert() {
        return;
    }
    let dir = std::env::temp_dir().join(format!("prism-ml-{}-matting", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    let s = prism_ml::ModelStore::new(&dir);
    let bytes = std::fs::read(matting_fixture()).unwrap();
    let mut src = bytes.as_slice();
    s.install_from(
        &matting_manifest("test.matting"),
        MATTING_SHA,
        &mut src,
        bytes.len() as u64,
        &|_, _| {},
        &AtomicBool::new(false),
    )
    .unwrap();
    let image = CpuImage {
        size: Size::new(64, 64),
        data: vec![[0.2, 0.2, 0.2, 1.0]; T * T],
    };
    let ws = WorkingSpace::default();
    // A `.tflite` has no default target on the host ([`prism_ml::Manifest::targets`]).
    s.set_targets("test.matting", vec![Accelerator::Cpu]);
    let out = s.run_matting("test.matting", &image, &ws, &dist(3.0, 1.0)).unwrap();
    assert_eq!(out.alpha.len(), T * T);
    assert!((out.alpha[0] - 0.75).abs() < 1e-4, "{}", out.alpha[0]);
    assert!(out.trimap, "the file reads the distance maps");
    assert!(s.run_matting("test.other", &image, &ws, &dist(3.0, 1.0)).is_err());

    // A file that reads only the photo (as MODNet does) gets no distance maps.
    let bytes = std::fs::read(
        Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/matting-image.tflite"),
    )
    .unwrap();
    let mut src = bytes.as_slice();
    s.install_from(
        &matting_manifest("test.image-only"),
        MATTING_IMAGE_SHA,
        &mut src,
        bytes.len() as u64,
        &|_, _| {},
        &AtomicBool::new(false),
    )
    .unwrap();
    s.set_targets("test.image-only", vec![Accelerator::Cpu]);
    let out = s.run_matting("test.image-only", &image, &ws, &dist(3.0, 1.0)).unwrap();
    assert!(!out.trimap);
    // The mean of the tile's sRGB channels: linear 0.2 is sRGB 0.4845.
    assert!((out.alpha[0] - 0.4845).abs() < 1e-3, "{}", out.alpha[0]);
    let _ = std::fs::remove_dir_all(&dir);
}

/// The performance test's matting cases: the spec's mask is downloaded with the photo (and
/// counted in what is left to download); each file runs every band tile of the photo at
/// 2000 px and is compared with the reference in the band. Without a mask, a matting row
/// says so.
#[test]
fn the_performance_test_runs_matting_cases() {
    use prism_ml::bench::{BenchRow, BenchSpec};
    if !have_litert() {
        return;
    }
    let case = |id: &str, reference: bool| {
        format!(
            r#"{{"model":"Matting","id":"{id}","name":"{id}","kind":"matting","format":"tflite",
               "input":{{"name":"image","sizes":[64]}},"output":{{"channel":0}},"url":"-",
               "sha256":"{MATTING_SHA}","bytes":100,"accelerators":["cpu"],"reference":{reference}}}"#
        )
    };
    let spec = |mask: bool| {
        let mask = if mask {
            r#""mask":{"url":"-","sha256":"-","bytes":5},"#
        } else {
            ""
        };
        BenchSpec::parse(
            format!(
                r#"{{"version":1,"photo":{{"url":"-","sha256":"-","bytes":7}},{mask}"cases":[{},{}]}}"#,
                case("m.ref", true),
                case("m.other", false)
            )
            .as_bytes(),
        )
        .unwrap()
    };
    let with_mask = spec(true);
    let dir = std::env::temp_dir().join(format!("prism-ml-{}-bench-matting", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    let store = prism_ml::ModelStore::new(&dir);
    assert_eq!(with_mask.missing_bytes(&store, "Matting"), 7 + 5 + 200);
    assert_eq!(spec(false).missing_bytes(&store, "Matting"), 7 + 200);
    let bytes = std::fs::read(matting_fixture()).unwrap();
    for c in &with_mask.cases {
        let mut src = bytes.as_slice();
        let e = &c.entry;
        (store.install_from(&e.manifest, &e.sha256, &mut src, 1, &|_, _| {}, &AtomicBool::new(false)))
            .unwrap();
    }
    // A photo and its mask: the subject is the left half.
    let (w, h) = (80, 60);
    image::RgbImage::from_fn(w, h, |x, _| image::Rgb([if x < 40 { 230 } else { 10 }; 3]))
        .save_with_format(dir.join("photo"), image::ImageFormat::Png)
        .unwrap();
    let run = |spec: &BenchSpec| {
        let mut rows: Vec<BenchRow> = Vec::new();
        spec.run(&store, "Matting", &mut |r| rows.push(r)).unwrap();
        rows
    };
    // No mask downloaded: each matting row says why it couldn't run.
    let rows = run(&with_mask);
    assert_eq!(rows.len(), 2);
    let e = rows[0].result.as_ref().unwrap_err();
    assert!(e.contains("no mask"), "{e}");

    image::GrayImage::from_fn(w, h, |x, _| image::Luma([if x < 40 { 255 } else { 0 }]))
        .save_with_format(dir.join("mask"), image::ImageFormat::Png)
        .unwrap();
    assert_eq!(with_mask.missing_bytes(&store, "Matting"), 0);
    let rows = run(&with_mask);
    let reference = rows[0].result.as_ref().unwrap();
    // 2000 × 1500 px; the edge at x = 1000 crosses the middle column of 64 px tiles.
    let tiles = reference.tiles.unwrap();
    assert!(tiles >= 28, "{tiles} tiles");
    assert_eq!(reference.mae, None, "the reference has nothing to compare with");
    let other = rows[1].result.as_ref().unwrap();
    assert_eq!(other.tiles, Some(tiles));
    assert_eq!(other.mae, Some(0.0), "the same file: no difference in the band");
    assert_eq!(other.iou, Some(1.0));
    let _ = std::fs::remove_dir_all(&dir);
}
