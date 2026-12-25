use super::*;
use rune::Mods;

const PHOTOS: usize = 60;
const FRAME_SECS: f64 = 1.0 / 60.0;
const FRAMES_OF_ANY_ANIMATION: usize = 60;

fn desk_with_a_full_grid() -> (Rt, Vec<PhotoId>) {
    let uris: Vec<String> = (0..PHOTOS).map(|i| format!("fake:{i}")).collect();
    let shapes = [(30, 20), (20, 30), (40, 20), (20, 20)];
    let media = FakeMedia::with(
        (uris.iter().enumerate())
            .map(|(i, uri)| {
                let name = format!("{i:02}.png");
                let (w, h) = shapes[i % shapes.len()];
                (
                    item(uri, &name, "Camera", 1_000_000 - i as i64),
                    png(w, h, i as u8),
                )
            })
            .collect(),
    );
    let mut rt = desk_on(media);
    let paths: Vec<std::path::PathBuf> = uris.iter().map(Into::into).collect();
    rt.update(move |s, _| crate::library_ui::desk::scan::opened_files(s, &paths));
    settle(&mut rt, "placed", |s| {
        desk_shown_ids(s).len() == PHOTOS && idle(s)
    });
    rt.frame(1.0);
    let ids = desk_shown_ids(&rt.state);
    (rt, ids)
}

fn tile(id: PhotoId) -> String {
    ThumbKey::Library(id).cell_key()
}

fn press(rt: &mut Rt, key: Key) {
    rt.key(KeyEvent {
        key,
        mods: Mods::default(),
    });
    rt.frame(FRAME_SECS);
}

fn places(rt: &Rt, photos: &[PhotoId]) -> HashMap<PhotoId, [f32; 4]> {
    let photo_of_tile: HashMap<String, PhotoId> =
        (photos.iter()).map(|id| (tile(*id), *id)).collect();
    (rt.elements().into_iter())
        .filter(|e| !e.exiting)
        .filter_map(|e| Some((*photo_of_tile.get(e.key.as_deref()?)?, e.rect)))
        .collect()
}

fn glides_straight_to_its_place(
    rt: &mut Rt,
    before: &HashMap<PhotoId, [f32; 4]>,
    photos: &[PhotoId],
) {
    let mut seen = vec![places(rt, photos)];
    for _ in 0..FRAMES_OF_ANY_ANIMATION {
        rt.frame(FRAME_SECS);
        seen.push(places(rt, photos));
    }
    let landed = seen.last().unwrap().clone();
    let on_screen_throughout: Vec<PhotoId> = (before.keys().copied())
        .filter(|id| seen.iter().all(|frame| frame.contains_key(id)))
        .collect();
    assert!(on_screen_throughout.len() > 10, "several rows are followed");
    let mut moved = 0;
    for id in on_screen_throughout {
        let (from, to) = (before[&id], landed[&id]);
        moved += usize::from(from != to);
        for frame in &seen {
            for side in 0..4 {
                let range = from[side].min(to[side]) - 1.0..=from[side].max(to[side]) + 1.0;
                assert!(
                    range.contains(&frame[&id][side]),
                    "{id} strays from {from:?} to {to:?}: {:?}",
                    frame[&id]
                );
            }
        }
        if from[1] != to[1] {
            assert!(
                seen.iter().any(|f| f[&id] != from && f[&id] != to),
                "{id} jumps"
            );
        }
    }
    assert!(moved > 0, "the photos after it move");
}

fn drawn(rt: &Rt, id: PhotoId) -> Option<([f32; 4], f32)> {
    rt.presented(&crate::library_ui::desk::leaving::keys::leaving(id))
}

fn shrinks_and_fades_from(rt: &mut Rt, id: PhotoId, place: [f32; 4]) {
    let (start, opacity) = drawn(rt, id).expect("the photo that left is still drawn");
    assert_near(start, place, "it leaves from its own place");
    assert_eq!(opacity, 1.0);
    for _ in 0..4 {
        rt.frame(FRAME_SECS);
    }
    let (middle, opacity) = drawn(rt, id).expect("it is still fading");
    assert!(middle[2] < place[2] && middle[3] < place[3], "it shrinks");
    assert!((0.05..0.95).contains(&opacity), "it fades: {opacity}");
    for _ in 0..FRAMES_OF_ANY_ANIMATION {
        rt.frame(FRAME_SECS);
    }
    assert_eq!(drawn(rt, id), None, "then it is gone");
}

fn ask_to_remove(rt: &mut Rt, id: PhotoId) {
    tap(rt, &tile(id));
    press(rt, Key::Delete);
    rt.frame(1.0);
}

fn confirm(rt: &mut Rt) {
    press(rt, Key::Text(" ".into()));
}

#[test]
fn the_photos_after_a_removed_one_glide_straight_to_their_places() {
    let (mut rt, ids) = desk_with_a_full_grid();
    ask_to_remove(&mut rt, ids[1]);
    let before = places(&rt, &ids);
    confirm(&mut rt);
    assert_eq!(desk_shown_ids(&rt.state).len(), PHOTOS - 1);
    glides_straight_to_its_place(&mut rt, &before, &ids);
}

#[test]
fn a_removed_photo_shrinks_and_fades_where_it_was_in_a_scrolled_grid() {
    let (mut rt, ids) = desk_with_a_full_grid();
    let removed = ids[PHOTOS / 2];
    scroll_to_the_middle(&mut rt, removed);
    ask_to_remove(&mut rt, removed);
    let place = element_rect(&rt, &tile(removed));
    confirm(&mut rt);
    shrinks_and_fades_from(&mut rt, removed, place);
}

#[test]
fn removing_every_photo_fades_them_out_over_the_empty_library() {
    let (mut rt, ids) = desk_with_a_full_grid();
    press_command(&mut rt, 'a');
    press(&mut rt, Key::Delete);
    rt.frame(1.0);
    let place = element_rect(&rt, &tile(ids[0]));
    confirm(&mut rt);
    assert!(desk_shown_ids(&rt.state).is_empty());
    shrinks_and_fades_from(&mut rt, ids[0], place);
}

fn tag_from_the_keyboard(rt: &mut Rt, id: PhotoId, name: &str) {
    tap(rt, &tile(id));
    press(rt, Key::Text("t".into()));
    rt.frame(1.0);
    for typed in name.chars() {
        press(rt, Key::Text(typed.into()));
    }
    press(rt, Key::Enter);
    press(rt, Key::Escape);
    rt.frame(1.0);
}

fn about_to_tag_a_photo_in_the_untagged_view() -> (Rt, Vec<PhotoId>) {
    use crate::library_ui::desk::tagging::keys;
    let (mut rt, ids) = desk_with_a_full_grid();
    tag_from_the_keyboard(&mut rt, ids[0], "Goa");
    tap(&mut rt, keys::UNTAGGED);
    rt.frame(1.0);
    tap(&mut rt, &tile(ids[1]));
    press(&mut rt, Key::Text("t".into()));
    rt.frame(1.0);
    press(&mut rt, Key::Down);
    (rt, ids[1..].to_vec())
}

#[test]
fn a_photo_tagged_in_the_untagged_view_leaves_and_the_others_glide_to_their_places() {
    let (mut rt, untagged) = about_to_tag_a_photo_in_the_untagged_view();
    let before = places(&rt, &untagged);
    press(&mut rt, Key::Enter);
    assert_eq!(desk_shown_ids(&rt.state), &untagged[1..]);
    assert!(drawn(&rt, untagged[0]).is_some());
    glides_straight_to_its_place(&mut rt, &before, &untagged[1..]);
    assert_eq!(drawn(&rt, untagged[0]), None);
}

#[test]
fn a_photo_tagged_in_the_untagged_view_shrinks_and_fades_where_it_was() {
    let (mut rt, untagged) = about_to_tag_a_photo_in_the_untagged_view();
    let place = element_rect(&rt, &tile(untagged[0]));
    press(&mut rt, Key::Enter);
    shrinks_and_fades_from(&mut rt, untagged[0], place);
}

fn scroll_to_the_middle(rt: &mut Rt, id: PhotoId) {
    let [x, y, w, h] = element_rect(rt, "desk-lib-grid-scroll");
    let in_the_middle =
        |rt: &Rt| has(rt, &tile(id)) && (y + h * 0.25..y + h * 0.6).contains(&top_of(rt, id));
    for _ in 0..PHOTOS {
        if in_the_middle(rt) {
            return;
        }
        rt.wheel(x + w / 2.0, y + h / 2.0, -100.0);
        rt.frame(1.0);
    }
    panic!("scrolling never brought it to the middle");
}

#[test]
fn resizing_the_tiles_grows_and_shrinks_them_gradually() {
    let (mut rt, ids) = desk_with_a_full_grid();
    for size_key in ['=', '-'] {
        let before = places(&rt, &ids);
        press_command(&mut rt, size_key);
        glides_straight_to_its_place(&mut rt, &before, &ids);
        assert_ne!(element_rect(&rt, &tile(ids[0]))[3], before[&ids[0]][3]);
    }
}

fn resize_and_land(rt: &mut Rt, size_key: char) {
    press_command(rt, size_key);
    rt.frame(1.0);
}

fn top_of(rt: &Rt, id: PhotoId) -> f32 {
    element_rect(rt, &tile(id))[1]
}

fn height_of(rt: &Rt, id: PhotoId) -> f32 {
    element_rect(rt, &tile(id))[3]
}

#[test]
fn ctrl_plus_and_minus_resize_the_tiles_and_the_size_is_a_setting() {
    use crate::settings::TileSize;
    let (mut rt, ids) = desk_with_a_full_grid();
    let medium = height_of(&rt, ids[0]);
    for larger in ['=', '+'] {
        let before = height_of(&rt, ids[0]);
        resize_and_land(&mut rt, larger);
        assert!(height_of(&rt, ids[0]) > before, "Ctrl+{larger}");
    }
    resize_and_land(&mut rt, '=');
    assert_eq!(rt.state.settings.library_tile_size, TileSize::Largest);
    for _ in 0..2 {
        resize_and_land(&mut rt, '-');
    }
    assert_eq!(height_of(&rt, ids[0]), medium);
    for _ in 0..3 {
        resize_and_land(&mut rt, '-');
    }
    assert_eq!(rt.state.settings.library_tile_size, TileSize::Smallest);
    assert!(height_of(&rt, ids[0]) < medium);
}

#[test]
fn resizing_the_tiles_leaves_the_focused_photo_at_its_height_on_screen() {
    let (mut rt, ids) = desk_with_a_full_grid();
    let focused = ids[PHOTOS / 2];
    rt.update(move |s, _| s.lib.desk.focus = Some(focused));
    scroll_to_the_middle(&mut rt, focused);
    let top = top_of(&rt, focused);
    for size_key in ['=', '-', '-'] {
        resize_and_land(&mut rt, size_key);
        let moved = (top_of(&rt, focused) - top).abs();
        assert!(moved < 1.0, "Ctrl+{size_key} moved it by {moved}");
    }
}

fn edit(rt: &mut Rt, id: PhotoId) {
    rt.update(move |s, _| crate::library_ui::open_photo(s, id));
    settle(rt, "open", |s| {
        s.lib.editing == Some(id) && s.has_preview && idle(s)
    });
}

fn return_to_the_library(rt: &mut Rt) {
    rt.update(|s, _| crate::library_ui::show_library(s));
    rt.frame(FRAME_SECS);
}

fn is_centred(rt: &Rt, id: PhotoId) {
    let [_, y, _, h] = element_rect(rt, "desk-lib-grid-scroll");
    let off_centre = top_of(rt, id) + height_of(rt, id) / 2.0 - (y + h / 2.0);
    assert!(off_centre.abs() < 4.0, "{id} is {off_centre} off centre");
}

fn is_centred_and_stays(rt: &mut Rt, id: PhotoId) {
    is_centred(rt, id);
    for _ in 0..FRAMES_OF_ANY_ANIMATION {
        rt.frame(FRAME_SECS);
        is_centred(rt, id);
    }
}

#[test]
fn the_rows_fill_the_grid_exactly() {
    let (rt, ids) = desk_with_a_full_grid();
    let [x, _, w, _] = element_rect(&rt, "desk-lib-grid-scroll");
    let first_row = (places(&rt, &ids).into_values()).filter(|r| r[1] == top_of(&rt, ids[0]));
    let right = first_row.map(|r| r[0] + r[2]).fold(0.0, f32::max);
    let pad = element_rect(&rt, &tile(ids[0]))[0] - x;
    assert!((x + w - right - pad).abs() < 0.5, "even margins");
}

#[test]
fn the_photo_the_editor_closes_is_centred_in_the_library() {
    let (mut rt, ids) = desk_with_a_full_grid();
    let photo = ids[PHOTOS / 2];
    edit(&mut rt, photo);
    return_to_the_library(&mut rt);
    is_centred_and_stays(&mut rt, photo);
    assert_eq!(rt.state.lib.desk.focus, Some(photo));
}

#[test]
fn a_photo_left_while_it_still_opens_is_centred_in_the_library() {
    let (mut rt, ids) = desk_with_a_full_grid();
    let photo = ids[PHOTOS / 2];
    rt.update(move |s, _| crate::library_ui::open_photo(s, photo));
    assert_eq!(rt.state.lib.editing, None);
    return_to_the_library(&mut rt);
    is_centred_and_stays(&mut rt, photo);
}

#[test]
fn the_photo_the_editor_closes_is_centred_after_the_window_was_resized() {
    let (mut rt, ids) = desk_with_a_full_grid();
    let photo = ids[PHOTOS / 2];
    edit(&mut rt, photo);
    rt.set_viewport((1100.0, 700.0), 1.0);
    for _ in 0..FRAMES_OF_ANY_ANIMATION {
        rt.frame(FRAME_SECS);
    }
    return_to_the_library(&mut rt);
    is_centred_and_stays(&mut rt, photo);
}

#[test]
fn an_edited_photo_that_left_the_unedited_view_centres_the_one_after_it() {
    let (mut rt, ids) = desk_with_a_full_grid();
    let (photo, next) = (ids[PHOTOS / 2], ids[PHOTOS / 2 + 1]);
    rt.update(|s, _| s.lib.desk.chip = crate::library_ui::desk::Chip::Unedited);
    rt.frame(1.0);
    edit(&mut rt, photo);
    let tool = crate::bakes::tests::add(&mut rt, "bitmvk.tone");
    let exposure = param_path!("tone.exposure");
    rt.update(|s, _| set_param(s, tool, exposure, 0.7, Progress::Completed));
    return_to_the_library(&mut rt);
    assert!(!desk_shown_ids(&rt.state).contains(&photo));
    is_centred(&rt, next);
}
