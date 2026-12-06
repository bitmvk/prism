//! AI masks in the editor: the installed models ([`prism_ml::ModelStore`], handed to the
//! engine as the runner of `builtin.mask.subject`), Settings' AI models section (the remote
//! catalog, downloads, removal), and Subject / Background layers: their bake on a worker
//! thread (when added, and Redo mask), and their settings dialog (model and quality).
//!
//! A bake reads a copy of the record and its answer is written back as one undo step, so
//! the photo stays editable while a model runs. The mask is frozen until the user asks for
//! a new one: nothing below it changing reruns the model.

use crate::jobs::Jobs;
use crate::{State, ToastKind, tok, type_};
use prism_core::edit::InstanceId;
use crate::Quality;
use prism_core::params::ParamValue;
use prism_core::tool::Blob;
use prism_ml::{Catalog, CatalogEntry, Installed, Kind, ModelStore};
use prism_tools::ai_mask::{self, Quality as ModelQuality};
pub(crate) use prism_tools::ai_mask::SUBJECT;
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
    /// The layer whose settings dialog is open.
    pub(crate) dialog: Option<InstanceId>,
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
            dialog: None,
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
    chosen.filter(|id| ai.installed_model(id).is_some())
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

/// Runs layer `id`'s model ([`layer_model`]) on a worker thread; its mask replaces the
/// layer's when it lands (one undo step, which also keeps the model it ran). A bake already
/// queued for the layer is replaced.
pub(crate) fn bake(s: &mut State, id: InstanceId) {
    let (Some(eng), Some(mut rec)) = (s.engine.clone(), s.rec.clone()) else {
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
    let open_gen = s.open_gen.load(Ordering::SeqCst);
    let open_gens = s.open_gen.clone();
    s.ai.next_seq += 1;
    let seq = s.ai.next_seq;
    s.ai.baking.insert(id, seq);
    s.ai.errors.remove(&id);
    s.ai.bakes.push_back(
        format!("bake-{}", id.0),
        Box::new(move || {
            // Another photo opened while this waited: its record is gone.
            let blobs = if open_gens.load(Ordering::SeqCst) != open_gen {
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
                s.show_toast(format!("Couldn't find the subject: {e}"), ToastKind::Error);
                continue;
            }
        };
        if s.ai.baking.get(&b.layer) != Some(&b.seq) {
            continue;
        }
        s.ai.baking.remove(&b.layer);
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
                s.show_toast(format!("Couldn't find the subject: {e}"), ToastKind::Error);
                s.ai.errors.insert(b.layer, e);
            }
        }
    }
    // A closed layer's settings dialog goes with it (undo, deletion).
    if s.ai.dialog.is_some_and(|id| s.find_instance(id).is_none()) {
        s.ai.dialog = None;
        changed = true;
    }
    if let Some(r) = s.ai.catalog_req.take() {
        s.ai.catalog = match r {
            Ok(c) => CatalogState::Loaded(c),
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
            Err(e) => s.show_toast(format!("Couldn't download the model: {e}"), ToastKind::Error),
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
                (progress.lock().unwrap_or_else(|p| p.into_inner())).insert(key.clone(), (done, total));
                let step = if total > 0 { done * 100 / total } else { done >> 20 };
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
            text("Subject and Background masks run a model on this device. Download the models you want to use; they stay on the device and work offline. New masks use the Default model; a mask can pick another in its settings.")
                .font(type_::LABEL)
                .color(t.text_secondary)
                .wrap(),
        );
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

fn model_row(s: &State, id: &str, entry: Option<CatalogEntry>, installed: Option<&Installed>) -> El {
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
    let mut info = col()
        .grow(1.0)
        .min_w(0.0)
        .gap(2.0)
        .child(text(m.name.clone()).font(type_::TITLE).color(t.text).truncate())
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
    let key = |what: &str| format!("settings-ai-{what}-{id}");
    let owned = id.to_string();
    let action = match (s.ai.download_progress(id), installed, entry) {
        (Some(p), _, _) => {
            let pct = p.map_or("…".to_string(), |p| format!("{:.0}%", p * 100.0));
            crate::segment_button(key("cancel"), &format!("Cancel {pct}"), true)
                .on_press(move |s: &mut State| cancel_download(s, &owned))
        }
        (None, Some(_), _) => crate::segment_button(key("remove"), "Remove", false)
            .on_press(move |s: &mut State| remove_model(s, &owned)),
        (None, None, Some(e)) => crate::segment_button(key("download"), "Download", false)
            .on_press(move |s: &mut State| download(s, e.clone())),
        (None, None, None) => el(),
    };
    // An installed subject model can be the default; the default shows lit.
    let default = (installed.is_some_and(|m| m.manifest.kind == Kind::Subject)).then(|| {
        let on = default_model(s) == id;
        let owned = id.to_string();
        crate::segment_button(key("default"), "Default", on)
            .role("radio")
            .checked(on)
            .on_press(move |s: &mut State| set_default(s, &owned))
    });
    row()
        .key(format!("settings-ai-model-{id}"))
        .w_full()
        .py(8.0)
        .gap(12.0)
        .center_y()
        .child(info)
        .children(default)
        .child(action)
}

/// Makes model `id` the default ([`default_model`]).
fn set_default(s: &mut State, id: &str) {
    s.settings.default_model = Some(id.to_string());
    crate::settings::save(s);
}

// ── layer settings dialog ───────────────────────────────────────────

/// Opens layer `id`'s settings dialog.
pub(crate) fn open_dialog(s: &mut State, id: InstanceId) {
    s.ai.dialog = Some(id);
}

/// Closes the settings dialog; true when it was open (Back).
pub(crate) fn close_dialog(s: &mut State) -> bool {
    s.ai.dialog.take().is_some()
}

/// Sets layer `id`'s model or quality and runs it again.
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
    bake(s, id);
}

/// The open settings dialog of a Subject / Background layer: its model (one of the
/// installed subject models) and, for a model taking several input
/// sizes, its quality.
pub(crate) fn dialog(s: &State) -> Option<[El; 2]> {
    let id = s.ai.dialog?;
    let inst = s.find_instance(id)?;
    let t = tok::theme(true);
    let current = layer_model(s, inst);
    let quality = ModelQuality::of(&inst.params);
    let mut models = col().w_full().gap(4.0);
    let installed = s.ai.subject_models();
    if installed.is_empty() {
        models = models.child(
            text("No subject model is installed yet.")
                .font(type_::LABEL)
                .color(t.text_secondary)
                .wrap(),
        );
    }
    for m in &installed {
        let mid = m.manifest.id.clone();
        let on = mid == current;
        models = models.child(
            crate::segment_button(format!("ai-model-{mid}"), &m.manifest.name, on)
                .w_full()
                .role("radio")
                .checked(on)
                .on_press(move |s: &mut State| {
                    if !on {
                        choose(s, id, Some(mid.clone()), None);
                    }
                }),
        );
    }
    let mut card = col()
        .key("ai-dialog")
        .role("dialog")
        .label("Mask settings")
        .w_full()
        .max_w(crate::masks::MENU_W)
        .padding(16.0)
        .gap(10.0)
        .radius(20.0)
        .fill(t.card)
        .border(1.0, t.card_border)
        .modal(true, |s: &mut State| {
            close_dialog(s);
        })
        .child(text("Mask settings").font(type_::SECTION).color(t.text_secondary))
        .child(text("Model").font(type_::TITLE).color(t.text))
        .child(models)
        .child(
            text("More models can be downloaded in the Library's Settings.")
                .font(type_::LABEL)
                .color(t.text_secondary)
                .wrap(),
        );
    let has_quality = s
        .ai
        .installed_model(&current)
        .is_some_and(|m| m.manifest.has_quality());
    if has_quality {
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
        card = card
            .child(text("Quality").font(type_::TITLE).color(t.text))
            .child(crate::segmented_control(buttons));
    }
    card = card.child(
        row().w_full().justify_end().child(
            crate::value_entry::dialog_button("ai-dialog-done", "Done", true).on_press(
                |s: &mut State| {
                    close_dialog(s);
                },
            ),
        ),
    );
    Some(crate::modal_layers("ai-dialog", 0.45, card, [0.0; 2]))
}

// ── layer panel ─────────────────────────────────────────────────────

/// The row a Subject / Background layer's panel shows over its sliders: what the mask is
/// doing (finding the subject, waiting for a model) and Redo mask.
pub(crate) fn layer_status(s: &State, id: InstanceId) -> El {
    let t = tok::theme(true);
    let busy = s.ai.baking.contains_key(&id);
    let inst = s.find_instance(id);
    let baked = inst.is_some_and(|i| {
        matches!(i.params.0.get("bitmap"), Some(ParamValue::Blob(Some(_))))
    });
    let model = inst.map(|i| layer_model(s, i)).unwrap_or_default();
    let error = s.ai.errors.get(&id).filter(|_| !busy);
    let note = if busy {
        "Finding the subject…"
    } else if model.is_empty() {
        "No model: download one in Settings"
    } else if error.is_some() {
        "Couldn't find the subject"
    } else if !baked {
        "Not found yet"
    } else {
        ""
    };
    let redo = crate::segment_button(format!("ai-redo-{}", id.0), "Redo mask", false);
    let redo = if busy {
        redo.disabled(true).opacity(0.45)
    } else {
        redo.on_press(move |s: &mut State| bake(s, id))
    };
    let status = row()
        .w_full()
        .h(STATUS_H)
        .gap(8.0)
        .center_y()
        .child(
            text(note.to_string())
                .font(type_::LABEL)
                .color(t.text_secondary)
                .grow(1.0)
                .min_w(0.0)
                .truncate(),
        )
        .child(redo);
    let mut c = col().key(format!("ai-status-{}", id.0)).w_full().child(status);
    if let Some(e) = error {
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
    c
}

/// The height of the status row and, after a failed run, its error.
pub(crate) fn status_h(s: &State, id: InstanceId) -> f32 {
    let failed = s.ai.errors.contains_key(&id) && !s.ai.baking.contains_key(&id);
    STATUS_H + if failed { ERROR_H } else { 0.0 }
}

/// Room for three lines of a run's error.
const ERROR_H: f32 = 54.0;

/// The status row's height.
pub(crate) const STATUS_H: f32 = 44.0;

#[cfg(test)]
#[path = "ai_masks_tests.rs"]
mod tests;
