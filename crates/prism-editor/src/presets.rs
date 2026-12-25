use crate::jobs::{AppWake, Background};
use crate::library::{EditFiles, RecordFileName};
use crate::library_batch::{LeftOut, keep_only_photo_independent_entries};
use crate::needs::Needs;
use crate::session::SessionId;
use crate::settings_writer::SettingsFile;
use crate::shelf::{ContentDir, ContentFiles, FoundAgain, Shelf, ShelfId, ShelfKind, write_index};
use crate::{Change, Progress, State, ToastKind, masks};
use prism_core::edit::{
    EditRecord, InstanceId, MaskStack, Node, Place, PresetId, RecordEdit, Role, SourceId,
    SourceRef, StackEntry,
};
use prism_core::{Engine, Registry, ToolId};
use serde::{Deserialize, Serialize};
use std::collections::HashSet;
use std::ops::ControlFlow;
use std::path::Path;
use std::time::{SystemTime, UNIX_EPOCH};

mod built_in;

const PRESETS_DIR: &str = "presets";
const SOURCE_OF_A_PRESET: &str = "preset";
const PREFIX_OF_ONE_FOUND_BY_ITS_FILE: &str = "file-";
pub(crate) const FULL_AMOUNT: f32 = 1.0;
const PRESET_FILES: ContentFiles<StoredPreset> = ContentFiles {
    kind: ShelfKind::Presets,
    one_without_a_name: crate::presets_ui::UNNAMED,
    lost_with_the_index: "names and categories",
    list_again: presets_of_the_records_in,
    delete_those_off_the_shelf: delete_the_presets_off_the_shelf,
};

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub(crate) struct StoredPreset {
    pub(crate) id: PresetId,
    tools: Vec<String>,
}

impl StoredPreset {
    pub(crate) fn tools(&self) -> String {
        self.tools.join(", ")
    }
}

pub(crate) struct Saving {
    kept: EditRecord,
    pub(crate) tools: Vec<String>,
    pub(crate) left_out: LeftOut,
    pub(crate) name: String,
    pub(crate) category: Option<String>,
}

struct Saved {
    name: String,
    category: Option<String>,
    preset: Result<StoredPreset, String>,
}

struct Picked {
    session: SessionId,
    id: PresetId,
    name: String,
    preset: Result<EditRecord, String>,
}

pub(crate) struct Presets {
    dir: ContentDir,
    pub(crate) shelf: Shelf<StoredPreset>,
    pub(crate) saving: Option<Saving>,
    saved: Background<Saved>,
    picked: Background<Picked>,
    pub(crate) warning: Option<String>,
}

impl Presets {
    pub(crate) fn new(app_dir: Option<&Path>, wake: &AppWake) -> Self {
        let opened = PRESET_FILES.open_shelf(app_dir.map(|d| d.join(PRESETS_DIR)));
        Self {
            dir: opened.dir,
            shelf: opened.shelf.with_built_in(built_in::on_the_shelf()),
            warning: opened.warning,
            saving: None,
            saved: wake.background(),
            picked: wake.background(),
        }
    }

    pub(crate) fn dir(&self) -> Option<&Path> {
        self.dir.to_read()
    }

    pub(crate) fn in_flight(&self) -> bool {
        self.saved.in_flight() || self.picked.in_flight()
    }

    pub(crate) fn on_the_shelf(&self, preset: &PresetId) -> Option<ShelfId> {
        let record = record_of(preset);
        let mut items = self.shelf.items();
        items
            .find(|i| record_of(&i.content.id) == record)
            .map(|i| i.id)
    }
}

fn record_of(preset: &PresetId) -> RecordFileName {
    (preset.0.strip_prefix(PREFIX_OF_ONE_FOUND_BY_ITS_FILE))
        .and_then(RecordFileName::of_a_file_called)
        .unwrap_or_else(|| RecordFileName::from(&SourceId(preset.0.clone())))
}

fn found_by_its_file(record: &RecordFileName) -> PresetId {
    let name = record.as_str();
    PresetId(format!("{PREFIX_OF_ONE_FOUND_BY_ITS_FILE}{name}"))
}

fn delete_the_presets_off_the_shelf(dir: &Path, shelf: &Shelf<StoredPreset>) {
    let kept: HashSet<RecordFileName> = (shelf.added().iter())
        .map(|i| record_of(&i.content.id))
        .collect();
    if let Err(e) = EditFiles::in_dir(dir.to_path_buf()).remove_all_but(&kept) {
        eprintln!("prism: can't delete old presets: {e}");
    }
}

fn presets_of_the_records_in(dir: &Path) -> std::io::Result<FoundAgain<StoredPreset>> {
    let records = EditFiles::in_dir(dir.to_path_buf()).records_oldest_first()?;
    let presets = records.iter().map(|record| StoredPreset {
        id: found_by_its_file(record),
        tools: Vec::new(),
    });
    Ok(FoundAgain {
        contents: presets.collect(),
        not_read: None,
    })
}

fn empty_record() -> EditRecord {
    EditRecord::new(SourceRef {
        id: SourceId(SOURCE_OF_A_PRESET.into()),
        content_hash: 0,
    })
}

pub(crate) fn read(
    eng: &Engine,
    dir: Option<&Path>,
    preset: &PresetId,
) -> Result<EditRecord, String> {
    if let Some(recipe) = built_in::recipe_of(preset) {
        return recipe.record(eng);
    }
    let dir = dir.ok_or("there is no app storage to read it from")?;
    EditFiles::in_dir(dir.to_path_buf())
        .read(record_of(preset))
        .map_err(|e| e.to_string())?
        .ok_or("its file is missing")?
        .admit(eng)
        .map_err(|e| e.to_string())
}

pub(crate) fn save_index(s: &mut State) {
    if let Some(dir) = s.presets.dir.to_write() {
        write_index(
            &mut s.app_data.writer,
            SettingsFile::Presets,
            dir.to_path_buf(),
            &s.presets.shelf,
        );
    }
}

fn what_a_preset_keeps(registry: &Registry, rec: &EditRecord) -> (EditRecord, LeftOut) {
    let mut left_out = LeftOut::default();
    let mut kept = empty_record();
    kept.edit(registry, |kept| {
        kept.paste_stack(rec.stack(), rec.blobs());
        kept.retain(|e| match e {
            StackEntry::Tool(i) => {
                (registry.tool(i.tool())).is_some_and(|def| !def.changes_frame())
            }
            StackEntry::Masked(_) => true,
        });
        keep_only_photo_independent_entries(kept, &mut left_out);
        kept.retain(|e| !matches!(e, StackEntry::Masked(m) if m.entries().is_empty()));
    });
    (kept, left_out)
}

fn names_of_the_tools_in(registry: &Registry, rec: &EditRecord) -> Vec<String> {
    let mut names: Vec<String> = Vec::new();
    rec.walk(|n, _| {
        if let Node::Instance(i, Role::Tool) = n
            && let Some(def) = registry.tool(i.tool())
            && !names.contains(&def.name)
        {
            names.push(def.name.clone());
        }
        ControlFlow::<()>::Continue(())
    });
    names
}

pub(crate) fn can_save(s: &State) -> bool {
    s.session.doc.rec().is_some() && !s.masks.open() && !s.presets.saved.in_flight()
}

pub(crate) fn start_saving(s: &mut State) {
    if !can_save(s) || crate::pending_guides::defer_until_settled(s, start_saving) {
        return;
    }
    let (Some(eng), Some(rec)) = (s.engine.cloned(), s.session.doc.rec()) else {
        return;
    };
    let (kept, left_out) = what_a_preset_keeps(eng.registry(), rec);
    if kept.stack().is_empty() {
        s.toast_what_happened("There is no adjustment to save yet", ToastKind::Info);
        return;
    }
    s.presets.saving = Some(Saving {
        tools: names_of_the_tools_in(eng.registry(), &kept),
        kept,
        left_out,
        name: String::new(),
        category: None,
    });
    crate::presets_ui::open_the_save_dialog(s);
}

pub(crate) fn save(s: &mut State) {
    let Some(saving) = s.presets.saving.take() else {
        return;
    };
    let Some(dir) = s.presets.dir.to_write().map(Path::to_path_buf) else {
        s.toast_what_happened("No app storage to keep presets in", ToastKind::Error);
        return;
    };
    s.presets.saved.request(move || {
        let now = SystemTime::now().duration_since(UNIX_EPOCH);
        let id = PresetId(format!("{:x}", now.unwrap_or_default().as_nanos()));
        let written = EditFiles::in_dir(dir).write(record_of(&id), &saving.kept);
        Saved {
            name: saving.name,
            category: saving.category,
            preset: written
                .map(|()| StoredPreset {
                    id,
                    tools: saving.tools,
                })
                .map_err(|e| e.to_string()),
        }
    });
}

pub(crate) fn poll(s: &mut State) -> Needs {
    let mut changed = false;
    if let Some(saved) = s.presets.saved.take() {
        changed = true;
        put_on_the_shelf(s, saved);
    }
    if let Some(picked) = s.presets.picked.take() {
        changed = true;
        put_in_the_photo(s, picked);
    }
    Needs::rebuild_if(changed)
}

fn put_on_the_shelf(s: &mut State, saved: Saved) {
    match saved.preset {
        Ok(preset) => {
            s.toast_what_happened(format!("{} saved", saved.name), ToastKind::Info);
            s.presets.shelf.add(saved.name, saved.category, preset);
            save_index(s);
        }
        Err(why) => {
            s.toast_what_happened(format!("Can't save the preset: {why}"), ToastKind::Error)
        }
    }
}

pub(crate) fn in_the_stack(entries: &[StackEntry]) -> Option<&MaskStack> {
    entries.iter().find_map(|e| match e {
        StackEntry::Masked(m) if m.preset().is_some() => Some(m),
        _ => None,
    })
}

pub(crate) fn of_the_photo(s: &State) -> Option<&MaskStack> {
    in_the_stack(s.session.doc.rec()?.stack())
}

pub(crate) fn position_in(entries: &[StackEntry]) -> usize {
    in_the_stack(entries)
        .and_then(|m| prism_core::edit::index_of_entry(entries, m.id()))
        .unwrap_or(entries.len())
}

pub(crate) fn replace_in(rec: &mut RecordEdit<'_>, preset: Option<StackEntry>) {
    let at = position_in(rec.stack());
    if in_the_stack(rec.stack()).is_some() {
        rec.remove(Place::Stack, at);
    }
    if let Some(preset) = preset {
        rec.insert(Place::Stack, at, preset);
    }
}

pub(crate) fn pick(s: &mut State, id: ShelfId) {
    let (Some(eng), Some(item)) = (s.engine.cloned(), s.presets.shelf.get(id)) else {
        return;
    };
    let dir = s.presets.dir().map(Path::to_path_buf);
    let (preset, name) = (item.content.id.clone(), item.name.to_string());
    if of_the_photo(s).and_then(MaskStack::preset) == Some(&preset) {
        s.presets.picked.cancel();
        return;
    }
    let session = s.session.id();
    s.presets.picked.request(move || Picked {
        preset: read(&eng, dir.as_deref(), &preset),
        session,
        id: preset,
        name,
    });
}

pub(crate) fn pick_none(s: &mut State) {
    s.presets.picked.cancel();
    if of_the_photo(s).is_some() {
        s.apply(Change::COMPLETED, |rec| replace_in(rec, None));
    }
}

fn put_in_the_photo(s: &mut State, picked: Picked) {
    if picked.session != s.session.id() || s.session.doc.rec().is_none() {
        return;
    }
    match picked.preset {
        Ok(preset) => {
            s.apply(Change::COMPLETED, |rec| {
                let group = rec.preset(picked.id, &picked.name, preset.stack(), preset.blobs());
                replace_in(rec, Some(group));
            });
        }
        Err(why) => {
            s.toast_what_happened(format!("Can't use this preset: {why}"), ToastKind::Error)
        }
    }
}

pub(crate) fn amount(s: &State, group: InstanceId) -> Option<f32> {
    let rec = s.session.doc.rec()?;
    rec.find_mask_stack(group).map(|m| m.opacity)
}

pub(crate) fn set_amount(s: &mut State, group: InstanceId, x: f32, progress: Progress) {
    if !x.is_finite() || amount(s, group).is_none() {
        return;
    }
    s.apply_to_instance(group, progress, |rec| {
        if let Some(m) = rec.find_mask_stack_mut(group) {
            m.opacity = x.clamp(0.0, FULL_AMOUNT);
        }
    });
}

pub(crate) fn topmost_inside(entries: &[StackEntry], tool: &ToolId) -> Option<InstanceId> {
    let presets = entries.iter().rev().filter_map(|e| match e {
        StackEntry::Masked(m) if m.preset().is_some() => Some(m.entries()),
        _ => None,
    });
    presets.into_iter().find_map(|inside| {
        crate::stack::topmost_of(inside, tool).or_else(|| topmost_inside(inside, tool))
    })
}

pub(crate) fn tap(s: &mut State) {
    if crate::pending_guides::defer_until_settled(s, tap) {
        return;
    }
    if s.session.doc.rec().is_none() {
        return;
    }
    if s.phone() {
        match s.panel() == crate::EditorPanel::Presets {
            true => s.close_panels(),
            false => s.open_panel(crate::EditorPanel::Presets),
        }
    } else {
        crate::desktop::tool_list::toggle_the_presets(s);
    }
}

pub(crate) fn show(s: &mut State) {
    if s.masks.open() {
        masks::leave(s);
    }
    if s.phone() {
        s.open_panel(crate::EditorPanel::Presets);
    } else {
        crate::desktop::tool_list::open_the_presets(s);
    }
}

fn scene_preset(eng: &Engine, rec: &EditRecord, tools: &[(&str, &str, f32)]) -> EditRecord {
    let mut made = rec.clone();
    made.edit(eng.registry(), |made| {
        made.retain(|_| false);
        for (tool, path, value) in tools {
            let def = eng.registry().tool(&ToolId::new(tool)).expect("a tool");
            let inst = made.instance(def);
            let id = inst.id();
            made.push(Place::Stack, StackEntry::Tool(inst));
            let (key, field) = path.split_once('.').unwrap_or((path, ""));
            let path = match field {
                "" => prism_core::ParamPath::key(key),
                field => prism_core::ParamPath::key(key).field(field),
            };
            let value = prism_core::ParamValue::Float(*value);
            crate::choose_in_record(eng, made, id, &path, value).expect("a value it takes");
        }
    });
    made
}

pub(crate) fn scene(s: &mut State, mode: &str) {
    let eng = s.engine.cloned().expect("a scene with an engine");
    let photo = s.session.doc.rec().expect("a scene with a photo").clone();
    const TONE: &str = "bitmvk.tone";
    const PRESENCE: &str = "bitmvk.presence";
    let warm = ("bitmvk.white_balance", "temperature", 8200.0);
    let cool = ("bitmvk.white_balance", "temperature", 4300.0);
    let gray = (PRESENCE, "presence.saturation", -100.0);
    let made = [
        (
            "Golden hour",
            Some("Film"),
            vec![warm, (TONE, "tone.contrast", 20.0)],
        ),
        (
            "Faded",
            Some("Film"),
            vec![
                (TONE, "tone.blacks", 60.0),
                (PRESENCE, "presence.saturation", -35.0),
            ],
        ),
        (
            "Blue night",
            Some("Night"),
            vec![cool, (TONE, "tone.exposure", -0.8)],
        ),
        ("Silver", None, vec![gray, (TONE, "tone.contrast", 45.0)]),
        ("Bright", None, vec![(TONE, "tone.exposure", 1.0)]),
    ];
    let dir = (s.presets.dir.to_write())
        .expect("a scene with app storage")
        .to_path_buf();
    for (at, (name, category, tools)) in made.into_iter().enumerate() {
        let id = PresetId(format!("{at:x}"));
        let kept = scene_preset(&eng, &photo, &tools);
        let files = EditFiles::in_dir(dir.clone());
        files.write(record_of(&id), &kept).expect("it is written");
        let tools = names_of_the_tools_in(eng.registry(), &kept);
        let category = category.map(str::to_string);
        let stored = StoredPreset { id, tools };
        s.presets.shelf.add(name.into(), category, stored);
    }
    let first = s.presets.shelf.added()[0].clone();
    let put_on = |s: &mut State| {
        let picked = Picked {
            session: s.session.id(),
            id: first.content.id.clone(),
            name: first.name.clone(),
            preset: read(&eng, Some(&dir), &first.content.id),
        };
        put_in_the_photo(s, picked);
    };
    if let Some(key) = mode.strip_prefix("built-in-") {
        let recipe = built_in::RECIPES.iter().find(|r| r.key == key);
        let recipe = recipe.unwrap_or_else(|| panic!("no built-in preset is called {key}"));
        let picked = Picked {
            session: s.session.id(),
            id: recipe.id(),
            name: key.to_string(),
            preset: recipe.record(&eng),
        };
        s.apply(Change::COMPLETED, |rec| rec.retain(|_| false));
        put_in_the_photo(s, picked);
        return show(s);
    }
    match mode {
        "none" => show(s),
        "on" => {
            put_on(s);
            show(s);
        }
        "stack" => put_on(s),
        "save" => {
            s.presets.saving = None;
            start_saving(s);
        }
        "page" => {
            crate::settings_ui::open_at(s, crate::presets_ui::SETTINGS_PAGE);
            let page =
                crate::settings_ui::SubPage::Shelved(crate::shelf::ShelfKind::Presets, first.id());
            s.lib.settings.open_sub_page(page);
        }
        other => panic!("no scene of presets is called {other}"),
    }
}

#[cfg(test)]
mod tests;
