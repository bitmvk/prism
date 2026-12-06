//! Installed models: one folder per model under the store's directory, holding
//! `model.onnx` and `manifest.json`.

use crate::catalog::CatalogEntry;
use crate::image;
use crate::manifest::{Activation, Manifest, Normalize};
use crate::{MlError, Result};
use prism_core::color::WorkingSpace;
use prism_core::geom::Size;
use prism_core::tool::CpuImage;
use prism_tools::ai_mask::{MaskRunner, ModelMask, Quality};
use sha2::{Digest, Sha256};
use std::io::{Read, Write};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};

const MODEL_FILE: &str = "model.onnx";
const MANIFEST_FILE: &str = "manifest.json";

/// An installed model.
#[derive(Clone, Debug, PartialEq)]
pub struct Installed {
    pub manifest: Manifest,
    /// Size of `model.onnx` on disk.
    pub bytes: u64,
}

/// Bytes done and total (0 when the server did not say) of a download.
pub type Progress<'a> = &'a dyn Fn(u64, u64);

/// The models installed under one directory, and the session of the model run last (kept
/// so running the same model again does not reload it; one at a time, as they are large).
pub struct ModelStore {
    dir: PathBuf,
    session: Mutex<Option<(String, Arc<Mutex<ort::session::Session>>)>>,
    running: Mutex<Running>,
}

/// The cancel token runs check ([`ModelStore::set_cancel`]), and the ONNX Runtime options of
/// the run in flight, through which [`ModelStore::cancel`] stops it mid-graph.
#[derive(Default)]
struct Running {
    token: Option<Arc<AtomicBool>>,
    opts: Option<Arc<ort::session::RunOptions>>,
}

impl ModelStore {
    pub fn new(dir: impl Into<PathBuf>) -> Self {
        Self {
            dir: dir.into(),
            session: Mutex::new(None),
            running: Mutex::default(),
        }
    }

    /// Makes `token` the cancel token of the runs that follow (models run one at a time):
    /// once [`ModelStore::cancel`] sets it, they answer [`MlError::Cancelled`].
    pub fn set_cancel(&self, token: Arc<AtomicBool>) {
        lock(&self.running).token = Some(token);
    }

    /// Sets `token`, stopping the run in flight when it is that token's.
    pub fn cancel(&self, token: &Arc<AtomicBool>) {
        token.store(true, Ordering::SeqCst);
        let r = lock(&self.running);
        if r.token.as_ref().is_some_and(|t| Arc::ptr_eq(t, token))
            && let Some(opts) = &r.opts
        {
            let _ = opts.terminate();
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
        let bytes = std::fs::metadata(dir.join(MODEL_FILE)).ok()?.len();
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
        std::fs::rename(&part, dir.join(MODEL_FILE))?;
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
        let mut s = self.session.lock().unwrap_or_else(|p| p.into_inner());
        if s.as_ref().is_some_and(|(k, _)| k == id) {
            *s = None;
        }
    }

    fn session(&self, id: &str) -> Result<Arc<Mutex<ort::session::Session>>> {
        let mut s = self.session.lock().unwrap_or_else(|p| p.into_inner());
        if let Some((k, sess)) = s.as_ref()
            && k == id
        {
            return Ok(sess.clone());
        }
        *s = None; // Free the previous model before loading the next.
        let path = self.folder(id).join(MODEL_FILE);
        let sess = Arc::new(Mutex::new(crate::store::open_session(&path)?));
        *s = Some((id.to_string(), sess.clone()));
        Ok(sess)
    }

    /// Runs model `id` on `image` and returns its mask at the model's output size.
    pub fn run_model(
        &self,
        id: &str,
        quality: Quality,
        image: &CpuImage,
        working: &WorkingSpace,
    ) -> Result<ModelMask> {
        let m = self
            .get(id)
            .ok_or_else(|| MlError::NotInstalled(id.into()))?
            .manifest;
        let size = image::input_size(&m.input, image.size, m.size_for(quality));
        let data = image::tensor(image, working, &m.input, size);
        let (h, w) = (size.h as usize, size.w as usize);
        let shape = match m.input.layout {
            crate::Layout::Nchw => vec![1, 3, h, w],
            crate::Layout::Nhwc => vec![1, h, w, 3],
        };
        let input = ort::value::Tensor::from_array((shape, data))?;
        let sess = self.session(id)?;
        let mut sess = sess.lock().unwrap_or_else(|p| p.into_inner());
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
        mask_from_output(&m, shape, values)
    }
}

/// Opens an ONNX Runtime session with the platform's accelerator, where there is one.
pub(crate) fn open_session(path: &Path) -> Result<ort::session::Session> {
    let mut b = ort::session::Session::builder(crate::runtime::env()?)?
        // `All`, not `Level3`: ort maps `Level3` to ORT_ENABLE_LAYOUT (3), which ORT before
        // 1.23 (Android's 1.22) rejects as invalid; `All` (99) is the full set everywhere.
        .with_optimization_level(ort::session::builder::GraphOptimizationLevel::All)
        .map_err(ort::Error::from)?;
    #[cfg(target_os = "android")]
    {
        b = b
            .with_execution_providers([ort::ep::XNNPACK::default().build()])
            .map_err(ort::Error::from)?;
    }
    let threads = std::thread::available_parallelism()
        .map_or(4, |n| n.get())
        .min(8);
    b = b.with_intra_threads(threads).map_err(ort::Error::from)?;
    Ok(b.commit_from_file(path)?)
}

/// The mask channel of the model's output, activated and normalised to 0..1.
fn mask_from_output(m: &Manifest, shape: &ort::value::Shape, values: &[f32]) -> Result<ModelMask> {
    let dims: Vec<usize> = shape.iter().map(|d| (*d).max(0) as usize).collect();
    // Accept [H, W], [1, H, W], [1, C, H, W] (NCHW) or [1, H, W, C] (NHWC).
    let (c, h, w, nhwc) = match dims.as_slice() {
        [h, w] | [1, h, w] => (1, *h, *w, false),
        [1, c, h, w] if m.input.layout == crate::Layout::Nchw => (*c, *h, *w, false),
        [1, h, w, c] => (*c, *h, *w, true),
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
        let mask = self
            .run_model(model, quality, image, working)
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
}

fn lock<T>(m: &Mutex<T>) -> std::sync::MutexGuard<'_, T> {
    m.lock().unwrap_or_else(|p| p.into_inner())
}
