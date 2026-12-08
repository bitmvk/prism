//! FBA matting with the real model files on the host's LiteRT, against the study's PyTorch
//! references (`docs/research/ai-mask-models.md` section 9, `models/export/fba_litert.py`
//! on the `fba` branch). Ignored by default: it needs the study's cache and the files.
//!
//! - `PRISM_FBA_CACHE` (default `~/.cache/prism-fba`): `photos/<name>.png`, the coarse IS-Net
//!   masks `masks/<name>.npy` and the references `refs/<name>-<T>-<m>.npz` (the rewrite in
//!   fp32, tiled as the app tiles) and `refs/<name>-whole.npz` (the original, whole photo);
//! - `PRISM_FBA_MODELS` (default `target/models`): `fba-<T>-<fp32|fp16>.tflite`;
//! - the host `libLiteRt.so` (`scripts/fetch-litert.sh linux_x86_64`).
//!
//! Run: `cargo test -p prism-ml --release --test fba -- --ignored --nocapture`.
//! For each file it runs the app's path (`refine_edges`: trimap, distance maps, tiles,
//! [`ModelStore::run_matting`], blend) on the 5 hard photos and prints alpha's mean and
//! worst difference from the references, in the band and over the photo.

use prism_core::color::WorkingSpace;
use prism_core::geom::Size;
use prism_core::tool::CpuImage;
use prism_ml::{Manifest, ModelStore};
use prism_tools::ai_mask::{MaskRunner, MattedTile, MattingModel, ModelMask, Quality, refine_edges};
use prism_tools::matting;
use std::path::{Path, PathBuf};
use std::sync::atomic::AtomicBool;

const PHOTOS: [&str; 5] = ["samoyed", "dandelion", "bmx", "tit", "girl-dog"];

fn cache() -> PathBuf {
    std::env::var_os("PRISM_FBA_CACHE").map_or_else(
        || Path::new(&std::env::var("HOME").unwrap()).join(".cache/prism-fba"),
        PathBuf::from,
    )
}

fn models() -> PathBuf {
    std::env::var_os("PRISM_FBA_MODELS").map_or_else(
        || Path::new(env!("CARGO_MANIFEST_DIR")).join("../../target/models"),
        PathBuf::from,
    )
}

/// A float16 or float32, C-order `.npy` array: its shape and values.
fn npy(bytes: &[u8]) -> (Vec<usize>, Vec<f32>) {
    assert_eq!(&bytes[..6], b"\x93NUMPY");
    let (len, start) = if bytes[6] == 1 {
        (u16::from_le_bytes([bytes[8], bytes[9]]) as usize, 10)
    } else {
        (
            u32::from_le_bytes(bytes[8..12].try_into().unwrap()) as usize,
            12,
        )
    };
    let header = std::str::from_utf8(&bytes[start..start + len]).unwrap();
    assert!(header.contains("'fortran_order': False"), "{header}");
    let shape: Vec<usize> = header.split("'shape': (").nth(1).unwrap().split(')').next().unwrap()
        .split(',')
        .filter_map(|d| d.trim().parse().ok())
        .collect();
    let n: usize = shape.iter().product();
    let data = &bytes[start + len..];
    let values = if header.contains("'<f2'") {
        (data.as_chunks::<2>().0.iter().take(n))
            .map(|b| f16(u16::from_le_bytes(*b)))
            .collect()
    } else {
        assert!(header.contains("'<f4'"), "{header}");
        (data.as_chunks::<4>().0.iter().take(n))
            .map(|b| f32::from_le_bytes(*b))
            .collect()
    };
    (shape, values)
}

/// Array `name` of an `.npz` that `np.savez` wrote (stored, not compressed): the `.npy`
/// right after its entry's name.
fn npz(bytes: &[u8], name: &str) -> (Vec<usize>, Vec<f32>) {
    let key = format!("{name}.npy");
    let at = (bytes.windows(key.len()))
        .position(|w| w == key.as_bytes())
        .unwrap();
    let start = at + (bytes[at..].windows(6)).position(|w| w == b"\x93NUMPY").unwrap();
    npy(&bytes[start..])
}

fn f16(b: u16) -> f32 {
    let sign = if b & 0x8000 != 0 { -1.0 } else { 1.0 };
    let exp = ((b >> 10) & 0x1f) as i32;
    let man = (b & 0x3ff) as f32;
    sign * match exp {
        0 => man * 2f32.powi(-24),
        _ => (1.0 + man / 1024.0) * 2f32.powi(exp - 15),
    }
}

fn linear(v: u8) -> f32 {
    let v = v as f32 / 255.0;
    if v <= 0.04045 {
        v / 12.92
    } else {
        ((v + 0.055) / 1.055).powf(2.4)
    }
}

/// The catalog's manifest for a file of tile size `tile`, renamed for the test.
fn manifest(tile: u32, file: &str) -> Manifest {
    let json = include_bytes!("../../../models/catalog.json");
    let all: serde_json::Value = serde_json::from_slice(json).unwrap();
    let m = (all["models"].as_array().unwrap().iter())
        .find(|m| m["kind"] == "matting" && m["input"]["sizes"][0] == tile)
        .unwrap();
    let mut m: Manifest = serde_json::from_value::<prism_ml::CatalogEntry>(m.clone())
        .unwrap()
        .manifest;
    m.id = format!("test.{file}");
    m
}

/// The store as the matting runner: the app's [`MaskRunner`] offers `.tflite` matting
/// files only where they are this build's format (Android), so on the host it lists the
/// installed file (id, tile size) itself and runs [`ModelStore::run_matting`].
struct Matting<'a>(&'a ModelStore, String, u32);

impl MaskRunner for Matting<'_> {
    fn input_size(&self, _: &str, _: Quality) -> Option<u32> {
        None
    }

    fn run(&self, _: &str, _: Quality, _: &CpuImage, _: &WorkingSpace) -> Result<ModelMask, String> {
        Err("matting only".into())
    }

    fn matting_models(&self) -> Vec<MattingModel> {
        vec![MattingModel {
            id: self.1.clone(),
            tile: self.2,
        }]
    }

    fn run_matting(
        &self,
        model: &str,
        image: &CpuImage,
        working: &WorkingSpace,
        dist: &[f32],
    ) -> Result<MattedTile, String> {
        (self.0.run_matting(model, image, working, dist)).map_err(|e| e.to_string())
    }
}

#[derive(Default)]
struct Diff {
    band_sum: f64,
    band_n: usize,
    worst: f32,
    all_sum: f64,
}

impl Diff {
    fn add(&mut self, got: &[f32], want: &[f32], tri: &[u8]) {
        for i in 0..got.len() {
            let d = (got[i] - want[i]).abs();
            if tri[i] == matting::UNKNOWN {
                self.band_sum += d as f64;
                self.band_n += 1;
            }
            self.worst = self.worst.max(d);
            self.all_sum += d as f64;
        }
    }

    fn mad(&self) -> f64 {
        self.band_sum / self.band_n.max(1) as f64
    }
}

#[test]
#[ignore]
fn fba_files_match_the_pytorch_references() {
    if std::env::var_os("PRISM_LITERT_LIB").is_none() {
        let lib = Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("../../target/litert/linux_x86_64/libLiteRt.so");
        assert!(lib.exists(), "run scripts/fetch-litert.sh linux_x86_64");
        // SAFETY: set before any thread reads the environment (LiteRT loads once, lazily).
        unsafe { std::env::set_var("PRISM_LITERT_LIB", lib) };
    }
    let cache = cache();
    // The photos' pixels are linear sRGB (Rec. 709 primaries).
    let ws = WorkingSpace {
        primaries: prism_core::Primaries::REC709,
    };
    let photos: Vec<(String, CpuImage, ModelMask)> = PHOTOS
        .iter()
        .map(|name| {
            let rgb = image::open(cache.join(format!("photos/{name}.png")))
                .unwrap()
                .to_rgb8();
            let size = Size::new(rgb.width(), rgb.height());
            let data = (rgb.pixels())
                .map(|p| [linear(p.0[0]), linear(p.0[1]), linear(p.0[2]), 1.0])
                .collect();
            let (shape, values) =
                npy(&std::fs::read(cache.join(format!("masks/{name}.npy"))).unwrap());
            assert_eq!(shape, [size.h as usize, size.w as usize]);
            (
                name.to_string(),
                CpuImage { size, data },
                ModelMask { size, values },
            )
        })
        .collect();
    let files: Vec<String> = std::env::var("PRISM_FBA_FILES").map_or_else(
        |_| {
            ["fba-512-fp32", "fba-512-fp16", "fba-1024-fp32", "fba-1024-fp16"]
                .map(String::from)
                .to_vec()
        },
        |v| v.split(',').map(String::from).collect(),
    );
    println!("| file | photos | tiles | s per tile | band MAD vs tiled | worst photo | max |Δα| | band MAD vs whole |");
    println!("|---|---|---|---|---|---|---|---|");
    for file in files {
        let tile: u32 = file.split('-').nth(1).unwrap().parse().unwrap();
        let path = models().join(format!("{file}.tflite"));
        let bytes = std::fs::read(&path).unwrap();
        let sha = {
            use sha2::Digest;
            format!("{:x}", sha2::Sha256::digest(&bytes))
        };
        let dir = std::env::temp_dir().join(format!("prism-fba-{}-{file}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let store = ModelStore::new(&dir);
        let m = manifest(tile, &file);
        let mut src = bytes.as_slice();
        (store.install_from(&m, &sha, &mut src, bytes.len() as u64, &|_, _| {}, &AtomicBool::new(false)))
            .unwrap();
        // A `.tflite` has no default target on the host (`Manifest::targets`).
        store.set_targets(&m.id, vec![prism_ml::Accelerator::Cpu]);
        drop(bytes);
        let (mut tiled, mut whole) = (Diff::default(), Diff::default());
        let (mut worst_photo, mut worst_mad) = (String::new(), 0.0);
        let (mut tiles, mut secs) = (0usize, 0.0f64);
        for (name, img, coarse) in &photos {
            let tri = matting::trimap(&coarse.values, img.size, matting::band_radius(img.size));
            let n = matting::tiles(&tri, img.size, tile, matting::margin(tile)).len();
            let t = std::time::Instant::now();
            let runner = Matting(&store, m.id.clone(), tile);
            let alpha = refine_edges(img, &ws, coarse.clone(), &runner, None).unwrap();
            secs += t.elapsed().as_secs_f64();
            tiles += n;
            assert_eq!(alpha.size, img.size);
            let refs = |kind: &str| {
                let b = std::fs::read(cache.join(format!("refs/{name}-{kind}.npz"))).unwrap();
                npz(&b, "alpha").1
            };
            let mut one = Diff::default();
            let want = refs(&format!("{tile}-{}", matting::margin(tile)));
            one.add(&alpha.values, &want, &tri);
            tiled.add(&alpha.values, &want, &tri);
            whole.add(&alpha.values, &refs("whole"), &tri);
            println!("  {file} {name}: {n} tiles, band MAD {:.5}, max {:.4}", one.mad(), one.worst);
            if one.mad() > worst_mad {
                (worst_mad, worst_photo) = (one.mad(), name.clone());
            }
        }
        println!(
            "| {file} | {} | {tiles} | {:.2} | {:.5} | {worst_mad:.5} ({worst_photo}) | {:.4} | {:.4} |",
            photos.len(),
            secs / tiles.max(1) as f64,
            tiled.mad(),
            tiled.worst,
            whole.mad(),
        );
        let _ = std::fs::remove_dir_all(&dir);
    }
}

/// The performance test's matting cases with the real files on the host's CPU: the
/// published spec's `FBA 512` cases (fp32 reference, fp16) on the spec's photo and mask,
/// read from `PRISM_BENCH_PHOTO` (the COCO photo) and `models/bench-mask.png`.
/// Run: `PRISM_BENCH_PHOTO=<jpg> cargo test -p prism-ml --release --test fba real_matting_bench
/// -- --ignored --nocapture`.
#[test]
#[ignore]
fn real_matting_bench() {
    use prism_ml::bench::{BenchAccelerator, BenchRow, BenchSpec};
    if std::env::var_os("PRISM_LITERT_LIB").is_none() {
        let lib = Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("../../target/litert/linux_x86_64/libLiteRt.so");
        // SAFETY: set before any thread reads the environment (LiteRT loads once, lazily).
        unsafe { std::env::set_var("PRISM_LITERT_LIB", lib) };
    }
    let mut spec = BenchSpec::parse(include_bytes!("../../../models/bench.json")).unwrap();
    // No GPU or NPU on this host; the 8-bit file takes far too long on its CPU.
    spec.cases.retain(|c| !c.entry.manifest.id.contains("a16w8"));
    for c in &mut spec.cases {
        c.accelerators = vec![BenchAccelerator::Cpu];
    }
    let dir = std::env::temp_dir().join(format!("prism-fba-{}-bench", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    let store = ModelStore::new(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    std::fs::copy(std::env::var("PRISM_BENCH_PHOTO").unwrap(), dir.join("photo")).unwrap();
    std::fs::copy(
        Path::new(env!("CARGO_MANIFEST_DIR")).join("../../models/bench-mask.png"),
        dir.join("mask"),
    )
    .unwrap();
    for c in spec.runnable("FBA 512") {
        let file = c.entry.url.rsplit('/').next().unwrap();
        let bytes = std::fs::read(models().join(file)).unwrap();
        let mut src = bytes.as_slice();
        let e = &c.entry;
        (store.install_from(&e.manifest, &e.sha256, &mut src, 1, &|_, _| {}, &AtomicBool::new(false)))
            .unwrap();
    }
    let mut rows: Vec<BenchRow> = Vec::new();
    spec.run(&store, "FBA 512", &mut |r| {
        println!("{}: {:?}", r.label, r.result);
        rows.push(r);
    })
    .unwrap();
    let fp16 = rows.iter().find(|r| r.label.starts_with("FBA fp16")).unwrap();
    let t = fp16.result.as_ref().unwrap();
    assert!(t.tiles.unwrap() > 0);
    assert!(t.mae.unwrap() < 0.01, "{t:?}");
    let _ = std::fs::remove_dir_all(&dir);
}
