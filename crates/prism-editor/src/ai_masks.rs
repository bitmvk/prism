use crate::DialogTone;
use crate::UiIcon;
use crate::Unavailable;
use crate::document::Change;
use crate::jobs::Jobs;
use crate::settings::Refine;
use crate::settings::Targets;
use crate::settings_ui::radio_row;
use crate::{ButtonFeel, IntoButton};
use crate::{State, ToastKind, tok, type_};
use crate::{choose_in_record, report_refusal_of};
use prism_core::edit::InstanceId;
use prism_core::host::{MlSettings, ModelId};
use prism_core::params::ParamValue;
use prism_ml::{Accelerator, Catalog, CatalogEntry, Installed, Kind, ModelStore};
pub(crate) use prism_tools::ai_mask::SUBJECT;
use prism_tools::ai_mask::{self, MaskModels, Quality as ModelQuality};
use rune::{El, col, el, row, text};
use std::collections::HashMap;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};

const MODELS_DIR: &str = "models";

#[derive(Clone, Debug, Default)]
pub(crate) enum CatalogState {
    #[default]
    NotLoaded,
    Loading,
    Loaded(Catalog),
    Failed(String),
}

pub(crate) struct Run {
    pub(crate) layer: InstanceId,
    seq: u64,
    model: ModelId,
    pace: crate::spinner::Pace,
}

#[derive(Clone, Debug, PartialEq)]
pub(crate) enum Popup {
    Models(InstanceId),
    More(InstanceId, ModelId),
    InferOn(InstanceId, ModelId),
    Settings(InstanceId),
}

impl Popup {
    fn layer(&self) -> InstanceId {
        match self {
            Self::Models(id) | Self::More(id, _) | Self::InferOn(id, _) | Self::Settings(id) => *id,
        }
    }

    fn anchor(&self) -> crate::dropdown::Anchor {
        match self {
            Self::Models(id) | Self::More(id, _) | Self::InferOn(id, _) => {
                crate::dropdown::Anchor::below_start(keys::ai_model_dropdown(*id))
            }
            Self::Settings(id) => crate::dropdown::Anchor::below_end(keys::ai_settings(*id)),
        }
    }

    fn picks_a_model_for(&self, layer: InstanceId) -> bool {
        matches!(self, Self::Models(id) | Self::More(id, _) | Self::InferOn(id, _) if *id == layer)
    }
}

struct Back {
    to: &'static str,
    popup: Popup,
}

pub(crate) type Download = Result<(), prism_ml::InstallError>;

const SECS_TO_WAKE_THE_APP_AND_SHOW_ITS_LAST_SMOOTH_FRAME: f32 = 0.03;

fn wait_out_the_spinners_smooth_stop_before_the_gpu_stalls_drawing() {
    let secs =
        crate::spinner::SMOOTH_STOP_SECS + SECS_TO_WAKE_THE_APP_AND_SHOW_ITS_LAST_SMOOTH_FRAME;
    std::thread::sleep(std::time::Duration::from_secs_f32(secs));
}

pub(crate) struct AiMasks {
    pub(crate) store: Option<Arc<ModelStore>>,
    installed: Vec<Installed>,
    models: Option<MaskModels>,
    catalog_req: crate::jobs::Background<Result<Catalog, String>>,
    pub(crate) catalog: CatalogState,
    downloads: Jobs<ModelId, Download>,
    progress: Arc<Mutex<HashMap<ModelId, (u64, u64)>>>,
    cancels: HashMap<ModelId, Arc<AtomicBool>>,
    pub(crate) run: Option<Run>,
    pub(crate) popup: Option<Popup>,
    gpu_handoff: Arc<AtomicBool>,
    wake: crate::jobs::AppWake,
}

impl AiMasks {
    pub(crate) fn in_flight(&self) -> bool {
        self.catalog_req.in_flight() || self.downloads.busy()
    }

    pub(crate) fn new(app_dir: Option<&std::path::Path>, wake: &crate::jobs::AppWake) -> Self {
        let gpu_handoff = Arc::new(AtomicBool::new(false));
        let store = app_dir.map(|d| {
            let store = Arc::new(ModelStore::new(d.join(MODELS_DIR)));
            let wake_on_gpu = wake.clone();
            let handoff = gpu_handoff.clone();
            store.set_before_gpu_inference(Some(Arc::new(move || {
                if handoff.swap(false, Ordering::AcqRel) {
                    wake_on_gpu.wake();
                    wait_out_the_spinners_smooth_stop_before_the_gpu_stalls_drawing();
                }
            })));
            store
        });
        let installed = store.as_ref().map(|s| s.installed()).unwrap_or_default();
        Self {
            models: store.clone().map(|store| MaskModels::new(store)),
            store,
            installed,
            catalog_req: wake.background(),
            catalog: CatalogState::default(),
            downloads: wake.pool("prism-model-download", 1),
            progress: Arc::default(),
            cancels: HashMap::new(),
            run: None,
            popup: None,
            gpu_handoff,
            wake: wake.clone(),
        }
    }

    pub(crate) fn subject_models(&self) -> Vec<&Installed> {
        (self.installed.iter())
            .filter(|m| m.manifest.kind == Kind::Subject)
            .collect()
    }

    fn has_matting(&self) -> bool {
        (self.installed.iter()).any(|m| m.manifest.kind == Kind::Matting && m.manifest.can_run())
    }

    fn installed_model(&self, id: &ModelId) -> Option<&Installed> {
        self.installed.iter().find(|m| m.manifest.id == *id)
    }

    pub(crate) fn download_progress(&self, id: &ModelId) -> Option<Option<f32>> {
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

pub(crate) fn default_model(s: &State) -> Option<ModelId> {
    let ai = &s.ai;
    let chosen = s.settings.default_model.as_ref();
    chosen
        .filter(|id| ai.installed_model(id).is_some())
        .cloned()
        .or_else(|| ai.subject_models().first().map(|m| m.manifest.id.clone()))
}

fn layer_model(s: &State, inst: &prism_core::edit::Instance) -> Option<ModelId> {
    let own = ai_mask::model_of(inst.params()).filter(|own| s.ai.installed_model(own).is_some());
    own.or_else(|| default_model(s))
}

pub(crate) fn bake(s: &mut State, id: InstanceId) {
    let Some(store) = s.ai.store.clone() else {
        return;
    };
    let Some(inst) = s.session.doc.find_committed(id) else {
        return;
    };
    let Some(model) = layer_model(s, inst) else {
        s.toast_what_happened(
            "Download a subject model in Settings first",
            ToastKind::Error,
        );
        return;
    };
    let matting =
        s.ai.installed
            .iter()
            .filter(|m| m.manifest.kind == prism_ml::Kind::Matting);
    for m in s.ai.installed_model(&model).into_iter().chain(matting) {
        store.set_targets(m.manifest.file(), enabled(&targets(s, &m.manifest)));
    }
    let refine = s.settings.ai_refine;
    let matting = refine.matting() && s.ai.has_matting();
    if refine.matting() && !matting {
        s.toast_what_happened(
            "No matting model is installed: making the mask without matting. Download one in Settings",
            ToastKind::Info,
        );
    }
    let matting_model = matting.then(|| matting_choice(s)).flatten();
    let timing = crate::bakes::BakeTiming::Mask {
        model: model.clone(),
        two_pass: refine.two_pass(),
        matting: matting_model,
    };
    let ask = crate::bakes::Ask {
        timing,
        params_to_set: vec![(
            param_path!("model").clone(),
            ai_mask::model_param(Some(&model)),
        )],
        own_undo_step: true,
        failure_toast_prefix: Some("Couldn't make the mask"),
    };
    if let Some(seq) = crate::bakes::start(s, id, ask) {
        s.ai.gpu_handoff.store(true, Ordering::Release);
        s.ai.run = Some(Run {
            layer: id,
            seq,
            model,
            pace: crate::spinner::Pace::default(),
        });
    }
}

fn advance_the_run_spinner(s: &mut State, clock: f64, tx: &mut rune::Tx) -> bool {
    let gpu_in_use = s.ai.store.as_ref().is_some_and(|store| store.gpu_in_use());
    pace_the_run_spinner_by(s, gpu_in_use, clock, tx)
}

fn pace_the_run_spinner_by(s: &mut State, gpu_in_use: bool, clock: f64, tx: &mut rune::Tx) -> bool {
    let Some(run) = s.ai.run.as_mut() else {
        return false;
    };
    let Some(req) = (s.bakes.running.get(&run.layer)).filter(|q| q.seq == run.seq) else {
        return false;
    };
    run.pace.advance(gpu_in_use, clock - req.started_clock, tx)
}

pub(crate) fn poll(s: &mut State, clock: f64, tx: &mut rune::Tx) -> crate::needs::Needs {
    let mut changed = advance_the_run_spinner(s, clock, tx);
    if (s.ai.run.as_ref())
        .is_some_and(|r| (s.bakes.running.get(&r.layer)).is_none_or(|q| q.seq != r.seq))
    {
        s.ai.gpu_handoff.store(false, Ordering::Release);
        s.ai.run = None;
        changed = true;
    }
    if (s.ai.popup.as_ref()).is_some_and(|p| s.find_instance(p.layer()).is_none()) {
        s.ai.popup = None;
        changed = true;
    }
    if let Some(r) = s.ai.catalog_req.take() {
        s.ai.catalog = match r {
            Ok(c) => {
                if s.ai.store.as_ref().is_some_and(|st| st.adopt(&c.models)) {
                    replace_the_installed_models(s);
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
            Ok(Ok(())) => replace_the_installed_models(s),
            Ok(Err(e)) if matches!(e.cause(), prism_ml::MlError::Cancelled) => {}
            Ok(Err(e)) => {
                s.toast_what_happened(
                    format!("Couldn't download the model: {e}"),
                    ToastKind::Error,
                );
                if e.removed_the_installed_model() {
                    replace_the_installed_models(s);
                }
            }
            Err(panicked) => {
                s.toast_what_happened(
                    format!("Couldn't download the model: {panicked}"),
                    ToastKind::Error,
                );
                replace_the_installed_models(s);
            }
        }
        changed = true;
    }
    if !s.ai.cancels.is_empty() {
        changed = true;
    }
    crate::needs::Needs::rebuild_if(changed)
}

pub(crate) fn load_catalog(s: &mut State) {
    s.ai.catalog = CatalogState::Loading;
    s.ai.catalog_req.request(|| {
        crate::guard(
            || Catalog::fetch(prism_ml::CATALOG_URL).map_err(|e| e.to_string()),
            |e| e,
        )
    });
}

fn download(s: &mut State, entry: CatalogEntry) {
    let Some(store) = s.ai.store.clone() else {
        s.toast_what_happened("Models can't be kept on this device", ToastKind::Error);
        return;
    };
    let id = entry.manifest.id.clone();
    let cancel = Arc::new(AtomicBool::new(false));
    s.ai.cancels.insert(id.clone(), cancel.clone());
    let progress = s.ai.progress.clone();
    let wake = s.ai.wake.clone();
    let key = id.clone();
    s.ai.downloads.push_back(
        id.clone(),
        Box::new(move || {
            let last_redrawn_percent = std::sync::atomic::AtomicU64::new(u64::MAX);
            let report = |done: u64, total: u64| {
                (progress.lock().unwrap_or_else(|p| p.into_inner()))
                    .insert(key.clone(), (done, total));
                let percent_or_mib = (done * 100).checked_div(total).unwrap_or(done >> 20);
                if last_redrawn_percent.swap(percent_or_mib, Ordering::Relaxed) != percent_or_mib {
                    wake.wake();
                }
            };
            Ok(store.install(&entry, &report, &cancel))
        }),
    );
}

fn cancel_download(s: &mut State, id: &ModelId) {
    if let Some(c) = s.ai.cancels.get(id) {
        prism_ml::cancel_now(c);
    }
}

fn remove_model(s: &mut State, id: &ModelId) {
    let Some(store) = s.ai.store.clone() else {
        return;
    };
    if s.ai.installed_model(id).is_none() {
        return;
    }
    if let Err(e) = store.remove(id) {
        s.toast_what_happened(format!("Couldn't remove the model: {e}"), ToastKind::Error);
    }
    replace_the_installed_models(s);
}

fn megabytes(bytes: u64) -> String {
    format!("{:.0} MB", bytes as f64 / 1e6)
}

const REFINES: [(Refine, &str, &str); 4] = [
    (Refine::Off, "Off", "off"),
    (Refine::TwoPass, "2 passes", "two-pass"),
    (Refine::Matting, "Matting", "matting"),
    (
        Refine::TwoPassMatting,
        "2 passes + matting",
        "two-pass-matting",
    ),
];

const REFINE_ABOUT: &str = "2 passes runs the model a second time on the area around the subject, for finer edges. It takes about twice as long. Matting refines the edge (hair, fur) with a matting model, downloaded below; it takes longer still. Applies to new masks and Redo mask.";

const MATTING_ABOUT: &str = "The model that mats the edge; each one's description is with its download below. One whose tiles are larger than the photo gives way to one that fits.";

fn refine_label(r: Refine) -> &'static str {
    REFINES.iter().find(|x| x.0 == r).map_or("Off", |x| x.1)
}

fn model_name(s: &State, id: &ModelId) -> String {
    s.ai.installed_model(id)
        .map_or_else(|| id.to_string(), |m| m.manifest.name.clone())
}

fn default_candidates(s: &State) -> Vec<&Installed> {
    (s.ai.subject_models().into_iter())
        .filter(|m| m.manifest.can_run())
        .collect()
}

pub(crate) fn settings_summary(s: &State) -> String {
    let Some(default) = default_model(s) else {
        return "No models downloaded".into();
    };
    format!(
        "{} · Edge refinement: {}",
        model_name(s, &default),
        refine_label(s.settings.ai_refine).to_lowercase()
    )
}

pub(crate) fn settings_page(s: &State) -> Vec<El> {
    use crate::settings_ui::{Tone, action_row, choice_row, group, lede, note, section};
    let mut out = vec![lede(
        s,
        "Subject and Background masks run a model on this device. Download the models you want to use; they stay on the device and work offline.",
    )];
    let mut masks =
        vec![EdgeChoice::refine(s).settings_row(s, |s| EdgeChoice::refine(s).settings_dialog())];
    if let Some(matting) = EdgeChoice::matting_if_offered(s) {
        masks.push(matting.settings_row(s, |s| EdgeChoice::matting(s).settings_dialog()));
    }
    if let Some(default) = default_model(s).filter(|_| !default_candidates(s).is_empty()) {
        let name = model_name(s, &default);
        masks.push(choice_row(
            s,
            crate::ai_masks::keys::SETTINGS_AI_DEFAULT,
            "Default model",
            name,
            default_choices,
        ));
    }
    out.push(section(s, "Masks"));
    out.push(group(s, masks));
    out.push(note(
        s,
        "New masks use the default model; a mask can pick another from its model menu.",
    ));

    out.push(section(s, "Models"));
    if s.ai.store.is_none() {
        out.push(note(s, "Models can't be kept on this device."));
    } else {
        let catalog: Vec<CatalogEntry> = match &s.ai.catalog {
            CatalogState::Loaded(c) => c.models.clone(),
            _ => Vec::new(),
        };
        let mut ids: Vec<ModelId> = catalog.iter().map(|e| e.manifest.id.clone()).collect();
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
                Some(std::rc::Rc::new(|s: &mut State, _: &mut rune::Tx| {
                    load_catalog(s)
                }))
            } else {
                None
            };
            rows.push(action_row(
                s,
                "settings-ai-catalog",
                label,
                detail,
                Tone::Plain,
                press,
            ));
        }
        if !rows.is_empty() {
            out.push(group(s, rows));
        }
    }
    out.extend(crate::ai_bench::section(s));
    out
}

fn default_choices(s: &State) -> crate::settings_ui::Choices {
    let current = default_model(s);
    crate::settings_ui::Choices {
        title: "Default model",
        message: Some("The model new Subject and Background masks use.".into()),
        key: crate::ai_masks::keys::SETTINGS_AI_DEFAULT,
        options: (default_candidates(s).into_iter())
            .map(|m| {
                let id = m.manifest.id.clone();
                crate::settings_ui::Choice::new(
                    keys::settings_ai_default(&id),
                    m.manifest.name.clone(),
                    current.as_ref() == Some(&id),
                    move |s| set_default(s, &id),
                )
            })
            .collect(),
        extra: Vec::new(),
        ok: None,
        back: None,
    }
}

#[derive(Clone)]
enum EdgePick {
    Refine(Refine),
    Matting(ModelId),
}

impl EdgePick {
    fn apply(&self, s: &mut State) {
        match self {
            EdgePick::Refine(r) => set_refine(s, *r),
            EdgePick::Matting(id) => set_matting(s, id),
        }
    }
}

struct EdgeOption {
    key: String,
    label: String,
    on: bool,
    pick: EdgePick,
}

struct EdgeChoice {
    title: &'static str,
    about: &'static str,
    settings_key: &'static str,
    card_key: &'static str,
    options: Vec<EdgeOption>,
}

impl EdgeChoice {
    fn refine(s: &State) -> Self {
        let options = (REFINES.into_iter())
            .map(|(r, label, k)| EdgeOption {
                key: k.into(),
                label: label.into(),
                on: s.settings.ai_refine == r,
                pick: EdgePick::Refine(r),
            })
            .collect();
        Self {
            title: "Edge refinement",
            about: REFINE_ABOUT,
            settings_key: "settings-ai-refine",
            card_key: "ai-refine",
            options,
        }
    }

    fn matting_if_offered(s: &State) -> Option<Self> {
        let offered = s.settings.ai_refine.matting()
            && !prism_ml::matting_files_gpu_ones_first(&s.ai.installed).is_empty();
        offered.then(|| Self::matting(s))
    }

    fn matting(s: &State) -> Self {
        let files = prism_ml::matting_files_gpu_ones_first(&s.ai.installed);
        let chosen = matting_choice(s);
        let options = (files.into_iter())
            .map(|m| {
                let id = m.manifest.id.clone();
                let on = chosen.as_ref() == Some(&id);
                EdgeOption {
                    key: id.to_string(),
                    label: m.manifest.name.clone(),
                    on,
                    pick: EdgePick::Matting(id),
                }
            })
            .collect();
        Self {
            title: "Matting model",
            about: MATTING_ABOUT,
            settings_key: "settings-ai-matting",
            card_key: "ai-matting",
            options,
        }
    }

    fn chosen_label(&self) -> String {
        self.options
            .iter()
            .find(|o| o.on)
            .map(|o| o.label.clone())
            .unwrap_or_default()
    }

    fn settings_row(&self, s: &State, build: fn(&State) -> crate::settings_ui::Choices) -> El {
        crate::settings_ui::choice_row(s, self.settings_key, self.title, self.chosen_label(), build)
    }

    fn settings_dialog(self) -> crate::settings_ui::Choices {
        let key = self.settings_key;
        crate::settings_ui::Choices {
            title: self.title,
            message: Some(self.about.into()),
            key,
            options: (self.options.into_iter())
                .map(|o| {
                    crate::settings_ui::Choice::new(
                        format!("{key}-{}", o.key),
                        o.label,
                        o.on,
                        move |s| o.pick.apply(s),
                    )
                })
                .collect(),
            extra: Vec::new(),
            ok: None,
            back: None,
        }
    }

    fn dropdown_section(self, s: &State) -> [El; 3] {
        let key = self.card_key;
        let rows = self.options.into_iter().map(|o| {
            let pick = o.pick;
            crate::dropdown::option(s, format!("{key}-{}", o.key), &o.label, None, None, o.on)
                .on_press(move |s: &mut State| pick.apply(s))
        });
        [
            crate::dropdown::heading(self.title),
            crate::dropdown::message(self.about),
            col()
                .key(crate::settings_ui::keys::list(key))
                .w_full()
                .role("radiogroup")
                .label(self.title)
                .children(rows),
        ]
    }

    fn card_section(self, look: crate::Look) -> [El; 3] {
        let t = tok::theme(true);
        let key = self.card_key;
        let rows = self.options.into_iter().map(|o| {
            let pick = o.pick;
            radio_row(look, format!("{key}-{}", o.key), &o.label, None, o.on)
                .on_press(move |s: &mut State| pick.apply(s))
        });
        [
            text(self.title).font(type_::TITLE).color(t.text).pt(8.0),
            text(self.about)
                .font(type_::LABEL)
                .color(t.text_secondary)
                .wrap(),
            col()
                .key(crate::settings_ui::keys::list(key))
                .w_full()
                .role("radiogroup")
                .label(self.title)
                .children(rows),
        ]
    }
}

const CANT_RUN: &str = "This phone's NPU can't run this model.";

fn model_row(
    s: &State,
    id: &ModelId,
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
        info = info.child(text(line).font(type_::LABEL).color(t.text_secondary).wrap());
    }
    let owned = id.clone();
    let remove = |owned: ModelId| {
        row_button(
            s,
            keys::settings_ai_remove(id),
            "Remove",
            Some(Tone::Danger),
        )
        .on_press(move |s: &mut State| remove_model(s, &owned))
    };
    let action = match (s.ai.download_progress(id), installed, entry) {
        (Some(p), _, _) => {
            let pct = p.map_or("…".to_string(), |p| format!("{:.0}%", p * 100.0));
            row_button(
                s,
                keys::settings_ai_cancel(id),
                &format!("Cancel {pct}"),
                None,
            )
            .on_press(move |s: &mut State| cancel_download(s, &owned))
        }
        (None, Some(i), Some(e))
            if i.bytes != e.bytes || i.manifest.format != e.manifest.format =>
        {
            col()
                .gap(8.0)
                .items_end()
                .child(
                    row_button(s, keys::settings_ai_update(id), "Update", Some(Tone::Plain))
                        .on_press(move |s: &mut State| download(s, e.clone())),
                )
                .child(remove(owned))
        }
        (None, Some(_), _) => remove(owned),
        (None, None, Some(_)) if !runs => row_button(
            s,
            keys::settings_ai_download(id),
            "Download",
            Some(Tone::Plain),
        )
        .disabled(true),
        (None, None, Some(e)) => row_button(
            s,
            keys::settings_ai_download(id),
            "Download",
            Some(Tone::Plain),
        )
        .on_press(move |s: &mut State| download(s, e.clone())),
        (None, None, None) => unreachable!(
            "a model row is built only for a model that is installed or in the catalog, as its manifest above shows"
        ),
    };
    Some(
        row()
            .key(format!("settings-ai-model-{id}"))
            .shown_unavailable(!runs)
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

fn ml_settings(s: &State) -> MlSettings {
    MlSettings {
        subject_model: s.settings.default_model.clone(),
        second_pass: s.settings.ai_refine.two_pass(),
        matting: s.settings.ai_refine.matting(),
        matting_model: s.settings.ai_matting.clone(),
    }
}

pub(crate) fn replace_the_installed_models(s: &mut State) {
    s.ai.installed = (s.ai.store.as_ref())
        .map(|store| store.installed())
        .unwrap_or_default();
    let listed = prism_ml::mask_models_in(&s.ai.installed);
    s.ai.models =
        s.ai.store
            .clone()
            .map(|store| MaskModels::listed(store, listed));
    if let Some(models) = the_installed_models_as_chosen(s) {
        hand_the_engine(s, models);
    }
}

fn give_the_engine_a_changed_choice_of_models(s: &mut State) {
    let Some(models) = the_installed_models_as_chosen(s) else {
        return;
    };
    if s.engine
        .get()
        .is_some_and(|eng| the_engine_runs_the_same_choice_of_models(eng, &*models))
    {
        return;
    }
    hand_the_engine(s, models);
}

fn the_installed_models_as_chosen(s: &State) -> Option<std::sync::Arc<MaskModels>> {
    let models = s.ai.models.as_ref()?;
    Some(std::sync::Arc::new(
        models.clone().with_settings(ml_settings(s)),
    ))
}

fn hand_the_engine(s: &mut State, models: std::sync::Arc<MaskModels>) {
    s.change_the_engines_host_data(|_, eng, key| eng.set_ml(Some(models), key), |_| {});
}

fn the_engine_runs_the_same_choice_of_models(
    eng: &prism_core::Engine,
    models: &dyn prism_core::host::Ml,
) -> bool {
    let host_data = eng.host_data();
    let Some(given) = host_data.ml() else {
        return false;
    };
    given.settings() == models.settings()
        && prism_core::host::MlKind::ALL
            .into_iter()
            .all(|kind| given.models(kind) == models.models(kind))
}

fn change_ml_settings(s: &mut State, change: impl FnOnce(&mut crate::settings::Settings)) {
    change(&mut s.settings);
    crate::settings::save(s);
    give_the_engine_a_changed_choice_of_models(s);
}

pub(crate) fn matting_choice(s: &State) -> Option<ModelId> {
    let models: Vec<ai_mask::MattingModel> =
        (prism_ml::matting_files_gpu_ones_first(&s.ai.installed).into_iter())
            .map(|m| ai_mask::MattingModel {
                id: m.manifest.id.clone(),
                tile: m.manifest.input.sizes[0],
            })
            .collect();
    let any = prism_core::geom::Size::new(u32::MAX, u32::MAX);
    ai_mask::matting_for(&models, s.settings.ai_matting.as_ref(), any).map(|m| m.id.clone())
}

fn set_matting(s: &mut State, id: &ModelId) {
    change_ml_settings(s, |settings| settings.ai_matting = Some(id.clone()));
}

fn set_refine(s: &mut State, r: Refine) {
    change_ml_settings(s, |settings| settings.ai_refine = r);
}

fn set_default(s: &mut State, id: &ModelId) {
    change_ml_settings(s, |settings| settings.default_model = Some(id.clone()));
}

pub(crate) fn targets(s: &State, m: &prism_ml::Manifest) -> Targets {
    resolve(s.settings.ai_targets.get(&m.file()), m.targets())
}

fn resolve(stored: Option<&Targets>, defaults: Targets) -> Targets {
    let Some(stored) = stored else {
        return defaults;
    };
    let mut out: Targets = Vec::new();
    for &t in stored.iter().chain(&defaults) {
        let a = t.accelerator;
        if defaults.iter().any(|d| d.accelerator == a) && !out.iter().any(|o| o.accelerator == a) {
            out.push(t);
        }
    }
    if out.iter().any(|t| t.on) {
        out
    } else {
        defaults
    }
}

fn enabled(t: &Targets) -> Vec<Accelerator> {
    t.iter()
        .filter_map(|t| t.on.then_some(t.accelerator))
        .collect()
}

fn toggle_target(t: &mut Targets, a: Accelerator) -> bool {
    let on_count = t.iter().filter(|x| x.on).count();
    match t.iter_mut().find(|x| x.accelerator == a) {
        Some(x) if !(x.on && on_count == 1) => {
            x.on = !x.on;
            true
        }
        _ => false,
    }
}

fn move_target(t: &mut Targets, from: usize, to: usize) {
    if from < t.len() && to < t.len() {
        let x = t.remove(from);
        t.insert(to, x);
    }
}

fn edit_targets(s: &mut State, id: &ModelId, f: impl FnOnce(&mut Targets)) {
    let Some(m) = s.ai.installed_model(id).map(|m| m.manifest.clone()) else {
        return;
    };
    let mut t = targets(s, &m);
    f(&mut t);
    s.settings.ai_targets.insert(m.file(), t);
    crate::settings::save(s);
}

fn target_key(a: Accelerator) -> String {
    a.name().to_ascii_lowercase()
}

pub(crate) fn close_dialog(s: &mut State) -> bool {
    s.ai.popup.take().is_some()
}

fn choose(s: &mut State, id: InstanceId, model: Option<ModelId>, quality: Option<ModelQuality>) {
    let Some(eng) = s.engine.cloned() else { return };
    let choices = [
        model.map(|m| (param_path!("model"), ai_mask::model_param(Some(&m)))),
        quality.map(|q| (param_path!("quality"), ParamValue::Enum(q.key().into()))),
    ];
    let mut chosen = Ok(());
    s.apply(Change::COMPLETED, |rec| {
        chosen = (choices.into_iter().flatten())
            .try_for_each(|(path, v)| choose_in_record(&eng, rec, id, path, v));
    });
    report_refusal_of(s, id, chosen, crate::Progress::Completed);
}

pub(crate) fn popup(s: &State, avoid: crate::layers::Avoid) -> Option<[El; 2]> {
    let popup = s.ai.popup.as_ref()?;
    let surface = Surface { popup, avoid };
    match popup {
        Popup::Models(id) => models_menu(s, *id, surface),
        Popup::More(id, model) => model_menu(s, *id, model, surface),
        Popup::InferOn(id, model) => targets_card(s, *id, model, surface),
        Popup::Settings(id) => settings_card(s, *id, surface),
    }
}

#[derive(Clone, Copy)]
struct Surface<'p> {
    popup: &'p Popup,
    avoid: crate::layers::Avoid,
}

fn close_the_popup(s: &mut State) {
    close_dialog(s);
}

fn card(s: &State, key: &str, title: String, back: Option<Back>, body: El, on: Surface) -> [El; 2] {
    if !crate::dropdown::opens_anchored(s) {
        let card =
            crate::value_entry::popup_card(s, key, title.clone(), title, close_the_popup, body);
        return crate::modal_layers(crate::Look::of(s), key, crate::Scrim::Sheet, card, on.avoid);
    }
    let back = back.map(|b| {
        let popup = b.popup;
        crate::dropdown::back_button(s, key, b.to)
            .on_press(move |s: &mut State| s.ai.popup = Some(popup.clone()))
    });
    let the_list_under_its_own_button = matches!(on.popup, Popup::Models(_));
    let body = col()
        .w_full()
        .children(
            (!the_list_under_its_own_button).then(|| crate::dropdown::title_bar(key, &title, back)),
        )
        .child(body);
    crate::dropdown::layer(crate::dropdown::card(
        key,
        title,
        on.popup.anchor(),
        close_the_popup,
        body,
    ))
}

fn note(s: &str) -> El {
    text(s.to_string())
        .font(type_::LABEL)
        .color(tok::theme(true).text_secondary)
        .px(4.0)
        .wrap()
}

fn models_menu(s: &State, id: InstanceId, on: Surface) -> Option<[El; 2]> {
    if crate::dropdown::opens_anchored(s) {
        return models_dropdown(s, id, on);
    }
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
        let is_current = current.as_ref() == Some(&mid);
        let runs = m.manifest.can_run();
        let is_default = default.as_ref() == Some(&mid);
        let mut option = row()
            .key(keys::ai_model_option(&mid))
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
            option.unavailable().label(format!("{name}: {CANT_RUN}"))
        };
        let more = runs.then(|| {
            let mid = mid.clone();
            crate::entry_button(
                s,
                keys::ai_model_more(&mid),
                UiIcon::More,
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
    Some(card(s, "ai-models-menu", "Model".into(), None, body, on))
}

fn models_dropdown(s: &State, id: InstanceId, on: Surface) -> Option<[El; 2]> {
    use crate::dropdown;
    let inst = s.find_instance(id)?;
    let current = layer_model(s, inst);
    let default = default_model(s);
    let mut list = col()
        .key("ai-models-list")
        .w_full()
        .role("radiogroup")
        .label("Models");
    let installed = s.ai.subject_models();
    if installed.is_empty() {
        list = list.child(dropdown::message("No subject model is installed yet."));
    }
    for m in installed {
        let mid = m.manifest.id.clone();
        let name = m.manifest.name.clone();
        let is_current = current.as_ref() == Some(&mid);
        let runs = m.manifest.can_run();
        let is_default = default.as_ref() == Some(&mid);
        let option = dropdown::row_body(keys::ai_model_option(&mid))
            .role("radio")
            .checked(is_current)
            .child(dropdown::row_name(name.clone(), runs))
            .children(is_default.then(|| dropdown::badge("Default")))
            .child(dropdown::mark(s, is_current));
        let option = if runs {
            let chosen = mid.clone();
            option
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
            option.unavailable().label(format!("{name}: {CANT_RUN}"))
        };
        let more = runs.then(|| {
            let mid = mid.clone();
            dropdown::icon_button(
                s,
                keys::ai_model_more(&mid),
                UiIcon::More,
                &format!("More for {name}"),
            )
            .has_popup(rune::HasPopup::Menu)
            .on_press(move |s: &mut State| s.ai.popup = Some(Popup::More(id, mid.clone())))
        });
        list = list.child(
            dropdown::row_shell(format!("ai-model-row-{mid}"), is_current)
                .child(option)
                .children(more),
        );
    }
    let body = col()
        .w_full()
        .child(list)
        .child(dropdown::separator())
        .child(dropdown::message(
            "More models can be downloaded in the Library's Settings.",
        ));
    Some(card(s, "ai-models-menu", "Model".into(), None, body, on))
}

fn dropdown_item(s: &State, key: &str, icon_id: UiIcon, label: &str) -> El {
    crate::dropdown::row_body(key.to_string())
        .role("menuitem")
        .label(label)
        .child(crate::icon(s, icon_id, 14.0).a11y_hidden())
        .child(crate::dropdown::row_name(label.to_string(), true))
}

fn model_menu(s: &State, layer: InstanceId, model: &ModelId, on: Surface) -> Option<[El; 2]> {
    let m = s.ai.installed_model(model)?;
    let is_default = default_model(s).as_ref() == Some(model);
    let item = if crate::dropdown::opens_anchored(s) {
        dropdown_item
    } else {
        |s: &State, key: &str, icon_id: UiIcon, label: &str| {
            crate::masks::menu_item(s, key, icon_id, label)
        }
    };
    let owned = model.clone();
    let make_default = if is_default {
        item(s, "ai-make-default", UiIcon::Check, "Default model")
            .checked(true)
            .unavailable()
    } else {
        item(s, "ai-make-default", UiIcon::Check, "Make default").on_press(move |s: &mut State| {
            s.ai.popup = None;
            set_default(s, &owned);
        })
    };
    let owned = model.clone();
    let infer_on = item(s, "ai-infer-on", UiIcon::Settings, "Infer on")
        .has_popup(rune::HasPopup::Dialog)
        .on_press(move |s: &mut State| s.ai.popup = Some(Popup::InferOn(layer, owned.clone())));
    let body = col().w_full().gap(2.0).child(make_default).child(infer_on);
    let back = Back {
        to: "models",
        popup: Popup::Models(layer),
    };
    Some(card(
        s,
        "ai-model-menu",
        m.manifest.name.clone(),
        Some(back),
        body,
        on,
    ))
}

fn targets_card(s: &State, layer: InstanceId, model: &ModelId, on: Surface) -> Option<[El; 2]> {
    let m = s.ai.installed_model(model)?;
    let list = targets(s, &m.manifest);
    let n = list.len();
    let on_count = list.iter().filter(|t| t.on).count();
    let drag = s.session.drags.stack;
    let t = tok::theme(true);
    let mut rows = col()
        .key("ai-targets-list")
        .w_full()
        .gap(crate::STACK_ROW_GAP);
    for (i, &prism_ml::Target { accelerator: a, on }) in list.iter().enumerate() {
        let did = crate::DragRow::AiTarget(a);
        let key = target_key(a);
        let owned = model.clone();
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
        let owned = model.clone();
        let last_target_on = on && on_count == 1;
        let switch = if last_target_on {
            switch.unavailable()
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
    let back = Back {
        to: "the model's menu",
        popup: Popup::More(layer, model.clone()),
    };
    Some(card(
        s,
        "ai-targets",
        format!("{} · infer on", m.manifest.name),
        Some(back),
        body,
        on,
    ))
}

fn settings_card(s: &State, id: InstanceId, on: Surface) -> Option<[El; 2]> {
    let inst = s.find_instance(id)?;
    let t = tok::theme(true);
    let drops_down = crate::dropdown::opens_anchored(s);
    let section = |c: EdgeChoice| {
        if drops_down {
            c.dropdown_section(s)
        } else {
            c.card_section(crate::Look::of(s))
        }
    };
    let mut sections: Vec<El> = section(EdgeChoice::refine(s)).into();
    sections.extend(
        EdgeChoice::matting_if_offered(s)
            .into_iter()
            .flat_map(section),
    );
    let current = layer_model(s, inst);
    if (current.as_ref().and_then(|m| s.ai.installed_model(m)))
        .is_some_and(|m| m.manifest.has_quality())
    {
        let quality = ModelQuality::of(inst.params());
        let buttons = ModelQuality::ALL
            .iter()
            .map(|&q| {
                let label = match q {
                    ModelQuality::Fast => "Fast",
                    ModelQuality::Balanced => "Balanced",
                    ModelQuality::Best => "Best",
                };
                crate::segment_button(format!("ai-quality-{}", q as usize), label, q == quality)
                    .on_press(move |s: &mut State| {
                        if q != quality {
                            choose(s, id, None, Some(q));
                        }
                    })
            })
            .collect();
        sections.push(if drops_down {
            crate::dropdown::heading("Quality")
        } else {
            text("Quality").font(type_::TITLE).color(t.text).pt(8.0)
        });
        sections.push(crate::segmented_control(buttons));
    }
    let body = if drops_down {
        col().w_full().gap(2.0).pb(4.0).children(sections)
    } else {
        col().w_full().gap(4.0).px(4.0).children(sections)
    };
    Some(card(s, "ai-dialog", "Mask settings".into(), None, body, on))
}

fn model_picker(s: &State, id: InstanceId) -> El {
    let t = tok::theme(true);
    let model = s.find_instance(id).and_then(|i| layer_model(s, i));
    let name = (model.as_ref().and_then(|m| s.ai.installed_model(m)))
        .map_or_else(|| "No model".to_string(), |m| m.manifest.name.clone());
    let open = s.ai.popup.as_ref().is_some_and(|p| p.picks_a_model_for(id));
    let dropdown = row()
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
        .into_button(
            keys::ai_model_dropdown(id),
            format!("Model: {name}"),
            ButtonFeel::Plain,
        )
        .el()
        .has_popup(rune::HasPopup::Dialog)
        .expanded(open)
        .child(
            text(name)
                .font(type_::TITLE)
                .color(t.text)
                .min_w(0.0)
                .shrink()
                .nowrap()
                .a11y_hidden(),
        )
        .child(crate::icon(s, UiIcon::Chevron, 18.0).a11y_hidden())
        .on_press(move |s: &mut State| {
            s.ai.popup = (!open).then_some(Popup::Models(id));
        });
    row()
        .key(format!("ai-picker-{}", id.number()))
        .w_full()
        .h(MODEL_ROW_H)
        .gap(2.0)
        .center_y()
        .child(dropdown)
        .child(
            crate::panel_button(
                s,
                crate::ai_masks::keys::ai_settings(id),
                UiIcon::Settings,
                "Mask settings",
            )
            .has_popup(rune::HasPopup::Dialog)
            .on_press(move |s: &mut State| s.ai.popup = Some(Popup::Settings(id))),
        )
}

fn status_note(s: &State, id: InstanceId) -> Option<&'static str> {
    let model = s.find_instance(id).and_then(|i| layer_model(s, i));
    if model.is_none() {
        Some("No model: download one in Settings")
    } else if failed(s, id) {
        Some("Couldn't make the mask")
    } else {
        None
    }
}

fn failed(s: &State, id: InstanceId) -> bool {
    s.bakes.failed(id).is_some()
}

pub(crate) fn layer_status(s: &State, id: InstanceId) -> El {
    let t = tok::theme(true);
    let mut c = col()
        .key(crate::ai_masks::keys::ai_status(id))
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
    if let Some(e) = s.bakes.failed(id) {
        c = c.child(
            col().w_full().min_w(0.0).h(ERROR_H).clip_soft(0.0).child(
                text(e.to_string())
                    .key(format!("ai-error-{}", id.number()))
                    .font(type_::LABEL)
                    .color(t.text_secondary)
                    .w_full()
                    .min_w(0.0)
                    .wrap(),
            ),
        );
    }
    let make = crate::value_entry::dialog_button(
        crate::Look::of(s),
        &crate::ai_masks::keys::ai_make(id),
        "Make mask",
        DialogTone::Primary,
    )
    .w_full();
    let make = if s.bakes.running.contains_key(&id) {
        make.unavailable()
    } else {
        make.on_press(move |s: &mut State| bake(s, id))
    };
    c.child(make)
}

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
const MODEL_ROW_H: f32 = 48.0;
const NOTE_H: f32 = 32.0;
const ERROR_H: f32 = 54.0;
const MAKE_H: f32 = 48.0;
const RUN_SPINNER_WIDTH: f32 = 152.0;

pub(crate) fn cancel_run(s: &mut State) -> bool {
    let Some(run) = s.ai.run.take() else {
        return false;
    };
    crate::bakes::cancel(s, run.layer);
    true
}

pub(crate) fn run_dialog(s: &State, avoid: crate::layers::Avoid) -> Option<[El; 2]> {
    let run = s.ai.run.as_ref()?;
    let req = (s.bakes.running.get(&run.layer)).filter(|q| q.seq == run.seq)?;
    let t = tok::theme(true);
    let name = (s.ai.installed_model(&run.model))
        .map_or_else(|| run.model.to_string(), |m| m.manifest.name.clone());
    let (progress, line) = crate::bakes::estimate(req, s.clock);
    let detail = format!("{name} · {line}");
    let look = crate::Look::of(s);
    let mut card = crate::takes_presses(col())
        .key("ai-run-dialog")
        .role("dialog")
        .label("Making the mask")
        .w_full()
        .max_w(320.0)
        .padding(20.0)
        .gap(12.0)
        .items_center()
        .radius(if look.pointer() { 12.0 } else { 22.0 })
        .fill(t.card)
        .border(1.0, t.card_border)
        .box_shadow(crate::value_entry::dialog_shadow(look))
        .modal(true, |_: &mut State| {})
        .child(
            run.pace
                .spinner("ai-run-spinner", RUN_SPINNER_WIDTH, run.seq),
        )
        .child(
            text("Making the mask")
                .font(crate::value_entry::dialog_title_text(look))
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
        card = card.child(crate::bakes::progress_bar("ai-run-progress".into(), p));
    }
    card = card.child(
        crate::value_entry::dialog_button(
            crate::Look::of(s),
            "ai-run-cancel",
            "Cancel",
            DialogTone::Secondary,
        )
        .on_press(|s: &mut State| {
            cancel_run(s);
        }),
    );
    Some(crate::modal_layers(
        crate::Look::of(s),
        "ai-run",
        crate::Scrim::Dialog,
        card,
        avoid,
    ))
}

#[cfg(test)]
mod tests;

pub(crate) mod keys {
    use prism_core::edit::InstanceId;

    pub(crate) const SETTINGS_AI_DEFAULT: &str = "settings-ai-default";

    pub(crate) fn ai_make(id: InstanceId) -> String {
        format!("ai-make-{}", id.number())
    }

    pub(crate) fn ai_settings(id: InstanceId) -> String {
        format!("ai-settings-{}", id.number())
    }

    pub(crate) fn ai_model_dropdown(id: InstanceId) -> String {
        format!("ai-model-dropdown-{}", id.number())
    }

    pub(crate) fn ai_status(id: InstanceId) -> String {
        format!("ai-status-{}", id.number())
    }

    pub(crate) fn ai_model_option(model: &prism_core::host::ModelId) -> String {
        format!("ai-model-option-{model}")
    }

    pub(crate) fn ai_model_more(model: &prism_core::host::ModelId) -> String {
        format!("ai-model-more-{model}")
    }

    pub(crate) fn settings_ai_default(model: &prism_core::host::ModelId) -> String {
        format!("settings-ai-default-{model}")
    }

    pub(crate) fn settings_ai_remove(model: &prism_core::host::ModelId) -> String {
        format!("settings-ai-remove-{model}")
    }

    pub(crate) fn settings_ai_cancel(model: &prism_core::host::ModelId) -> String {
        format!("settings-ai-cancel-{model}")
    }

    pub(crate) fn settings_ai_update(model: &prism_core::host::ModelId) -> String {
        format!("settings-ai-update-{model}")
    }

    pub(crate) fn settings_ai_download(model: &prism_core::host::ModelId) -> String {
        format!("settings-ai-download-{model}")
    }
}
