use super::*;
use crate::app_tests::{idle, opened_then_switched_to, settle, settle_until, tap, texts};
use crate::library::tests::temp_dir;
use crate::shelf_ui;
use crate::strip::keys as strip_keys;
use crate::{Layout, PanelView, luts_ui, panel_view};
use rune::Runtime;

const SWAPS_RED_AND_BLUE: &str =
    "TITLE \"swap\"\nLUT_3D_SIZE 2\n0 0 0\n0 0 1\n0 1 0\n0 1 1\n1 0 0\n1 0 1\n1 1 0\n1 1 1\n";
const IDENTITY: &str = "LUT_3D_SIZE 2\n0 0 0\n1 0 0\n0 1 0\n1 1 0\n0 0 1\n1 0 1\n0 1 1\n1 1 1\n";

fn app(name: &str, layout: Layout) -> (Runtime<State>, PathBuf) {
    let dir = temp_dir(&format!("luts-{name}"));
    let mut rt = opened_then_switched_to(layout.window_size(), layout);
    rt.update(|s, _| {
        s.app_data = crate::app_data::AppData::load(Some(&dir), &s.wake);
        s.luts = Luts::new(Some(&dir), &s.wake);
    });
    (rt, dir)
}

fn app_at_rest(rt: &mut Runtime<State>) {
    settle(rt, "the app at rest", idle);
}

fn drop_in(rt: &mut Runtime<State>, files: &[(&str, &str)]) {
    let files = files
        .iter()
        .map(|(name, text)| FileHandle::from_bytes(*name, text.as_bytes().to_vec()))
        .collect();
    rt.update(|s, _| import(s, files));
    settle_until(rt, "the files to be read", |rt| !rt.state.luts.importing());
    rt.frame(1.0 / 60.0);
}

fn open_the_lut_tool(rt: &mut Runtime<State>) -> InstanceId {
    rt.update(|s, _| crate::open_tool(s, &prism_core::ToolId::new(LUT_TOOL)));
    if !rt.state.phone() {
        rt.update(|s, _| {
            let tool = prism_core::ToolId::new(LUT_TOOL);
            crate::desktop::tool_list::open_the_section_of(s, &tool);
        });
    }
    rt.frame(1.0 / 60.0);
    rt.state.open_tool_id().expect("the LUT tool is open")
}

fn its_lut(rt: &Runtime<State>, id: InstanceId) -> Option<Lut3d> {
    chosen(&rt.state, id, &ParamPath::key("lut"))
}

#[test]
fn several_files_are_added_with_the_one_answer_and_read_back_on_the_next_start() {
    let (mut rt, dir) = app("several", Layout::Phone);
    drop_in(
        &mut rt,
        &[
            ("Swap.cube", SWAPS_RED_AND_BLUE),
            ("Plain.CUBE", IDENTITY),
            ("broken.cube", "LUT_1D_SIZE 2\n0 0 0\n1 1 1\n"),
        ],
    );
    assert!(crate::settings_ui::is_open(&rt.state));
    let shown = texts(&rt);
    assert!(shown.iter().any(|t| t == "2 files"), "{shown:?}");
    assert!(
        shown.iter().any(|t| t.starts_with("Left out broken.cube")),
        "{shown:?}"
    );

    tap(&mut rt, luts_ui::keys::ADDING_INPUT);
    tap(
        &mut rt,
        &luts_ui::keys::space(luts_ui::keys::INPUT, LutSpace::SonySLog3Cine),
    );
    tap(&mut rt, luts_ui::keys::ADDING_OUTPUT);
    tap(
        &mut rt,
        &luts_ui::keys::space(luts_ui::keys::OUTPUT, LutSpace::Rec709Gamma24),
    );
    tap(&mut rt, luts_ui::keys::ADDING_CATEGORY);
    rt.update(|s, _| s.lib.settings.field = rune::TextEdit::new("Film"));
    tap(&mut rt, shelf_ui::keys::OK);
    tap(&mut rt, luts_ui::keys::ADD_OK);

    let check = |shelf: &Shelf<StoredLut>| {
        let names: Vec<&str> = shelf.items().iter().map(|i| i.name.as_str()).collect();
        assert_eq!(names, ["Swap", "Plain"]);
        for item in shelf.items() {
            assert_eq!(item.category.as_deref(), Some("Film"));
            assert_eq!(item.content.input, LutSpace::SonySLog3Cine);
            assert_eq!(
                item.content.output,
                OutputSpace::Space(LutSpace::Rec709Gamma24)
            );
        }
    };
    check(&rt.state.luts.shelf);
    let failed = rt.state.app_data.writer.flush(0.0);
    assert!(failed.is_empty(), "{failed:?}");
    let next_start = Luts::new(Some(&dir), &AppWake::default());
    check(&next_start.shelf);
    for item in next_start.shelf.items() {
        assert!(
            LUT_FILE
                .read(&dir.join(LUTS_DIR), &item.content.samples)
                .is_ok()
        );
    }
}

#[test]
fn the_samples_of_a_deleted_lut_go_on_the_next_start() {
    let (mut rt, dir) = app("deleted", Layout::Phone);
    drop_in(
        &mut rt,
        &[("a.cube", SWAPS_RED_AND_BLUE), ("b.cube", IDENTITY)],
    );
    tap(&mut rt, luts_ui::keys::ADD_OK);
    let [a, b] = [0, 1].map(|i| rt.state.luts.shelf.items()[i].clone());
    tap(&mut rt, &shelf_ui::keys::item(ShelfKind::Luts, a.id()));
    tap(&mut rt, shelf_ui::keys::DELETE);
    tap(&mut rt, shelf_ui::keys::OK);
    assert_eq!(rt.state.luts.shelf.items().len(), 1);
    rt.state.app_data.writer.flush(0.0);
    let _next_start = Luts::new(Some(&dir), &AppWake::default());
    let file = |lut: &StoredLut| LUT_FILE.file(&dir.join(LUTS_DIR), &lut.samples);
    assert!(!file(&a.content).exists());
    assert!(file(&b.content).exists());
}

fn a_picked_lut_changes_the_photo_and_none_takes_it_off(layout: Layout, name: &str) {
    let (mut rt, _) = app(name, layout);
    drop_in(&mut rt, &[("swap.cube", SWAPS_RED_AND_BLUE)]);
    tap(&mut rt, luts_ui::keys::ADD_OK);
    let swap = rt.state.luts.shelf.items()[0].id();
    rt.update(|s, _| crate::settings_ui::close(s));
    app_at_rest(&mut rt);
    let tool = open_the_lut_tool(&mut rt);
    app_at_rest(&mut rt);
    let tile = strip_keys::item(ShelfKind::Luts, swap);
    assert!(rt.find(&tile).is_some(), "{:?}", texts(&rt));

    let steps = |rt: &Runtime<State>| {
        rt.state
            .session
            .doc
            .history()
            .len(crate::history::Dir::Undo)
    };
    assert_eq!(steps(&rt), 0, "opening the tool is no edit");
    tap(&mut rt, &tile);
    app_at_rest(&mut rt);
    let picked = its_lut(&rt, tool).expect("it was picked");
    assert_eq!(rt.state.luts.on_the_shelf(&picked), Some(swap));
    assert_eq!(steps(&rt), 1);
    let rec = rt.state.session.doc.rec().unwrap();
    assert!(
        rec.blobs().iter().any(|(held, _)| *held == picked.samples),
        "the photo keeps the LUT's colors itself"
    );

    tap(&mut rt, &strip_keys::none(ShelfKind::Luts));
    app_at_rest(&mut rt);
    assert_eq!(its_lut(&rt, tool), None);
    assert_eq!(steps(&rt), 2);
}

#[test]
fn a_picked_lut_changes_the_photo_and_none_takes_it_off_on_the_phone() {
    a_picked_lut_changes_the_photo_and_none_takes_it_off(Layout::Phone, "pick-phone");
}

#[test]
fn a_picked_lut_changes_the_photo_and_none_takes_it_off_on_the_desktop() {
    a_picked_lut_changes_the_photo_and_none_takes_it_off(Layout::Desktop, "pick-desktop");
}

#[test]
fn each_tile_shows_the_photo_with_its_own_lut() {
    let (mut rt, _) = app("tiles", Layout::Phone);
    drop_in(&mut rt, &[("swap.cube", SWAPS_RED_AND_BLUE)]);
    tap(&mut rt, luts_ui::keys::ADD_OK);
    rt.update(|s, _| crate::settings_ui::close(s));
    let instance = open_the_lut_tool(&mut rt);
    app_at_rest(&mut rt);
    let swap = rt.state.luts.shelf.items()[0].content.as_a_photo_holds_it();
    let mean = |lut: Option<Lut3d>| {
        let picture = rt.state.picture_of(crate::variations::Variation::Lut {
            instance,
            path: ParamPath::key("lut"),
            lut,
        });
        let (_, _, rgba) = picture.to_rgba().expect("it was drawn");
        let mut sum = [0u64; 3];
        for px in rgba.as_chunks::<4>().0 {
            for c in 0..3 {
                sum[c] += u64::from(px[c]);
            }
        }
        sum.map(|c| (c / (rgba.len() as u64 / 4)) as i64)
    };
    let (without, with) = (mean(None), mean(Some(swap)));
    assert!(
        (without[0] - with[2]).abs() <= 2 && (without[2] - with[0]).abs() <= 2,
        "red and blue trade places: {without:?} {with:?}"
    );
    assert_ne!(without[0], without[2], "the photo tells the two apart");
}

#[test]
fn the_gear_opens_the_luts_in_settings_and_back_returns_to_the_open_tool() {
    let (mut rt, _) = app("gear", Layout::Phone);
    let tool = open_the_lut_tool(&mut rt);
    tap(&mut rt, &strip_keys::manage(ShelfKind::Luts));
    assert!(rt.find(luts_ui::keys::ADD).is_some());
    app_at_rest(&mut rt);
    rt.update(|s, _| crate::settings_ui::back(s));
    rt.frame(1.0 / 60.0);
    assert!(!crate::settings_ui::is_open(&rt.state));
    assert_eq!(panel_view(&rt.state), PanelView::Tool(tool));
}

#[test]
fn changing_a_luts_spaces_leaves_a_photo_that_uses_it_until_it_is_picked_again() {
    let (mut rt, _) = app("spaces", Layout::Phone);
    drop_in(&mut rt, &[("swap.cube", SWAPS_RED_AND_BLUE)]);
    tap(&mut rt, luts_ui::keys::ADD_OK);
    let swap = rt.state.luts.shelf.items()[0].id();
    rt.update(|s, _| crate::settings_ui::close(s));
    let tool = open_the_lut_tool(&mut rt);
    let tile = strip_keys::item(ShelfKind::Luts, swap);
    app_at_rest(&mut rt);
    tap(&mut rt, &tile);
    app_at_rest(&mut rt);
    rt.update(|s, _| change(s, swap, |lut| lut.input = LutSpace::AcesCct));
    app_at_rest(&mut rt);
    let held = its_lut(&rt, tool).unwrap();
    assert_eq!(held.input, LutSpace::Srgb);
    assert_eq!(rt.state.luts.on_the_shelf(&held), Some(swap));
    tap(&mut rt, &tile);
    app_at_rest(&mut rt);
    assert_eq!(its_lut(&rt, tool).unwrap().input, LutSpace::AcesCct);
}

#[test]
fn a_file_is_named_without_its_folder_and_extension() {
    for (file, name) in [
        ("Kodak 2383.cube", "Kodak 2383"),
        ("folder/Look.CUBE", "Look"),
        (".cube", "LUT"),
        ("é", "é"),
    ] {
        assert_eq!(name_of(file), name);
    }
}
