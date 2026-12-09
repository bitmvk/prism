//! AI masks in the editor: the installed models ([`prism_ml::ModelStore`], handed to the
//! engine as the runner of `builtin.mask.subject`), Settings' AI masks page (the remote
//! catalog, downloads, removal, the default model, edge refinement), and Subject / Background layers: a new
//! one takes the default model ([`default_model`]), which its model dropdown changes (each
//! model's "…" menu makes it the default or sets where it runs, [`Popup`]); its mask
//! settings, its Make mask button, and the progress dialog of its run (a worker thread;
//! Cancel stops the model mid-run).
//!
//! A run reads a copy of the record and its answer is written back as one undo step. The
//! mask is frozen until the user makes it again: nothing below it changing reruns the model.

use crate::Quality;
use crate::jobs::Jobs;
use crate::settings::Targets;
use crate::settings_ui::radio_row;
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
    if let Some(file) = matting.then(|| matting_choice(s)).flatten() {
        timing += &format!("+matting:{file}");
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

// ── Settings page ───────────────────────────────────────────────────

fn megabytes(bytes: u64) -> String {
    format!("{:.0} MB", bytes as f64 / 1e6)
}

/// The edge refinement choices: the setting, its label and its rows' key suffix.
const REFINES: [(Refine, &str, &str); 4] = [
    (Refine::Off, "Off", "off"),
    (Refine::TwoPass, "2 passes", "two-pass"),
    (Refine::Matting, "Matting", "matting"),
    (Refine::TwoPassMatting, "2 passes + matting", "two-pass-matting"),
];

/// What edge refinement does, under its title.
const REFINE_ABOUT: &str = "2 passes runs the model a second time on the area around the subject, for finer edges. It takes about twice as long. Matting refines the edge (hair, fur) with a matting model, downloaded below; it takes longer still. Applies to new masks and Redo mask.";

/// What the matting model setting does, under its title.
const MATTING_ABOUT: &str = "The model that mats the edge; each one's description is with its download below. One whose tiles are larger than the photo gives way to one that fits.";

fn refine_label(r: Refine) -> &'static str {
    REFINES.iter().find(|x| x.0 == r).map_or("Off", |x| x.1)
}

/// The name of installed model `id`, or `id` itself.
fn model_name(s: &State, id: &str) -> String {
    s.ai
        .installed_model(id)
        .map_or_else(|| id.to_string(), |m| m.manifest.name.clone())
}

/// The installed subject models this device runs: the ones a mask can default to.
fn default_candidates(s: &State) -> Vec<&Installed> {
    (s.ai.subject_models().into_iter())
        .filter(|m| m.manifest.can_run())
        .collect()
}

/// The AI masks category's summary on the Settings list: the default model and edge
/// refinement, or that no model is downloaded.
pub(crate) fn settings_summary(s: &State) -> String {
    let default = default_model(s);
    if default.is_empty() {
        return "No models downloaded".into();
    }
    format!(
        "{} · Edge refinement: {}",
        model_name(s, &default),
        refine_label(s.settings.ai_refine).to_lowercase()
    )
}

/// Settings' AI masks page: how masks are made (edge refinement, the matting file while
/// matting is on, the default model), then every catalog model (and any installed one the
/// catalog no longer lists) with Download, Cancel, Update or Remove, then the performance
/// test ([`crate::ai_bench::section`]).
pub(crate) fn settings_page(s: &State) -> Vec<El> {
    use crate::settings_ui::{Tone, action_row, choice_row, group, note, section};
    let mut out = vec![note(
        "Subject and Background masks run a model on this device. Download the models you want to use; they stay on the device and work offline.",
    )];
    let mut masks = vec![choice_row(
        "settings-ai-refine",
        "Edge refinement",
        refine_label(s.settings.ai_refine),
        refine_choices,
    )];
    if s.settings.ai_refine.matting() && !matting_files(s).is_empty() {
        let name = matting_choice(s).map(|id| model_name(s, &id)).unwrap_or_default();
        masks.push(choice_row("settings-ai-matting", "Matting model", name, matting_choices));
    }
    if !default_candidates(s).is_empty() {
        let name = model_name(s, &default_model(s));
        masks.push(choice_row("settings-ai-default", "Default model", name, default_choices));
    }
    out.push(section("Masks"));
    out.push(group(masks));
    out.push(note(
        "New masks use the default model; a mask can pick another from its model menu.",
    ));

    out.push(section("Models"));
    if s.ai.store.is_none() {
        out.push(note("Models can't be kept on this device."));
    } else {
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
        let mut rows: Vec<El> = (ids.iter())
            .filter_map(|id| {
                let entry = catalog.iter().find(|e| &e.manifest.id == id).cloned();
                model_row(s, id, entry, s.ai.installed_model(id))
            })
            .collect();
        let status = match &s.ai.catalog {
            CatalogState::NotLoaded => Some(("Show available models", None, true)),
            CatalogState::Loading => Some(("Loading the list of models…", None, false)),
            CatalogState::Failed(e) => Some((
                "Couldn't load the list of models",
                Some(format!("{e}. Tap to try again.")),
                true,
            )),
            CatalogState::Loaded(_) => None,
        };
        if let Some((label, detail, active)) = status {
            let press: Option<crate::settings_ui::Press> = if active {
                Some(std::rc::Rc::new(|s: &mut State, _: &mut rune::Tx| load_catalog(s)))
            } else {
                None
            };
            rows.push(action_row("settings-ai-catalog", label, detail, Tone::Plain, press));
        }
        if !rows.is_empty() {
            out.push(group(rows));
        }
    }
    out.extend(crate::ai_bench::section(s));
    out
}

/// Settings' edge refinement dialog, rows keyed `settings-ai-refine-{off,two-pass,...}`.
fn refine_choices(s: &State) -> crate::settings_ui::Choices {
    crate::settings_ui::Choices {
        title: "Edge refinement",
        message: Some(REFINE_ABOUT.into()),
        key: "settings-ai-refine",
        options: (REFINES.into_iter())
            .map(|(r, label, k)| {
                crate::settings_ui::Choice::new(
                    format!("settings-ai-refine-{k}"),
                    label,
                    s.settings.ai_refine == r,
                    move |s| set_refine(s, r),
                )
            })
            .collect(),
        extra: Vec::new(),
        ok: None,
    }
}

/// Settings' matting model dialog: the installed matting files this device runs, keyed
/// `settings-ai-matting-{id}`, the one bakes run marked.
fn matting_choices(s: &State) -> crate::settings_ui::Choices {
    let chosen = matting_choice(s);
    crate::settings_ui::Choices {
        title: "Matting model",
        message: Some(MATTING_ABOUT.into()),
        key: "settings-ai-matting",
        options: (matting_files(s).into_iter())
            .map(|m| {
                let id = m.manifest.id.clone();
                let on = chosen.as_deref() == Some(id.as_str());
                crate::settings_ui::Choice::new(
                    format!("settings-ai-matting-{id}"),
                    m.manifest.name.clone(),
                    on,
                    move |s| set_matting(s, &id),
                )
            })
            .collect(),
        extra: Vec::new(),
        ok: None,
    }
}

/// Settings' default model dialog: the installed subject models this device runs, keyed
/// `settings-ai-default-{id}`.
fn default_choices(s: &State) -> crate::settings_ui::Choices {
    let current = default_model(s);
    crate::settings_ui::Choices {
        title: "Default model",
        message: Some("The model new Subject and Background masks use.".into()),
        key: "settings-ai-default",
        options: (default_candidates(s).into_iter())
            .map(|m| {
                let id = m.manifest.id.clone();
                crate::settings_ui::Choice::new(
                    format!("settings-ai-default-{id}"),
                    m.manifest.name.clone(),
                    current == id,
                    move |s| set_default(s, &id),
                )
            })
            .collect(),
        extra: Vec::new(),
        ok: None,
    }
}

/// The Edge refinement setting of a layer's mask settings card: its title, its explanation,
/// then a radio list, one row per choice, keyed `{key}-off`, `{key}-two-pass`,
/// `{key}-matting` and `{key}-two-pass-matting`. A list, not a segmented control: the four
/// labels don't fit one row on a phone.
fn edge_refinement(s: &State, key: &str) -> [El; 3] {
    let t = tok::theme(true);
    let rows = REFINES.into_iter().map(|(r, label, k)| {
        radio_row(format!("{key}-{k}"), label, None, s.settings.ai_refine == r)
            .on_press(move |s: &mut State| set_refine(s, r))
    });
    [
        text("Edge refinement")
            .font(type_::TITLE)
            .color(t.text)
            .pt(8.0),
        text(REFINE_ABOUT)
            .font(type_::LABEL)
            .color(t.text_secondary)
            .wrap(),
        col()
            .key(format!("{key}-list"))
            .w_full()
            .role("radiogroup")
            .label("Edge refinement")
            .children(rows),
    ]
}

/// The Matting model setting of a layer's mask settings card, while edge refinement mats
/// and a matting file is installed: its title, its explanation, then a radio list of the
/// installed matting files this device runs, keyed `{key}-{id}`, the one bakes run marked
/// ([`matting_choice`]).
fn matting_model(s: &State, key: &str) -> Option<[El; 3]> {
    let t = tok::theme(true);
    let files = matting_files(s);
    if !s.settings.ai_refine.matting() || files.is_empty() {
        return None;
    }
    let chosen = matting_choice(s);
    let rows = files.into_iter().map(|m| {
        let id = m.manifest.id.clone();
        let on = chosen.as_deref() == Some(id.as_str());
        radio_row(format!("{key}-{id}"), &m.manifest.name, None, on)
            .on_press(move |s: &mut State| set_matting(s, &id))
    });
    Some([
        text("Matting model")
            .font(type_::TITLE)
            .color(t.text)
            .pt(8.0),
        text(MATTING_ABOUT)
            .font(type_::LABEL)
            .color(t.text_secondary)
            .wrap(),
        col()
            .key(format!("{key}-list"))
            .w_full()
            .role("radiogroup")
            .label("Matting model")
            .children(rows),
    ])
}

/// Why a model shows greyed out: an 8-bit file on a phone whose NPU can't run it.
const CANT_RUN: &str = "This phone's NPU can't run this model.";

/// A model's row on Settings' AI masks page, keyed `settings-ai-model-{id}`: its name, size,
/// licence and whether it is installed, its description, and at the end Download, Cancel
/// (while downloading), or Remove (with Update when the catalog has another file for it).
/// `None` without a manifest.
fn model_row(
    s: &State,
    id: &str,
    entry: Option<CatalogEntry>,
    installed: Option<&Installed>,
) -> Option<El> {
    use crate::settings_ui::{Tone, row_button};
    let t = tok::theme(true);
    let m = installed
        .map(|m| m.manifest.clone())
        .or_else(|| entry.as_ref().map(|e| e.manifest.clone()))?;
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
                .font(rune::TextStyle::new(16.0, 500.0))
                .color(t.text)
                .wrap(),
        )
        .child(
            text(detail.join(" · "))
                .font(rune::TextStyle::new(13.5, 400.0))
                .color(t.text_secondary)
                .wrap(),
        );
    let notes = [
        (!m.description.is_empty()).then(|| m.description.clone()),
        (!runs).then(|| CANT_RUN.to_string()),
    ];
    for line in notes.into_iter().flatten() {
        info = info.child(
            text(line)
                .font(type_::LABEL)
                .color(t.text_secondary)
                .wrap(),
        );
    }
    let key = |what: &str| format!("settings-ai-{what}-{id}");
    let owned = id.to_string();
    let remove = |owned: String| {
        row_button(key("remove"), "Remove", Some(Tone::Danger))
            .on_press(move |s: &mut State| remove_model(s, &owned))
    };
    let action = match (s.ai.download_progress(id), installed, entry) {
        (Some(p), _, _) => {
            let pct = p.map_or("…".to_string(), |p| format!("{:.0}%", p * 100.0));
            row_button(key("cancel"), &format!("Cancel {pct}"), None)
                .on_press(move |s: &mut State| cancel_download(s, &owned))
        }
        // The catalog has another file for it (this device's format, a newer build):
        // Update downloads it over the installed one.
        (None, Some(i), Some(e))
            if i.bytes != e.bytes || i.manifest.format != e.manifest.format =>
        {
            col()
                .gap(8.0)
                .items_end()
                .child(
                    row_button(key("update"), "Update", Some(Tone::Plain))
                        .on_press(move |s: &mut State| download(s, e.clone())),
                )
                .child(remove(owned))
        }
        (None, Some(_), _) => remove(owned),
        (None, None, Some(_)) if !runs => {
            row_button(key("download"), "Download", Some(Tone::Plain))
                .disabled(true)
                .opacity(0.5)
        }
        (None, None, Some(e)) => row_button(key("download"), "Download", Some(Tone::Plain))
            .on_press(move |s: &mut State| download(s, e.clone())),
        (None, None, None) => el(),
    };
    Some(
        row()
            .key(format!("settings-ai-model-{id}"))
            .opacity(if runs { 1.0 } else { 0.45 })
            .w_full()
            .min_h(56.0)
            .px(16.0)
            .py(12.0)
            .gap(16.0)
            .center_y()
            .child(info)
            .child(action),
    )
}

/// The tool data AI mask bakes run with: the model store, the refinement setting and the
/// chosen matting file. `None` when the app has no model store.
pub(crate) fn mask_models(s: &State) -> Option<MaskModels> {
    let store = s.ai.store.clone()?;
    Some(MaskModels {
        runner: store,
        refine: s.settings.ai_refine,
        matting: s.settings.ai_matting.clone(),
        subject: s.settings.default_model.clone(),
    })
}

/// The installed matting files this device runs, in the store's order (GPU files before
/// NPU ones of the same tile size, as [`prism_ml::ModelStore`]'s runner lists them).
fn matting_files(s: &State) -> Vec<&Installed> {
    let mut files: Vec<&Installed> = (s.ai.installed.iter())
        .filter(|m| m.manifest.kind == Kind::Matting && m.manifest.can_run())
        .collect();
    files.sort_by_key(|m| m.manifest.runs_on != prism_ml::RunsOn::Gpu);
    files
}

/// The matting file bakes run on a photo its tiles fit: the chosen one while it is
/// installed, else the default ([`ai_mask::matting_for`]: the largest tiles). `None`
/// without a matting file.
pub(crate) fn matting_choice(s: &State) -> Option<String> {
    let models: Vec<ai_mask::MattingModel> = (matting_files(s).into_iter())
        .map(|m| ai_mask::MattingModel {
            id: m.manifest.id.clone(),
            tile: m.manifest.input.sizes[0],
        })
        .collect();
    let any = prism_core::geom::Size::new(u32::MAX, u32::MAX);
    ai_mask::matting_for(&models, s.settings.ai_matting.as_deref(), any).map(|m| m.id.clone())
}

/// Makes matting file `id` the one bakes run from now on (masks already baked keep theirs).
fn set_matting(s: &mut State, id: &str) {
    s.settings.ai_matting = Some(id.to_string());
    crate::settings::save(s);
    if let (Some(eng), Some(models)) = (&s.engine, mask_models(s)) {
        eng.set_tool_data(models);
    }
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
    // Luau bakes run it too (`prism.ml.subject`).
    if let (Some(eng), Some(models)) = (&s.engine, mask_models(s)) {
        eng.set_tool_data(models);
    }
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
    sections.extend(matting_model(s, "ai-matting").into_iter().flatten());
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

#[cfg(test)]
#[path = "ai_masks_tests.rs"]
mod tests;
