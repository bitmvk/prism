use crate::catalog::CatalogEntry;
use crate::image;
use crate::litert::Accelerator;
use crate::store::{ModelStore, mask_from_output};
use crate::{MlError, Result};
use prism_core::files::{Durability, move_into_place};
use prism_core::geom::Size;
use prism_tools::matting;
use serde::{Deserialize, Serialize};
use std::sync::atomic::AtomicBool;
use std::time::Instant;

pub const BENCH_URL: &str = "https://raw.githubusercontent.com/bitmvk/prism/main/models/bench.json";

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct BenchSpec {
    pub version: u32,
    pub photo: Download,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub mask: Option<Download>,
    pub cases: Vec<BenchCase>,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Download {
    pub url: String,
    pub sha256: String,
    pub bytes: u64,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct BenchCase {
    #[serde(rename = "model")]
    pub group: String,
    #[serde(flatten)]
    pub entry: CatalogEntry,
    pub accelerators: Vec<BenchAccelerator>,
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

#[derive(Clone, Debug, PartialEq)]
pub struct BenchRow {
    pub label: String,
    pub result: std::result::Result<Timing, String>,
}

#[derive(Clone, Debug, PartialEq)]
pub struct Timing {
    pub load_s: f32,
    pub first_s: f32,
    pub median_s: f32,
    pub fully_accelerated: Option<bool>,
    pub iou: Option<f32>,
    pub mae: Option<f32>,
    pub tiles: Option<usize>,
}

const TIMED_RUNS_AFTER_THE_FIRST: usize = 3;
const MAX_SPEC_BYTES: u64 = 1 << 20;
const MAX_EXTRA_FILE_BYTES: u64 = 64 << 20;

impl BenchSpec {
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
            cases: (raw.cases.into_iter()).filter_map(readable_case).collect(),
        })
    }

    pub fn fetch(url: &str) -> Result<Self> {
        Self::parse(&crate::http::read_whole(
            &mut crate::http::get(url)?,
            MAX_SPEC_BYTES,
        )?)
    }

    pub fn groups(&self) -> Vec<&str> {
        let mut groups: Vec<&str> = Vec::new();
        for c in self.cases.iter().filter(|c| runs_here(c)) {
            if !groups.contains(&c.group.as_str()) {
                groups.push(&c.group);
            }
        }
        groups
    }

    pub fn runnable(&self, group: &str) -> Vec<&BenchCase> {
        let mut cases: Vec<&BenchCase> = (self.cases.iter())
            .filter(|c| c.group == group && runs_here(c))
            .collect();
        cases.sort_by_key(|c| !c.reference);
        cases
    }

    fn extras(&self, group: &str) -> Vec<(&'static str, &Download)> {
        let matting =
            (self.runnable(group).iter()).any(|c| c.entry.manifest.kind == crate::Kind::Matting);
        match &self.mask {
            Some(m) if matting => vec![(MASK, m)],
            _ => Vec::new(),
        }
    }

    pub fn missing_bytes(&self, store: &ModelStore, group: &str) -> u64 {
        let files = std::iter::once((PHOTO, &self.photo)).chain(self.extras(group));
        files
            .filter(|(name, _)| !store.dir().join(name).exists())
            .map(|(_, d)| d.bytes)
            .sum::<u64>()
            + (self.runnable(group).iter())
                .filter(|c| store.get(&c.entry.manifest.id).is_none())
                .map(|c| c.entry.bytes)
                .sum::<u64>()
    }

    pub fn download(
        &self,
        store: &ModelStore,
        group: &str,
        progress: &dyn Fn(u64, u64),
        cancel: &AtomicBool,
    ) -> Result<()> {
        let total = self.missing_bytes(store, group);
        std::fs::create_dir_all(store.dir())?;
        crate::store::check_space(store.dir(), total)?;
        let mut done = 0u64;
        for (name, file) in std::iter::once((PHOTO, &self.photo)).chain(self.extras(group)) {
            let path = store.dir().join(name);
            if path.exists() {
                continue;
            }
            let mut resp = crate::http::get(&file.url)?;
            let mut body = resp
                .body_mut()
                .with_config()
                .limit(MAX_EXTRA_FILE_BYTES)
                .reader();
            let base = done;
            let part = crate::store::download_part_of(store.dir(), name);
            crate::store::download_to_part(
                &part,
                &mut body,
                &file.sha256,
                &|d| progress(base + d, total),
                cancel,
            )?;
            move_into_place(&part, &path, Durability::SyncedToDisk)?;
            done += file.bytes;
            progress(done, total);
        }
        for c in self.runnable(group) {
            if store.get(&c.entry.manifest.id).is_some() {
                continue;
            }
            let base = done;
            store.install(&c.entry, &|d, _| progress(base + d, total), cancel)?;
            done += c.entry.bytes;
        }
        Ok(())
    }

    pub fn run(
        &self,
        store: &ModelStore,
        group: &str,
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
        let mut matting_inputs: Option<Result<MattingInput>> = None;
        for c in self.runnable(group) {
            let m = &c.entry.manifest;
            let accels: Vec<Accelerator> = match m.format {
                crate::Format::Onnx => vec![Accelerator::Cpu],
                crate::Format::Tflite => c.accelerators.iter().map(|a| (*a).into()).collect(),
            };
            for accel in accels {
                let label = format!("{} · {}", m.name, accel.name());
                let result = if m.kind == crate::Kind::Matting {
                    let input =
                        matting_inputs.get_or_insert_with(|| MattingInput::new(store, &srgb, size));
                    match input {
                        Ok(input) => run_matting_case(store, m, accel, input),
                        Err(e) => Err(MlError::Runtime(e.to_string())),
                    }
                } else {
                    run_case(store, m, accel, &srgb, size)
                };
                let band = matting_inputs.as_ref().and_then(|i| i.as_ref().ok());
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

fn readable_case(raw: serde_json::Value) -> Option<BenchCase> {
    serde_json::from_value(raw).ok()
}

fn runs_here(c: &BenchCase) -> bool {
    match c.entry.manifest.format {
        crate::Format::Onnx => cfg!(not(target_os = "android")),
        crate::Format::Tflite => crate::litert::available(),
    }
}

const PHOTO: &str = "photo";
const MASK: &str = "mask";
const MATTING_LONG_EDGE_PX: u32 = 2000;

struct MattingInput {
    size: Size,
    srgb: Vec<[f32; 3]>,
    coarse: Vec<f32>,
    trimap: Vec<u8>,
    dist: Vec<f32>,
}

impl MattingInput {
    fn new(store: &ModelStore, srgb: &[[f32; 3]], size: Size) -> Result<Self> {
        let mask = std::fs::read(store.dir().join(MASK)).map_err(|_| {
            MlError::Runtime(
                "no mask for matting: the test spec has none, or it isn't downloaded".into(),
            )
        })?;
        let mask = ::image::load_from_memory(&mask)
            .map_err(|e| MlError::Runtime(format!("the test mask: {e}")))?
            .to_luma8();
        if (mask.width(), mask.height()) != (size.w, size.h) {
            return Err(MlError::Runtime(
                "the test mask isn't the photo's size".into(),
            ));
        }
        let s = MATTING_LONG_EDGE_PX as f32 / size.w.max(size.h) as f32;
        let to = Size::new(
            (size.w as f32 * s).round() as u32,
            (size.h as f32 * s).round() as u32,
        );
        let m: Vec<[f32; 1]> = mask.pixels().map(|p| [p.0[0] as f32 / 255.0]).collect();
        let m: Vec<f32> = image::resample(&m, size, to)
            .into_iter()
            .map(|p| p[0])
            .collect();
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

fn run_matting_case(
    store: &ModelStore,
    m: &crate::Manifest,
    accel: Accelerator,
    input: &MattingInput,
) -> Result<(Timing, Vec<f32>)> {
    let tile = m.input.sizes[0];
    let t = Instant::now();
    let session = store.open(m, accel)?;
    let fully_accelerated = session.fully_accelerated();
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
            .infer_matting(m, &session, &data, t.dist)
            .and_then(|out| {
                let mut alpha = mask_from_output(m, &out.shape, out.values)?.values;
                if !out.fed_distance_maps {
                    matting::guard(&mut alpha, t.coarse);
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
    let alpha = matting::matte_with(
        &input.trimap,
        &input.dist,
        &input.coarse,
        input.size,
        tile,
        &mut run,
    );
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
            load_s: load,
            first_s: first,
            median_s: rest.get(rest.len() / 2).copied().unwrap_or(0.0),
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
    let session = store.open(m, accel)?;
    let fully_accelerated = session.fully_accelerated();
    let load = t.elapsed().as_secs_f32();
    let mut times = Vec::new();
    let mut mask = None;
    for _ in 0..=TIMED_RUNS_AFTER_THE_FIRST {
        let t = Instant::now();
        let (dims, values) = store.infer(m, &session, to, &data)?;
        times.push(t.elapsed().as_secs_f32());
        if mask.is_none() {
            mask = Some(mask_from_output(m, &dims, values)?.values);
        }
    }
    let first = times[0];
    let mut rest = times[1..].to_vec();
    rest.sort_by(f32::total_cmp);
    Ok((
        Timing {
            load_s: load,
            first_s: first,
            median_s: rest[rest.len() / 2],
            fully_accelerated,
            iou: None,
            mae: None,
            tiles: None,
        },
        mask.unwrap_or_default(),
    ))
}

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

#[cfg(test)]
mod tests {
    use super::*;
    use sha2::{Digest, Sha256};
    use std::io::{Read, Write};

    const PHOTO_BYTES: &[u8] = b"the bench photo";

    fn serve_once(body: &'static [u8]) -> String {
        let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let url = format!("http://{}/photo", listener.local_addr().unwrap());
        std::thread::spawn(move || {
            let (mut connection, _) = listener.accept().unwrap();
            let mut request = [0u8; 1024];
            let _ = connection.read(&mut request);
            let head = format!(
                "HTTP/1.1 200 OK\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
                body.len()
            );
            connection.write_all(head.as_bytes()).unwrap();
            connection.write_all(body).unwrap();
        });
        url
    }

    fn spec_with_the_photo_at(url: &str, sha256: &str) -> BenchSpec {
        let json = format!(
            r#"{{"version":1,"photo":{{"url":"{url}","sha256":"{sha256}","bytes":{}}},"cases":[]}}"#,
            PHOTO_BYTES.len()
        );
        BenchSpec::parse(json.as_bytes()).unwrap()
    }

    fn a_bench_folder(name: &str) -> ModelStore {
        let dir = std::env::temp_dir().join(format!("prism-ml-{}-{name}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        ModelStore::new(dir)
    }

    fn how_the_file_runs(m: &crate::Manifest) -> crate::Manifest {
        crate::Manifest {
            id: "listing".into(),
            name: String::new(),
            description: String::new(),
            license: String::new(),
            ..m.clone()
        }
    }

    #[test]
    fn a_bench_case_of_a_catalog_file_runs_it_as_the_catalog_says() {
        let bench: serde_json::Value =
            serde_json::from_str(include_str!("../../../models/bench.json")).unwrap();
        let catalog: serde_json::Value =
            serde_json::from_str(include_str!("../../../models/catalog.json")).unwrap();
        let catalog: Vec<CatalogEntry> = (catalog["models"].as_array().unwrap().iter())
            .map(|e| serde_json::from_value(e.clone()).unwrap())
            .collect();
        let mut compared = 0;
        for case in bench["cases"].as_array().unwrap() {
            let case: BenchCase = serde_json::from_value(case.clone()).unwrap();
            let Some(listed) = catalog.iter().find(|e| e.sha256 == case.entry.sha256) else {
                continue;
            };
            assert_eq!(
                how_the_file_runs(&case.entry.manifest),
                how_the_file_runs(&listed.manifest),
                "{} benches the file the catalog lists as {}",
                case.entry.manifest.id,
                listed.manifest.id
            );
            assert_eq!(
                (&case.entry.url, case.entry.bytes),
                (&listed.url, listed.bytes),
                "{}",
                case.entry.manifest.id
            );
            compared += 1;
        }
        assert!(compared > 0, "some bench cases run catalog files");
    }

    #[cfg(not(target_os = "android"))]
    #[test]
    fn a_bench_run_times_a_fresh_open_for_every_case_and_leaves_no_session_open() {
        let store = a_bench_folder("fresh-opens");
        let bytes = std::fs::read(
            std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/brightness.onnx"),
        )
        .unwrap();
        let sha: String = Sha256::digest(&bytes)
            .iter()
            .map(|b| format!("{b:02x}"))
            .collect();
        let case = |reference: bool| {
            format!(
                r#"{{"model":"g","id":"test.bench","name":"Bench","kind":"subject","input":{{"name":"input","sizes":[32]}},
                    "output":{{"activation":"sigmoid"}},"url":"","sha256":"{sha}","bytes":{},"accelerators":["cpu"],"reference":{reference}}}"#,
                bytes.len()
            )
        };
        let json = format!(
            r#"{{"version":1,"photo":{{"url":"","sha256":"","bytes":0}},"cases":[{},{}]}}"#,
            case(true),
            case(false)
        );
        let spec = BenchSpec::parse(json.as_bytes()).unwrap();
        assert_eq!(spec.cases.len(), 2, "both cases read");
        let manifest = &spec.cases[0].entry.manifest;
        store
            .install_from(
                manifest,
                &sha,
                &mut bytes.as_slice(),
                bytes.len() as u64,
                &|_, _| {},
                &AtomicBool::new(false),
            )
            .unwrap();
        ::image::RgbImage::from_pixel(32, 32, ::image::Rgb([128, 128, 128]))
            .save_with_format(store.dir().join(PHOTO), ::image::ImageFormat::Png)
            .unwrap();
        let opened_before = crate::store::sessions_opened();
        let mut rows = Vec::new();
        spec.run(&store, "g", &mut |r| rows.push(r)).unwrap();
        assert!(rows.iter().all(|r| r.result.is_ok()), "{rows:?}");
        assert_eq!(
            crate::store::sessions_opened() - opened_before,
            2,
            "each case times its own open"
        );
        assert_eq!(
            store.sessions_kept(),
            0,
            "the bench keeps no session after its run"
        );
        let _ = std::fs::remove_dir_all(store.dir());
    }

    #[test]
    fn the_bench_photo_lands_whole_through_a_part_file_or_not_at_all() {
        let store = a_bench_folder("bench-photo");
        let wrong = spec_with_the_photo_at(&serve_once(PHOTO_BYTES), &"0".repeat(64));
        let failed = wrong.download(&store, "none", &|_, _| {}, &AtomicBool::new(false));
        assert!(matches!(failed, Err(MlError::Checksum)), "{failed:?}");
        let left: Vec<_> = std::fs::read_dir(store.dir())
            .unwrap()
            .filter_map(|e| e.ok())
            .map(|e| e.file_name())
            .collect();
        assert!(
            left.is_empty(),
            "a photo that failed its checksum leaves nothing: {left:?}"
        );

        let sha: String = Sha256::digest(PHOTO_BYTES)
            .iter()
            .map(|b| format!("{b:02x}"))
            .collect();
        let right = spec_with_the_photo_at(&serve_once(PHOTO_BYTES), &sha);
        right
            .download(&store, "none", &|_, _| {}, &AtomicBool::new(false))
            .unwrap();
        assert_eq!(std::fs::read(store.dir().join(PHOTO)).unwrap(), PHOTO_BYTES);
        assert!(
            !crate::store::download_part_of(store.dir(), PHOTO).exists(),
            "the part file was renamed"
        );
        let _ = std::fs::remove_dir_all(store.dir());
    }
}
