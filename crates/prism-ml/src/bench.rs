//! The AI masks performance test: a model in several files (formats, quantisations), each
//! run on the accelerators it suits, timed, and compared with that model's reference run.
//!
//! What it runs is a [`BenchSpec`] (`models/bench.json`): a test photo and a list of files,
//! each naming its model and the accelerators to try. One model is tested at a time, so a
//! phone downloads only that model's files. The files install into their own [`ModelStore`],
//! apart from the user's models.

use crate::catalog::CatalogEntry;
use crate::image;
use crate::litert::Accelerator;
use crate::store::{ModelStore, mask_from_output};
use crate::{MlError, Result};
use prism_core::geom::Size;
use serde::{Deserialize, Serialize};
use std::sync::atomic::AtomicBool;
use std::time::Instant;

/// Where the app reads the performance test's spec.
pub const BENCH_URL: &str = "https://raw.githubusercontent.com/bitmvk/prism/main/models/bench.json";

/// The performance test: what to download and run.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct BenchSpec {
    pub version: u32,
    /// The test photo (JPEG or PNG).
    pub photo: Download,
    pub cases: Vec<BenchCase>,
}

/// A downloadable file.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Download {
    pub url: String,
    pub sha256: String,
    pub bytes: u64,
}

/// One model file and where to run it. Its manifest id names it (`bench.isnet-int8`).
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct BenchCase {
    /// The model this file is a version of, as shown to the user (`IS-Net`); the test runs
    /// one model's files at a time.
    pub model: String,
    #[serde(flatten)]
    pub entry: CatalogEntry,
    /// Where to run it; `.onnx` files run on the CPU only.
    pub accelerators: Vec<BenchAccelerator>,
    /// The masks of the model's other runs are compared with the CPU run of its first
    /// runnable reference (several, so each platform has one).
    #[serde(default)]
    pub reference: bool,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum BenchAccelerator {
    Cpu,
    Gpu,
    Npu,
}

impl From<BenchAccelerator> for Accelerator {
    fn from(a: BenchAccelerator) -> Self {
        match a {
            BenchAccelerator::Cpu => Accelerator::Cpu,
            BenchAccelerator::Gpu => Accelerator::Gpu,
            BenchAccelerator::Npu => Accelerator::Npu,
        }
    }
}

/// One file on one accelerator: how long it took and how close its mask is.
#[derive(Clone, Debug, PartialEq)]
pub struct BenchRow {
    /// The file's name and the accelerator (`IS-Net int8 · NPU`).
    pub label: String,
    pub result: std::result::Result<Timing, String>,
}

#[derive(Clone, Debug, PartialEq)]
pub struct Timing {
    /// Loading and compiling for the accelerator.
    pub load: f32,
    pub first: f32,
    /// Median of the runs after the first.
    pub median: f32,
    /// Every op ran on the accelerator (LiteRT only).
    pub fully_accelerated: Option<bool>,
    /// Against the reference mask: IoU at 0.5 and mean absolute difference (none for the
    /// reference itself, or when it failed).
    pub iou: Option<f32>,
    pub mae: Option<f32>,
}

/// Runs after the first, for the median.
const RUNS: usize = 3;

impl BenchSpec {
    pub fn parse(json: &[u8]) -> Result<Self> {
        serde_json::from_slice(json).map_err(|e| MlError::Manifest(e.to_string()))
    }

    pub fn fetch(url: &str) -> Result<Self> {
        let mut resp = ureq::get(url)
            .call()
            .map_err(|e| MlError::Http(e.to_string()))?;
        let body = resp
            .body_mut()
            .with_config()
            .limit(1 << 20)
            .read_to_vec()
            .map_err(|e| MlError::Http(e.to_string()))?;
        Self::parse(&body)
    }

    /// The models with a file this device can run, in the spec's order.
    pub fn models(&self) -> Vec<&str> {
        let mut models: Vec<&str> = Vec::new();
        for c in self.cases.iter().filter(|c| runs_here(c)) {
            if !models.contains(&c.model.as_str()) {
                models.push(&c.model);
            }
        }
        models
    }

    /// `model`'s cases this device can run, the reference first.
    pub fn runnable(&self, model: &str) -> Vec<&BenchCase> {
        let mut cases: Vec<&BenchCase> = (self.cases.iter())
            .filter(|c| c.model == model && runs_here(c))
            .collect();
        cases.sort_by_key(|c| !c.reference);
        cases
    }

    /// Bytes still to download into `store` to test `model`.
    pub fn missing_bytes(&self, store: &ModelStore, model: &str) -> u64 {
        let photo = if store.dir().join(PHOTO).exists() {
            0
        } else {
            self.photo.bytes
        };
        photo
            + (self.runnable(model).iter())
                .filter(|c| store.get(&c.entry.manifest.id).is_none())
                .map(|c| c.entry.bytes)
                .sum::<u64>()
    }

    /// Downloads the photo and `model`'s runnable files not yet in `store`, when the device
    /// has room for all of them.
    pub fn download(
        &self,
        store: &ModelStore,
        model: &str,
        progress: &dyn Fn(u64, u64),
        cancel: &AtomicBool,
    ) -> Result<()> {
        let total = self.missing_bytes(store, model);
        // All of it up front, so a phone short of room gets nothing half downloaded.
        std::fs::create_dir_all(store.dir())?;
        crate::store::check_space(store.dir(), total)?;
        let mut done = 0u64;
        let photo = store.dir().join(PHOTO);
        if !photo.exists() {
            let mut resp = ureq::get(&self.photo.url)
                .call()
                .map_err(|e| MlError::Http(e.to_string()))?;
            let body = resp
                .body_mut()
                .with_config()
                .limit(64 << 20)
                .read_to_vec()
                .map_err(|e| MlError::Http(e.to_string()))?;
            if !crate::store::sha256_matches(&body, &self.photo.sha256) {
                return Err(MlError::Checksum);
            }
            std::fs::create_dir_all(store.dir())?;
            std::fs::write(&photo, &body)?;
            done += self.photo.bytes;
            progress(done, total);
        }
        for c in self.runnable(model) {
            if store.get(&c.entry.manifest.id).is_some() {
                continue;
            }
            let base = done;
            store.install(&c.entry, &|d, _| progress(base + d, total), cancel)?;
            done += c.entry.bytes;
        }
        Ok(())
    }

    /// Runs `model`'s runnable cases on each of their accelerators, reporting each row as it
    /// finishes (`row`).
    pub fn run(
        &self,
        store: &ModelStore,
        model: &str,
        row: &mut dyn FnMut(BenchRow),
    ) -> Result<()> {
        let photo = std::fs::read(store.dir().join(PHOTO))?;
        let rgb = ::image::load_from_memory(&photo)
            .map_err(|e| MlError::Runtime(format!("the test photo: {e}")))?
            .to_rgb8();
        let size = Size::new(rgb.width(), rgb.height());
        let srgb: Vec<[f32; 3]> = (rgb.pixels())
            .map(|p| p.0.map(|v| v as f32 / 255.0))
            .collect();
        let mut reference: Option<Vec<f32>> = None;
        for c in self.runnable(model) {
            let m = &c.entry.manifest;
            let accels: Vec<Accelerator> = match m.format {
                crate::Format::Onnx => vec![Accelerator::Cpu],
                crate::Format::Tflite => c.accelerators.iter().map(|a| (*a).into()).collect(),
            };
            for accel in accels {
                let label = format!("{} · {}", m.name, accel.name());
                let result = run_case(store, m, accel, &srgb, size).map(|(mut t, mask)| {
                    match &reference {
                        Some(r) => (t.iou, t.mae) = compare(r, &mask),
                        None if c.reference && accel == Accelerator::Cpu => reference = Some(mask),
                        None => {}
                    }
                    t
                });
                row(BenchRow {
                    label,
                    result: result.map_err(|e| e.to_string()),
                });
            }
        }
        Ok(())
    }
}

fn runs_here(c: &BenchCase) -> bool {
    match c.entry.manifest.format {
        crate::Format::Onnx => cfg!(not(target_os = "android")),
        crate::Format::Tflite => crate::litert::available(),
    }
}

/// The test photo's file in the performance test's store.
const PHOTO: &str = "photo";

fn run_case(
    store: &ModelStore,
    m: &crate::Manifest,
    accel: Accelerator,
    srgb: &[[f32; 3]],
    size: Size,
) -> Result<(Timing, Vec<f32>)> {
    let edge = m.size_for(prism_tools::ai_mask::Quality::Best);
    let to = image::input_size(&m.input, size, edge);
    let data = image::srgb_tensor(srgb, size, &m.input, to);
    let t = Instant::now();
    let fully_accelerated = store.load(m, accel)?;
    let load = t.elapsed().as_secs_f32();
    let mut times = Vec::new();
    let mut mask = None;
    for _ in 0..=RUNS {
        let t = Instant::now();
        let (dims, values) = store.infer(m, accel, to, data.clone())?;
        times.push(t.elapsed().as_secs_f32());
        if mask.is_none() {
            mask = Some(mask_from_output(m, &dims, &values)?.values);
        }
    }
    let first = times[0];
    let mut rest = times[1..].to_vec();
    rest.sort_by(f32::total_cmp);
    Ok((
        Timing {
            load,
            first,
            median: rest[rest.len() / 2],
            fully_accelerated,
            iou: None,
            mae: None,
        },
        mask.unwrap_or_default(),
    ))
}

/// IoU of the masks thresholded at 0.5, and their mean absolute difference.
fn compare(a: &[f32], b: &[f32]) -> (Option<f32>, Option<f32>) {
    if a.len() != b.len() || a.is_empty() {
        return (None, None);
    }
    let (mut inter, mut union, mut diff) = (0u64, 0u64, 0f64);
    for (x, y) in a.iter().zip(b) {
        let (p, q) = (*x >= 0.5, *y >= 0.5);
        inter += (p && q) as u64;
        union += (p || q) as u64;
        diff += (x - y).abs() as f64;
    }
    let iou = if union == 0 {
        1.0
    } else {
        inter as f32 / union as f32
    };
    (Some(iou), Some((diff / a.len() as f64) as f32))
}
