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

const MODELS_DIR: &str = "models";

#[derive(Clone, Debug, Default)]
pub(crate) enum CatalogState {
    #[default]
    NotLoaded,
    Loading,
    Loaded(Catalog),
    Failed(String),
}

struct Baked {
    layer: InstanceId,
    seq: u64,
    open_gen: u64,
    model: String,
    blobs: Result<Vec<(String, Blob)>, String>,
}

pub(crate) struct Run {
    pub(crate) layer: InstanceId,
    seq: u64,
    model: String,
    started: f64,
    timing: String,
    expected: Option<f32>,
    token: Arc<AtomicBool>,
}

#[derive(Clone, Debug, PartialEq)]
pub(crate) enum Popup {
    Models(InstanceId),
    More(InstanceId, String),
    InferOn(InstanceId, String),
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
    pub(crate) store: Option<Arc<ModelStore>>,
    installed: Vec<Installed>,
    catalog_req: Latest<Result<Catalog, String>>,
    pub(crate) catalog: CatalogState,
    downloads: Jobs<String>,
    progress: Arc<Mutex<HashMap<String, (u64, u64)>>>,
    cancels: HashMap<String, Arc<AtomicBool>>,
    bakes: Jobs<Baked>,
    pub(crate) baking: HashMap<InstanceId, u64>,
    next_seq: u64,
    pub(crate) errors: HashMap<InstanceId, String>,
    pub(crate) run: Option<Run>,
    pub(crate) popup: Option<Popup>,
    waker: Option<Waker>,
}

impl AiMasks {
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

    pub(crate) fn subject_models(&self) -> Vec<&Installed> {
        (self.installed.iter())
            .filter(|m| m.manifest.kind == Kind::Subject)
            .collect()
    }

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

pub(crate) fn default_model(s: &State) -> String {
    let ai = &s.ai;
    let chosen = s.settings.default_model.as_deref();
    chosen
        .filter(|id| ai.installed_model(id).is_some())
        .map(str::to_string)
        .or_else(|| ai.subject_models().first().map(|m| m.manifest.id.clone()))
        .unwrap_or_default()
}

fn layer_model(s: &State, inst: &prism_core::edit::Instance) -> String {
    let own = ai_mask::model_of(&inst.params);
    if s.ai.installed_model(&own).is_some() {
        own
    } else {
        default_model(s)
    }
}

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

pub(crate) fn poll(s: &mut State) -> bool {
    let mut changed = false;
    for (_, r) in s.ai.bakes.take_done() {
        changed = true;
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
    if (s.ai.popup.as_ref()).is_some_and(|p| s.find_instance(p.layer()).is_none()) {
        s.ai.popup = None;
        changed = true;
    }
    changed |= s.ai.run.is_some();
    if let Some(r) = s.ai.catalog_req.take() {
        s.ai.catalog = match r {
            Ok(c) => {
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
        changed = true;
    }
    changed
}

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
            let last_redrawn_percent = std::sync::atomic::AtomicU64::new(u64::MAX);
            let report = |done: u64, total: u64| {
                (progress.lock().unwrap_or_else(|p| p.into_inner()))
                    .insert(key.clone(), (done, total));
                let percent_or_mib = (done * 100).checked_div(total).unwrap_or(done >> 20);
                if last_redrawn_percent.swap(percent_or_mib, Ordering::Relaxed) != percent_or_mib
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

fn megabytes(bytes: u64) -> String {
    format!("{:.0} MB", bytes as f64 / 1e6)
}

const REFINES: [(Refine, &str, &str); 4] = [
    (Refine::Off, "Off", "off"),
    (Refine::TwoPass, "2 passes", "two-pass"),
    (Refine::Matting, "Matting", "matting"),
    (Refine::TwoPassMatting, "2 passes + matting", "two-pass-matting"),
];

const REFINE_ABOUT: &str = "2 passes runs the model a second time on the area around the subject, for finer edges. It takes about twice as long. Matting refines the edge (hair, fur) with a matting model, downloaded below; it takes longer still. Applies to new masks and Redo mask.";

const MATTING_ABOUT: &str = "The model that mats the edge; each one's description is with its download below. One whose tiles are larger than the photo gives way to one that fits.";

fn refine_label(r: Refine) -> &'static str {
    REFINES.iter().find(|x| x.0 == r).map_or("Off", |x| x.1)
}

fn model_name(s: &State, id: &str) -> String {
    s.ai
        .installed_model(id)
        .map_or_else(|| id.to_string(), |m| m.manifest.name.clone())
}

fn default_candidates(s: &State) -> Vec<&Installed> {
    (s.ai.subject_models().into_iter())
        .filter(|m| m.manifest.can_run())
        .collect()
}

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

const CANT_RUN: &str = "This phone's NPU can't run this model.";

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

pub(crate) fn mask_models(s: &State) -> Option<MaskModels> {
    let store = s.ai.store.clone()?;
    Some(MaskModels {
        runner: store,
        refine: s.settings.ai_refine,
        matting: s.settings.ai_matting.clone(),
    })
}

fn matting_files(s: &State) -> Vec<&Installed> {
    let mut files: Vec<&Installed> = (s.ai.installed.iter())
        .filter(|m| m.manifest.kind == Kind::Matting && m.manifest.can_run())
        .collect();
    files.sort_by_key(|m| m.manifest.runs_on != prism_ml::RunsOn::Gpu);
    files
}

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

fn set_matting(s: &mut State, id: &str) {
    s.settings.ai_matting = Some(id.to_string());
    crate::settings::save(s);
    if let (Some(eng), Some(models)) = (&s.engine, mask_models(s)) {
        eng.set_tool_data(models);
    }
}

fn set_refine(s: &mut State, r: Refine) {
    s.settings.ai_refine = r;
    crate::settings::save(s);
    if let (Some(eng), Some(models)) = (&s.engine, mask_models(s)) {
        eng.set_tool_data(models);
    }
}

fn set_default(s: &mut State, id: &str) {
    s.settings.default_model = Some(id.to_string());
    crate::settings::save(s);
}

pub(crate) fn targets(s: &State, m: &prism_ml::Manifest) -> Targets {
    resolve(s.settings.ai_targets.get(&m.file_key()), m.targets())
}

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

fn enabled(t: &Targets) -> Vec<Accelerator> {
    t.iter().filter_map(|&(a, on)| on.then_some(a)).collect()
}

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

fn move_target(t: &mut Targets, from: usize, to: usize) {
    if from < t.len() && to < t.len() {
        let x = t.remove(from);
        t.insert(to, x);
    }
}

fn edit_targets(s: &mut State, id: &str, f: impl FnOnce(&mut Targets)) {
    let Some(m) = s.ai.installed_model(id).map(|m| m.manifest.clone()) else {
        return;
    };
    let mut t = targets(s, &m);
    f(&mut t);
    s.settings.ai_targets.insert(m.file_key(), t);
    crate::settings::save(s);
}

fn target_drag_id(a: Accelerator) -> InstanceId {
    let n = Accelerator::ALL.iter().position(|x| *x == a).unwrap_or(0);
    InstanceId(u64::MAX - n as u64)
}

fn target_key(a: Accelerator) -> String {
    a.name().to_ascii_lowercase()
}

pub(crate) fn close_dialog(s: &mut State) -> bool {
    s.ai.popup.take().is_some()
}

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

pub(crate) fn popup(s: &State) -> Option<[El; 2]> {
    match s.ai.popup.as_ref()? {
        Popup::Models(id) => models_menu(s, *id),
        Popup::More(id, model) => model_menu(s, *id, model),
        Popup::InferOn(_, model) => targets_card(s, model),
        Popup::Settings(id) => settings_card(s, *id),
    }
}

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
        let last_target_on = on && on_count == 1;
        let switch = if last_target_on {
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

pub(crate) fn cancel_run(s: &mut State) -> bool {
    let Some(run) = s.ai.run.take() else {
        return false;
    };
    s.ai.baking.remove(&run.layer);
    if let Some(store) = &s.ai.store {
        store.cancel(&run.token);
    }
    true
}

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
