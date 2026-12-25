use crate::catalog::CatalogEntry;
use crate::image;
use crate::litert::{self, Accelerator};
use crate::manifest::{
    Activation, Format, Kind, MATTING_DIST, MATTING_IMAGE, Manifest, ModelFile, Normalize, RunsOn,
};
use crate::{InstallError, MlError, Result};
use prism_core::color::WorkingSpace;
use prism_core::files::{Durability, remove_dir_if_there, write_whole_file_or_none};
use prism_core::geom::Size;
use prism_core::host::{MlQuality, ModelId};
use prism_core::poison;
use prism_core::tool::CpuImage;
use prism_tools::ai_mask::{InstalledModels, MaskRunner, MattedTile, MattingModel, MlMask};
use prism_tools::sha256::RunningSha256;
use std::collections::HashMap;
use std::io::{Read, Write};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex, RwLock};

const MANIFEST_FILE: &str = "manifest.json";
const COMPILER_CACHE: &str = ".litert-cache";
const DOWNLOAD_SUFFIX: &str = ".part";
const UNFINISHED_FOLDER_SUFFIX: &str = ".new";

pub(crate) struct MattingOutput {
    pub(crate) shape: Vec<usize>,
    pub(crate) values: Vec<f32>,
    pub(crate) fed_distance_maps: bool,
}

#[derive(Clone, Debug, PartialEq)]
pub struct Installed {
    pub manifest: Manifest,
    pub bytes: u64,
}

pub type Progress<'a> = &'a dyn Fn(u64, u64);

pub type BeforeGpuInference = Arc<dyn Fn() + Send + Sync>;

pub struct ModelStore {
    dir: PathBuf,
    installed: RwLock<Vec<Installed>>,
    sessions: Mutex<OpenSessions>,
    running: Mutex<Running>,
    unsupported: Mutex<HashMap<(ModelId, Accelerator), String>>,
    targets: Mutex<HashMap<ModelFile, Vec<Accelerator>>>,
    inferences_on_the_gpu: AtomicUsize,
    before_gpu_inference: Mutex<Option<BeforeGpuInference>>,
}

pub(crate) struct Inferring<'a> {
    on_the_gpu: Option<&'a AtomicUsize>,
}

impl Drop for Inferring<'_> {
    fn drop(&mut self) {
        if let Some(count) = self.on_the_gpu {
            count.fetch_sub(1, Ordering::AcqRel);
        }
    }
}

#[derive(Clone)]
pub(crate) enum Session {
    #[cfg(not(target_os = "android"))]
    Ort(Arc<Mutex<ort::session::Session>>),
    LiteRt(Arc<Mutex<litert::Model>>),
}

impl Session {
    pub(crate) fn fully_accelerated(&self) -> Option<bool> {
        match self {
            #[cfg(not(target_os = "android"))]
            Session::Ort(_) => None,
            Session::LiteRt(model) => Some(poison::lock(model).fully_accelerated),
        }
    }
}

const SESSIONS_KEPT_FOR_THE_SUBJECT_AND_MATTING_MODELS_OF_A_BAKE: usize = 2;

#[derive(Default)]
struct OpenSessions {
    least_recently_used_first: Vec<(ModelId, Accelerator, Session)>,
    forgotten: u64,
}

impl OpenSessions {
    fn take_out(&mut self, id: &ModelId, accelerator: Accelerator) -> Option<Session> {
        let at = (self.least_recently_used_first.iter())
            .position(|(k, a, _)| k == id && *a == accelerator)?;
        let used = self.least_recently_used_first.remove(at);
        let session = used.2.clone();
        self.least_recently_used_first.push(used);
        Some(session)
    }

    fn keep(&mut self, id: ModelId, accelerator: Accelerator, session: Session) -> Vec<Session> {
        self.least_recently_used_first
            .retain(|(k, a, _)| !(*k == id && *a == accelerator));
        self.least_recently_used_first
            .push((id, accelerator, session));
        let over = self
            .least_recently_used_first
            .len()
            .saturating_sub(SESSIONS_KEPT_FOR_THE_SUBJECT_AND_MATTING_MODELS_OF_A_BAKE);
        self.least_recently_used_first
            .drain(..over)
            .map(|(_, _, s)| s)
            .collect()
    }

    fn make_room_for_one(&mut self) -> Vec<Session> {
        let over = (self.least_recently_used_first.len() + 1)
            .saturating_sub(SESSIONS_KEPT_FOR_THE_SUBJECT_AND_MATTING_MODELS_OF_A_BAKE);
        self.least_recently_used_first
            .drain(..over)
            .map(|(_, _, s)| s)
            .collect()
    }

    fn forget_where(&mut self, forgotten: impl Fn(&ModelId) -> bool) -> Vec<Session> {
        self.forgotten += 1;
        let (forgotten, kept) = std::mem::take(&mut self.least_recently_used_first)
            .into_iter()
            .partition(|(k, _, _)| forgotten(k));
        self.least_recently_used_first = kept;
        forgotten
            .into_iter()
            .map(|(_, _, s): (ModelId, Accelerator, Session)| s)
            .collect()
    }

    #[cfg(test)]
    fn kept(&self) -> Vec<(ModelId, Accelerator)> {
        (self.least_recently_used_first.iter())
            .map(|(k, a, _)| (k.clone(), *a))
            .collect()
    }
}

#[derive(Default)]
struct Running {
    token: Option<Arc<AtomicBool>>,
    #[cfg(not(target_os = "android"))]
    ort_options_of_run_in_flight: Option<Arc<ort::session::RunOptions>>,
}

impl ModelStore {
    pub fn new(dir: impl Into<PathBuf>) -> Self {
        let dir = dir.into();
        remove_what_an_interrupted_install_left(&dir);
        Self {
            installed: RwLock::new(read_what_is_installed(&dir)),
            dir,
            sessions: Mutex::default(),
            running: Mutex::default(),
            unsupported: Mutex::default(),
            targets: Mutex::default(),
            inferences_on_the_gpu: AtomicUsize::new(0),
            before_gpu_inference: Mutex::default(),
        }
    }

    pub fn gpu_in_use(&self) -> bool {
        self.inferences_on_the_gpu.load(Ordering::Acquire) > 0
    }

    pub fn set_before_gpu_inference(&self, hook: Option<BeforeGpuInference>) {
        *poison::lock(&self.before_gpu_inference) = hook;
    }

    pub(crate) fn inferring_on(&self, accelerator: Accelerator) -> Inferring<'_> {
        let on_the_gpu = (accelerator == Accelerator::Gpu).then(|| {
            let prev = self.inferences_on_the_gpu.fetch_add(1, Ordering::AcqRel);
            if prev == 0
                && let Some(hook) = poison::lock(&self.before_gpu_inference).clone()
            {
                hook();
            }
            &self.inferences_on_the_gpu
        });
        Inferring { on_the_gpu }
    }

    pub fn set_targets(&self, file: ModelFile, targets: Vec<Accelerator>) {
        poison::lock(&self.targets).insert(file, targets);
    }

    pub fn set_cancel(&self, token: Arc<AtomicBool>) {
        poison::lock(&self.running).token = Some(token);
    }

    pub fn cancel(&self, token: &Arc<AtomicBool>) {
        cancel_now(token);
        #[cfg(not(target_os = "android"))]
        {
            let r = poison::lock(&self.running);
            if r.token.as_ref().is_some_and(|t| Arc::ptr_eq(t, token))
                && let Some(opts) = &r.ort_options_of_run_in_flight
            {
                let _ = opts.terminate();
            }
        }
    }

    pub fn dir(&self) -> &Path {
        &self.dir
    }

    fn folder(&self, id: &ModelId) -> PathBuf {
        self.dir.join(id.as_str())
    }

    fn unfinished_folder(&self, id: &ModelId) -> PathBuf {
        self.dir.join(format!(".{id}{UNFINISHED_FOLDER_SUFFIX}"))
    }

    pub fn installed(&self) -> Vec<Installed> {
        poison::read(&self.installed).clone()
    }

    pub fn get(&self, id: &ModelId) -> Option<Installed> {
        poison::read(&self.installed)
            .iter()
            .find(|i| i.manifest.id == *id)
            .cloned()
    }

    pub fn close_the_kept_sessions(&self) {
        let forgotten = poison::lock(&self.sessions).forget_where(|_| true);
        self.close_outside_the_locks(forgotten);
    }

    pub fn remove_everything(&self) -> Result<()> {
        let mut installed = poison::write(&self.installed);
        let removed = remove_dir_if_there(&self.dir);
        *installed = read_what_is_installed(&self.dir);
        let forgotten = self.forget_what_was_known_where(|_| true);
        drop(installed);
        self.close_outside_the_locks(forgotten);
        poison::lock(&self.targets).clear();
        Ok(removed?)
    }

    fn close_outside_the_locks(&self, sessions: Vec<Session>) {
        #[cfg(test)]
        if !sessions.is_empty() {
            let installed_locked = self.installed.try_write().is_err();
            SESSIONS_CLOSED_UNDER_THE_INSTALLED_LOCK
                .with(|closed| closed.set(closed.get() || installed_locked));
        }
        drop(sessions);
    }

    #[cfg(any(test, feature = "test-util"))]
    pub fn sessions_kept(&self) -> usize {
        poison::lock(&self.sessions).least_recently_used_first.len()
    }

    fn change_the_installed_model<T>(
        &self,
        id: &ModelId,
        change_on_disk: impl FnOnce(&Path) -> T,
    ) -> T {
        let mut installed = poison::write(&self.installed);
        let folder = self.folder(id);
        let changed = change_on_disk(&folder);
        installed.retain(|i| i.manifest.id != *id);
        installed.extend(read_the_model_folder(&folder, id));
        installed.sort_by(by_name);
        let forgotten = self.forget_what_was_known_where(|model| model == id);
        drop(installed);
        self.close_outside_the_locks(forgotten);
        changed
    }

    #[must_use = "the forgotten sessions are closed outside the locks"]
    fn forget_what_was_known_where(&self, changed: impl Fn(&ModelId) -> bool) -> Vec<Session> {
        let forgotten = poison::lock(&self.sessions).forget_where(&changed);
        poison::lock(&self.unsupported).retain(|(model, _), _| !changed(model));
        forgotten
    }

    pub fn install(
        &self,
        entry: &CatalogEntry,
        progress: Progress,
        cancel: &AtomicBool,
    ) -> std::result::Result<(), InstallError> {
        let untouched = InstallError::BeforeTheInstalledModelWasTouched;
        entry.manifest.validate().map_err(untouched)?;
        let mut resp = crate::http::get(&entry.url).map_err(untouched)?;
        self.install_from(
            &entry.manifest,
            &entry.sha256,
            &mut resp.body_mut().as_reader(),
            entry.bytes,
            progress,
            cancel,
        )
    }

    pub fn install_from(
        &self,
        manifest: &Manifest,
        sha256: &str,
        src: &mut dyn Read,
        bytes: u64,
        progress: Progress,
        cancel: &AtomicBool,
    ) -> std::result::Result<(), InstallError> {
        let complete = self
            .build_the_new_model_folder(manifest, sha256, src, bytes, progress, cancel)
            .map_err(InstallError::BeforeTheInstalledModelWasTouched)?;
        self.change_the_installed_model(&manifest.id, |folder| {
            let _ = std::fs::remove_dir_all(folder);
            std::fs::rename(&complete, folder).map_err(|e| {
                let _ = std::fs::remove_dir_all(&complete);
                InstallError::AfterTheInstalledModelWasRemoved(e.into())
            })
        })
    }

    fn build_the_new_model_folder(
        &self,
        manifest: &Manifest,
        sha256: &str,
        src: &mut dyn Read,
        bytes: u64,
        progress: Progress,
        cancel: &AtomicBool,
    ) -> Result<PathBuf> {
        manifest.validate()?;
        std::fs::create_dir_all(&self.dir)?;
        check_space(&self.dir, bytes)?;
        let part = download_part_of(&self.dir, manifest.id.as_str());
        download_to_part(
            &part,
            src,
            bytes,
            sha256,
            &|done| progress(done, bytes),
            cancel,
        )?;
        let complete = self.unfinished_folder(&manifest.id);
        let built = Self::build_model_folder(&complete, &part, manifest);
        let _ = std::fs::remove_file(&part);
        if let Err(e) = built {
            let _ = std::fs::remove_dir_all(&complete);
            return Err(e);
        }
        Ok(complete)
    }

    fn build_model_folder(folder: &Path, model_file: &Path, manifest: &Manifest) -> Result<()> {
        let _ = std::fs::remove_dir_all(folder);
        std::fs::create_dir_all(folder)?;
        std::fs::rename(model_file, folder.join(manifest.format.file_name()))?;
        let json =
            serde_json::to_vec_pretty(manifest).map_err(|e| MlError::Manifest(e.to_string()))?;
        std::fs::write(folder.join(MANIFEST_FILE), json)?;
        Ok(())
    }

    pub fn remove(&self, id: &ModelId) -> Result<()> {
        let removed = self.change_the_installed_model(id, remove_dir_if_there);
        poison::lock(&self.targets).retain(|file, _| file.id != *id);
        Ok(removed?)
    }

    pub(crate) fn session(&self, m: &Manifest, accelerator: Accelerator) -> Result<Session> {
        let mut sessions = poison::lock(&self.sessions);
        if let Some(open) = sessions.take_out(&m.id, accelerator) {
            return Ok(open);
        }
        let forgotten_before_the_open = sessions.forgotten;
        let closed_to_make_room = sessions.make_room_for_one();
        drop(sessions);
        self.close_outside_the_locks(closed_to_make_room);
        let opened = self.open(m, accelerator)?;
        let mut sessions = poison::lock(&self.sessions);
        if sessions.forgotten == forgotten_before_the_open {
            let over_the_cap = sessions.keep(m.id.clone(), accelerator, opened.clone());
            drop(sessions);
            self.close_outside_the_locks(over_the_cap);
        }
        Ok(opened)
    }

    pub(crate) fn open(&self, m: &Manifest, accelerator: Accelerator) -> Result<Session> {
        #[cfg(test)]
        SESSIONS_OPENED.with(|opened| opened.set(opened.get() + 1));
        #[cfg(test)]
        SESSIONS_KEPT_WHEN_ONE_LAST_OPENED.with(|kept| kept.set(self.sessions_kept()));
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

    pub fn run_model(
        &self,
        id: &ModelId,
        quality: MlQuality,
        targets: &[Accelerator],
        image: &CpuImage,
        working: &WorkingSpace,
    ) -> Result<MlMask> {
        let m = self
            .get(id)
            .ok_or_else(|| MlError::NotInstalled(id.clone()))?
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
            let session = self.load_on(&m, accel)?;
            self.infer(&m, &session, size, &data)
        })?;
        mask_from_output(&m, &shape, values)
    }

    fn load_on(&self, m: &Manifest, accel: Accelerator) -> Result<Session> {
        let key = (m.id.clone(), accel);
        if let Some(e) = poison::lock(&self.unsupported).get(&key) {
            return Err(MlError::Runtime(e.clone()));
        }
        let forgotten_before_the_open = self.sessions_forgotten();
        match self.session(m, accel) {
            Err(MlError::Cancelled) => Err(MlError::Cancelled),
            Err(e) => {
                eprintln!(
                    "prism: {} does not load on the {}: {e}",
                    m.name,
                    accel.name()
                );
                self.note_unsupported(key, &e, forgotten_before_the_open);
                Err(e)
            }
            Ok(session) => Ok(session),
        }
    }

    fn sessions_forgotten(&self) -> u64 {
        poison::lock(&self.sessions).forgotten
    }

    fn note_unsupported(
        &self,
        key: (ModelId, Accelerator),
        e: &MlError,
        forgotten_before_the_open: u64,
    ) {
        let mut unsupported = poison::lock(&self.unsupported);
        if self.sessions_forgotten() == forgotten_before_the_open {
            unsupported.insert(key, reason(e));
        }
    }

    fn targets_of(&self, m: &Manifest) -> Vec<Accelerator> {
        if let Some(t) = poison::lock(&self.targets).get(&m.file()) {
            return t.clone();
        }
        (m.targets().into_iter())
            .filter_map(|t| t.on.then_some(t.accelerator))
            .collect()
    }

    fn matting_models(&self) -> Vec<Manifest> {
        (self.installed().into_iter())
            .map(|i| i.manifest)
            .filter(|m| m.kind == Kind::Matting)
            .collect()
    }

    pub fn run_matting(
        &self,
        id: &ModelId,
        image: &CpuImage,
        working: &WorkingSpace,
        dist: &[f32],
    ) -> Result<MattedTile> {
        let m = (self.matting_models())
            .into_iter()
            .find(|m| m.id == *id)
            .ok_or_else(|| MlError::NotInstalled(id.clone()))?;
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
            return Err(MlError::Runtime(format!(
                "this device can't run {}",
                m.name
            )));
        }
        let out = try_in_order(&m.name, &targets, |accel| {
            let session = self.load_on(&m, accel)?;
            self.infer_matting(&m, &session, &data, dist)
        })?;
        let alpha = mask_from_output(&m, &out.shape, out.values)?.values;
        Ok(MattedTile {
            alpha,
            trimap: out.fed_distance_maps,
        })
    }

    pub(crate) fn infer_matting(
        &self,
        m: &Manifest,
        session: &Session,
        image: &[f32],
        dist: &[f32],
    ) -> Result<MattingOutput> {
        let fed_distance_maps = match session {
            #[cfg(not(target_os = "android"))]
            Session::Ort(_) => true,
            Session::LiteRt(model) => poison::lock(model)
                .input_names()
                .iter()
                .any(|n| n == MATTING_DIST),
        };
        let name = m.input.name.as_deref().unwrap_or(MATTING_IMAGE);
        let (shape, values) = if fed_distance_maps {
            self.infer_named(m, session, &[(name, image), (MATTING_DIST, dist)])?
        } else {
            self.infer_named(m, session, &[(name, image)])?
        };
        Ok(MattingOutput {
            shape,
            values,
            fed_distance_maps,
        })
    }

    fn infer_named(
        &self,
        m: &Manifest,
        session: &Session,
        inputs: &[(&str, &[f32])],
    ) -> Result<(Vec<usize>, Vec<f32>)> {
        let token = poison::lock(&self.running).token.clone();
        match session {
            #[cfg(not(target_os = "android"))]
            Session::Ort(_) => Err(MlError::Runtime(format!(
                "{} has several inputs; only LiteRT runs it",
                m.name
            ))),
            Session::LiteRt(model) => {
                let mut model = poison::lock(model);
                model.set_cancel(token);
                let _inferring = self.inferring_on(model.accelerator);
                model.run_named(inputs, m.output.index)
            }
        }
    }

    pub fn adopt(&self, entries: &[CatalogEntry]) -> bool {
        let mut changed = false;
        for e in entries {
            let Some(i) = self.get(&e.manifest.id) else {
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
            changed |= self.change_the_installed_model(&e.manifest.id, |folder| {
                std::fs::write(folder.join(MANIFEST_FILE), json).is_ok()
            });
        }
        changed
    }

    #[cfg_attr(target_os = "android", allow(unused_variables))]
    pub(crate) fn infer(
        &self,
        m: &Manifest,
        session: &Session,
        size: Size,
        data: &[f32],
    ) -> Result<(Vec<usize>, Vec<f32>)> {
        let token = poison::lock(&self.running).token.clone();
        match session {
            #[cfg(not(target_os = "android"))]
            Session::Ort(sess) => self.run_ort(m, sess, size, data),
            Session::LiteRt(model) => {
                let mut model = poison::lock(model);
                model.set_cancel(token);
                let _inferring = self.inferring_on(model.accelerator);
                model.run(data, m.output.index)
            }
        }
    }

    #[cfg(not(target_os = "android"))]
    fn run_ort(
        &self,
        m: &Manifest,
        sess: &Mutex<ort::session::Session>,
        size: Size,
        data: &[f32],
    ) -> Result<(Vec<usize>, Vec<f32>)> {
        let (h, w) = (size.h as usize, size.w as usize);
        let shape = match m.input.layout {
            crate::Layout::Nchw => vec![1, 3, h, w],
            crate::Layout::Nhwc => vec![1, h, w, 3],
        };
        let input = ort::value::TensorRef::from_array_view((shape, data))?;
        let mut sess = poison::lock(sess);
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
        let opts = Arc::new(ort::session::RunOptions::new()?);
        let token = self.register_options_then_read_token(&opts);
        let cancelled = || token.as_deref().is_some_and(is_cancelled);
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
        poison::lock(&self.running).ort_options_of_run_in_flight = None;
        let outputs = outputs?;
        let out = outputs
            .get(&out_name)
            .ok_or_else(|| MlError::Runtime(format!("no output `{out_name}`")))?;
        let (shape, values) = out.try_extract_tensor::<f32>()?;
        let dims = shape.iter().map(|d| (*d).max(0) as usize).collect();
        Ok((dims, values.to_vec()))
    }
}

impl ModelStore {
    #[cfg(not(target_os = "android"))]
    fn register_options_then_read_token(
        &self,
        opts: &Arc<ort::session::RunOptions>,
    ) -> Option<Arc<AtomicBool>> {
        let mut r = poison::lock(&self.running);
        r.ort_options_of_run_in_flight = Some(opts.clone());
        r.token.clone()
    }
}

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

fn reason(e: &MlError) -> String {
    match e {
        MlError::Runtime(s) => s.clone(),
        e => e.to_string(),
    }
}

#[cfg(not(target_os = "android"))]
pub(crate) fn open_session(path: &Path) -> Result<ort::session::Session> {
    use ort::session::builder::GraphOptimizationLevel;
    let mut b = ort::session::Session::builder(crate::runtime::env()?)?
        .with_optimization_level(GraphOptimizationLevel::All)
        .map_err(ort::Error::from)?;
    let threads = std::thread::available_parallelism()
        .map_or(4, |n| n.get())
        .min(8);
    b = b.with_intra_threads(threads).map_err(ort::Error::from)?;
    Ok(b.commit_from_file(path)?)
}

pub(crate) fn mask_from_output(m: &Manifest, dims: &[usize], values: Vec<f32>) -> Result<MlMask> {
    let (c, h, w, nhwc) = match dims {
        [h, w] | [1, h, w] => (1, *h, *w, false),
        [1, a, b, d] => {
            if mask_output_is_nchw(*a, *d, m.input.layout) {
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
    let mut v = match (c, nhwc) {
        (1, _) => values,
        (_, true) => (values.iter().skip(ch).step_by(c).copied()).collect(),
        (_, false) => values[ch * h * w..(ch + 1) * h * w].to_vec(),
    };
    let sigmoid = m.output.activation == Activation::Sigmoid;
    let activated = |x: f32| if sigmoid { 1.0 / (1.0 + (-x).exp()) } else { x };
    let in_unit_range = |x: f32| {
        if x.is_finite() {
            x.clamp(0.0, 1.0)
        } else {
            0.0
        }
    };
    if m.output.normalize == Normalize::MinMax {
        let (mut lo, mut hi) = (f32::MAX, f32::MIN);
        for x in v.iter_mut() {
            *x = activated(*x);
            (lo, hi) = (lo.min(*x), hi.max(*x));
        }
        let span = (hi - lo).max(1e-6);
        v.iter_mut()
            .for_each(|x| *x = in_unit_range((*x - lo) / span));
    } else {
        v.iter_mut().for_each(|x| *x = in_unit_range(activated(*x)));
    }
    Ok(MlMask {
        size: Size::new(w as u32, h as u32),
        values: v,
    })
}

fn mask_output_is_nchw(dim1: usize, dim3: usize, input_layout: crate::Layout) -> bool {
    const MAX_MASK_CHANNELS: usize = 4;
    let is_channel_axis = |n: usize| n <= MAX_MASK_CHANNELS;
    match (is_channel_axis(dim1), is_channel_axis(dim3)) {
        (true, false) => true,
        (false, true) => false,
        _ => input_layout == crate::Layout::Nchw,
    }
}

fn unsqueeze_to_frame_aspect_at_model_resolution(mask: MlMask, frame: Size) -> MlMask {
    let long = mask.size.w.max(mask.size.h) as f32;
    let s = long / frame.w.max(frame.h).max(1) as f32;
    let to = Size::new(
        ((frame.w as f32 * s).round() as u32).max(1),
        ((frame.h as f32 * s).round() as u32).max(1),
    );
    if to == mask.size {
        return mask;
    }
    let px: Vec<[f32; 1]> = mask.values.iter().map(|v| [*v]).collect();
    let values = image::resample(&px, mask.size, to)
        .into_iter()
        .map(|p| p[0])
        .collect();
    MlMask { size: to, values }
}

fn runnable(installed: &[Installed], kind: Kind) -> impl Iterator<Item = &Installed> {
    (installed.iter()).filter(move |i| i.manifest.kind == kind && i.manifest.can_run())
}

pub fn matting_files_gpu_ones_first(installed: &[Installed]) -> Vec<&Installed> {
    let mut matting: Vec<&Installed> = runnable(installed, Kind::Matting).collect();
    put_gpu_files_before_npu_ones(&mut matting);
    matting
}

fn put_gpu_files_before_npu_ones(files: &mut [&Installed]) {
    files.sort_by_key(|i| i.manifest.runs_on != RunsOn::Gpu);
}

pub fn mask_models_in(installed: &[Installed]) -> InstalledModels {
    InstalledModels {
        subject: runnable(installed, Kind::Subject)
            .map(|i| i.manifest.id.clone())
            .collect(),
        matting: (matting_files_gpu_ones_first(installed).into_iter())
            .map(|i| MattingModel {
                tile: i.manifest.input.sizes[0],
                id: i.manifest.id.clone(),
            })
            .collect(),
    }
}

impl MaskRunner for ModelStore {
    fn input_size(&self, model: &ModelId, quality: MlQuality) -> Option<u32> {
        Some(self.get(model)?.manifest.size_for(quality))
    }

    fn run(
        &self,
        model: &ModelId,
        quality: MlQuality,
        image: &CpuImage,
        working: &WorkingSpace,
    ) -> std::result::Result<MlMask, String> {
        let m = (self.get(model))
            .ok_or_else(|| MlError::NotInstalled(model.clone()).to_string())?
            .manifest;
        let targets = self.targets_of(&m);
        let mask = self
            .run_model(model, quality, &targets, image, working)
            .map_err(|e| e.to_string())?;
        Ok(unsqueeze_to_frame_aspect_at_model_resolution(
            mask, image.size,
        ))
    }

    fn subject_models(&self) -> Vec<ModelId> {
        mask_models_in(&self.installed()).subject
    }

    fn matting_models(&self) -> Vec<MattingModel> {
        mask_models_in(&self.installed()).matting
    }

    fn run_matting(
        &self,
        model: &ModelId,
        image: &CpuImage,
        working: &WorkingSpace,
        dist: &[f32],
    ) -> std::result::Result<MattedTile, String> {
        (self.run_matting(model, image, working, dist)).map_err(|e| e.to_string())
    }
}

const SPARE: u64 = 500 << 20;

pub(crate) fn check_space(dir: &Path, bytes: u64) -> Result<()> {
    let Some(free) = free_bytes(dir) else {
        return Ok(());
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

pub fn free_bytes(dir: &Path) -> Option<u64> {
    #[cfg(unix)]
    {
        use std::os::unix::ffi::OsStrExt;
        let path = std::ffi::CString::new(dir.as_os_str().as_bytes()).ok()?;
        let mut st: libc::statvfs = unsafe { std::mem::zeroed() };
        if unsafe { libc::statvfs(path.as_ptr(), &mut st) } != 0 {
            return None;
        }
        #[allow(
            clippy::unnecessary_cast,
            reason = "statvfs field types differ between platforms"
        )]
        Some(st.f_bavail as u64 * st.f_frsize as u64)
    }
    #[cfg(not(unix))]
    {
        let _ = dir;
        None
    }
}

pub(crate) fn download_part_of(dir: &Path, name: &str) -> PathBuf {
    dir.join(format!(".{name}{DOWNLOAD_SUFFIX}"))
}

pub(crate) fn download_to_part(
    part: &Path,
    src: &mut dyn Read,
    bytes: u64,
    sha256: &str,
    progress: &dyn Fn(u64),
    cancel: &AtomicBool,
) -> Result<()> {
    write_whole_file_or_none(part, Durability::SyncedToDisk, |file| {
        let mut hash = RunningSha256::default();
        let mut buf = vec![0u8; 1 << 16];
        let mut done = 0u64;
        loop {
            if is_cancelled(cancel) {
                return Err(MlError::Cancelled);
            }
            let n = src
                .read(&mut buf)
                .map_err(|e| MlError::Http(e.to_string()))?;
            if n == 0 {
                break;
            }
            done += n as u64;
            if done > bytes {
                return Err(MlError::LargerThanListed);
            }
            hash.add(&buf[..n]);
            file.write_all(&buf[..n])?;
            progress(done);
        }
        match hash.in_lowercase_hex().eq_ignore_ascii_case(sha256) {
            true => Ok(()),
            false => Err(MlError::Checksum),
        }
    })
}

pub fn cancel_now(flag: &AtomicBool) {
    flag.store(true, Ordering::SeqCst);
}

pub(crate) fn is_cancelled(flag: &AtomicBool) -> bool {
    flag.load(Ordering::SeqCst)
}

fn read_what_is_installed(dir: &Path) -> Vec<Installed> {
    let Ok(entries) = read_the_directory(dir) else {
        return Vec::new();
    };
    let mut installed: Vec<Installed> = (entries.filter_map(|e| e.ok()))
        .filter_map(|e| {
            let id = ModelId::try_from(e.file_name().into_string().ok()?).ok()?;
            read_the_model_folder(&e.path(), &id)
        })
        .collect();
    installed.sort_by(by_name);
    installed
}

fn by_name(a: &Installed, b: &Installed) -> std::cmp::Ordering {
    a.manifest.name.cmp(&b.manifest.name)
}

fn read_the_model_folder(folder: &Path, id: &ModelId) -> Option<Installed> {
    let manifest: Manifest =
        serde_json::from_slice(&std::fs::read(folder.join(MANIFEST_FILE)).ok()?).ok()?;
    let bytes = std::fs::metadata(folder.join(manifest.format.file_name()))
        .ok()?
        .len();
    (manifest.id == *id && manifest.validate().is_ok()).then_some(Installed { manifest, bytes })
}

#[cfg(test)]
thread_local! {
    static DIRECTORY_READS: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
    static SESSIONS_OPENED: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
    static SESSIONS_KEPT_WHEN_ONE_LAST_OPENED: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
    static SESSIONS_CLOSED_UNDER_THE_INSTALLED_LOCK: std::cell::Cell<bool> = const { std::cell::Cell::new(false) };
}

#[cfg(test)]
pub(crate) fn sessions_opened() -> usize {
    SESSIONS_OPENED.with(std::cell::Cell::get)
}

fn read_the_directory(dir: &Path) -> std::io::Result<std::fs::ReadDir> {
    #[cfg(test)]
    DIRECTORY_READS.with(|reads| reads.set(reads.get() + 1));
    std::fs::read_dir(dir)
}

fn remove_what_an_interrupted_install_left(dir: &Path) {
    let Ok(entries) = read_the_directory(dir) else {
        return;
    };
    for entry in entries.filter_map(|e| e.ok()) {
        let name = entry.file_name().to_string_lossy().into_owned();
        if !name.starts_with('.') {
            continue;
        }
        let path = entry.path();
        if name.ends_with(UNFINISHED_FOLDER_SUFFIX) {
            let _ = std::fs::remove_dir_all(path);
        } else if name.ends_with(DOWNLOAD_SUFFIX) {
            let _ = std::fs::remove_file(path);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use Accelerator::*;

    const TILES_OF_A_MATTING_BAKE: usize = 12;

    fn a_store_with_a_matting_model(name: &str) -> (ModelStore, ModelId) {
        let dir = std::env::temp_dir().join(format!("prism-ml-{}-{name}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let store = ModelStore::new(&dir);
        let bytes = std::fs::read(
            Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/matting.tflite"),
        )
        .unwrap();
        let sha = prism_tools::sha256::sha256_of(&bytes);
        let manifest: Manifest = serde_json::from_str(
            r#"{"id":"test.matting","name":"Matting","kind":"matting","format":"tflite",
                "input":{"name":"image","sizes":[64]},"output":{"channel":0}}"#,
        )
        .unwrap();
        let mut src = bytes.as_slice();
        store
            .install_from(
                &manifest,
                &sha,
                &mut src,
                bytes.len() as u64,
                &|_, _| {},
                &AtomicBool::new(false),
            )
            .unwrap();
        (store, manifest.id)
    }

    fn directory_reads() -> usize {
        DIRECTORY_READS.with(std::cell::Cell::get)
    }

    #[test]
    fn a_matting_bake_of_many_tiles_reads_no_directory() {
        let (store, id) = a_store_with_a_matting_model("no-directory-reads");
        let tile = CpuImage {
            size: Size::new(64, 64),
            data: vec![[0.2, 0.2, 0.2, 1.0]; 64 * 64],
        };
        let dist = vec![0.0; 64 * 64 * 2];
        let before = directory_reads();
        assert!(store.get(&id).is_some(), "the matting model is installed");
        for _ in 0..TILES_OF_A_MATTING_BAKE {
            let _ = MaskRunner::matting_models(&store);
            let _ = MaskRunner::subject_models(&store);
            let _ = MaskRunner::input_size(&store, &id, MlQuality::Balanced);
            let _ = MaskRunner::run_matting(&store, &id, &tile, &WorkingSpace::default(), &dist);
        }
        assert_eq!(
            directory_reads(),
            before,
            "no query and no tile scans the models folder"
        );
        let _ = std::fs::remove_dir_all(store.dir());
    }

    #[test]
    fn install_and_remove_change_the_list_kept_in_memory() {
        let (store, id) = a_store_with_a_matting_model("list-in-memory");
        let reads = directory_reads();
        assert_eq!(
            store.get(&id).map(|i| i.manifest.id),
            Some(id.clone()),
            "the install is listed"
        );
        store.remove(&id).unwrap();
        assert!(
            store.get(&id).is_none() && store.installed().is_empty(),
            "the removal is listed"
        );
        assert_eq!(directory_reads(), reads);
        assert!(
            ModelStore::new(store.dir()).installed().is_empty(),
            "the disk agrees with the list"
        );
        let _ = std::fs::remove_dir_all(store.dir());
    }

    fn a_store_with_two_subject_models(name: &str) -> (ModelStore, [ModelId; 2]) {
        let (store, [first, second, _]) = a_store_with_three_subject_models(name);
        (store, [first, second])
    }

    fn a_store_with_three_subject_models(name: &str) -> (ModelStore, [ModelId; 3]) {
        let dir = std::env::temp_dir().join(format!("prism-ml-{}-{name}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let store = ModelStore::new(&dir);
        let bytes = std::fs::read(
            Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/brightness.onnx"),
        )
        .unwrap();
        let sha = prism_tools::sha256::sha256_of(&bytes);
        let ids = ["test.first", "test.second", "test.third"].map(|id| {
            let manifest: Manifest = serde_json::from_str(&format!(
                r#"{{"id":"{id}","name":"{id}","kind":"subject","input":{{"name":"input","sizes":[32]}},"output":{{"activation":"sigmoid"}}}}"#
            ))
            .unwrap();
            let mut src = bytes.as_slice();
            store.install_from(&manifest, &sha, &mut src, bytes.len() as u64, &|_, _| {}, &AtomicBool::new(false)).unwrap();
            manifest.id
        });
        (store, ids)
    }

    #[cfg(not(target_os = "android"))]
    #[test]
    fn a_bake_that_alternates_its_subject_and_matting_models_opens_each_once() {
        let (store, [first, second]) = a_store_with_two_subject_models("sessions-kept");
        let image = CpuImage {
            size: Size::new(32, 32),
            data: vec![[0.5, 0.5, 0.5, 1.0]; 32 * 32],
        };
        let before = sessions_opened();
        for _ in 0..3 {
            for id in [&first, &second] {
                store
                    .run_model(
                        id,
                        MlQuality::Balanced,
                        &[Cpu],
                        &image,
                        &WorkingSpace::default(),
                    )
                    .unwrap();
            }
        }
        assert_eq!(sessions_opened() - before, 2, "each model was opened once");
        assert_eq!(
            poison::lock(&store.sessions).kept(),
            [(first, Cpu), (second.clone(), Cpu)]
        );
        store.remove(&second).unwrap();
        assert_eq!(
            poison::lock(&store.sessions).kept().len(),
            1,
            "removing a model closes its session"
        );
        let _ = std::fs::remove_dir_all(store.dir());
    }

    #[cfg(not(target_os = "android"))]
    #[test]
    fn a_third_model_closes_the_session_used_longest_ago() {
        let (store, [first, second]) = a_store_with_two_subject_models("sessions-capped");
        let open = store
            .session(&store.get(&first).unwrap().manifest, Cpu)
            .unwrap();
        let mut sessions = OpenSessions::default();
        let third = ModelId::new("test.third");
        assert!(sessions.keep(first.clone(), Cpu, open.clone()).is_empty());
        assert!(sessions.keep(second.clone(), Cpu, open.clone()).is_empty());
        assert!(sessions.take_out(&first, Cpu).is_some());
        let closed = sessions.keep(third.clone(), Cpu, open);
        assert_eq!(
            closed.len(),
            1,
            "at most {SESSIONS_KEPT_FOR_THE_SUBJECT_AND_MATTING_MODELS_OF_A_BAKE} sessions stay open"
        );
        assert_eq!(
            sessions.kept(),
            [(first, Cpu), (third, Cpu)],
            "the one used longest ago closed"
        );
        let _ = std::fs::remove_dir_all(store.dir());
    }

    #[cfg(not(target_os = "android"))]
    #[test]
    fn a_session_opened_into_a_full_cache_closes_the_one_used_longest_ago_before_it_opens() {
        let (store, ids) = a_store_with_three_subject_models("room-before-the-open");
        let manifests = ids.clone().map(|id| store.get(&id).unwrap().manifest);
        store.session(&manifests[0], Cpu).unwrap();
        store.session(&manifests[1], Cpu).unwrap();
        store.session(&manifests[2], Cpu).unwrap();
        let kept_while_opening = SESSIONS_KEPT_WHEN_ONE_LAST_OPENED.with(std::cell::Cell::get);
        assert_eq!(
            kept_while_opening,
            SESSIONS_KEPT_FOR_THE_SUBJECT_AND_MATTING_MODELS_OF_A_BAKE - 1,
            "the peak is the cap"
        );
        assert_eq!(
            poison::lock(&store.sessions).kept(),
            [(ids[1].clone(), Cpu), (ids[2].clone(), Cpu)]
        );
        let _ = std::fs::remove_dir_all(store.dir());
    }

    #[cfg(not(target_os = "android"))]
    #[test]
    fn closing_the_kept_sessions_keeps_none_and_not_one_whose_open_began_before() {
        let (store, [first, second]) = a_store_with_two_subject_models("close-the-kept");
        let (first, second) = (
            store.get(&first).unwrap().manifest,
            store.get(&second).unwrap().manifest,
        );
        store.session(&first, Cpu).unwrap();
        let mut sessions = poison::lock(&store.sessions);
        let forgotten_before_an_open = sessions.forgotten;
        drop(sessions);
        store.close_the_kept_sessions();
        assert_eq!(store.sessions_kept(), 0, "the kept sessions are closed");
        sessions = poison::lock(&store.sessions);
        assert_ne!(
            sessions.forgotten, forgotten_before_an_open,
            "an open that began before the close is not kept"
        );
        drop(sessions);
        store.session(&second, Cpu).unwrap();
        assert_eq!(store.sessions_kept(), 1, "an open after the close is kept");
        let _ = std::fs::remove_dir_all(store.dir());
    }

    #[test]
    fn a_failed_open_that_began_before_an_install_of_its_model_is_not_noted_as_unsupported() {
        let (store, id) = a_store_with_a_matting_model("unsupported-after-install");
        let failure = MlError::Runtime("the open failed".into());
        let forgotten_before_the_open = store.sessions_forgotten();
        let entry = store.get(&id).unwrap();
        let bytes = std::fs::read(
            Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/matting.tflite"),
        )
        .unwrap();
        let sha = prism_tools::sha256::sha256_of(&bytes);
        store
            .install_from(
                &entry.manifest,
                &sha,
                &mut bytes.as_slice(),
                entry.bytes,
                &|_, _| {},
                &AtomicBool::new(false),
            )
            .unwrap();
        store.note_unsupported((id.clone(), Gpu), &failure, forgotten_before_the_open);
        assert!(
            poison::lock(&store.unsupported).is_empty(),
            "the failure was of the model the install replaced"
        );
        store.note_unsupported((id.clone(), Gpu), &failure, store.sessions_forgotten());
        assert_eq!(
            poison::lock(&store.unsupported).len(),
            1,
            "a failure of the installed model is noted"
        );
        let _ = std::fs::remove_dir_all(store.dir());
    }

    #[test]
    fn adopting_a_rewritten_manifest_keeps_the_accelerators_the_user_left_on() {
        let (store, [id, _]) = a_store_with_two_subject_models("targets-after-adopt");
        let installed = store.get(&id).unwrap();
        store.set_targets(installed.manifest.file(), Vec::new());
        let renamed = CatalogEntry {
            manifest: Manifest {
                name: "Subject, renamed".into(),
                ..installed.manifest.clone()
            },
            url: String::new(),
            sha256: String::new(),
            bytes: installed.bytes,
        };
        assert!(store.adopt(&[renamed]), "adopt rewrites the manifest");
        let adopted = store.get(&id).unwrap().manifest;
        assert!(
            !adopted.targets().is_empty(),
            "the file would run somewhere by default"
        );
        assert_eq!(
            store.targets_of(&adopted),
            Vec::<Accelerator>::new(),
            "the user's choice survives the adopt"
        );
        let _ = std::fs::remove_dir_all(store.dir());
    }

    #[cfg(not(target_os = "android"))]
    #[test]
    fn removing_a_model_closes_its_session_after_the_installed_list_is_unlocked() {
        let (store, [first, _]) = a_store_with_two_subject_models("close-after-unlock");
        store
            .session(&store.get(&first).unwrap().manifest, Cpu)
            .unwrap();
        store.remove(&first).unwrap();
        assert_eq!(store.sessions_kept(), 0, "the removal closed the session");
        assert!(
            !SESSIONS_CLOSED_UNDER_THE_INSTALLED_LOCK.with(std::cell::Cell::get),
            "no session closed while the list was locked"
        );
        let _ = std::fs::remove_dir_all(store.dir());
    }

    #[test]
    fn gpu_files_come_before_npu_ones_and_keep_their_order_otherwise() {
        let file = |id: &str, runs_on: &str| {
            Installed {
            manifest: serde_json::from_str(&format!(
                r#"{{"id":"{id}","name":"{id}","kind":"matting","format":"tflite","runs_on":"{runs_on}",
                    "input":{{"name":"image","sizes":[64]}},"output":{{"channel":0}}}}"#
            ))
            .unwrap(),
            bytes: 1,
        }
        };
        let installed = [
            file("a.npu", "npu"),
            file("b.gpu", "gpu"),
            file("c.npu", "npu"),
            file("d.gpu", "gpu"),
        ];
        let mut files: Vec<&Installed> = installed.iter().collect();
        put_gpu_files_before_npu_ones(&mut files);
        let order: Vec<&str> = files.iter().map(|i| i.manifest.id.as_str()).collect();
        assert_eq!(order, ["b.gpu", "d.gpu", "a.npu", "c.npu"]);
    }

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

    fn an_empty_store(name: &str) -> ModelStore {
        let dir = std::env::temp_dir().join(format!("prism-ml-{}-{name}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        ModelStore::new(&dir)
    }

    #[test]
    fn the_gpu_is_in_use_only_while_an_inference_runs_on_it() {
        let store = an_empty_store("gpu-in-use");
        assert!(
            !store.gpu_in_use(),
            "nothing runs before the first inference"
        );
        for off_the_gpu in [Cpu, Npu] {
            let _inferring = store.inferring_on(off_the_gpu);
            assert!(
                !store.gpu_in_use(),
                "{} work is not GPU work",
                off_the_gpu.name()
            );
        }
        let subject = store.inferring_on(Gpu);
        assert!(store.gpu_in_use());
        let matting = store.inferring_on(Gpu);
        drop(subject);
        assert!(store.gpu_in_use(), "one GPU inference still runs");
        drop(matting);
        assert!(
            !store.gpu_in_use(),
            "the GPU is free once every inference ends"
        );
    }

    #[test]
    fn a_gpu_inference_that_panics_frees_the_gpu() {
        let store = an_empty_store("gpu-panic");
        let panicked = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
            let _inferring = store.inferring_on(Gpu);
            assert!(store.gpu_in_use());
            panic!("the GPU driver broke");
        }));
        assert!(panicked.is_err());
        assert!(!store.gpu_in_use());
    }

    #[test]
    fn a_gpu_target_that_falls_back_to_the_cpu_does_not_report_the_gpu() {
        let store = an_empty_store("gpu-fallback");
        let mut gpu_in_use_while_running = Vec::new();
        let ran = try_in_order("M", &[Gpu, Cpu], |a| match a {
            Gpu => Err(MlError::Runtime("the GPU does not load M".into())),
            _ => {
                let _inferring = store.inferring_on(a);
                gpu_in_use_while_running.push(store.gpu_in_use());
                Ok(a)
            }
        });
        assert_eq!(ran.unwrap(), Cpu);
        assert_eq!(gpu_in_use_while_running, [false]);
    }

    #[test]
    fn the_before_gpu_hook_runs_once_with_gpu_in_use_set_and_skips_cpu_and_npu() {
        let store = an_empty_store("before-gpu-hook");
        let calls = Arc::new(AtomicUsize::new(0));
        let saw_gpu_in_use = Arc::new(AtomicBool::new(false));
        let store_ref = Arc::new(store);
        let c = calls.clone();
        let saw = saw_gpu_in_use.clone();
        let st = store_ref.clone();
        store_ref.set_before_gpu_inference(Some(Arc::new(move || {
            c.fetch_add(1, Ordering::AcqRel);
            saw.store(st.gpu_in_use(), Ordering::Release);
        })));
        {
            let _cpu = store_ref.inferring_on(Cpu);
            let _npu = store_ref.inferring_on(Npu);
            assert_eq!(calls.load(Ordering::Acquire), 0);
        }
        {
            let _first = store_ref.inferring_on(Gpu);
            assert_eq!(calls.load(Ordering::Acquire), 1);
            assert!(saw_gpu_in_use.load(Ordering::Acquire));
            let _nested = store_ref.inferring_on(Gpu);
            assert_eq!(calls.load(Ordering::Acquire), 1);
        }
        assert!(!store_ref.gpu_in_use());
    }
}
