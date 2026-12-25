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

fn is_in_place_from_the_first_frame(rt: &mut Rt, photos: &[PhotoId]) {
    let on_screen: Vec<PhotoId> = (photos.iter().copied())
        .filter(|id| has(rt, &tile(*id)))
        .collect();
    assert!(on_screen.len() > 10, "several rows are on screen");
    let places = |rt: &Rt| -> Vec<[f32; 4]> {
        (on_screen.iter())
            .map(|id| rect_of(rt, &tile(*id)))
            .collect()
    };
    let first_frame = places(rt);
    for _ in 0..FRAMES_OF_ANY_ANIMATION {
        rt.frame(FRAME_SECS);
    }
    assert_eq!(first_frame, places(rt));
}

#[test]
fn removing_a_photo_puts_the_rows_below_in_place_at_once() {
    let (mut rt, ids) = desk_with_a_full_grid();
    tap(&mut rt, &tile(ids[1]));
    press(&mut rt, Key::Delete);
    rt.frame(1.0);
    press(&mut rt, Key::Text(" ".into()));
    assert_eq!(desk_shown_ids(&rt.state).len(), PHOTOS - 1);
    is_in_place_from_the_first_frame(&mut rt, &ids);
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

#[test]
fn a_tagged_photo_leaving_the_untagged_view_puts_the_rows_below_in_place_at_once() {
    use crate::library_ui::desk::tagging::keys;
    let (mut rt, ids) = desk_with_a_full_grid();
    tag_from_the_keyboard(&mut rt, ids[0], "Goa");
    tap(&mut rt, keys::UNTAGGED);
    rt.frame(1.0);
    tap(&mut rt, &tile(ids[1]));
    press(&mut rt, Key::Text("t".into()));
    rt.frame(1.0);
    press(&mut rt, Key::Down);
    press(&mut rt, Key::Enter);
    assert_eq!(desk_shown_ids(&rt.state), &ids[2..]);
    is_in_place_from_the_first_frame(&mut rt, &ids);
}

#[test]
fn choosing_a_tag_puts_the_rows_in_place_at_once() {
    use crate::library_ui::desk::tagging::keys;
    let (mut rt, ids) = desk_with_a_full_grid();
    tag_from_the_keyboard(&mut rt, ids[1], "Goa");
    tap(&mut rt, keys::UNTAGGED);
    assert_eq!(desk_shown_ids(&rt.state).len(), PHOTOS - 1);
    is_in_place_from_the_first_frame(&mut rt, &ids);
}

fn top_of(rt: &Rt, id: PhotoId) -> f32 {
    rect_of(rt, &tile(id))[1]
}

fn height_of(rt: &Rt, id: PhotoId) -> f32 {
    rect_of(rt, &tile(id))[3]
}

#[test]
fn ctrl_plus_and_minus_resize_the_tiles_and_the_size_is_a_setting() {
    use crate::settings::TileSize;
    let (mut rt, ids) = desk_with_a_full_grid();
    let medium = height_of(&rt, ids[0]);
    for larger in ['=', '+'] {
        let before = height_of(&rt, ids[0]);
        press_command(&mut rt, larger);
        assert!(height_of(&rt, ids[0]) > before, "Ctrl+{larger}");
    }
    press_command(&mut rt, '=');
    assert_eq!(rt.state.settings.library_tile_size, TileSize::Largest);
    for _ in 0..2 {
        press_command(&mut rt, '-');
    }
    assert_eq!(height_of(&rt, ids[0]), medium);
    for _ in 0..3 {
        press_command(&mut rt, '-');
    }
    assert_eq!(rt.state.settings.library_tile_size, TileSize::Smallest);
    assert!(height_of(&rt, ids[0]) < medium);
}

#[test]
fn resizing_the_tiles_leaves_the_focused_photo_at_its_height_on_screen() {
    let (mut rt, ids) = desk_with_a_full_grid();
    let focused = ids[PHOTOS / 2];
    rt.update(move |s, _| s.lib.desk.focus = Some(focused));
    let [x, y, w, h] = rect_of(&rt, "desk-lib-grid-scroll");
    let in_the_middle = |rt: &Rt| {
        has(rt, &tile(focused)) && (y + h * 0.25..y + h * 0.6).contains(&top_of(rt, focused))
    };
    for _ in 0..PHOTOS {
        if in_the_middle(&rt) {
            break;
        }
        rt.wheel(x + w / 2.0, y + h / 2.0, -100.0);
        rt.frame(1.0);
    }
    assert!(in_the_middle(&rt), "the test scrolled to it");
    let top = top_of(&rt, focused);
    for size_key in ['=', '-', '-'] {
        press_command(&mut rt, size_key);
        let moved = (top_of(&rt, focused) - top).abs();
        assert!(moved < 1.0, "Ctrl+{size_key} moved it by {moved}");
    }
}
