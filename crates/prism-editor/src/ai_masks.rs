//! AI masks in the editor: the installed models ([`prism_ml::ModelStore`], handed to the
//! engine as the runner of `builtin.mask.subject`), Settings' AI models section (the remote
//! catalog, downloads, removal, the default model), and Subject / Background layers: the
//! dialog asking which model a new one uses, its model dropdown (each model's "…" menu makes
//! it the default or sets where it runs, [`Popup`]), its mask settings, its Make mask
//! button, and the progress dialog of its run (a worker thread; Cancel stops the model
//! mid-run).
//!
//! A run reads a copy of the record and its answer is written back as one undo step. The
//! mask is frozen until the user makes it again: nothing below it changing reruns the model.

use crate::Quality;
use crate::jobs::Jobs;
use crate::settings::Targets;
use crate::{State, ToastKind, tok, type_};
use prism_core::edit::InstanceId;
use prism_core::params::ParamValue;
use prism_core::tool::Blob;
use prism_ml::{Accelerator, Catalog, CatalogEntry, Installed, Kind, ModelStore};
pub(crate) use prism_tools::ai_mask::SUBJECT;
use prism_tools::ai_mask::{self, MaskModels, Quality as ModelQuality, Refine};
use rune::{El, Latest, Waker, col, el, row, text};
use std::collections::HashMap;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};

/// Where installed models live, under the app's private folder.
const MODELS_DIR: &str = "models";

/// The catalog as Settings last saw it.
#[derive(Clone, Debug, Default)]
pub(crate) enum CatalogState {
    #[default]
    NotLoaded,
    Loading,
    Loaded(Catalog),
    Failed(String),
}

/// A finished bake: the layer, which of its requests ([`AiMasks::baking`]) and for which
/// photo, and its blobs or why it failed.
struct Baked {
    layer: InstanceId,
    seq: u64,
    open_gen: u64,
    /// The model it ran.
    model: String,
    blobs: Result<Vec<(String, Blob)>, String>,
}

/// The run the progress dialog shows: the latest one asked for.
pub(crate) struct Run {
    pub(crate) layer: InstanceId,
    seq: u64,
    model: String,
    /// `State::clock` when it was asked for.
    started: f64,
    /// The key its time is kept under: the model, and its passes when more than one.
    timing: String,
    /// How long the same run took last time here (seconds), the progress estimate.
    expected: Option<f32>,
    token: Arc<AtomicBool>,
}

/// The new-layer dialog asking which model a Subject / Background layer uses.
pub(crate) struct Choice {
    pub(crate) ty: crate::masks::LayerType,
    /// The mask it joins, and how; a new mask when `None`.
    pub(crate) join: Option<prism_core::edit::Combine>,
    pub(crate) model: String,
    pub(crate) dont_ask: bool,
}

/// The card open over a Subject / Background layer's panel, for that layer. One at a time:
/// each replaces the one it was opened from.
#[derive(Clone, Debug, PartialEq)]
pub(crate) enum Popup {
    /// The model dropdown ([`models_menu`]).
    Models(InstanceId),
    /// A model's "…" menu, by model id ([`model_menu`]).
    More(InstanceId, String),
    /// Where a model runs, by model id ([`targets_card`]).
    InferOn(InstanceId, String),
    /// The AI mask settings ([`settings_card`]).
    Settings(InstanceId),
}

impl Popup {
    fn layer(&self) -> InstanceId {
        match self {
            Self::Models(id) | Self::More(id, _) | Self::InferOn(id, _) | Self::Settings(id) => *id,
        }
    }
}

pub(crate) struct AiMasks {
    /// `None` when the app has no private folder (models cannot be kept).
    pub(crate) store: Option<Arc<ModelStore>>,
    /// The installed models, read again after every install and removal.
    installed: Vec<Installed>,
    catalog_req: Latest<Result<Catalog, String>>,
    pub(crate) catalog: CatalogState,
    /// Downloads by model id; one at a time.
    downloads: Jobs<String>,
    /// Bytes done and total of each running download.
    progress: Arc<Mutex<HashMap<String, (u64, u64)>>>,
    cancels: HashMap<String, Arc<AtomicBool>>,
    /// Bakes, one at a time (a model holds a lot of memory), keyed by layer.
    bakes: Jobs<Baked>,
    /// Layers whose bake is queued or running, with their latest request: only its answer
    /// is taken (the layer's model may have changed while an older one ran).
    pub(crate) baking: HashMap<InstanceId, u64>,
    next_seq: u64,
    /// Why each layer's last run failed, shown in its panel until it runs again.
    pub(crate) errors: HashMap<InstanceId, String>,
    /// The run the progress dialog shows.
    pub(crate) run: Option<Run>,
    /// The open which-model dialog of a new layer.
    pub(crate) choice: Option<Choice>,
    /// The card open over a layer's panel.
    pub(crate) popup: Option<Popup>,
    waker: Option<Waker>,
}

impl AiMasks {
    /// The models kept under `app_dir`, or none without a folder.
    pub(crate) fn new(app_dir: Option<&std::path::Path>) -> Self {
        let store = app_dir.map(|d| Arc::new(ModelStore::new(d.join(MODELS_DIR))));
        let installed = store.as_ref().map(|s| s.installed()).unwrap_or_default();
        Self {
            store,
            installed,
            catalog_req: Latest::default(),
            catalog: CatalogState::default(),
            downloads: Jobs::new("prism-model-download", 1),
            progress: Arc::default(),
            cancels: HashMap::new(),
            bakes: Jobs::new("prism-mask-bake", 1),
            baking: HashMap::new(),
            next_seq: 0,
            errors: HashMap::new(),
            run: None,
            choice: None,
            popup: None,
            waker: None,
        }
    }

    pub(crate) fn set_waker(&mut self, waker: Waker) {
        self.catalog_req.set_waker(waker.clone());
        self.downloads.set_waker(waker.clone());
        self.bakes.set_waker(waker.clone());
        self.waker = Some(waker);
    }

    /// The installed subject models.
    pub(crate) fn subject_models(&self) -> Vec<&Installed> {
        (self.installed.iter())
            .filter(|m| m.manifest.kind == Kind::Subject)
            .collect()
    }

    /// Whether a matting model this device runs is installed (edge refinement uses it).
    fn has_matting(&self) -> bool {
        (self.installed.iter()).any(|m| m.manifest.kind == Kind::Matting && m.manifest.can_run())
    }

    fn installed_model(&self, id: &str) -> Option<&Installed> {
        self.installed.iter().find(|m| m.manifest.id == id)
    }

    fn refresh(&mut self) {
        self.installed = (self.store.as_ref())
            .map(|s| s.installed())
            .unwrap_or_default();
    }

    /// Whether model `id` is downloading, and how far (0..1, `None` before the size is known).
    pub(crate) fn download_progress(&self, id: &str) -> Option<Option<f32>> {
        if !self.cancels.contains_key(id) {
            return None;
        }
        let p = self.progress.lock().unwrap_or_else(|p| p.into_inner());
        Some(
            p.get(id)
                .filter(|(_, total)| *total > 0)
                .map(|(done, total)| *done as f32 / *total as f32),
        )
    }
}

/// The default model, chosen in Settings: new Subject / Background layers use it, and so
/// does a layer whose own model is not installed ([`layer_model`]). While the chosen one is
/// not installed, the first installed. Empty when none is.
pub(crate) fn default_model(s: &State) -> String {
    let ai = &s.ai;
    let chosen = s.settings.default_model.as_deref();
    chosen
        .filter(|id| ai.installed_model(id).is_some())
        .map(str::to_string)
        .or_else(|| ai.subject_models().first().map(|m| m.manifest.id.clone()))
        .unwrap_or_default()
}

/// The model layer `inst` runs: its own while installed, else the default (a layer made
/// before any model was downloaded, or whose model was removed). Empty when none is.
fn layer_model(s: &State, inst: &prism_core::edit::Instance) -> String {
    let own = ai_mask::model_of(&inst.params);
    if s.ai.installed_model(&own).is_some() {
        own
    } else {
        default_model(s)
    }
}

// ── bakes ───────────────────────────────────────────────────────────

/// Runs layer `id`'s model ([`layer_model`]) on a worker thread, on its targets
/// ([`targets`]), under the progress dialog; its mask replaces the layer's when it lands
/// (one undo step, which also keeps the model it ran). A bake already queued for the layer
/// is replaced.
pub(crate) fn bake(s: &mut State, id: InstanceId) {
    let (Some(eng), Some(mut rec), Some(store)) =
        (s.engine.clone(), s.rec.clone(), s.ai.store.clone())
    else {
        return;
    };
    let Some(inst) = rec.find_mut(id) else { return };
    let model = layer_model(s, inst);
    if model.is_empty() {
        s.show_toast(
            "Download a subject model in Settings first",
            ToastKind::Error,
        );
        return;
    }
    inst.params.set("model", ParamValue::Text(model.clone()));
    // The model's targets, and the matting files' the bake may run ([`targets`]).
    let matting = s.ai.installed.iter().filter(|m| m.manifest.kind == prism_ml::Kind::Matting);
    for m in s.ai.installed_model(&model).into_iter().chain(matting) {
        store.set_targets(&m.manifest.id, enabled(&targets(s, &m.manifest)));
    }
    let open_gen = s.open_gen.load(Ordering::SeqCst);
    let open_gens = s.open_gen.clone();
    s.ai.next_seq += 1;
    let seq = s.ai.next_seq;
    s.ai.baking.insert(id, seq);
    s.ai.errors.remove(&id);
    let token = Arc::new(AtomicBool::new(false));
    let refine = s.settings.ai_refine;
    // Without a matting model the bake skips matting (prism_tools::ai_mask::bake_size,
    // refine_edges); say so, and point to where one is downloaded.
    let matting = refine.matting() && s.ai.has_matting();
    if refine.matting() && !matting {
        s.show_toast(
            "No matting model is installed: making the mask without matting. Download one in Settings",
            ToastKind::Info,
        );
    }
    let mut timing = model.clone();
    if refine.two_pass() {
        timing += "+two_pass";
    }
    if matting {
        timing += "+matting";
    }
    s.ai.run = Some(Run {
        layer: id,
        seq,
        model: model.clone(),
        started: s.clock,
        expected: s.app_data.model_secs(&timing),
        timing,
        token: token.clone(),
    });
    s.ai.bakes.push_back(
        format!("bake-{}", id.0),
        Box::new(move || {
            store.set_cancel(token.clone());
            // Cancelled while queued, or another photo opened (its record is gone).
            let blobs = if token.load(Ordering::SeqCst) {
                Err(prism_ml::MlError::Cancelled.to_string())
            } else if open_gens.load(Ordering::SeqCst) != open_gen {
                Ok(Vec::new())
            } else {
                eng.bake(&rec, id).map_err(|e| e.to_string())
            };
            Ok(Baked {
                layer: id,
                seq,
                open_gen,
                model,
                blobs,
            })
        }),
    );
}

/// Takes landed answers: bakes, the catalog, downloads. True when the view must be rebuilt.
pub(crate) fn poll(s: &mut State) -> bool {
    let mut changed = false;
    for (_, r) in s.ai.bakes.take_done() {
        changed = true;
        // Jobs answers a panic as an error; the layer it was for is not known then.
        let b = match r {
            Ok(b) => b,
            Err(e) => {
                s.ai.baking.clear();
                s.ai.run = None;
                s.show_toast(format!("Couldn't make the mask: {e}"), ToastKind::Error);
                continue;
            }
        };
        if s.ai.baking.get(&b.layer) != Some(&b.seq) {
            continue;
        }
        s.ai.baking.remove(&b.layer);
        if let Some(run) = s.ai.run.take_if(|r| r.seq == b.seq)
            && b.blobs.is_ok()
        {
            // The next run of this model shows its progress against this one.
            let secs = (s.clock - run.started) as f32;
            if secs > 0.0 {
                let _ = s.app_data.set_model_secs(&run.timing, secs);
            }
        }
        if b.open_gen != s.open_gen.load(Ordering::SeqCst) {
            continue;
        }
        match b.blobs {
            Ok(blobs) if s.rec.as_ref().is_some_and(|r| r.find(b.layer).is_some()) => {
                s.edit(Quality::Final, |rec| {
                    if let Some(inst) = rec.find_mut(b.layer) {
                        inst.params.set("model", ParamValue::Text(b.model));
                    }
                    rec.set_baked(b.layer, blobs);
                });
            }
            Ok(_) => {}
            Err(e) => {
                s.show_toast(format!("Couldn't make the mask: {e}"), ToastKind::Error);
                s.ai.errors.insert(b.layer, e);
            }
        }
    }
    // A closed layer's cards go with it (undo, deletion).
    if (s.ai.popup.as_ref()).is_some_and(|p| s.find_instance(p.layer()).is_none()) {
        s.ai.popup = None;
        changed = true;
    }
    // The progress dialog moves with the clock.
    changed |= s.ai.run.is_some();
    if let Some(r) = s.ai.catalog_req.take() {
        s.ai.catalog = match r {
            Ok(c) => {
                // New names and settings for installed files reach them now.
                if s.ai.store.as_ref().is_some_and(|st| st.adopt(&c.models)) {
                    s.ai.refresh();
                }
                CatalogState::Loaded(c)
            }
            Err(e) => CatalogState::Failed(e),
        };
        changed = true;
    }
    for (id, r) in s.ai.downloads.take_done() {
        s.ai.cancels.remove(&id);
        (s.ai.progress.lock().unwrap_or_else(|p| p.into_inner())).remove(&id);
        match r {
            Ok(_) => {}
            Err(e) if e == prism_ml::MlError::Cancelled.to_string() => {}
            Err(e) => s.show_toast(
                format!("Couldn't download the model: {e}"),
                ToastKind::Error,
            ),
        }
        s.ai.refresh();
        changed = true;
    }
    if !s.ai.cancels.is_empty() {
        // Progress moves without an answer landing: redraw while downloads run.
        changed = true;
    }
    changed
}

// ── catalog and downloads ───────────────────────────────────────────

/// Fetches the catalog of downloadable models.
pub(crate) fn load_catalog(s: &mut State) {
    s.ai.catalog = CatalogState::Loading;
    s.ai.catalog_req.request((), |_| {
        crate::guard(
            || Catalog::fetch(prism_ml::CATALOG_URL).map_err(|e| e.to_string()),
            |e| e,
        )
    });
}

fn download(s: &mut State, entry: CatalogEntry) {
    let Some(store) = s.ai.store.clone() else {
        s.show_toast("Models can't be kept on this device", ToastKind::Error);
        return;
    };
    let id = entry.manifest.id.clone();
    let cancel = Arc::new(AtomicBool::new(false));
    s.ai.cancels.insert(id.clone(), cancel.clone());
    let progress = s.ai.progress.clone();
    let waker = s.ai.waker.clone();
    let key = id.clone();
    s.ai.downloads.push_back(
        id.clone(),
        Box::new(move || {
            // Redraws at most every 1 % so the UI thread is not flooded.
            let last = std::sync::atomic::AtomicU64::new(u64::MAX);
            let report = |done: u64, total: u64| {
                (progress.lock().unwrap_or_else(|p| p.into_inner()))
                    .insert(key.clone(), (done, total));
                let step = (done * 100).checked_div(total).unwrap_or(done >> 20);
                if last.swap(step, Ordering::Relaxed) != step
                    && let Some(w) = &waker
                {
                    w();
                }
            };
            store
                .install(&entry, &report, &cancel)
                .map(|_| entry.manifest.id.clone())
                .map_err(|e| e.to_string())
        }),
    );
}

fn cancel_download(s: &mut State, id: &str) {
    if let Some(c) = s.ai.cancels.get(id) {
        c.store(true, Ordering::Relaxed);
    }
}

fn remove_model(s: &mut State, id: &str) {
    if let Some(store) = s.ai.store.clone()
        && let Err(e) = store.remove(id)
    {
        s.show_toast(format!("Couldn't remove the model: {e}"), ToastKind::Error);
    }
    s.ai.refresh();
}

// ── settings section ────────────────────────────────────────────────

fn megabytes(bytes: u64) -> String {
    format!("{:.0} MB", bytes as f64 / 1e6)
}

/// Settings' AI models section: every catalog model (and any installed one the catalog no
/// longer lists) with Download, Cancel or Remove.
pub(crate) fn settings_section(s: &State) -> El {
    let t = tok::theme(true);
    let mut c = col()
        .key("settings-ai")
        .w_full()
        .pt(16.0)
        .gap(2.0)
        .child(text("AI masks").font(rune::TextStyle::new(17.0, 600.0)).color(t.text))
        .child(
            text("Subject and Background masks run a model on this device. Download the models you want to use; they stay on the device and work offline. New masks ask which model to use, or use the Default model; a mask can pick another in its settings.")
                .font(type_::LABEL)
                .color(t.text_secondary)
                .wrap(),
        )
        .child(
            text("Ask which model for new masks")
                .font(type_::TITLE)
                .color(t.text)
                .pt(8.0),
        )
        .child(crate::segmented_control(
            [(true, "On"), (false, "Off")]
                .into_iter()
                .map(|(on, label)| {
                    crate::segment_button(
                        format!("settings-ai-ask-{}", if on { "on" } else { "off" }),
                        label,
                        s.settings.ask_model == on,
                    )
                    .on_press(move |s: &mut State| {
                        s.settings.ask_model = on;
                        crate::settings::save(s);
                    })
                })
                .collect(),
        ));
    c = c.children(edge_refinement(s, "settings-ai-refine"));
    let catalog: Vec<CatalogEntry> = match &s.ai.catalog {
        CatalogState::Loaded(c) => c.models.clone(),
        _ => Vec::new(),
    };
    let mut ids: Vec<String> = catalog.iter().map(|e| e.manifest.id.clone()).collect();
    for m in &s.ai.installed {
        if !ids.contains(&m.manifest.id) {
            ids.push(m.manifest.id.clone());
        }
    }
    for id in ids {
        let entry = catalog.iter().find(|e| e.manifest.id == id).cloned();
        let installed = s.ai.installed_model(&id);
        c = c.child(model_row(s, &id, entry, installed));
    }
    if s.ai.store.is_none() {
        return c.child(
            text("Models can't be kept on this device.")
                .font(type_::LABEL)
                .color(t.text_secondary)
                .wrap(),
        );
    }
    let status = match &s.ai.catalog {
        CatalogState::NotLoaded => Some(("Show available models", true)),
        CatalogState::Loading => Some(("Loading the list of models…", false)),
        CatalogState::Failed(_) => Some(("Couldn't load the list of models. Try again", true)),
        CatalogState::Loaded(_) => None,
    };
    if let Some((label, active)) = status {
        let b = crate::segment_button("settings-ai-catalog".into(), label, false);
        c = c.child(el().w_full().py(8.0).child(if active {
            b.on_press(load_catalog)
        } else {
            b.disabled(true)
        }));
    }
    if let CatalogState::Failed(e) = &s.ai.catalog {
        c = c.child(
            text(e.clone())
                .font(type_::LABEL)
                .color(t.text_secondary)
                .wrap(),
        );
    }
    c
}

/// The Edge refinement setting (title, explanation, Off / 2 passes), its buttons keyed
/// `{key}-off` and `{key}-two-pass`.
fn edge_refinement(s: &State, key: &str) -> [El; 3] {
    let t = tok::theme(true);
    let buttons = [
        (Refine::Off, "Off", "off"),
        (Refine::TwoPass, "2 passes", "two-pass"),
        (Refine::Matting, "Matting", "matting"),
        (Refine::TwoPassMatting, "2 passes + matting", "two-pass-matting"),
    ]
    .into_iter()
    .map(|(r, label, k)| {
        crate::segment_button(format!("{key}-{k}"), label, s.settings.ai_refine == r)
            .on_press(move |s: &mut State| set_refine(s, r))
    })
    .collect();
    [
        text("Edge refinement")
            .font(type_::TITLE)
            .color(t.text)
            .pt(8.0),
        text("2 passes runs the model a second time on the area around the subject, for finer edges. It takes about twice as long. Matting refines the edge (hair, fur) with a matting model, downloaded below; it takes longer still. Applies to new masks and Redo mask.")
            .font(type_::LABEL)
            .color(t.text_secondary)
            .wrap(),
        crate::segmented_control(buttons),
    ]
}

/// Why a model shows greyed out: an 8-bit file on a phone whose NPU can't run it.
const CANT_RUN: &str = "This phone's NPU can't run this model.";

/// A model's button in the which-model dialog: greyed out where this device can't run it.
fn model_button(key: String, m: &prism_ml::Manifest, on: bool) -> El {
    let b = crate::segment_button(key, &m.name, on)
        .w_full()
        .role("radio")
        .checked(on);
    if m.can_run() {
        b
    } else {
        b.disabled(true).opacity(0.45).label(format!("{}: {CANT_RUN}", m.name))
    }
}

fn model_row(
    s: &State,
    id: &str,
    entry: Option<CatalogEntry>,
    installed: Option<&Installed>,
) -> El {
    let t = tok::theme(true);
    let manifest = installed
        .map(|m| m.manifest.clone())
        .or_else(|| entry.as_ref().map(|e| e.manifest.clone()));
    let Some(m) = manifest else { return el() };
    let size = installed
        .map(|i| i.bytes)
        .or_else(|| entry.as_ref().map(|e| e.bytes))
        .unwrap_or(0);
    let mut detail = vec![megabytes(size)];
    if !m.license.is_empty() {
        detail.push(m.license.clone());
    }
    if installed.is_some() {
        detail.push("Installed".into());
    }
    let runs = m.can_run();
    let mut info = col()
        .grow(1.0)
        .min_w(0.0)
        .gap(2.0)
        .child(
            text(m.name.clone())
                .font(type_::TITLE)
                .color(t.text)
                .truncate(),
        )
        .child(
            text(detail.join(" · "))
                .font(type_::LABEL)
                .color(t.text_secondary)
                .truncate(),
        );
    if !m.description.is_empty() {
        info = info.child(
            text(m.description.clone())
                .font(type_::LABEL)
                .color(t.text_secondary)
                .wrap(),
        );
    }
    if !runs {
        info = info.child(
            text(CANT_RUN)
                .font(type_::LABEL)
                .color(t.text_secondary)
                .wrap(),
        );
    }
    let key = |what: &str| format!("settings-ai-{what}-{id}");
    let owned = id.to_string();
    let action = match (s.ai.download_progress(id), installed, entry) {
        (Some(p), _, _) => {
            let pct = p.map_or("…".to_string(), |p| format!("{:.0}%", p * 100.0));
            crate::segment_button(key("cancel"), &format!("Cancel {pct}"), true)
                .on_press(move |s: &mut State| cancel_download(s, &owned))
        }
        // The catalog has another file for it (this device's format, a newer build):
        // Update downloads it over the installed one.
        (None, Some(i), Some(e))
            if i.bytes != e.bytes || i.manifest.format != e.manifest.format =>
        {
            row()
                .gap(8.0)
                .child(
                    crate::segment_button(key("update"), "Update", true)
                        .on_press(move |s: &mut State| download(s, e.clone())),
                )
                .child(
                    crate::segment_button(key("remove"), "Remove", false)
                        .on_press(move |s: &mut State| remove_model(s, &owned)),
                )
        }
        (None, Some(_), _) => crate::segment_button(key("remove"), "Remove", false)
            .on_press(move |s: &mut State| remove_model(s, &owned)),
        (None, None, Some(_)) if !runs => {
            crate::segment_button(key("download"), "Download", false).disabled(true)
        }
        (None, None, Some(e)) => crate::segment_button(key("download"), "Download", false)
            .on_press(move |s: &mut State| download(s, e.clone())),
        (None, None, None) => el(),
    };
    // An installed subject model can be the default; the default shows lit.
    let default = (runs && installed.is_some_and(|m| m.manifest.kind == Kind::Subject)).then(|| {
        let on = default_model(s) == id;
        let owned = id.to_string();
        crate::segment_button(key("default"), "Default", on)
            .role("radio")
            .checked(on)
            .on_press(move |s: &mut State| set_default(s, &owned))
    });
    row()
        .key(format!("settings-ai-model-{id}"))
        .opacity(if runs { 1.0 } else { 0.45 })
        .w_full()
        .py(8.0)
        .gap(12.0)
        .center_y()
        .child(info)
        .children(default)
        .child(action)
}

/// The tool data AI mask bakes run with: the model store and the refinement setting.
/// `None` when the app has no model store.
pub(crate) fn mask_models(s: &State) -> Option<MaskModels> {
    let store = s.ai.store.clone()?;
    Some(MaskModels {
        runner: store,
        refine: s.settings.ai_refine,
    })
}

/// How many passes AI mask bakes run from now on (masks already baked keep theirs).
fn set_refine(s: &mut State, r: Refine) {
    s.settings.ai_refine = r;
    crate::settings::save(s);
    if let (Some(eng), Some(models)) = (&s.engine, mask_models(s)) {
        eng.set_tool_data(models);
    }
}

/// Makes model `id` the default ([`default_model`]).
fn set_default(s: &mut State, id: &str) {
    s.settings.default_model = Some(id.to_string());
    crate::settings::save(s);
}

// ── where a model runs ──────────────────────────────────────────────

/// Where model file `m` runs: the user's order and switches ([`Settings::ai_targets`]) of
/// the targets it can run on here, else its defaults ([`prism_ml::Manifest::targets`]).
///
/// [`Settings::ai_targets`]: crate::settings::Settings::ai_targets
pub(crate) fn targets(s: &State, m: &prism_ml::Manifest) -> Targets {
    resolve(s.settings.ai_targets.get(&m.file_key()), m.targets())
}

/// The `stored` targets that are among `defaults`, in their order, followed by the defaults
/// they lack; the defaults when there is nothing stored or it leaves no target on.
fn resolve(stored: Option<&Targets>, defaults: Targets) -> Targets {
    let Some(stored) = stored else {
        return defaults;
    };
    let mut out: Targets = Vec::new();
    for &(a, on) in stored.iter().chain(&defaults) {
        if defaults.iter().any(|d| d.0 == a) && !out.iter().any(|o| o.0 == a) {
            out.push((a, on));
        }
    }
    if out.iter().any(|t| t.1) {
        out
    } else {
        defaults
    }
}

/// The targets that are on, in order.
fn enabled(t: &Targets) -> Vec<Accelerator> {
    t.iter().filter_map(|&(a, on)| on.then_some(a)).collect()
}

/// Turns target `a` on or off; refuses to turn off the last one on. True when it changed.
fn toggle_target(t: &mut Targets, a: Accelerator) -> bool {
    let on_count = t.iter().filter(|x| x.1).count();
    match t.iter_mut().find(|x| x.0 == a) {
        Some(x) if !(x.1 && on_count == 1) => {
            x.1 = !x.1;
            true
        }
        _ => false,
    }
}

/// Moves target `from` to index `to`.
fn move_target(t: &mut Targets, from: usize, to: usize) {
    if from < t.len() && to < t.len() {
        let x = t.remove(from);
        t.insert(to, x);
    }
}

/// Changes and saves the targets of installed model `id` with `f`.
fn edit_targets(s: &mut State, id: &str, f: impl FnOnce(&mut Targets)) {
    let Some(m) = s.ai.installed_model(id).map(|m| m.manifest.clone()) else {
        return;
    };
    let mut t = targets(s, &m);
    f(&mut t);
    s.settings.ai_targets.insert(m.file_key(), t);
    crate::settings::save(s);
}

/// A target row's drag id: the reorder drag ([`crate::reorder_handle`]) tracks rows by
/// instance id, and target rows are not instances. These sit at the top of the id range,
/// which edits never reach, and only one list is dragged at a time.
fn target_drag_id(a: Accelerator) -> InstanceId {
    let n = Accelerator::ALL.iter().position(|x| *x == a).unwrap_or(0);
    InstanceId(u64::MAX - n as u64)
}

fn target_key(a: Accelerator) -> String {
    a.name().to_ascii_lowercase()
}

// ── layer cards ─────────────────────────────────────────────────────

/// Closes the card open over a layer's panel; true when one was open (Back).
pub(crate) fn close_dialog(s: &mut State) -> bool {
    s.ai.popup.take().is_some()
}

/// Sets layer `id`'s model or quality; the mask is made with them on its next Make mask.
fn choose(s: &mut State, id: InstanceId, model: Option<String>, quality: Option<ModelQuality>) {
    s.edit(Quality::Final, |rec| {
        if let Some(inst) = rec.find_mut(id) {
            if let Some(m) = &model {
                inst.params.set("model", ParamValue::Text(m.clone()));
            }
            if let Some(q) = quality {
                inst.params.set("quality", ParamValue::Enum(q.index()));
            }
        }
    });
}

/// The card open over a layer's panel, whichever it is ([`Popup`]).
pub(crate) fn popup(s: &State) -> Option<[El; 2]> {
    match s.ai.popup.as_ref()? {
        Popup::Models(id) => models_menu(s, *id),
        Popup::More(id, model) => model_menu(s, *id, model),
        Popup::InferOn(_, model) => targets_card(s, model),
        Popup::Settings(id) => settings_card(s, *id),
    }
}

/// A card in the style of the instance dropdown ([`crate::instance_menu`]): a section title
/// over `body`, which scrolls when it doesn't fit.
fn card(key: &str, title: String, body: El) -> [El; 2] {
    let t = tok::theme(true);
    let card = crate::takes_presses(col())
        .key(key.to_string())
        .role("dialog")
        .label(title.clone())
        .w_full()
        .max_w(420.0)
        .max_h(480.0)
        .padding(12.0)
        .gap(8.0)
        .radius(20.0)
        .fill(t.card)
        .border(1.0, t.card_border)
        .modal(true, |s: &mut State| {
            close_dialog(s);
        })
        .child(
            text(title)
                .font(type_::SECTION)
                .color(t.text_secondary)
                .px(4.0),
        )
        .child(
            col()
                .w_full()
                .shrink()
                .min_h(0.0)
                .child(body)
                .scroll(rune::ScrollSpec {
                    stick_bottom: false,
                }),
        );
    crate::modal_layers(key, 0.45, card, [0.0; 2])
}

fn note(s: &str) -> El {
    text(s.to_string())
        .font(type_::LABEL)
        .color(tok::theme(true).text_secondary)
        .px(4.0)
        .wrap()
}

/// Layer `id`'s model dropdown: the installed subject models in stack-row style. A row
/// switches the layer to its model (greyed out where this device can't run it); its "…"
/// opens the model's menu.
fn models_menu(s: &State, id: InstanceId) -> Option<[El; 2]> {
    let inst = s.find_instance(id)?;
    let t = tok::theme(true);
    let current = layer_model(s, inst);
    let default = default_model(s);
    let mut list = col()
        .key("ai-models-list")
        .w_full()
        .gap(crate::STACK_ROW_GAP)
        .role("radiogroup")
        .label("Models");
    let installed = s.ai.subject_models();
    if installed.is_empty() {
        list = list.child(note("No subject model is installed yet."));
    }
    for m in installed {
        let mid = m.manifest.id.clone();
        let name = m.manifest.name.clone();
        let is_current = mid == current;
        let runs = m.manifest.can_run();
        let is_default = mid == default;
        let mut option = row()
            .key(format!("ai-model-option-{mid}"))
            .grow(1.0)
            .min_w(0.0)
            .h(crate::STACK_ROW_H)
            .pl(8.0)
            .gap(8.0)
            .center_y()
            .radius(12.0)
            .role("radio")
            .checked(is_current)
            .child(crate::entry_name(name.clone(), runs).a11y_hidden())
            .children(is_default.then(|| {
                text("Default")
                    .font(type_::LABEL)
                    .color(t.text_secondary)
                    .pr(4.0)
                    .a11y_hidden()
            }));
        option = if runs {
            let chosen = mid.clone();
            option
                .hover(t.hover)
                .press(t.press)
                .label(if is_default {
                    format!("{name}, default")
                } else {
                    name.clone()
                })
                .on_press(move |s: &mut State| {
                    s.ai.popup = None;
                    if !is_current {
                        choose(s, id, Some(chosen.clone()), None);
                    }
                })
        } else {
            option
                .disabled(true)
                .opacity(0.45)
                .label(format!("{name}: {CANT_RUN}"))
        };
        let more = runs.then(|| {
            let mid = mid.clone();
            crate::entry_button(
                s,
                format!("ai-model-more-{mid}"),
                "ui:more",
                &format!("More for {name}"),
            )
            .has_popup(rune::HasPopup::Menu)
            .on_press(move |s: &mut State| s.ai.popup = Some(Popup::More(id, mid.clone())))
        });
        list = list.child(
            crate::entry_row(format!("ai-model-row-{mid}"), is_current)
                .child(option)
                .children(more),
        );
    }
    let body = col().w_full().gap(8.0).child(list).child(note(
        "More models can be downloaded in the Library's Settings.",
    ));
    Some(card("ai-models-menu", "Model".into(), body))
}

/// Model `model`'s "…" menu: Make default, and Infer on (where it runs).
fn model_menu(s: &State, layer: InstanceId, model: &str) -> Option<[El; 2]> {
    let m = s.ai.installed_model(model)?;
    let is_default = default_model(s) == model;
    let owned = model.to_string();
    let make_default = if is_default {
        crate::masks::menu_item(s, "ai-make-default", "ui:check", "Default model")
            .checked(true)
            .disabled(true)
            .opacity(0.45)
    } else {
        crate::masks::menu_item(s, "ai-make-default", "ui:check", "Make default").on_press(
            move |s: &mut State| {
                s.ai.popup = None;
                set_default(s, &owned);
            },
        )
    };
    let owned = model.to_string();
    let infer_on = crate::masks::menu_item(s, "ai-infer-on", "ui:settings", "Infer on")
        .has_popup(rune::HasPopup::Dialog)
        .on_press(move |s: &mut State| s.ai.popup = Some(Popup::InferOn(layer, owned.clone())));
    let body = col().w_full().gap(2.0).child(make_default).child(infer_on);
    Some(card("ai-model-menu", m.manifest.name.clone(), body))
}

/// Where model `model` runs: the targets its file can run on here, each with a switch, in
/// the order tried; a row's handle drags it to another place. The last one on can't be
/// turned off.
fn targets_card(s: &State, model: &str) -> Option<[El; 2]> {
    let m = s.ai.installed_model(model)?;
    let list = targets(s, &m.manifest);
    let n = list.len();
    let on_count = list.iter().filter(|t| t.1).count();
    let drag = s.stack_drag;
    let t = tok::theme(true);
    let mut rows = col()
        .key("ai-targets-list")
        .w_full()
        .gap(crate::STACK_ROW_GAP);
    for (i, &(a, on)) in list.iter().enumerate() {
        let did = target_drag_id(a);
        let key = target_key(a);
        let owned = model.to_string();
        let handle = crate::reorder_handle(
            drag,
            did,
            i,
            n.saturating_sub(1),
            crate::uniform_pitches(n),
            a.name(),
            move |s, to| edit_targets(s, &owned, |t| move_target(t, i, to)),
        );
        let switch = el()
            .key(format!("ai-target-switch-{key}"))
            .size(56.0, 48.0)
            .center()
            .role("switch")
            .label(format!("Infer on the {}", a.name()))
            .checked(on)
            .child(crate::widgets::switch_track(
                &format!("ai-target-track-{key}"),
                on,
            ));
        let owned = model.to_string();
        let switch = if on && on_count == 1 {
            // At least one target stays on.
            switch.disabled(true).opacity(0.45)
        } else {
            switch.on_press(move |s: &mut State| {
                edit_targets(s, &owned, |t| {
                    toggle_target(t, a);
                })
            })
        };
        let r = crate::entry_row(format!("ai-target-{key}"), false)
            .child(handle)
            .child(
                text(a.name())
                    .font(type_::BODY)
                    .color(t.text)
                    .grow(1.0)
                    .min_w(0.0),
            )
            .child(switch);
        rows = rows.child(crate::reorder_row(drag, did, i, n, r));
    }
    let body = col().w_full().gap(8.0).child(rows).child(note(
        "Tried top to bottom: when one fails, the next is used.",
    ));
    Some(card(
        "ai-targets",
        format!("{} · infer on", m.manifest.name),
        body,
    ))
}

/// The AI mask settings, opened beside layer `id`'s model dropdown: its sections in order
/// (Edge refinement; later ones go below it), then Quality for a model taking several
/// input sizes.
fn settings_card(s: &State, id: InstanceId) -> Option<[El; 2]> {
    let inst = s.find_instance(id)?;
    let t = tok::theme(true);
    let mut sections: Vec<El> = edge_refinement(s, "ai-refine").into();
    let current = layer_model(s, inst);
    if s.ai
        .installed_model(&current)
        .is_some_and(|m| m.manifest.has_quality())
    {
        let quality = ModelQuality::of(&inst.params);
        let buttons = ModelQuality::ALL
            .iter()
            .map(|&q| {
                let label = match q {
                    ModelQuality::Fast => "Fast",
                    ModelQuality::Balanced => "Balanced",
                    ModelQuality::Best => "Best",
                };
                crate::segment_button(format!("ai-quality-{}", q.index()), label, q == quality)
                    .on_press(move |s: &mut State| {
                        if q != quality {
                            choose(s, id, None, Some(q));
                        }
                    })
            })
            .collect();
        sections.push(text("Quality").font(type_::TITLE).color(t.text).pt(8.0));
        sections.push(crate::segmented_control(buttons));
    }
    let body = col().w_full().gap(4.0).px(4.0).children(sections);
    Some(card("ai-dialog", "Mask settings".into(), body))
}

/// Layer `id`'s model dropdown button (the model's name and a chevron) and, beside it, the
/// mask settings button.
fn model_picker(s: &State, id: InstanceId) -> El {
    let t = tok::theme(true);
    let model = s
        .find_instance(id)
        .map(|i| layer_model(s, i))
        .unwrap_or_default();
    let name = (s.ai.installed_model(&model))
        .map_or_else(|| "No model".to_string(), |m| m.manifest.name.clone());
    let open = s.ai.popup == Some(Popup::Models(id));
    let dropdown = row()
        .key(format!("ai-model-dropdown-{}", id.0))
        .h(MODEL_ROW_H)
        .min_w(0.0)
        .shrink()
        .pl(6.0)
        .pr(4.0)
        .gap(2.0)
        .center_y()
        .radius(12.0)
        .hover(t.hover)
        .press(t.press)
        .role("button")
        .has_popup(rune::HasPopup::Dialog)
        .expanded(open)
        .label(format!("Model: {name}"))
        .child(
            text(name)
                .font(type_::TITLE)
                .color(t.text)
                .min_w(0.0)
                .shrink()
                .nowrap()
                .a11y_hidden(),
        )
        .child(crate::icon(s, "ui:chevron", 18.0).a11y_hidden())
        .on_press(move |s: &mut State| {
            s.ai.popup = (!open).then_some(Popup::Models(id));
        });
    row()
        .key(format!("ai-picker-{}", id.0))
        .w_full()
        .h(MODEL_ROW_H)
        .gap(2.0)
        .center_y()
        .child(dropdown)
        .child(
            crate::panel_button(
                s,
                format!("ai-settings-{}", id.0),
                "ui:settings",
                "Mask settings",
            )
            .has_popup(rune::HasPopup::Dialog)
            .on_press(move |s: &mut State| s.ai.popup = Some(Popup::Settings(id))),
        )
}

// ── layer panel ─────────────────────────────────────────────────────

/// Why layer `id` has no mask, when it can't make one: no model, or its last run failed.
fn status_note(s: &State, id: InstanceId) -> Option<&'static str> {
    let model = s
        .find_instance(id)
        .map(|i| layer_model(s, i))
        .unwrap_or_default();
    if model.is_empty() {
        Some("No model: download one in Settings")
    } else if failed(s, id) {
        Some("Couldn't make the mask")
    } else {
        None
    }
}

fn failed(s: &State, id: InstanceId) -> bool {
    s.ai.errors.contains_key(&id) && !s.ai.baking.contains_key(&id)
}

/// What a Subject / Background layer's panel shows over its sliders: its model dropdown and
/// mask settings ([`model_picker`]), why it can't make a mask (no model, the last run's
/// error), and Make mask, which runs its model (for its first mask, and again after the
/// photo or its model changed).
pub(crate) fn layer_status(s: &State, id: InstanceId) -> El {
    let t = tok::theme(true);
    let mut c = col()
        .key(format!("ai-status-{}", id.0))
        .w_full()
        .py(STATUS_PAD)
        .child(model_picker(s, id));
    if let Some(note) = status_note(s, id) {
        c = c.child(
            row().w_full().h(NOTE_H).center_y().child(
                text(note.to_string())
                    .font(type_::LABEL)
                    .color(t.text_secondary)
                    .min_w(0.0)
                    .truncate(),
            ),
        );
    }
    if failed(s, id)
        && let Some(e) = s.ai.errors.get(&id)
    {
        c = c.child(
            el().w_full().h(ERROR_H).clip_soft(0.0).child(
                text(e.clone())
                    .key(format!("ai-error-{}", id.0))
                    .font(type_::LABEL)
                    .color(t.text_secondary)
                    .wrap(),
            ),
        );
    }
    let make =
        crate::value_entry::dialog_button(&format!("ai-make-{}", id.0), "Make mask", true).w_full();
    let make = if s.ai.baking.contains_key(&id) {
        make.disabled(true).opacity(0.45)
    } else {
        make.on_press(move |s: &mut State| bake(s, id))
    };
    c.child(make)
}

/// The height of [`layer_status`].
pub(crate) fn status_h(s: &State, id: InstanceId) -> f32 {
    let note = if status_note(s, id).is_some() {
        NOTE_H
    } else {
        0.0
    };
    let error = if failed(s, id) { ERROR_H } else { 0.0 };
    2.0 * STATUS_PAD + MODEL_ROW_H + note + error + MAKE_H
}

const STATUS_PAD: f32 = 6.0;
/// The model dropdown's row ([`model_picker`]).
const MODEL_ROW_H: f32 = 48.0;
/// A note's line, and room for three lines of a run's error.
const NOTE_H: f32 = 32.0;
const ERROR_H: f32 = 54.0;
/// Make mask's height ([`crate::value_entry::dialog_button`]).
const MAKE_H: f32 = 48.0;

// ── progress dialog ─────────────────────────────────────────────────

/// Cancels the run the progress dialog shows; true when there was one (Back).
pub(crate) fn cancel_run(s: &mut State) -> bool {
    let Some(run) = s.ai.run.take() else {
        return false;
    };
    // Its answer (Cancelled) is dropped when it lands: the layer is no longer waiting.
    s.ai.baking.remove(&run.layer);
    if let Some(store) = &s.ai.store {
        store.cancel(&run.token);
    }
    true
}

/// The progress dialog over a running model: Prism's spinner, how far it is (against the
/// model's last run here; the first run has no estimate), and Cancel.
pub(crate) fn run_dialog(s: &State) -> Option<[El; 2]> {
    let run = s.ai.run.as_ref()?;
    let t = tok::theme(true);
    let name =
        (s.ai.installed_model(&run.model)).map_or(run.model.clone(), |m| m.manifest.name.clone());
    let elapsed = (s.clock - run.started).max(0.0) as f32;
    let progress = run
        .expected
        .filter(|e| *e > 0.0)
        .map(|e| (elapsed / e).min(0.99));
    let detail = match (progress, run.expected) {
        (Some(p), Some(e)) if p < 0.99 => {
            format!("{name} · about {:.0} s left", (e - elapsed).max(1.0))
        }
        (Some(_), _) => format!("{name} · almost done"),
        _ => format!("{name} · timing this device"),
    };
    let mut card = col()
        .key("ai-run-dialog")
        .role("dialog")
        .label("Making the mask")
        .w_full()
        .max_w(320.0)
        .padding(20.0)
        .gap(12.0)
        .items_center()
        .radius(24.0)
        .fill(t.card)
        .border(1.0, t.card_border)
        // The scrim does not cancel: a stray tap should not throw away a long run.
        .modal(true, |_: &mut State| {})
        .child(crate::spinner::prism_spinner(
            "ai-run-spinner",
            112.0,
            t.card,
        ))
        .child(
            text("Making the mask")
                .font(type_::TITLE)
                .color(t.text)
                .role("heading"),
        )
        .child(
            text(detail)
                .key("ai-run-detail")
                .font(type_::LABEL)
                .color(t.text_secondary),
        );
    if let Some(p) = progress {
        let accent = tok::accent(0, true);
        card = card.child(
            row()
                .key("ai-run-progress")
                .role("progressbar")
                .label(format!("{:.0}%", p * 100.0))
                .w_full()
                .h(6.0)
                .radius(3.0)
                .clip_soft(0.0)
                .fill(t.control_off)
                .child(el().h_full().grow(p.max(0.001)).radius(3.0).fill(accent))
                .child(el().h_full().grow((1.0 - p).max(0.001))),
        );
    }
    card = card.child(
        crate::value_entry::dialog_button("ai-run-cancel", "Cancel", false).on_press(
            |s: &mut State| {
                cancel_run(s);
            },
        ),
    );
    Some(crate::modal_layers("ai-run", 0.55, card, [0.0; 2]))
}

// ── which-model dialog ──────────────────────────────────────────────

/// A new Subject / Background layer of type `ty`: asks which model it uses (when Settings
/// says to and a model is installed), else makes it with the default model.
/// `join` says how it joins the selected mask; it starts a new mask when `None`.
pub(crate) fn ask_model(
    s: &mut State,
    ty: crate::masks::LayerType,
    join: Option<prism_core::edit::Combine>,
) {
    let model = default_model(s);
    if !s.settings.ask_model || s.ai.subject_models().is_empty() {
        crate::masks::add_ai_layer(s, ty, join, model);
        return;
    }
    s.ai.choice = Some(Choice {
        ty,
        join,
        model,
        dont_ask: false,
    });
}

/// Closes the which-model dialog without a layer; true when it was open (Back).
pub(crate) fn cancel_choice(s: &mut State) -> bool {
    s.ai.choice.take().is_some()
}

/// The which-model dialog's Add: makes the layer with the chosen model, and with "Don't ask
/// again", stops asking.
fn confirm_choice(s: &mut State) {
    let Some(c) = s.ai.choice.take() else { return };
    if c.dont_ask {
        s.settings.ask_model = false;
        crate::settings::save(s);
    }
    crate::masks::add_ai_layer(s, c.ty, c.join, c.model);
}

/// The which-model dialog, while open: the installed subject models (the default chosen
/// first), "Don't ask again", Cancel and Add.
pub(crate) fn choice_dialog(s: &State) -> Option<[El; 2]> {
    let c = s.ai.choice.as_ref()?;
    let t = tok::theme(true);
    let accent = tok::accent(0, true);
    let title = format!("{}: which model?", c.ty.name);
    let mut models = col().w_full().gap(4.0);
    for m in s.ai.subject_models() {
        let id = m.manifest.id.clone();
        let on = id == c.model;
        models = models.child(
            model_button(format!("ai-choice-{id}"), &m.manifest, on).on_press(
                move |s: &mut State| {
                    if let Some(c) = &mut s.ai.choice {
                        c.model = id.clone();
                    }
                }),
        );
    }
    let box_ = el()
        .size(22.0, 22.0)
        .radius(6.0)
        .center()
        .fill(if c.dont_ask {
            accent
        } else {
            rune::Color::TRANSPARENT
        })
        .border(2.0, if c.dont_ask { accent } else { t.text_secondary })
        .children(c.dont_ask.then(|| crate::icon(s, "ui:check", 16.0)))
        .a11y_hidden();
    let checkbox = row()
        .key("ai-choice-dont-ask")
        .h(48.0)
        .px(4.0)
        .gap(12.0)
        .center_y()
        .radius(12.0)
        .hover(t.hover)
        .press(t.press)
        .role("checkbox")
        .checked(c.dont_ask)
        .label("Don't ask again")
        .child(box_)
        .child(
            text("Don't ask again")
                .font(type_::BODY)
                .color(t.text)
                .a11y_hidden(),
        )
        .on_press(|s: &mut State| {
            if let Some(c) = &mut s.ai.choice {
                c.dont_ask = !c.dont_ask;
            }
        });
    let card = col()
        .key("ai-choice-dialog")
        .role("dialog")
        .label(title.clone())
        .w_full()
        .max_w(360.0)
        .padding(20.0)
        .gap(12.0)
        .radius(20.0)
        .fill(t.card)
        .border(1.0, t.card_border)
        .modal(true, |s: &mut State| {
            cancel_choice(s);
        })
        .child(text(title).font(type_::TITLE).color(t.text).role("heading"))
        .child(models)
        .child(checkbox)
        .child(
            text("Without asking, new masks use the default model, set in Settings.")
                .font(type_::LABEL)
                .color(t.text_secondary)
                .wrap(),
        )
        .child(
            row()
                .w_full()
                .gap(8.0)
                .justify_end()
                .child(
                    crate::value_entry::dialog_button("ai-choice-cancel", "Cancel", false)
                        .on_press(|s: &mut State| {
                            cancel_choice(s);
                        }),
                )
                .child(
                    crate::value_entry::dialog_button("ai-choice-add", "Add", true)
                        .default_button()
                        .on_press(confirm_choice),
                ),
        );
    Some(crate::modal_layers("ai-choice", 0.45, card, [0.0; 2]))
}

#[cfg(test)]
#[path = "ai_masks_tests.rs"]
mod tests;
