//! Installed models: one folder per model under the store's directory, holding the model
//! file (`model.onnx` or `model.tflite`, as its manifest's format says) and `manifest.json`.

use crate::catalog::CatalogEntry;
use crate::image;
use crate::litert::{self, Accelerator};
use crate::manifest::{
    Activation, Format, Kind, MATTING_DIST, MATTING_IMAGE, Manifest, Normalize, RunsOn,
};
use crate::{MlError, Result};
use prism_core::color::WorkingSpace;
use prism_core::geom::Size;
use prism_core::tool::CpuImage;
use prism_tools::ai_mask::{MaskRunner, MattedTile, MattingModel, ModelMask, Quality};
use sha2::{Digest, Sha256};
use std::collections::HashMap;
use std::io::{Read, Write};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};

const MANIFEST_FILE: &str = "manifest.json";
/// Where LiteRT keeps NPU compilations, so a model compiles once per device.
const COMPILER_CACHE: &str = ".litert-cache";

/// An installed model.
#[derive(Clone, Debug, PartialEq)]
pub struct Installed {
    pub manifest: Manifest,
    /// Size of the model file on disk.
    pub bytes: u64,
}

/// Bytes done and total (0 when the server did not say) of a download.
pub type Progress<'a> = &'a dyn Fn(u64, u64);

/// The models installed under one directory, and the session of the model run last (kept
/// so running the same model again does not reload it; one at a time, as they are large).
pub struct ModelStore {
    dir: PathBuf,
    session: Mutex<Option<(String, Accelerator, Session)>>,
    running: Mutex<Running>,
    /// Models that failed to load on an accelerator, and why: later runs skip it.
    unsupported: Mutex<HashMap<(String, Accelerator), String>>,
    /// Where each model runs, by id, in the order tried ([`ModelStore::set_targets`]).
    targets: Mutex<HashMap<String, Vec<Accelerator>>>,
}

/// A loaded model.
#[derive(Clone)]
enum Session {
    #[cfg(not(target_os = "android"))]
    Ort(Arc<Mutex<ort::session::Session>>),
    LiteRt(Arc<Mutex<litert::Model>>),
}

/// The cancel token runs check ([`ModelStore::set_cancel`]), and the ONNX Runtime options of
/// the run in flight, through which [`ModelStore::cancel`] stops it mid-graph.
#[derive(Default)]
struct Running {
    token: Option<Arc<AtomicBool>>,
    #[cfg(not(target_os = "android"))]
    opts: Option<Arc<ort::session::RunOptions>>,
}

impl ModelStore {
    pub fn new(dir: impl Into<PathBuf>) -> Self {
        Self {
            dir: dir.into(),
            session: Mutex::new(None),
            running: Mutex::default(),
            unsupported: Mutex::default(),
            targets: Mutex::default(),
        }
    }

    /// Makes `targets` where model `id` runs from now on, tried in order
    /// ([`MaskRunner::run`]); without it, a model runs on its manifest's default targets
    /// ([`Manifest::targets`]).
    pub fn set_targets(&self, id: &str, targets: Vec<Accelerator>) {
        lock(&self.targets).insert(id.to_string(), targets);
    }

    /// Makes `token` the cancel token of the runs that follow (models run one at a time):
    /// once [`ModelStore::cancel`] sets it, they answer [`MlError::Cancelled`].
    pub fn set_cancel(&self, token: Arc<AtomicBool>) {
        lock(&self.running).token = Some(token);
    }

    /// Sets `token`, stopping the run in flight when it is that token's (a LiteRT run checks
    /// it itself).
    pub fn cancel(&self, token: &Arc<AtomicBool>) {
        token.store(true, Ordering::SeqCst);
        #[cfg(not(target_os = "android"))]
        {
            let r = lock(&self.running);
            if r.token.as_ref().is_some_and(|t| Arc::ptr_eq(t, token))
                && let Some(opts) = &r.opts
            {
                let _ = opts.terminate();
            }
        }
    }

    pub fn dir(&self) -> &Path {
        &self.dir
    }

    fn folder(&self, id: &str) -> PathBuf {
        self.dir.join(id)
    }

    /// The installed models, by name.
    pub fn installed(&self) -> Vec<Installed> {
        let Ok(entries) = std::fs::read_dir(&self.dir) else {
            return Vec::new();
        };
        let mut out: Vec<Installed> = entries
            .filter_map(|e| e.ok())
            .filter_map(|e| self.read(&e.file_name().to_string_lossy()))
            .collect();
        out.sort_by(|a, b| a.manifest.name.cmp(&b.manifest.name));
        out
    }

    /// The installed model `id`.
    pub fn get(&self, id: &str) -> Option<Installed> {
        self.read(id)
    }

    fn read(&self, id: &str) -> Option<Installed> {
        let dir = self.folder(id);
        let manifest: Manifest =
            serde_json::from_slice(&std::fs::read(dir.join(MANIFEST_FILE)).ok()?).ok()?;
        let bytes = std::fs::metadata(dir.join(manifest.format.file_name()))
            .ok()?
            .len();
        (manifest.id == id && manifest.validate().is_ok()).then_some(Installed { manifest, bytes })
    }

    /// Downloads `entry` and installs it, replacing an installed copy. The file is checked
    /// against the catalog's sha256 before it replaces anything. `cancel` stops it.
    pub fn install(
        &self,
        entry: &CatalogEntry,
        progress: Progress,
        cancel: &AtomicBool,
    ) -> Result<()> {
        entry.manifest.validate()?;
        let mut resp = ureq::get(&entry.url)
            .call()
            .map_err(|e| MlError::Http(e.to_string()))?;
        let total = resp
            .headers()
            .get("content-length")
            .and_then(|v| v.to_str().ok()?.parse().ok())
            .unwrap_or(entry.bytes);
        let mut reader = resp.body_mut().with_config().limit(u64::MAX).reader();
        self.install_from(
            &entry.manifest,
            &entry.sha256,
            &mut reader,
            total,
            progress,
            cancel,
        )
    }

    /// [`Self::install`] reading the model file from `src` (downloads, tests).
    pub fn install_from(
        &self,
        manifest: &Manifest,
        sha256: &str,
        src: &mut dyn Read,
        total: u64,
        progress: Progress,
        cancel: &AtomicBool,
    ) -> Result<()> {
        manifest.validate()?;
        std::fs::create_dir_all(&self.dir)?;
        check_space(&self.dir, total)?;
        let part = self.dir.join(format!(".{}.part", manifest.id));
        let result = (|| {
            let mut file = std::fs::File::create(&part)?;
            let mut hash = Sha256::new();
            let mut buf = vec![0u8; 1 << 16];
            let mut done = 0u64;
            loop {
                if cancel.load(Ordering::Relaxed) {
                    return Err(MlError::Cancelled);
                }
                let n = src
                    .read(&mut buf)
                    .map_err(|e| MlError::Http(e.to_string()))?;
                if n == 0 {
                    break;
                }
                hash.update(&buf[..n]);
                file.write_all(&buf[..n])?;
                done += n as u64;
                progress(done, total);
            }
            file.sync_all()?;
            let got: String = hash.finalize().iter().map(|b| format!("{b:02x}")).collect();
            if !got.eq_ignore_ascii_case(sha256) {
                return Err(MlError::Checksum);
            }
            Ok(())
        })();
        if let Err(e) = result {
            let _ = std::fs::remove_file(&part);
            return Err(e);
        }
        self.drop_session(&manifest.id);
        let dir = self.folder(&manifest.id);
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir)?;
        std::fs::rename(&part, dir.join(manifest.format.file_name()))?;
        let json =
            serde_json::to_vec_pretty(manifest).map_err(|e| MlError::Manifest(e.to_string()))?;
        std::fs::write(dir.join(MANIFEST_FILE), json)?;
        Ok(())
    }

    /// Deletes the installed model `id`.
    pub fn remove(&self, id: &str) -> Result<()> {
        self.drop_session(id);
        match std::fs::remove_dir_all(self.folder(id)) {
            Err(e) if e.kind() != std::io::ErrorKind::NotFound => Err(e.into()),
            _ => Ok(()),
        }
    }

    fn drop_session(&self, id: &str) {
        let mut s = lock(&self.session);
        if s.as_ref().is_some_and(|(k, _, _)| k == id) {
            *s = None;
        }
    }

    /// The loaded model `m` (on `accelerator`, for a `.tflite`), loading it when it is not
    /// the one loaded last.
    fn session(&self, m: &Manifest, accelerator: Accelerator) -> Result<Session> {
        let mut s = lock(&self.session);
        if let Some((k, a, sess)) = s.as_ref()
            && *k == m.id
            && *a == accelerator
        {
            return Ok(sess.clone());
        }
        *s = None; // Free the previous model before loading the next.
        let sess = self.open(m, accelerator)?;
        *s = Some((m.id.clone(), accelerator, sess.clone()));
        Ok(sess)
    }

    /// Loads `m` on `accelerator` (the performance test times it); for a `.tflite`, whether
    /// every op runs on that accelerator.
    pub(crate) fn load(&self, m: &Manifest, accelerator: Accelerator) -> Result<Option<bool>> {
        Ok(match self.session(m, accelerator)? {
            #[cfg(not(target_os = "android"))]
            Session::Ort(_) => None,
            Session::LiteRt(model) => Some(lock(&model).fully_accelerated),
        })
    }

    fn open(&self, m: &Manifest, accelerator: Accelerator) -> Result<Session> {
        let path = self.folder(&m.id).join(m.format.file_name());
        Ok(match m.format {
            #[cfg(not(target_os = "android"))]
            Format::Onnx => Session::Ort(Arc::new(Mutex::new(open_session(&path)?))),
            #[cfg(target_os = "android")]
            Format::Onnx => {
                return Err(MlError::Runtime(format!(
                    "this copy of {} is for desktop; update it in Settings",
                    m.name
                )));
            }
            Format::Tflite => {
                let cache = self.dir.join(COMPILER_CACHE);
                let model = litert::Model::open(&path, accelerator, Some(&cache))?;
                Session::LiteRt(Arc::new(Mutex::new(model)))
            }
        })
    }

    /// Runs model `id` on `image` and returns its mask at the model's output size. It tries
    /// `targets` in order, going on to the next when one fails to load or run; a failed load
    /// is remembered, so later runs skip that target.
    pub fn run_model(
        &self,
        id: &str,
        quality: Quality,
        targets: &[Accelerator],
        image: &CpuImage,
        working: &WorkingSpace,
    ) -> Result<ModelMask> {
        let m = self
            .get(id)
            .ok_or_else(|| MlError::NotInstalled(id.into()))?
            .manifest;
        if targets.is_empty() {
            return Err(MlError::Runtime(match m.runs_on {
                RunsOn::Npu => format!("this phone's NPU can't run {}; use another model", m.name),
                RunsOn::Gpu => format!("this device can't run {}; use another model", m.name),
            }));
        }
        let size = image::input_size(&m.input, image.size, m.size_for(quality));
        let data = image::tensor(image, working, &m.input, size);
        let (shape, values) = try_in_order(&m.name, targets, |accel| {
            self.load_on(&m, accel)?;
            self.infer(&m, accel, size, data.clone())
        })?;
        mask_from_output(&m, &shape, &values)
    }

    /// Loads `m` on `accel`, unless it failed to load there before; a failed load is
    /// remembered, so later runs skip that target.
    fn load_on(&self, m: &Manifest, accel: Accelerator) -> Result<()> {
        let key = (m.id.clone(), accel);
        if let Some(e) = lock(&self.unsupported).get(&key) {
            return Err(MlError::Runtime(e.clone()));
        }
        match self.load(m, accel) {
            Err(MlError::Cancelled) => Err(MlError::Cancelled),
            Err(e) => {
                eprintln!("prism: {} does not load on the {}: {e}", m.name, accel.name());
                lock(&self.unsupported).insert(key, reason(&e));
                Err(e)
            }
            Ok(_) => Ok(()),
        }
    }

    /// Where `m` runs, in order: as [`Self::set_targets`] set, else its manifest's default
    /// targets that are on ([`Manifest::targets`]).
    fn targets_of(&self, m: &Manifest) -> Vec<Accelerator> {
        if let Some(t) = lock(&self.targets).get(&m.id) {
            return t.clone();
        }
        (m.targets().into_iter())
            .filter_map(|(a, on)| on.then_some(a))
            .collect()
    }

    /// The installed matting models ([`Kind::Matting`]).
    fn matting_models(&self) -> Vec<Manifest> {
        (self.installed().into_iter())
            .map(|i| i.manifest)
            .filter(|m| m.kind == Kind::Matting)
            .collect()
    }

    /// Runs installed matting file `id` on one tile: `image` its crop of the photo, `dist`
    /// its distance maps (`[2, tile, tile]`), which a file without that input (MODNet)
    /// doesn't get. Returns the tile's alpha.
    pub fn run_matting(
        &self,
        id: &str,
        image: &CpuImage,
        working: &WorkingSpace,
        dist: &[f32],
    ) -> Result<MattedTile> {
        // Not only `can_run` ones: the host's tests run `.tflite` files too. An NPU file
        // the phone can't run is refused (no targets).
        let m = (self.matting_models().into_iter())
            .find(|m| m.id == id)
            .ok_or_else(|| MlError::NotInstalled(format!("matting model `{id}`")))?;
        let tile = m.input.sizes[0];
        let size = Size::new(tile, tile);
        if image.size != size {
            return Err(MlError::Runtime(format!(
                "a matting tile is {tile} px, given {}×{}",
                image.size.w, image.size.h
            )));
        }
        let data = image::tensor(image, working, &m.input, size);
        let targets = self.targets_of(&m);
        if targets.is_empty() {
            return Err(MlError::Runtime(format!("this device can't run {}", m.name)));
        }
        let ((shape, values), trimap) = try_in_order(&m.name, &targets, |accel| {
            self.load_on(&m, accel)?;
            self.infer_matting(&m, accel, &data, dist)
        })?;
        let alpha = mask_from_output(&m, &shape, &values)?.values;
        Ok(MattedTile { alpha, trimap })
    }

    /// Runs matting file `m` on `accelerator` with a tile's input tensor `image` and its
    /// distance maps `dist`, which only a file with a [`MATTING_DIST`] input gets. Returns
    /// its output's shape and values, and whether it read `dist`.
    pub(crate) fn infer_matting(
        &self,
        m: &Manifest,
        accelerator: Accelerator,
        image: &[f32],
        dist: &[f32],
    ) -> Result<((Vec<usize>, Vec<f32>), bool)> {
        let trimap = match self.session(m, accelerator)? {
            #[cfg(not(target_os = "android"))]
            Session::Ort(_) => true, // refused by `infer_named`
            Session::LiteRt(model) => lock(&model).input_names().iter().any(|n| n == MATTING_DIST),
        };
        let name = m.input.name.as_deref().unwrap_or(MATTING_IMAGE);
        let out = if trimap {
            self.infer_named(m, accelerator, &[(name, image), (MATTING_DIST, dist)])?
        } else {
            self.infer_named(m, accelerator, &[(name, image)])?
        };
        Ok((out, trimap))
    }

    /// Runs `m` (a `.tflite`) on `accelerator` with named inputs, and returns its mask
    /// output's shape and values.
    pub(crate) fn infer_named(
        &self,
        m: &Manifest,
        accelerator: Accelerator,
        inputs: &[(&str, &[f32])],
    ) -> Result<(Vec<usize>, Vec<f32>)> {
        let token = lock(&self.running).token.clone();
        match self.session(m, accelerator)? {
            #[cfg(not(target_os = "android"))]
            Session::Ort(_) => Err(MlError::Runtime(format!(
                "{} has several inputs; only LiteRT runs it",
                m.name
            ))),
            Session::LiteRt(model) => {
                let mut model = lock(&model);
                model.set_cancel(token);
                model.run_named(inputs, m.output.index)
            }
        }
    }

    /// Takes the catalog's manifest for an installed model whose file is the catalog's
    /// (same format and size), so a new name or setting reaches it without a download.
    /// True when one changed.
    pub fn adopt(&self, entries: &[CatalogEntry]) -> bool {
        let mut changed = false;
        for e in entries {
            let Some(i) = self.read(&e.manifest.id) else {
                continue;
            };
            if i.manifest == e.manifest
                || i.manifest.format != e.manifest.format
                || i.bytes != e.bytes
                || e.manifest.validate().is_err()
            {
                continue;
            }
            let Ok(json) = serde_json::to_vec_pretty(&e.manifest) else {
                continue;
            };
            if std::fs::write(self.folder(&e.manifest.id).join(MANIFEST_FILE), json).is_ok() {
                self.drop_session(&e.manifest.id);
                changed = true;
            }
        }
        changed
    }

    /// Runs `m` on `accelerator` with the input tensor `data` of `size`, and returns its
    /// mask output's shape and values (ONNX Runtime takes the size; a `.tflite` has its own).
    #[cfg_attr(target_os = "android", allow(unused_variables))]
    pub(crate) fn infer(
        &self,
        m: &Manifest,
        accelerator: Accelerator,
        size: Size,
        data: Vec<f32>,
    ) -> Result<(Vec<usize>, Vec<f32>)> {
        let token = lock(&self.running).token.clone();
        match self.session(m, accelerator)? {
            #[cfg(not(target_os = "android"))]
            Session::Ort(sess) => self.run_ort(m, &sess, size, data),
            Session::LiteRt(model) => {
                let mut model = lock(&model);
                model.set_cancel(token);
                model.run(&data, m.output.index)
            }
        }
    }

    #[cfg(not(target_os = "android"))]
    fn run_ort(
        &self,
        m: &Manifest,
        sess: &Mutex<ort::session::Session>,
        size: Size,
        data: Vec<f32>,
    ) -> Result<(Vec<usize>, Vec<f32>)> {
        let (h, w) = (size.h as usize, size.w as usize);
        let shape = match m.input.layout {
            crate::Layout::Nchw => vec![1, 3, h, w],
            crate::Layout::Nhwc => vec![1, h, w, 3],
        };
        let input = ort::value::Tensor::from_array((shape, data))?;
        let mut sess = lock(sess);
        let in_name = match &m.input.name {
            Some(n) => n.clone(),
            None => sess
                .inputs()
                .first()
                .map(|o| o.name().to_string())
                .unwrap_or_default(),
        };
        let out_name = match &m.output.name {
            Some(n) => n.clone(),
            None => sess
                .outputs()
                .get(m.output.index)
                .map(|o| o.name().to_string())
                .ok_or_else(|| MlError::Runtime(format!("no output {}", m.output.index)))?,
        };
        // Registered before the token is read, so a cancel either sees these options or
        // this run sees the token.
        let opts = Arc::new(ort::session::RunOptions::new()?);
        let token = {
            let mut r = lock(&self.running);
            r.opts = Some(opts.clone());
            r.token.clone()
        };
        let cancelled = || token.as_ref().is_some_and(|t| t.load(Ordering::SeqCst));
        let outputs = if cancelled() {
            Err(MlError::Cancelled)
        } else {
            sess.run_with_options(ort::inputs![in_name.as_str() => input], &*opts)
                .map_err(|e| {
                    if cancelled() {
                        MlError::Cancelled
                    } else {
                        e.into()
                    }
                })
        };
        lock(&self.running).opts = None;
        let outputs = outputs?;
        let out = outputs
            .get(&out_name)
            .ok_or_else(|| MlError::Runtime(format!("no output `{out_name}`")))?;
        let (shape, values) = out.try_extract_tensor::<f32>()?;
        let dims = shape.iter().map(|d| (*d).max(0) as usize).collect();
        Ok((dims, values.to_vec()))
    }
}

/// Runs `f` on each of `targets` in order until one succeeds. A cancel stops at once. When
/// every target fails: the error of a lone target as it is, else one naming each target's
/// failure (`name` is the model's).
fn try_in_order<T>(
    name: &str,
    targets: &[Accelerator],
    mut f: impl FnMut(Accelerator) -> Result<T>,
) -> Result<T> {
    let mut failures = Vec::new();
    for &a in targets {
        match f(a) {
            Ok(v) => return Ok(v),
            Err(MlError::Cancelled) => return Err(MlError::Cancelled),
            Err(e) => failures.push((a, e)),
        }
    }
    if failures.len() == 1 {
        return Err(failures.remove(0).1);
    }
    let each: Vec<String> = (failures.iter())
        .map(|(a, e)| format!("{}: {}", a.name(), reason(e)))
        .collect();
    Err(MlError::Runtime(format!(
        "{name} failed on every processor it may use ({})",
        each.join("; ")
    )))
}

/// Why `e` happened, without [`MlError::Runtime`]'s own preamble.
fn reason(e: &MlError) -> String {
    match e {
        MlError::Runtime(s) => s.clone(),
        e => e.to_string(),
    }
}

/// Opens an ONNX Runtime session.
#[cfg(not(target_os = "android"))]
pub(crate) fn open_session(path: &Path) -> Result<ort::session::Session> {
    let mut b = ort::session::Session::builder(crate::runtime::env()?)?
        // `All`, not `Level3`: ort maps `Level3` to ORT_ENABLE_LAYOUT (3), which ORT before
        // 1.23 (Android's 1.22) rejects as invalid; `All` (99) is the full set everywhere.
        .with_optimization_level(ort::session::builder::GraphOptimizationLevel::All)
        .map_err(ort::Error::from)?;
    let threads = std::thread::available_parallelism()
        .map_or(4, |n| n.get())
        .min(8);
    b = b.with_intra_threads(threads).map_err(ort::Error::from)?;
    Ok(b.commit_from_file(path)?)
}

/// The mask channel of the model's output, activated and normalised to 0..1.
pub(crate) fn mask_from_output(m: &Manifest, dims: &[usize], values: &[f32]) -> Result<ModelMask> {
    // Accept [H, W], [1, H, W], [1, C, H, W] (NCHW) or [1, H, W, C] (NHWC). A mask output
    // has a few channels, so the short side is C (converters may change the output's layout
    // but not the input's); when both are short, it is laid out like the input.
    let few = |n: usize| n <= 4;
    let (c, h, w, nhwc) = match dims {
        [h, w] | [1, h, w] => (1, *h, *w, false),
        [1, a, b, d] => {
            let nchw = match (few(*a), few(*d)) {
                (true, false) => true,
                (false, true) => false,
                _ => m.input.layout == crate::Layout::Nchw,
            };
            if nchw {
                (*a, *b, *d, false)
            } else {
                (*d, *a, *b, true)
            }
        }
        _ => {
            return Err(MlError::Runtime(format!(
                "unexpected output shape {dims:?}"
            )));
        }
    };
    let ch = m.output.channel;
    if ch >= c || values.len() != c * h * w {
        return Err(MlError::Runtime(format!(
            "output {dims:?} has no channel {ch}"
        )));
    }
    let mut v: Vec<f32> = (0..h * w)
        .map(|i| {
            if nhwc {
                values[i * c + ch]
            } else {
                values[ch * h * w + i]
            }
        })
        .collect();
    if m.output.activation == Activation::Sigmoid {
        v.iter_mut().for_each(|x| *x = 1.0 / (1.0 + (-*x).exp()));
    }
    if m.output.normalize == Normalize::MinMax {
        let (lo, hi) = v
            .iter()
            .fold((f32::MAX, f32::MIN), |(a, b), x| (a.min(*x), b.max(*x)));
        let span = (hi - lo).max(1e-6);
        v.iter_mut().for_each(|x| *x = (*x - lo) / span);
    }
    v.iter_mut().for_each(|x| {
        *x = if x.is_finite() {
            x.clamp(0.0, 1.0)
        } else {
            0.0
        }
    });
    Ok(ModelMask {
        size: Size::new(w as u32, h as u32),
        values: v,
    })
}

impl MaskRunner for ModelStore {
    fn input_size(&self, model: &str, quality: Quality) -> Option<u32> {
        Some(self.get(model)?.manifest.size_for(quality))
    }

    /// Runs the model and resamples its mask to the input's aspect: a squeezed square
    /// output back to the frame's shape at the model's resolution.
    fn run(
        &self,
        model: &str,
        quality: Quality,
        image: &CpuImage,
        working: &WorkingSpace,
    ) -> std::result::Result<ModelMask, String> {
        let m = (self.get(model))
            .ok_or_else(|| MlError::NotInstalled(model.into()).to_string())?
            .manifest;
        let targets = self.targets_of(&m);
        let mask = self
            .run_model(model, quality, &targets, image, working)
            .map_err(|e| e.to_string())?;
        let long = mask.size.w.max(mask.size.h) as f32;
        let s = long / image.size.w.max(image.size.h).max(1) as f32;
        let to = Size::new(
            ((image.size.w as f32 * s).round() as u32).max(1),
            ((image.size.h as f32 * s).round() as u32).max(1),
        );
        if to == mask.size {
            return Ok(mask);
        }
        let px: Vec<[f32; 1]> = mask.values.iter().map(|v| [*v]).collect();
        let values = image::resample(&px, mask.size, to)
            .into_iter()
            .map(|p| p[0])
            .collect();
        Ok(ModelMask { size: to, values })
    }

    fn subject_models(&self) -> Vec<String> {
        (self.installed().into_iter())
            .map(|i| i.manifest)
            .filter(|m| m.kind == Kind::Subject && m.can_run())
            .map(|m| m.id)
            .collect()
    }

    /// GPU files before NPU ones of the same tile size.
    fn matting_models(&self) -> Vec<MattingModel> {
        let mut models: Vec<Manifest> = self.matting_models();
        models.retain(|m| m.can_run());
        models.sort_by_key(|m| m.runs_on != RunsOn::Gpu);
        (models.into_iter())
            .map(|m| MattingModel {
                tile: m.input.sizes[0],
                id: m.id,
            })
            .collect()
    }

    fn run_matting(
        &self,
        model: &str,
        image: &CpuImage,
        working: &WorkingSpace,
        dist: &[f32],
    ) -> std::result::Result<MattedTile, String> {
        (self.run_matting(model, image, working, dist)).map_err(|e| e.to_string())
    }
}

/// Room left free beyond a download, so the phone (or disk) is never filled to the brim.
const SPARE: u64 = 500 << 20;

/// Refuses a download of `bytes` into `dir` when it would leave less than [`SPARE`] free.
pub(crate) fn check_space(dir: &Path, bytes: u64) -> Result<()> {
    let Some(free) = free_bytes(dir) else {
        return Ok(()); // Unknown: let the write fail if it must.
    };
    let need = bytes + SPARE;
    if free < need {
        return Err(MlError::NoSpace {
            need_mb: need.div_ceil(1 << 20),
            free_mb: free >> 20,
        });
    }
    Ok(())
}

/// Bytes free to this app on `dir`'s file system.
pub fn free_bytes(dir: &Path) -> Option<u64> {
    #[cfg(unix)]
    {
        use std::os::unix::ffi::OsStrExt;
        let path = std::ffi::CString::new(dir.as_os_str().as_bytes()).ok()?;
        let mut st: libc::statvfs = unsafe { std::mem::zeroed() };
        // SAFETY: `statvfs` writes into `st` and reads the NUL-terminated `path`.
        if unsafe { libc::statvfs(path.as_ptr(), &mut st) } != 0 {
            return None;
        }
        #[allow(clippy::unnecessary_cast)] // The field types differ between platforms.
        Some(st.f_bavail as u64 * st.f_frsize as u64)
    }
    #[cfg(not(unix))]
    {
        let _ = dir;
        None
    }
}

/// Whether `bytes` hash to the hex sha256 `sha`.
pub(crate) fn sha256_matches(bytes: &[u8], sha: &str) -> bool {
    let got: String = Sha256::digest(bytes)
        .iter()
        .map(|b| format!("{b:02x}"))
        .collect();
    got.eq_ignore_ascii_case(sha)
}

fn lock<T>(m: &Mutex<T>) -> std::sync::MutexGuard<'_, T> {
    m.lock().unwrap_or_else(|p| p.into_inner())
}

#[cfg(test)]
mod tests {
    use super::*;
    use Accelerator::*;

    /// Targets are tried in order: the first that works answers; a cancel stops at once;
    /// when all fail, the error names each target's failure (a lone target's comes as is).
    #[test]
    fn targets_are_tried_in_order_until_one_works() {
        let fail = |a: Accelerator| MlError::Runtime(format!("{} broke", a.name()));
        let mut tried = Vec::new();
        let got = try_in_order("M", &[Npu, Gpu, Cpu], |a| {
            tried.push(a);
            if a == Cpu { Ok(a) } else { Err(fail(a)) }
        });
        assert_eq!(got.unwrap(), Cpu);
        assert_eq!(tried, [Npu, Gpu, Cpu]);

        let mut tried = Vec::new();
        let got: Result<()> = try_in_order("M", &[Gpu, Cpu], |a| {
            tried.push(a);
            Err(MlError::Cancelled)
        });
        assert!(matches!(got, Err(MlError::Cancelled)));
        assert_eq!(tried, [Gpu], "a cancel tries no other target");

        let e = try_in_order::<()>("M", &[Gpu, Cpu], |a| Err(fail(a))).unwrap_err();
        assert_eq!(
            e.to_string(),
            "the model failed to run: M failed on every processor it may use \
             (GPU: GPU broke; CPU: CPU broke)"
        );
        let e = try_in_order::<()>("M", &[Npu], |a| Err(fail(a))).unwrap_err();
        assert_eq!(e.to_string(), "the model failed to run: NPU broke");
    }
}
