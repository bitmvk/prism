//! The AI masks performance test: a model in several files (formats, quantisations), each
//! run on the accelerators it suits, timed, and compared with that model's reference run.
//!
//! What it runs is a [`BenchSpec`] (`models/bench.json`): a test photo and a list of files,
//! each naming its model and the accelerators to try. One model is tested at a time, so a
//! phone downloads only that model's files. The files install into their own [`ModelStore`],
//! apart from the user's models.
//!
//! A matting file ([`crate::Kind::Matting`]) runs the app's tiled matting on the photo scaled
//! to a 2000 px long edge (the study's size; it also lets 1024 px tiles fit), with a fixed
//! trimap and distance maps made from the spec's `mask` (the photo's subject mask). It is
//! timed per tile and compared with its reference by alpha in the band.

use crate::catalog::CatalogEntry;
use crate::image;
use crate::litert::Accelerator;
use crate::store::{ModelStore, mask_from_output};
use crate::{MlError, Result};
use prism_core::geom::Size;
use prism_tools::matting;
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
    /// The photo's subject mask (a grey PNG at the photo's size), from which matting cases
    /// make their trimap.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub mask: Option<Download>,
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
    /// reference itself, or when it failed). For matting, the difference is over the band.
    pub iou: Option<f32>,
    pub mae: Option<f32>,
    /// Matting: the tiles run. `first` and `median` are then per tile.
    pub tiles: Option<usize>,
}

/// Runs after the first, for the median.
const RUNS: usize = 3;

impl BenchSpec {
    /// Parses a spec, leaving out cases this build can't read (a newer kind, say), as the
    /// catalog does.
    pub fn parse(json: &[u8]) -> Result<Self> {
        #[derive(Deserialize)]
        struct Raw {
            version: u32,
            photo: Download,
            #[serde(default)]
            mask: Option<Download>,
            cases: Vec<serde_json::Value>,
        }
        let raw: Raw =
            serde_json::from_slice(json).map_err(|e| MlError::Manifest(e.to_string()))?;
        Ok(Self {
            version: raw.version,
            photo: raw.photo,
            mask: raw.mask,
            cases: (raw.cases.into_iter())
                .filter_map(|c| serde_json::from_value(c).ok())
                .collect(),
        })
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

    /// The extra files `model` needs (the mask, for matting), with their names in the
    /// store's folder.
    fn extras(&self, model: &str) -> Vec<(&'static str, &Download)> {
        let matting = (self.runnable(model).iter())
            .any(|c| c.entry.manifest.kind == crate::Kind::Matting);
        match &self.mask {
            Some(m) if matting => vec![(MASK, m)],
            _ => Vec::new(),
        }
    }

    /// Bytes still to download into `store` to test `model`.
    pub fn missing_bytes(&self, store: &ModelStore, model: &str) -> u64 {
        let files = std::iter::once((PHOTO, &self.photo)).chain(self.extras(model));
        files
            .filter(|(name, _)| !store.dir().join(name).exists())
            .map(|(_, d)| d.bytes)
            .sum::<u64>()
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
        for (name, file) in std::iter::once((PHOTO, &self.photo)).chain(self.extras(model)) {
            let path = store.dir().join(name);
            if path.exists() {
                continue;
            }
            let mut resp = ureq::get(&file.url)
                .call()
                .map_err(|e| MlError::Http(e.to_string()))?;
            let body = resp
                .body_mut()
                .with_config()
                .limit(64 << 20)
                .read_to_vec()
                .map_err(|e| MlError::Http(e.to_string()))?;
            if !crate::store::sha256_matches(&body, &file.sha256) {
                return Err(MlError::Checksum);
            }
            std::fs::write(&path, &body)?;
            done += file.bytes;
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
        // Matting's fixed inputs, made once for the model's files.
        let mut matting: Option<Result<MattingInput>> = None;
        for c in self.runnable(model) {
            let m = &c.entry.manifest;
            let accels: Vec<Accelerator> = match m.format {
                crate::Format::Onnx => vec![Accelerator::Cpu],
                crate::Format::Tflite => c.accelerators.iter().map(|a| (*a).into()).collect(),
            };
            for accel in accels {
                let label = format!("{} · {}", m.name, accel.name());
                let result = if m.kind == crate::Kind::Matting {
                    let input = matting
                        .get_or_insert_with(|| MattingInput::new(store, &srgb, size));
                    match input {
                        Ok(input) => run_matting_case(store, m, accel, input),
                        Err(e) => Err(MlError::Runtime(e.to_string())),
                    }
                } else {
                    run_case(store, m, accel, &srgb, size)
                };
                let band = matting.as_ref().and_then(|i| i.as_ref().ok());
                let result = result.map(|(mut t, mask)| {
                    match &reference {
                        Some(r) => {
                            (t.iou, t.mae) = compare(r, &mask);
                            if let (Some(i), Some(_)) = (band, t.tiles) {
                                t.mae = Some(i.band_diff(r, &mask));
                            }
                        }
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
/// The photo's subject mask, for matting cases.
const MASK: &str = "mask";
/// Long edge matting cases run the photo at: the study's 2000 px.
const MATTING_EDGE: u32 = 2000;

/// What every matting case runs on: the photo and its mask scaled to [`MATTING_EDGE`], the
/// mask's trimap, and its distance maps.
struct MattingInput {
    size: Size,
    srgb: Vec<[f32; 3]>,
    /// The mask the trimap is made from, for [`matting::guard`].
    coarse: Vec<f32>,
    trimap: Vec<u8>,
    dist: Vec<f32>,
}

impl MattingInput {
    fn new(store: &ModelStore, srgb: &[[f32; 3]], size: Size) -> Result<Self> {
        let mask = std::fs::read(store.dir().join(MASK))
            .map_err(|_| MlError::Runtime("no mask for matting: the test spec has none, or it isn't downloaded".into()))?;
        let mask = ::image::load_from_memory(&mask)
            .map_err(|e| MlError::Runtime(format!("the test mask: {e}")))?
            .to_luma8();
        if (mask.width(), mask.height()) != (size.w, size.h) {
            return Err(MlError::Runtime("the test mask isn't the photo's size".into()));
        }
        let s = MATTING_EDGE as f32 / size.w.max(size.h) as f32;
        let to = Size::new(
            (size.w as f32 * s).round() as u32,
            (size.h as f32 * s).round() as u32,
        );
        let m: Vec<[f32; 1]> = mask.pixels().map(|p| [p.0[0] as f32 / 255.0]).collect();
        let m: Vec<f32> = image::resample(&m, size, to).into_iter().map(|p| p[0]).collect();
        let trimap = matting::trimap(&m, to, matting::band_radius(to));
        let dist = matting::distances(&trimap, to);
        Ok(Self {
            size: to,
            srgb: image::resample(srgb, size, to),
            coarse: m,
            trimap,
            dist,
        })
    }

    /// Mean absolute difference of two alphas over the band.
    fn band_diff(&self, a: &[f32], b: &[f32]) -> f32 {
        let (mut sum, mut n) = (0f64, 0usize);
        for i in 0..self.trimap.len().min(a.len()).min(b.len()) {
            if self.trimap[i] == matting::UNKNOWN {
                sum += (a[i] - b[i]).abs() as f64;
                n += 1;
            }
        }
        (sum / n.max(1) as f64) as f32
    }
}

/// Runs a matting file on every band tile of `input`, timing each tile, and returns the
/// blended alpha.
fn run_matting_case(
    store: &ModelStore,
    m: &crate::Manifest,
    accel: Accelerator,
    input: &MattingInput,
) -> Result<(Timing, Vec<f32>)> {
    let tile = m.input.sizes[0];
    let t = Instant::now();
    let fully_accelerated = store.load(m, accel)?;
    let load = t.elapsed().as_secs_f32();
    let w = input.size.w as usize;
    let mut times = Vec::new();
    let mut failed = None;
    let mut run = |t: matting::Tile<'_>| -> std::result::Result<Vec<f32>, String> {
        let n = t.size as usize;
        let crop: Vec<[f32; 3]> = (0..n)
            .flat_map(|j| {
                let row = (t.y as usize + j) * w + t.x as usize;
                input.srgb[row..row + n].iter().copied()
            })
            .collect();
        let sz = Size::new(t.size, t.size);
        let data = image::srgb_tensor(&crop, sz, &m.input, sz);
        let start = Instant::now();
        let out = store
            .infer_matting(m, accel, &data, t.dist)
            .and_then(|((dims, values), trimap)| {
                let mut alpha = mask_from_output(m, &dims, &values)?.values;
                if !trimap {
                    let coarse: Vec<f32> = (0..n)
                        .flat_map(|j| {
                            let row = (t.y as usize + j) * w + t.x as usize;
                            input.coarse[row..row + n].iter().copied()
                        })
                        .collect();
                    matting::guard(&mut alpha, &coarse);
                }
                Ok(alpha)
            });
        times.push(start.elapsed().as_secs_f32());
        out.map_err(|e| {
            let msg = e.to_string();
            failed = Some(e);
            msg
        })
    };
    let alpha = matting::matte_with(&input.trimap, &input.dist, input.size, tile, &mut run);
    let alpha = match (alpha, failed) {
        (_, Some(e)) => return Err(e),
        (Err(e), None) => return Err(MlError::Runtime(e)),
        (Ok(a), None) => a,
    };
    let first = times.first().copied().unwrap_or(0.0);
    let mut rest = if times.len() > 1 {
        times[1..].to_vec()
    } else {
        times.clone()
    };
    rest.sort_by(f32::total_cmp);
    Ok((
        Timing {
            load,
            first,
            median: rest.get(rest.len() / 2).copied().unwrap_or(0.0),
            fully_accelerated,
            iou: None,
            mae: None,
            tiles: Some(times.len()),
        },
        alpha,
    ))
}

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
            tiles: None,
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
