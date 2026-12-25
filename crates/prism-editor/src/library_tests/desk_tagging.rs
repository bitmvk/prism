use super::*;
use crate::library_ui::desk::tagging::{TagFilter, keys};
use rune::Mods;

fn desk_with_photos(uris: &[&str]) -> (Rt, Vec<PhotoId>) {
    let mut rt = app_on(phone(), None);
    import(&mut rt, uris);
    settle(&mut rt, "imported", idle);
    rt.update(|s, _| crate::editor::set_layout(s, crate::Layout::Desktop));
    rt.set_viewport((1400.0, 900.0), 1.0);
    rt.frame(0.0);
    let ids = desk_shown_ids(&rt.state);
    (rt, ids)
}

fn press(rt: &mut Rt, key: Key, mods: Mods) {
    rt.key(KeyEvent { key, mods });
    rt.frame(1.0 / 60.0);
    rt.frame(1.0);
}

fn type_in(rt: &mut Rt, typed: &str) {
    for c in typed.chars() {
        press(rt, Key::Text(c.to_string()), Mods::default());
    }
}

fn press_photo(rt: &mut Rt, id: PhotoId) {
    tap(rt, &ThumbKey::Library(id).cell_key());
}

fn right_click(rt: &mut Rt, key: &str) {
    rt.frame(0.0);
    let (x, y) = rt.find(key).unwrap_or_else(|| panic!("no element `{key}`"));
    rt.secondary_down(x, y);
    rt.secondary_up(x, y);
    rt.frame(1.0 / 60.0);
}

fn tags_on(rt: &Rt, id: PhotoId) -> Vec<String> {
    let lib = &rt.state.lib.library;
    let on = &lib.get(id).expect("the photo").tags;
    (lib.tags().by_name().iter())
        .filter(|t| on.contains(&t.id))
        .map(|t| t.name.to_string())
        .collect()
}

#[test]
fn the_tags_on_the_selection_are_counted_once_per_change() {
    use crate::test_seam::Seen::{TagsOnTheTargetsCounted, ViewBuilt};
    let (mut rt, ids) = desk_with_photos(&["fake:a", "fake:c"]);
    let counted = |rt: &mut Rt| {
        rt.frame(0.0);
        crate::test_seam::count(TagsOnTheTargetsCounted)
    };
    press_photo(&mut rt, ids[0]);
    let (before, builds) = (counted(&mut rt), crate::test_seam::count(ViewBuilt));
    for _ in 0..3 {
        rt.update(|_, _| {});
        rt.frame(1.0 / 60.0);
    }
    assert!(crate::test_seam::count(ViewBuilt) > builds, "drawn again");
    assert_eq!(counted(&mut rt), before);
    tag_with_the_picker(&mut rt, ids[1], "Goa");
    assert!(counted(&mut rt) > before);
}

fn tag_with_the_picker(rt: &mut Rt, id: PhotoId, name: &str) -> crate::library::TagId {
    press_photo(rt, id);
    type_in(rt, "t");
    type_in(rt, name);
    press(rt, Key::Enter, Mods::default());
    press(rt, Key::Escape, Mods::default());
    let typed = crate::library::TagName::typed(name).unwrap();
    let lib = &rt.state.lib.library;
    lib.tags().named(&typed).expect("the tag was made").id
}

#[test]
fn space_confirms_a_removal_and_ctrl_z_puts_the_photos_back() {
    let (mut rt, ids) = desk_with_photos(&["fake:a", "fake:c"]);
    press_photo(&mut rt, ids[0]);
    press_command(&mut rt, 'a');
    press(&mut rt, Key::Delete, Mods::default());
    assert_eq!(rt.state.lib.confirm, Some(LibraryConfirm::Delete));
    press(&mut rt, Key::Text(" ".into()), Mods::default());
    assert!(!rt.state.lib.desk.preview, "Space doesn't reach the grid");
    assert!(desk_shown_ids(&rt.state).is_empty(), "both were removed");
    press_command(&mut rt, 'z');
    assert_eq!(desk_shown_ids(&rt.state), ids);
}

#[test]
fn keys_leave_the_grid_alone_under_the_removal_dialog() {
    let (mut rt, ids) = desk_with_photos(&["fake:a", "fake:c"]);
    press_photo(&mut rt, ids[0]);
    press(&mut rt, Key::Delete, Mods::default());
    press(&mut rt, Key::Right, Mods::default());
    press_command(&mut rt, 'a');
    type_in(&mut rt, "t");
    assert_eq!(rt.state.lib.selection.ids(), &ids[..1]);
    assert!(rt.state.lib.desk.tag_picker.is_none());
    press(&mut rt, Key::Escape, Mods::default());
    assert_eq!(rt.state.lib.confirm, None);
    assert_eq!(desk_shown_ids(&rt.state), ids, "Escape removes nothing");
}

#[test]
fn space_after_tab_presses_cancel_in_the_removal_dialog() {
    let (mut rt, ids) = desk_with_photos(&["fake:a", "fake:c"]);
    press_photo(&mut rt, ids[0]);
    press(&mut rt, Key::Delete, Mods::default());
    press(&mut rt, Key::Tab, Mods::default());
    press(&mut rt, Key::Text(" ".into()), Mods::default());
    assert_eq!(rt.state.lib.confirm, None);
    assert_eq!(desk_shown_ids(&rt.state), ids);
}

#[test]
fn a_right_click_on_a_photo_shows_its_menu_which_acts_on_the_selection() {
    let (mut rt, ids) = desk_with_photos(&["fake:a", "fake:c"]);
    let goa = tag_with_the_picker(&mut rt, ids[0], "Goa");
    press_command(&mut rt, 'a');
    right_click(&mut rt, &ThumbKey::Library(ids[1]).cell_key());
    assert!(has(&rt, "desk-popup-item-count"), "it names the photos");
    assert!(!has(&rt, "desk-popup-item-edit"), "only one can be edited");
    rt.update(move |_, tx| tx.resolve_popup_menu(Some(&format!("tag-{goa}"))));
    rt.update(|s, _| s.desk.popup_request = None);
    rt.frame(1.0 / 60.0);
    assert_eq!(tags_on(&rt, ids[1]), ["Goa"], "the tag is added to all");
    right_click(&mut rt, &ThumbKey::Library(ids[1]).cell_key());
    tap(&mut rt, "desk-popup-item-remove");
    assert_eq!(rt.state.lib.confirm, Some(LibraryConfirm::Delete));
}

#[test]
fn escape_closes_the_photo_menu_and_keeps_the_selection() {
    let (mut rt, ids) = desk_with_photos(&["fake:a", "fake:c"]);
    right_click(&mut rt, &ThumbKey::Library(ids[0]).cell_key());
    assert!(has(&rt, "desk-popup-item-edit"));
    press(&mut rt, Key::Escape, Mods::default());
    assert!(rt.state.desk.popup_request.is_none());
    assert_eq!(rt.state.lib.selection.ids(), &ids[..1]);
}

#[test]
fn enter_adds_the_typed_tag_and_a_second_enter_closes_without_taking_it_off() {
    let (mut rt, ids) = desk_with_photos(&["fake:a", "fake:c"]);
    press_photo(&mut rt, ids[0]);
    press_command(&mut rt, 'a');
    type_in(&mut rt, "t");
    assert!(has(&rt, keys::TAG_PICKER));
    type_in(&mut rt, "goa trip");
    press(&mut rt, Key::Enter, Mods::default());
    assert!(has(&rt, keys::TAG_PICKER), "it stays open for another tag");
    press(&mut rt, Key::Enter, Mods::default());
    assert!(!has(&rt, keys::TAG_PICKER));
    for &id in &ids {
        assert_eq!(tags_on(&rt, id), ["goa trip"]);
    }
    press_command(&mut rt, 'z');
    assert!(tags_on(&rt, ids[0]).is_empty(), "Ctrl+Z takes it off again");
}

#[test]
fn shift_t_repeats_every_tag_of_the_last_picker_session() {
    let (mut rt, ids) = desk_with_photos(&["fake:a", "fake:c"]);
    press_photo(&mut rt, ids[0]);
    type_in(&mut rt, "t");
    for name in ["Goa", "Family"] {
        type_in(&mut rt, name);
        press(&mut rt, Key::Enter, Mods::default());
    }
    press(&mut rt, Key::Escape, Mods::default());
    press_photo(&mut rt, ids[1]);
    let shift = Mods {
        shift: true,
        ..Mods::default()
    };
    press(&mut rt, Key::Text("T".into()), shift);
    assert_eq!(tags_on(&rt, ids[1]), ["Family", "Goa"]);
}

#[test]
fn pressing_another_photo_closes_the_picker_and_selects_that_photo() {
    let (mut rt, ids) = desk_with_photos(&["fake:a", "fake:c"]);
    press_photo(&mut rt, ids[0]);
    type_in(&mut rt, "t");
    press_photo(&mut rt, ids[1]);
    rt.frame(1.0 / 60.0);
    assert!(!has(&rt, keys::TAG_PICKER));
    assert_eq!(rt.state.lib.selection.ids(), &ids[1..]);
}

#[test]
fn a_photo_tagged_in_the_untagged_view_leaves_at_once_and_the_picker_stays_for_more_tags() {
    let (mut rt, ids) = desk_with_photos(&["fake:a", "fake:b", "fake:c"]);
    tag_with_the_picker(&mut rt, ids[2], "Goa");
    tap(&mut rt, keys::UNTAGGED);
    assert_eq!(desk_shown_ids(&rt.state), &ids[..2]);
    press_photo(&mut rt, ids[0]);
    type_in(&mut rt, "t");
    type_in(&mut rt, "Goa");
    press(&mut rt, Key::Enter, Mods::default());
    assert_eq!(desk_shown_ids(&rt.state), &ids[1..2]);
    assert!(rt.state.lib.selection.is_empty(), "what left is unselected");
    assert!(has(&rt, keys::TAG_PICKER));
    type_in(&mut rt, "Family");
    press(&mut rt, Key::Enter, Mods::default());
    press(&mut rt, Key::Escape, Mods::default());
    assert_eq!(tags_on(&rt, ids[0]), ["Family", "Goa"]);
    assert!(tags_on(&rt, ids[1]).is_empty());
}

#[test]
fn the_arrows_go_on_from_where_a_tagged_photo_left_the_view() {
    for (arrow, reached) in [(Key::Left, 0), (Key::Right, 2)] {
        let (mut rt, ids) = desk_with_photos(&["fake:a", "fake:b", "fake:c", "fake:d"]);
        tag_with_the_picker(&mut rt, ids[3], "Goa");
        tap(&mut rt, keys::UNTAGGED);
        tag_with_the_picker(&mut rt, ids[1], "Goa");
        press(&mut rt, arrow, Mods::default());
        assert_eq!(rt.state.lib.selection.ids(), [ids[reached]]);
    }
}

#[test]
fn ctrl_click_on_a_second_tag_shows_the_photos_with_both() {
    let (mut rt, ids) = desk_with_photos(&["fake:a", "fake:c"]);
    let goa = tag_with_the_picker(&mut rt, ids[0], "Goa");
    tag_with_the_picker(&mut rt, ids[1], "Goa");
    let family = tag_with_the_picker(&mut rt, ids[1], "Family");
    tap(&mut rt, &keys::sidebar_tag(goa));
    assert_eq!(desk_shown_ids(&rt.state), ids);
    let ctrl = Mods {
        ctrl: true,
        ..Mods::default()
    };
    holding(&mut rt, ctrl);
    tap(&mut rt, &keys::sidebar_tag(family));
    holding(&mut rt, Mods::default());
    assert_eq!(desk_shown_ids(&rt.state), &ids[1..]);
    tap(&mut rt, &keys::sidebar_tag(goa));
    tap(&mut rt, &keys::sidebar_tag(goa));
    assert_eq!(rt.state.lib.desk.tag_filter, TagFilter::Off);
}

#[test]
fn search_finds_photos_by_tag() {
    let (mut rt, ids) = desk_with_photos(&["fake:a", "fake:c"]);
    tag_with_the_picker(&mut rt, ids[1], "Goa trip");
    rt.update(|s, _| s.lib.desk.query = rune::TextEdit::new("goa"));
    rt.frame(1.0 / 60.0);
    assert_eq!(desk_shown_ids(&rt.state), &ids[1..]);
}

#[test]
fn a_tag_is_renamed_onto_another_and_deleted_from_its_menu() {
    let (mut rt, ids) = desk_with_photos(&["fake:a", "fake:c"]);
    let beach = tag_with_the_picker(&mut rt, ids[0], "Beach");
    let sea = tag_with_the_picker(&mut rt, ids[1], "Sea");
    right_click(&mut rt, &keys::sidebar_tag(beach));
    tap(&mut rt, "desk-popup-item-rename");
    type_in(&mut rt, "sea");
    press(&mut rt, Key::Enter, Mods::default());
    assert_eq!(tags_on(&rt, ids[0]), ["Sea"], "the two became one");
    right_click(&mut rt, &keys::sidebar_tag(sea));
    tap(&mut rt, "desk-popup-item-delete");
    press(&mut rt, Key::Text(" ".into()), Mods::default());
    assert!(rt.state.lib.library.tags().is_empty());
    press_command(&mut rt, 'z');
    assert_eq!(tags_on(&rt, ids[0]), ["Sea"]);
}

#[test]
fn the_info_panel_adds_a_tag_to_all_and_takes_it_off() {
    let (mut rt, ids) = desk_with_photos(&["fake:a", "fake:c"]);
    let goa = tag_with_the_picker(&mut rt, ids[0], "Goa");
    press_command(&mut rt, 'a');
    tap(&mut rt, &keys::info_tag(goa));
    assert_eq!(tags_on(&rt, ids[1]), ["Goa"]);
    tap(&mut rt, &keys::info_remove_tag(goa));
    assert!(ids.iter().all(|&id| tags_on(&rt, id).is_empty()));
}

#[test]
fn a_photo_removed_from_a_watched_folder_stays_removed_until_its_file_is_opened() {
    let root = temp_dir("desk-removed").join("Trip");
    std::fs::create_dir_all(&root).unwrap();
    for name in ["a.png", "b.png"] {
        std::fs::write(root.join(name), png(160, 100, 40)).unwrap();
    }
    let mut rt = desk_on(phone());
    let read_the_folder = |rt: &mut Rt| {
        let folder = root.clone();
        rt.update(move |s, _| crate::library_ui::desk::scan::link_folder(s, folder));
        settle(rt, "folder read", |s| {
            idle(s) && !s.lib.desk.in_flight() && !s.lib.library.holds_any()
        });
        rt.frame(1.0 / 60.0);
    };
    read_the_folder(&mut rt);
    let ids = desk_shown_ids(&rt.state);
    press_photo(&mut rt, ids[0]);
    press(&mut rt, Key::Delete, Mods::default());
    press(&mut rt, Key::Enter, Mods::default());
    read_the_folder(&mut rt);
    assert_eq!(desk_shown_ids(&rt.state), &ids[1..], "it stays removed");
    let both = ["a.png", "b.png"].map(|name| root.join(name));
    rt.update(move |s, _| crate::library_ui::desk::scan::opened_files(s, &both));
    rt.update(|s, _| s.lib.desk.collection = crate::library_ui::desk::Collection::All);
    rt.frame(1.0 / 60.0);
    assert_eq!(desk_shown_ids(&rt.state).len(), 2);
}
