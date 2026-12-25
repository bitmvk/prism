use super::*;
use crate::app_tests::{
    idle, opened_then_switched_to, settle, settle_until, tap, texts, toast_text,
};
use crate::history::{self, Dir};
use crate::library::tests::temp_dir;
use crate::params::Field;
use crate::settings::PresetTools;
use crate::shelf::ShelfKind;
use crate::strip::keys as strip_keys;
use crate::{Layout, PanelView, panel_view, presets_ui, shelf_ui};
use prism_core::ParamPath;
use prism_core::params::Params;
use prism_core::tool::ToolDef;
use rune::Runtime;
use std::path::PathBuf;

const TONE: &str = "bitmvk.tone";
const GRAIN: &str = "bitmvk.grain";

fn app(name: &str, layout: Layout) -> (Runtime<State>, PathBuf) {
    let dir = temp_dir(&format!("presets-{name}"));
    let mut rt = opened_then_switched_to(layout.window_size(), layout);
    rt.update(|s, _| {
        s.app_data = crate::app_data::AppData::load(Some(&dir), &s.wake);
        s.presets = Presets::new(Some(&dir), &s.wake);
    });
    (rt, dir)
}

fn at_rest(rt: &mut Runtime<State>) {
    settle(rt, "the app at rest", idle);
}

fn add(rt: &mut Runtime<State>, tool: &str) -> InstanceId {
    rt.update(|s, _| crate::add_tool(s, &ToolId::new(tool)));
    let id = rt.state.open_tool_id().expect("the added tool is open");
    rt.update(|s, _| s.close_panels());
    id
}

fn exposure(rt: &Runtime<State>, id: InstanceId) -> Option<f32> {
    crate::current_scalar(
        &rt.state,
        id,
        Field::param(ParamPath::key("tone").field("exposure")),
    )
}

fn set_exposure(rt: &mut Runtime<State>, id: InstanceId, ev: f32) {
    rt.update(|s, _| {
        crate::set_param(
            s,
            id,
            Field::param(ParamPath::key("tone").field("exposure")),
            ev,
            Progress::Completed,
        );
    });
}

fn clear_the_edit(rt: &mut Runtime<State>) {
    rt.update(|s, _| {
        s.close_panels();
        s.apply(Change::COMPLETED, |rec| rec.retain(|_| false));
    });
    at_rest(rt);
}

fn open_the_save_dialog(rt: &mut Runtime<State>) {
    tap(rt, crate::save_menu::keys::BUTTON);
    tap(rt, presets_ui::keys::SAVE_AS_PRESET);
}

fn save_as(rt: &mut Runtime<State>, name: &str) -> ShelfId {
    at_rest(rt);
    open_the_save_dialog(rt);
    assert!(
        rt.state.presets.saving.is_some(),
        "the dialog opened: {}",
        toast_text(&rt.state)
    );
    let name = name.to_string();
    rt.update(|s, _| s.lib.settings.field = rune::TextEdit::new(&name));
    tap(rt, shelf_ui::keys::OK);
    settle_until(rt, "the preset to be written", |rt| {
        !rt.state.presets.in_flight()
    });
    rt.frame(1.0 / 60.0);
    assert_eq!(toast_text(&rt.state), format!("{name} saved"));
    rt.state.presets.shelf.added().last().unwrap().id()
}

fn pick_and_wait(rt: &mut Runtime<State>, id: ShelfId) {
    rt.update(|s, _| pick(s, id));
    at_rest(rt);
}

fn undo_steps(rt: &Runtime<State>) -> usize {
    rt.state.session.doc.history().len(Dir::Undo)
}

fn stack(rt: &Runtime<State>) -> &[StackEntry] {
    rt.state.session.doc.rec().unwrap().stack()
}

fn tools_in(preset: &MaskStack) -> Vec<&str> {
    let tools = preset.entries().iter().filter_map(|e| match e {
        StackEntry::Tool(i) => Some(i.tool().0.as_str()),
        StackEntry::Masked(_) => None,
    });
    tools.collect()
}

#[test]
fn a_saved_preset_keeps_the_adjustments_and_leaves_geometry_with_the_photo() {
    let (mut rt, dir) = app("save", Layout::Phone);
    add(&mut rt, TONE);
    add(&mut rt, "bitmvk.geometry");
    at_rest(&mut rt);
    let before = stack(&rt).to_vec();
    open_the_save_dialog(&mut rt);
    let shown = texts(&rt);
    assert!(
        shown
            .iter()
            .any(|t| t == "Saves Tone. Geometry stays with this photo."),
        "{shown:?}"
    );
    rt.update(|s, _| crate::settings_ui::close_dialog(s));
    assert!(rt.state.presets.saving.is_none());

    save_as(&mut rt, "Golden hour");
    assert_eq!(stack(&rt), before, "saving changes nothing");
    let failed = rt.state.app_data.writer.flush(0.0);
    assert!(failed.is_empty(), "{failed:?}");
    let next_start = Presets::new(Some(&dir), &AppWake::default());
    let [item] = next_start.shelf.added() else {
        panic!("one preset");
    };
    assert_eq!(item.name, "Golden hour");
    assert_eq!(item.content.tools(), "Tone");
    let eng = rt.state.engine.cloned().unwrap();
    let kept = read(&eng, next_start.dir(), &item.content.id).unwrap();
    let [StackEntry::Tool(only)] = kept.stack() else {
        panic!("{:?}", kept.stack());
    };
    assert_eq!(only.tool().0, TONE);
}

#[test]
fn an_edit_with_nothing_to_keep_opens_no_dialog() {
    let (mut rt, _) = app("nothing", Layout::Phone);
    add(&mut rt, "bitmvk.geometry");
    at_rest(&mut rt);
    open_the_save_dialog(&mut rt);
    assert!(rt.state.lib.settings.dialog.is_none());
    assert_eq!(toast_text(&rt.state), "There is no adjustment to save yet");
}

#[test]
fn a_category_typed_while_saving_is_where_the_preset_goes_and_the_name_is_kept() {
    let (mut rt, _) = app("category", Layout::Phone);
    add(&mut rt, TONE);
    at_rest(&mut rt);
    open_the_save_dialog(&mut rt);
    rt.update(|s, _| s.lib.settings.field = rune::TextEdit::new("Dusk"));
    tap(&mut rt, presets_ui::keys::SAVING_CATEGORY);
    rt.update(|s, _| s.lib.settings.field = rune::TextEdit::new("Film"));
    tap(&mut rt, shelf_ui::keys::OK);
    assert_eq!(rt.state.lib.settings.field.text, "Dusk");
    tap(&mut rt, shelf_ui::keys::OK);
    at_rest(&mut rt);
    let [item] = rt.state.presets.shelf.added() else {
        panic!("one preset");
    };
    assert_eq!(item.name, "Dusk");
    assert_eq!(item.category.as_deref(), Some("Film"));
}

#[test]
fn a_deleted_presets_file_goes_on_the_next_start_and_the_others_stay() {
    let (mut rt, dir) = app("deleted", Layout::Phone);
    add(&mut rt, TONE);
    let gone = save_as(&mut rt, "A");
    save_as(&mut rt, "B");
    rt.update(|s, _| {
        s.change_shelf(ShelfKind::Presets, |shelf| shelf.remove(gone));
    });
    rt.state.app_data.writer.flush(0.0);
    let records = || {
        let files = std::fs::read_dir(dir.join(PRESETS_DIR)).unwrap();
        let names = files.map(|f| f.unwrap().file_name().into_string().unwrap());
        let mut names: Vec<String> = names.filter(|n| n.ends_with(".json")).collect();
        names.sort();
        names
    };
    assert_eq!(records().len(), 3, "two presets and the index");
    let next_start = Presets::new(Some(&dir), &AppWake::default());
    assert_eq!(next_start.shelf.added().len(), 1);
    assert_eq!(records().len(), 2);
    let eng = rt.state.engine.cloned().unwrap();
    let left = &next_start.shelf.added()[0].content.id;
    assert!(read(&eng, next_start.dir(), left).is_ok());
}

fn picking_adds_one_group_another_takes_its_place_and_none_takes_it_off(layout: Layout) {
    let (mut rt, _) = app(&format!("pick-{layout:?}"), layout);
    let tone = add(&mut rt, TONE);
    set_exposure(&mut rt, tone, 1.5);
    let bright = save_as(&mut rt, "Bright");
    clear_the_edit(&mut rt);
    add(&mut rt, GRAIN);
    let grainy = save_as(&mut rt, "Grainy");
    clear_the_edit(&mut rt);

    rt.update(|s, _| show(s));
    at_rest(&mut rt);
    let own = add(&mut rt, "bitmvk.vignette");
    rt.update(|s, _| show(s));
    at_rest(&mut rt);
    let steps = undo_steps(&rt);
    tap(&mut rt, &strip_keys::item(ShelfKind::Presets, bright));
    at_rest(&mut rt);
    assert_eq!(undo_steps(&rt), steps + 1);
    assert_eq!(
        history::labels(&rt.state).done.last().unwrap(),
        "Preset Bright"
    );
    let on = of_the_photo(&rt.state).expect("it is on");
    assert_eq!(tools_in(on), [TONE]);
    let group = on.id();
    let inside = on.entries()[0].id();
    assert_eq!(exposure(&rt, inside), Some(1.5));
    assert_eq!(stack(&rt).len(), 2);

    rt.update(|s, _| set_amount(s, group, 0.4, Progress::Completed));
    assert_eq!(of_the_photo(&rt.state).unwrap().opacity, 0.4);
    assert_eq!(undo_steps(&rt), steps + 2);

    add(&mut rt, "bitmvk.sharpen");
    rt.update(|s, _| show(s));
    at_rest(&mut rt);
    tap(&mut rt, &strip_keys::item(ShelfKind::Presets, grainy));
    at_rest(&mut rt);
    let on = of_the_photo(&rt.state).unwrap();
    assert_eq!(tools_in(on), [GRAIN]);
    assert_eq!(on.opacity, FULL_AMOUNT);
    assert_eq!(stack(&rt)[0].id(), own);
    assert_eq!(stack(&rt)[1].id(), on.id(), "it took the old one's place");
    assert_eq!(stack(&rt).len(), 3);

    rt.update(|s, tx| history::step(s, Dir::Undo, tx));
    let back = of_the_photo(&rt.state).unwrap();
    assert_eq!((back.id(), back.opacity), (group, 0.4));

    tap(&mut rt, &strip_keys::none(ShelfKind::Presets));
    at_rest(&mut rt);
    assert!(of_the_photo(&rt.state).is_none());
    assert_eq!(stack(&rt).len(), 2);
}

#[test]
fn picking_replacing_and_taking_off_a_preset_on_the_phone() {
    picking_adds_one_group_another_takes_its_place_and_none_takes_it_off(Layout::Phone);
}

#[test]
fn picking_replacing_and_taking_off_a_preset_on_the_desktop() {
    picking_adds_one_group_another_takes_its_place_and_none_takes_it_off(Layout::Desktop);
}

#[test]
fn a_tool_opens_the_users_own_then_what_the_setting_says() {
    let (mut rt, _) = app("opens", Layout::Phone);
    add(&mut rt, TONE);
    let preset = save_as(&mut rt, "Tone only");
    clear_the_edit(&mut rt);
    pick_and_wait(&mut rt, preset);
    let inside = of_the_photo(&rt.state).unwrap().entries()[0].id();
    let tone = ToolId::new(TONE);
    let opened = |rt: &mut Runtime<State>| {
        rt.update(|s, _| {
            s.close_panels();
            crate::open_tool(s, &tone);
        });
        rt.state.open_tool_id().expect("a tool is open")
    };

    assert_eq!(opened(&mut rt), inside);
    assert_eq!(panel_view(&rt.state), PanelView::Tool(inside));

    rt.update(|s, _| s.settings.preset_tools = PresetTools::ANewOneOnTop);
    let new = opened(&mut rt);
    assert!(
        rt.state.session.doc.is_pending(new),
        "it starts at defaults"
    );

    rt.update(|s, _| s.settings.preset_tools = PresetTools::ThePresetsOwn);
    let own = add(&mut rt, TONE);
    assert_eq!(opened(&mut rt), own, "the user's own one comes first");
}

#[test]
fn saving_with_a_preset_on_nests_it_and_the_stack_shows_both_levels() {
    for layout in [Layout::Phone, Layout::Desktop] {
        let (mut rt, _) = app(&format!("nested-{layout:?}"), layout);
        add(&mut rt, TONE);
        let inner = save_as(&mut rt, "Inner");
        clear_the_edit(&mut rt);
        pick_and_wait(&mut rt, inner);
        let group = of_the_photo(&rt.state).unwrap().id();
        rt.update(|s, _| set_amount(s, group, 0.5, Progress::Completed));
        add(&mut rt, GRAIN);
        let outer = save_as(&mut rt, "Outer");
        clear_the_edit(&mut rt);
        pick_and_wait(&mut rt, outer);

        let on = of_the_photo(&rt.state).unwrap();
        assert_eq!(tools_in(on), [GRAIN]);
        let nested = in_the_stack(on.entries()).expect("the inner preset came along");
        assert_eq!(nested.opacity, 0.5);
        let tone = nested.entries()[0].id();
        let nested = nested.id();
        if layout == Layout::Phone {
            rt.update(|s, _| s.open_panel(crate::EditorPanel::Stack));
        }
        at_rest(&mut rt);
        let shown = texts(&rt);
        for name in ["Outer", "Inner", "Tone", "Grain"] {
            assert!(shown.iter().any(|t| t == name), "{name}: {shown:?}");
        }
        let open = |id| match layout {
            Layout::Phone => crate::stack_panel::keys::entry_open(id),
            Layout::Desktop => crate::desktop::keys::desk_entry(id),
        };
        tap(&mut rt, &open(tone));
        assert_eq!(rt.state.open_tool_id(), Some(tone));
        assert!(!rt.state.masks.open(), "a preset is no mask");

        if layout == Layout::Phone {
            rt.update(|s, _| s.open_panel(crate::EditorPanel::Stack));
            rt.frame(1.0 / 60.0);
        }
        tap(&mut rt, &open(nested));
        assert!(!rt.state.masks.open());
        assert!(
            rt.find(&strip_keys::none(ShelfKind::Presets)).is_some(),
            "a preset's row opens the presets"
        );
    }
}

#[test]
fn a_mask_inside_a_preset_is_edited_like_any_other() {
    let (mut rt, _) = app("mask", Layout::Phone);
    rt.update(|s, _| {
        crate::masks::create_mask_with(s, &ToolId::new("bitmvk.mask.radial"), |eng, rec, _| {
            let tone = rec.instance(eng.registry().tool(&ToolId::new(TONE)).unwrap());
            let StackEntry::Masked(m) = rec.stack().last().unwrap() else {
                unreachable!()
            };
            rec.push(Place::Mask(m.id()), StackEntry::Tool(tone));
        });
    });
    let preset = save_as(&mut rt, "Spot");
    clear_the_edit(&mut rt);
    pick_and_wait(&mut rt, preset);
    let mask = {
        let [StackEntry::Masked(m)] = of_the_photo(&rt.state).unwrap().entries() else {
            panic!("the mask came along");
        };
        m.id()
    };
    let group = of_the_photo(&rt.state).unwrap().id();
    let names = rt.state.mask_names();
    assert_eq!(names.title(mask), "Mask 1");
    assert_eq!(names.title(group), "Spot");
    drop(names);
    let rec = rt.state.session.doc.rec().unwrap();
    let masks: Vec<InstanceId> = masks::top_masks(rec).map(MaskStack::id).collect();
    assert_eq!(masks, [mask], "the preset itself is no mask");
    rt.update(|s, _| crate::stack::open_entry(s, mask));
    assert_eq!(rt.state.masks.open_mask(), Some(mask));
}

fn chosen_by_hand(rt: &Runtime<State>, def: &ToolDef, settings: built_in::Settings) -> Params {
    let eng = rt.state.engine.cloned().unwrap();
    let mut photo = rt.state.session.doc.rec().unwrap().clone();
    photo.edit(eng.registry(), |photo| {
        let inst = photo.instance(def);
        let id = inst.id();
        photo.push(Place::Stack, StackEntry::Tool(inst));
        for (path, setting) in settings {
            let path = ParamPath::parse(path).unwrap();
            crate::choose_in_record(&eng, photo, id, &path, setting.value()).unwrap();
        }
        photo.find(id).unwrap().params().clone()
    })
}

#[test]
fn every_built_in_preset_holds_the_values_of_its_recipe_in_tools_of_those_names() {
    let (rt, _) = app("recipes", Layout::Phone);
    let eng = rt.state.engine.cloned().unwrap();
    assert_eq!(built_in::RECIPES.len(), 10);
    for recipe in built_in::RECIPES {
        let made = recipe
            .record(&eng)
            .unwrap_or_else(|e| panic!("{}: {e}", recipe.key));
        assert_eq!(made.stack().len(), recipe.tools.len());
        for (entry, (tool, settings)) in made.stack().iter().zip(recipe.tools) {
            let StackEntry::Tool(inst) = entry else {
                panic!("{}: {entry:?}", recipe.key);
            };
            let def = eng.registry().tool(inst.tool()).unwrap();
            assert_eq!((def.id.0.as_str(), def.name.as_str()), (tool.id, tool.name));
            assert!(
                !inst.is_identity(def).unwrap(),
                "{} {}",
                recipe.key,
                tool.name
            );
            assert_eq!(
                *inst.params(),
                chosen_by_hand(&rt, def, settings),
                "{}: {} moves what the recipe holds when it is set by hand",
                recipe.key,
                tool.name
            );
        }
    }
}

#[test]
fn a_built_in_preset_goes_on_the_photo_and_shows_as_picked() {
    let (mut rt, _) = app("built-in", Layout::Phone);
    let id = ShelfId::BuiltIn("teal_and_orange");
    pick_and_wait(&mut rt, id);
    let on = of_the_photo(&rt.state).expect("the preset is on");
    assert_eq!(on.name.as_deref(), Some("Teal and orange"));
    assert_eq!(tools_in(on), [TONE, "bitmvk.color_grading"]);
    let preset = on.preset().unwrap().clone();
    assert_eq!(rt.state.presets.on_the_shelf(&preset), Some(id));
}

#[test]
fn picking_the_preset_that_is_on_calls_off_the_pick_that_is_still_read() {
    let (mut rt, _) = app("called-off", Layout::Phone);
    let on = ShelfId::BuiltIn("teal_and_orange");
    pick_and_wait(&mut rt, on);
    rt.update(|s, _| {
        pick(s, ShelfId::BuiltIn("blue_mono"));
        pick(s, on);
    });
    at_rest(&mut rt);
    let preset = of_the_photo(&rt.state).and_then(MaskStack::preset).unwrap();
    assert_eq!(rt.state.presets.on_the_shelf(preset), Some(on));
}

fn starts_again(rt: &mut Runtime<State>, dir: &Path) {
    let failed = rt.state.app_data.writer.flush(0.0);
    assert!(failed.is_empty(), "{failed:?}");
    rt.update(|s, _| s.presets = Presets::new(Some(dir), &s.wake));
}

fn presets_stay_usable_when_their_index(name: &str, is_lost_by: fn(&Path)) {
    let (mut rt, dir) = app(&format!("index-{name}"), Layout::Phone);
    let tone = add(&mut rt, TONE);
    set_exposure(&mut rt, tone, 1.5);
    save_as(&mut rt, "Bright");
    clear_the_edit(&mut rt);
    add(&mut rt, GRAIN);
    save_as(&mut rt, "Grainy");
    rt.state.app_data.writer.flush(0.0);
    is_lost_by(&dir.join(PRESETS_DIR).join("index.json"));

    starts_again(&mut rt, &dir);
    let listed = rt.state.presets.shelf.added().len();
    assert_eq!(listed, 2, "they are listed again");
    clear_the_edit(&mut rt);
    add(&mut rt, "bitmvk.vignette");
    save_as(&mut rt, "Added since");
    starts_again(&mut rt, &dir);
    starts_again(&mut rt, &dir);

    let eng = rt.state.engine.cloned().unwrap();
    let mut tools: Vec<String> = (rt.state.presets.shelf.added().iter())
        .map(|i| read(&eng, rt.state.presets.dir(), &i.content.id).expect("its file is there"))
        .flat_map(|kept| names_of_the_tools_in(eng.registry(), &kept))
        .collect();
    tools.sort();
    assert_eq!(tools, ["Grain", "Tone", "Vignette"]);
}

fn cut_off(index: &Path) {
    std::fs::write(index, b"{\"next_id\": 2, \"items\": [").unwrap();
}

#[test]
fn no_preset_is_lost_with_a_damaged_index() {
    presets_stay_usable_when_their_index("damaged", cut_off);
}

#[test]
fn no_preset_is_lost_with_a_missing_index() {
    presets_stay_usable_when_their_index("missing", |index| std::fs::remove_file(index).unwrap());
}

fn two_presets(name: &str) -> (Runtime<State>, PathBuf) {
    let (mut rt, dir) = app(name, Layout::Phone);
    add(&mut rt, TONE);
    save_as(&mut rt, "Bright");
    clear_the_edit(&mut rt);
    let lut = add(&mut rt, crate::luts::LUT_TOOL);
    rt.update(|s, _| {
        let its_lut = ParamPath::key("lut");
        crate::luts::pick(s, lut, its_lut, ShelfId::BuiltIn("teal_orange"));
    });
    save_as(&mut rt, "With a LUT");
    rt.state.app_data.writer.flush(0.0);
    (rt, dir)
}

fn contents_of(dir: &Path) -> std::collections::BTreeMap<PathBuf, Vec<u8>> {
    let mut found = std::collections::BTreeMap::new();
    for entry in std::fs::read_dir(dir).unwrap() {
        let path = entry.unwrap().path();
        match path.is_dir() {
            true => found.extend(contents_of(&path)),
            false => drop(found.insert(path.clone(), std::fs::read(path).unwrap())),
        }
    }
    found.retain(|path, _| !path.to_string_lossy().contains("index.json"));
    found.retain(|path, _| path.extension().is_none_or(|e| e != "lock"));
    found
}

fn every_preset_is_read(rt: &Runtime<State>, wanted: usize) {
    let eng = rt.state.engine.cloned().unwrap();
    let added = rt.state.presets.shelf.added();
    assert_eq!(added.len(), wanted);
    for item in added {
        read(&eng, rt.state.presets.dir(), &item.content.id).expect("its file is there");
    }
}

#[test]
fn listing_presets_again_changes_none_of_their_files_and_the_old_index_brings_their_names_back() {
    let (mut rt, dir) = two_presets("restored");
    let presets = dir.join(PRESETS_DIR);
    let index = presets.join("index.json");
    let good_index = std::fs::read(&index).unwrap();
    let on_a_photo = rt.state.presets.shelf.added()[0].content.id.clone();
    let before = contents_of(&presets);
    assert!(before.len() > 2, "one keeps its LUT in a file: {before:?}");
    cut_off(&index);
    for _ in 0..3 {
        starts_again(&mut rt, &dir);
        every_preset_is_read(&rt, 2);
        assert_eq!(contents_of(&presets), before);
        assert!(rt.state.presets.on_the_shelf(&on_a_photo).is_some());
    }

    std::fs::write(&index, good_index).unwrap();
    starts_again(&mut rt, &dir);
    every_preset_is_read(&rt, 2);
    let names: Vec<&str> = (rt.state.presets.shelf.added().iter())
        .map(|i| i.name.as_str())
        .collect();
    assert_eq!(names, ["Bright", "With a LUT"]);
    assert_eq!(contents_of(&presets), before);
}

#[test]
fn a_deleted_preset_that_was_listed_again_goes_on_the_next_start_and_the_other_stays() {
    let (mut rt, dir) = two_presets("listed-then-deleted");
    cut_off(&dir.join(PRESETS_DIR).join("index.json"));
    starts_again(&mut rt, &dir);
    let gone = rt.state.presets.shelf.added()[0].id();
    rt.update(|s, _| s.change_shelf(ShelfKind::Presets, |shelf| shelf.remove(gone)));
    starts_again(&mut rt, &dir);
    every_preset_is_read(&rt, 1);
    let records = EditFiles::in_dir(dir.join(PRESETS_DIR))
        .records_oldest_first()
        .unwrap();
    assert_eq!(records.len(), 1);
}

#[test]
fn presets_an_earlier_version_listed_again_under_a_new_file_name_still_load() {
    let (mut rt, dir) = two_presets("listed-by-an-earlier-version");
    let presets = dir.join(PRESETS_DIR);
    let index = presets.join("index.json");
    let mut list: serde_json::Value =
        serde_json::from_slice(&std::fs::read(&index).unwrap()).unwrap();
    for item in list["items"].as_array_mut().unwrap() {
        let id = |id: &serde_json::Value| SourceId(id.as_str().unwrap().to_string());
        let files = prism_core::io::CatalogStore {
            dir: presets.clone(),
        };
        let from = files.path_for(&id(&item["content"]["id"]));
        item["content"]["id"] = from.file_stem().unwrap().to_str().unwrap().into();
        let to = files.path_for(&id(&item["content"]["id"]));
        for extension in ["json", "masks"] {
            let _ = std::fs::rename(from.with_extension(extension), to.with_extension(extension));
        }
    }
    std::fs::write(&index, serde_json::to_vec(&list).unwrap()).unwrap();
    for _ in 0..2 {
        starts_again(&mut rt, &dir);
        every_preset_is_read(&rt, 2);
    }
}

#[test]
fn presets_are_shown_and_usable_while_their_index_can_not_be_read_and_it_is_left_alone() {
    let (mut rt, dir) = two_presets("index-unreadable");
    let index = dir.join(PRESETS_DIR).join("index.json");
    std::fs::remove_file(&index).unwrap();
    std::fs::create_dir(&index).unwrap();
    starts_again(&mut rt, &dir);
    every_preset_is_read(&rt, 2);
    rt.update(|s, _| save_index(s));
    let failed = rt.state.app_data.writer.flush(0.0);
    assert!(failed.is_empty(), "nothing is written: {failed:?}");
    assert!(index.is_dir());
}

#[cfg(unix)]
#[test]
fn presets_are_shown_and_usable_when_their_new_index_can_not_be_written() {
    use std::os::unix::fs::PermissionsExt;
    let (mut rt, dir) = two_presets("index-unwritable");
    let presets = dir.join(PRESETS_DIR);
    std::fs::remove_file(presets.join("index.json")).unwrap();
    let allow = |mode| std::fs::set_permissions(&presets, PermissionsExt::from_mode(mode));
    allow(0o500).unwrap();
    starts_again(&mut rt, &dir);
    allow(0o700).unwrap();
    every_preset_is_read(&rt, 2);
    rt.update(|s, _| save_index(s));
    rt.state.app_data.writer.flush(0.0);
    assert!(!presets.join("index.json").exists(), "nothing new is kept");
    let warning = rt.state.presets.warning.as_deref().unwrap();
    assert!(warning.contains("nothing new is kept: "), "{warning}");
}

#[cfg(unix)]
#[test]
fn a_preset_file_that_can_not_be_read_is_listed_again_and_kept() {
    use std::os::unix::fs::PermissionsExt;
    let (mut rt, dir) = two_presets("one-unreadable");
    cut_off(&dir.join(PRESETS_DIR).join("index.json"));
    let files = EditFiles::in_dir(dir.join(PRESETS_DIR));
    let unreadable = dir
        .join(PRESETS_DIR)
        .join(files.records_oldest_first().unwrap()[0].as_str());
    let allow = |mode| std::fs::set_permissions(&unreadable, PermissionsExt::from_mode(mode));
    allow(0o000).unwrap();
    starts_again(&mut rt, &dir);
    starts_again(&mut rt, &dir);
    allow(0o600).unwrap();
    every_preset_is_read(&rt, 2);
}
