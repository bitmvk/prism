use super::*;
use crate::app_tests::{element_rect, idle, open_via, opened, settle, tap, toast_text};
use crate::history::Dir;
use crate::masks::tests::{Rt, on_photo, settled};
use crate::readback::OffTheUiThread;
use prism_core::tool::ToolId;

const RED_ORANGE: [u8; 3] = [205, 95, 50];
const BLUE: [u8; 3] = [50, 80, 190];
const GREY: [u8; 3] = [120, 120, 120];
const ON_RED_ORANGE: [f32; 2] = [0.15, 0.5];
const ON_BLUE: [f32; 2] = [0.5, 0.5];
const ON_GREY: [f32; 2] = [0.85, 0.5];

struct Hsl {
    rt: Rt,
    id: InstanceId,
}

impl Hsl {
    fn on_a_photo_of(colors: &'static [[u8; 3]]) -> Self {
        let column = 300 / colors.len() as u32;
        let img = image::RgbImage::from_fn(column * colors.len() as u32, 200, |x, _| {
            image::Rgb(colors[(x / column) as usize])
        });
        let mut png = std::io::Cursor::new(Vec::new());
        img.write_to(&mut png, image::ImageFormat::Png).unwrap();
        let mut rt = opened();
        open_via(&mut rt, "columns.png", png.into_inner());
        settle(&mut rt, "the photo", |s| {
            s.has_preview && idle(s) && s.session.photo.name == "columns.png"
        });
        rt.update(|s, _| crate::add_tool(s, &ToolId::new("bitmvk.hsl")));
        settled(&mut rt);
        let id = rt.state.open_tool_id().expect("HSL is open");
        Self { rt, id }
    }

    fn picking() -> Self {
        let mut hsl = Self::on_a_photo_of(&[RED_ORANGE, BLUE, GREY]);
        hsl.press(keys::button);
        hsl
    }

    fn showing(&self) -> Showing {
        Showing::of(&self.rt.state, self.id)
    }

    fn press_the_eyedropper_if_it_is_down(&mut self) {
        if self.showing() == Showing::PickedColors {
            let selected = self.selected().expect("a color is selected");
            self.press(|id| keys::swatch(id, selected));
        }
    }

    fn touch_again_with_the_eyedropper(&mut self, at: [f32; 2]) {
        self.press_the_eyedropper_if_it_is_down();
        assert_eq!(self.showing(), Showing::PickedColorsWithTheEyedropper);
        self.tap_the_photo(at);
    }

    fn wait(&mut self, secs: f32) {
        for _ in 0..(secs * 10.0) as usize {
            self.rt.frame(0.1);
        }
        settled(&mut self.rt);
    }

    fn press_a_fixed_color(&mut self) {
        self.press(|id| widgets::band_swatch_key(id, &ParamPath::key("bands"), 0));
    }

    fn shows_the_sliders(&self) -> bool {
        (self.rt.elements().iter())
            .any(|e| !e.exiting && e.label.as_deref().is_some_and(|l| l.starts_with("Red hue")))
    }

    fn press(&mut self, key: impl Fn(InstanceId) -> String) {
        tap(&mut self.rt, &key(self.id));
        settled(&mut self.rt);
    }

    fn shows(&self, key: &str) -> bool {
        (self.rt.elements().iter()).any(|e| e.key.as_deref() == Some(key) && !e.exiting)
    }

    fn colors(&self) -> Vec<PickedColor> {
        colors_in(self.rt.state.find_instance(self.id).unwrap().params())
    }

    fn shown(&self) -> Shown {
        Shown::now(&self.rt.state, self.id).expect("HSL picks colors")
    }

    fn selected(&self) -> Option<usize> {
        self.shown().picks.selected_index()
    }

    fn working(&self, [r, g, b]: [u8; 3]) -> [f32; 3] {
        let color = Color::srgb_u8(r, g, b);
        let working = self.shown().working;
        rgb_matrix(&Primaries::REC709, &working.primaries)
            .apply([color.r, color.g, color.b].map(f64::from))
            .map(|v| v as f32)
    }

    fn is_near(&self, picked: &PickedColor, rgb: [u8; 3]) -> bool {
        let wanted = self.working(rgb);
        (0..3).all(|c| (picked.color[c] - wanted[c]).abs() < 0.03)
    }

    fn move_by(&mut self, (x, y): (f32, f32), [dx, dy]: [f32; 2]) {
        for step in 1..=6 {
            let t = step as f32 / 6.0;
            self.rt.pointer_move(x + dx * t, y + dy * t);
            self.rt.frame(1.0 / 60.0);
        }
    }

    fn read_the_photo(&mut self) {
        settle(&mut self.rt, "the color under the finger", |s| {
            !s.eyedropper.in_flight() && !s.color_pick.in_flight()
        });
    }

    fn drag_from(&mut self, at: (f32, f32), by: [f32; 2]) {
        self.rt.frame(1.0);
        self.rt.pointer_down(at.0, at.1);
        self.rt.frame(1.0 / 60.0);
        self.read_the_photo();
        self.move_by(at, by);
        self.rt.pointer_up(at.0 + by[0], at.1 + by[1]);
        settled(&mut self.rt);
    }

    fn drag_on_the_photo(&mut self, from: [f32; 2], to: [f32; 2]) {
        let (at, end) = (on_photo(&self.rt, from), on_photo(&self.rt, to));
        self.drag_from(at, [end.0 - at.0, end.1 - at.1]);
    }

    fn tap_the_photo(&mut self, at: [f32; 2]) {
        self.drag_on_the_photo(at, at);
    }

    fn drag_the(&mut self, key: impl Fn(InstanceId) -> String, by: [f32; 2]) {
        let [x, y, w, h] = element_rect(&self.rt, &key(self.id));
        self.drag_from((x + w * 0.5, y + h * 0.5), by);
    }

    fn set_the_tolerance(&mut self, index: usize, to: f32) {
        let (id, path) = (self.id, PickedList::path_of(index, TOLERANCE));
        self.rt.update(move |s, _| {
            crate::set_param(s, id, crate::Field::param(path), to, Progress::Completed);
        });
        settled(&mut self.rt);
    }

    fn area_at(&self, [u, v]: [f32; 2]) -> Option<[u8; 4]> {
        let area = area_shown(&self.rt.state)?;
        let (w, h, px) = area.to_rgba(&OffTheUiThread::checked_by_a_test())?;
        let at = (h as f32 * v) as usize * w as usize + (w as f32 * u) as usize;
        px[at * 4..at * 4 + 4].try_into().ok()
    }

    fn covers(&self, at: [f32; 2]) -> bool {
        self.area_at(at).is_some_and(|px| px[3] > 60)
    }

    fn steps(&self) -> usize {
        self.rt.state.session.doc.history().len(Dir::Undo)
    }

    fn undo(&mut self) {
        tap(&mut self.rt, "undo");
        settled(&mut self.rt);
    }
}

#[test]
fn a_touch_picks_once_and_the_eyedropper_on_the_color_moves_it() {
    let mut hsl = Hsl::picking();
    let steps = hsl.steps();
    hsl.drag_on_the_photo(ON_BLUE, ON_RED_ORANGE);
    assert_eq!(hsl.steps(), steps + 1);
    assert!(hsl.is_near(&hsl.colors()[0], RED_ORANGE), "where it lifted");
    assert_eq!(hsl.showing(), Showing::PickedColors);
    let colors = hsl.colors();
    hsl.drag_on_the_photo(ON_BLUE, ON_GREY);
    assert_eq!(hsl.colors(), colors, "one touch, one pick");

    hsl.drag_the(keys::field, [30.0, 20.0]);
    let changed = hsl.colors()[0];
    hsl.touch_again_with_the_eyedropper(ON_BLUE);
    assert_eq!(hsl.colors().len(), 1);
    assert!(hsl.is_near(&hsl.colors()[0], BLUE));
    assert_eq!(hsl.colors()[0].change, changed.change, "its change stays");
    assert_eq!(hsl.showing(), Showing::PickedColors);
}

#[test]
fn the_panel_and_the_area_follow_the_finger_before_it_lifts() {
    let mut hsl = Hsl::picking();
    let (from, to) = (on_photo(&hsl.rt, ON_RED_ORANGE), on_photo(&hsl.rt, ON_BLUE));
    hsl.rt.pointer_down(from.0, from.1);
    hsl.read_the_photo();
    assert!(hsl.is_near(&hsl.shown().picks.colors[0], RED_ORANGE));
    assert!(hsl.covers(ON_RED_ORANGE) && !hsl.covers(ON_BLUE));
    assert!(hsl.shows(eyedropper::keys::LOUPE) && hsl.shows(keys::AREA));
    hsl.move_by(from, [to.0 - from.0, to.1 - from.1]);
    hsl.rt.frame(0.2);
    hsl.read_the_photo();
    assert!(hsl.is_near(&hsl.shown().picks.colors[0], BLUE));
    assert!(hsl.covers(ON_BLUE) && !hsl.covers(ON_RED_ORANGE));
    assert!(hsl.colors().is_empty(), "the edit waits for the lift");
    hsl.rt.pointer_up(to.0, to.1);
    settled(&mut hsl.rt);
    assert_eq!(hsl.colors().len(), 1);
    assert!(!hsl.shows(eyedropper::keys::LOUPE) && hsl.covers(ON_BLUE));
}

#[test]
fn a_tap_that_lifts_before_the_color_is_read_still_picks_it() {
    let mut hsl = Hsl::picking();
    let (x, y) = on_photo(&hsl.rt, ON_BLUE);
    hsl.rt.pointer_down(x, y);
    hsl.rt.pointer_up(x, y);
    settled(&mut hsl.rt);
    assert!(hsl.is_near(&hsl.colors()[0], BLUE));
}

#[test]
fn a_cancelled_touch_or_a_grey_changes_nothing_and_keeps_the_eyedropper() {
    let mut hsl = Hsl::picking();
    hsl.tap_the_photo(ON_GREY);
    assert_eq!(toast_text(&hsl.rt.state), "No color here");
    assert!(hsl.colors().is_empty() && !hsl.shows(&keys::field(hsl.id)));
    let steps = hsl.steps();
    let at = on_photo(&hsl.rt, ON_BLUE);
    hsl.rt.pointer_down(at.0, at.1);
    hsl.read_the_photo();
    hsl.rt.cancel_pointer();
    settled(&mut hsl.rt);
    assert!(hsl.colors().is_empty() && hsl.steps() == steps);
    assert_eq!(hsl.showing(), Showing::PickedColorsWithTheEyedropper);
    hsl.tap_the_photo(ON_RED_ORANGE);
    assert!(hsl.is_near(&hsl.colors()[0], RED_ORANGE));
}

#[test]
fn a_drag_on_the_field_or_the_strip_changes_the_selected_color() {
    let mut hsl = Hsl::picking();
    hsl.tap_the_photo(ON_RED_ORANGE);
    let steps = hsl.steps();
    hsl.drag_the(keys::field, [30.0, 20.0]);
    let Change([hue, saturation, luminance]) = hsl.colors()[0].change;
    assert!(hue > 10.0 && saturation < -10.0 && luminance == 0.0);
    assert_eq!(hsl.steps(), steps + 1);
    hsl.drag_the(keys::strip, [0.0, -20.0]);
    assert!(hsl.colors()[0].change.of(Part::Luminance) > 10.0);
}

#[test]
fn each_change_is_typed_in_like_the_value_of_a_slider() {
    let mut hsl = Hsl::picking();
    hsl.tap_the_photo(ON_RED_ORANGE);
    let id = hsl.id;
    for (part, typed) in Part::ALL.into_iter().zip([20.0, -35.0, 60.0]) {
        let path = crate::Field::param(PickedList::path_of(0, part.key()));
        hsl.press(|_| widgets::keys::value(&crate::param_key(id, &path)));
        assert!(hsl.rt.state.value_entry.is_open(), "{part:?}");
        hsl.rt.update(move |s, _| {
            s.value_entry.type_text(&typed.to_string());
            crate::value_entry::apply(s);
        });
        settled(&mut hsl.rt);
        assert_eq!(hsl.colors()[0].change.of(part), typed);
    }
}

#[test]
fn one_more_takes_the_next_touch_even_on_a_color_picked_before() {
    let mut hsl = Hsl::picking();
    hsl.tap_the_photo(ON_RED_ORANGE);
    hsl.press(keys::one_more);
    assert_eq!(hsl.selected(), None);
    assert_eq!(hsl.showing(), Showing::PickedColorsWithTheEyedropper);
    hsl.tap_the_photo(ON_RED_ORANGE);
    assert_eq!((hsl.colors().len(), hsl.selected()), (2, Some(1)));
    assert_eq!(hsl.showing(), Showing::PickedColors);
    hsl.press(keys::one_more);
    hsl.press(|id| keys::swatch(id, 0));
    assert_eq!(hsl.selected(), Some(0));
    let put_down_by_another_color = Showing::PickedColors;
    assert_eq!(hsl.showing(), put_down_by_another_color);
    hsl.press(keys::remove);
    assert_eq!((hsl.colors().len(), hsl.selected()), (1, Some(0)));
    hsl.undo();
    assert_eq!(hsl.colors().len(), 2);
}

#[test]
fn there_is_room_for_as_many_colors_as_the_tool_holds() {
    let mut hsl = Hsl::picking();
    let list = PickedList::of_the_tool(&hsl.rt.state, hsl.id).unwrap();
    let color = PickedColor {
        color: hsl.working(BLUE),
        change: Change([10.0, 0.0, 0.0]),
        ..list.fresh
    };
    let (id, colors) = (hsl.id, vec![color; list.max_len]);
    hsl.rt.update(move |s, _| store(s, id, &colors));
    settled(&mut hsl.rt);
    assert!(!hsl.shows(&keys::one_more(hsl.id)));
    hsl.press(|id| keys::swatch(id, 0));
    hsl.touch_again_with_the_eyedropper(ON_RED_ORANGE);
    assert_eq!(hsl.colors().len(), list.max_len);
    assert!(hsl.is_near(&hsl.colors()[0], RED_ORANGE));
}

#[test]
fn the_area_shows_for_a_while_or_stays_on_by_its_button() {
    let mut hsl = Hsl::picking();
    hsl.tap_the_photo(ON_BLUE);
    assert!(hsl.covers(ON_BLUE) && !hsl.covers(ON_RED_ORANGE) && !hsl.covers(ON_GREY));
    hsl.wait(1.0);
    assert!(hsl.covers(ON_BLUE), "long enough to see it");
    hsl.wait(3.0);
    assert!(!hsl.shows(keys::AREA), "gone by itself");
    hsl.set_the_tolerance(0, 40.0);
    assert!(hsl.covers(ON_BLUE), "a change of the tolerance shows it");
    hsl.drag_the(keys::field, [30.0, 0.0]);
    assert!(!hsl.shows(keys::AREA), "a change of the color hides it");
    hsl.press(keys::show_area);
    hsl.drag_the(keys::field, [-10.0, 0.0]);
    hsl.wait(5.0);
    assert!(hsl.covers(ON_BLUE), "kept on");
    hsl.press(keys::show_area);
    assert!(!hsl.shows(keys::AREA));
}

#[test]
fn the_area_is_the_red_of_the_masks_over_every_color() {
    let mut hsl = Hsl::picking();
    for at in [ON_BLUE, ON_RED_ORANGE] {
        hsl.press_the_eyedropper_if_it_is_down();
        hsl.tap_the_photo(at);
        let [r, g, b, _] = hsl.area_at(at).expect("the area is shown");
        assert_eq!([r, g, b], crate::masks::OVERLAY_RGB);
    }
}

#[test]
fn the_app_and_the_tool_agree_on_what_a_picked_color_covers() {
    const COLORS: &[[u8; 3]] = &[
        BLUE,
        [50, 110, 190],
        [60, 140, 190],
        [120, 80, 190],
        [100, 115, 150],
        GREY,
    ];
    let mut hsl = Hsl::on_a_photo_of(COLORS);
    hsl.press(keys::button);
    let on = |column: usize| [(column as f32 + 0.5) / COLORS.len() as f32, 0.5];
    hsl.tap_the_photo(on(0));
    for tolerance in [15.0, 25.0, 60.0] {
        hsl.set_the_tolerance(0, tolerance);
        let (picked, working) = (hsl.colors()[0], hsl.shown().working);
        for (column, rgb) in COLORS.iter().enumerate() {
            let drawn = f32::from(hsl.area_at(on(column)).unwrap()[3]) / 255.0;
            let drawn = drawn / crate::masks::OVERLAY_ALPHA;
            let share = picked.share_of(&working, hsl.working(*rgb));
            assert!(
                (drawn - share).abs() < 0.05,
                "{rgb:?} at {tolerance}: {drawn} drawn, {share} here"
            );
        }
    }
}

#[test]
fn a_swatch_shows_the_color_as_the_photo_does_after_the_change() {
    let mut hsl = Hsl::picking();
    hsl.tap_the_photo(ON_BLUE);
    hsl.drag_the(keys::field, [30.0, 15.0]);
    hsl.drag_the(keys::strip, [0.0, -12.0]);
    let shown = hsl.shown();
    let after = shown.before_and_after(&shown.picks.colors[0]).after;
    let preview = &hsl.rt.state.preview;
    let (w, h, px) = preview
        .to_rgba(&OffTheUiThread::checked_by_a_test())
        .unwrap();
    let at = (h as usize / 2 * w as usize + w as usize / 2) * 4;
    let drawn = Color::srgb_u8(px[at], px[at + 1], px[at + 2]);
    for (a, b) in [(after.r, drawn.r), (after.g, drawn.g), (after.b, drawn.b)] {
        let [a, b] = [a, b].map(widgets::encode_srgb_channel);
        assert!((a - b).abs() < 0.04, "{after:?} shown, {drawn:?} drawn");
    }
}

#[test]
fn the_area_is_found_inside_a_mask_too() {
    let mut hsl = Hsl::picking();
    hsl.tap_the_photo(ON_BLUE);
    let id = hsl.id;
    hsl.rt.update(move |s, _| {
        s.apply(crate::Change::COMPLETED, |rec| {
            let stack = rec.mask_stack("", prism_core::edit::Mask::default());
            let mask = stack.id();
            rec.insert(
                crate::Place::Stack,
                0,
                prism_core::edit::StackEntry::Masked(stack),
            );
            let tool = rec.take(id).expect("HSL is in the stack");
            rec.insert(crate::Place::Mask(mask), 0, tool);
        });
    });
    settled(&mut hsl.rt);
    if hsl.showing() == Showing::FixedColors {
        hsl.press(keys::button);
    }
    hsl.rt.update(|s, _| s.color_pick.area_is = AreaIs::KeptOn);
    settled(&mut hsl.rt);
    assert!(hsl.covers(ON_BLUE) && !hsl.covers(ON_RED_ORANGE));
}

#[test]
fn the_picked_colors_show_only_while_the_ninth_button_is_chosen() {
    let mut hsl = Hsl::on_a_photo_of(&[RED_ORANGE, BLUE, GREY]);
    let a_fixed_color = widgets::band_swatch_key(hsl.id, &ParamPath::key("bands"), 0);
    let before = on_photo(&hsl.rt, [0.0, 0.0]);
    assert!(hsl.shows_the_sliders());
    hsl.press(keys::button);
    let ready_to_pick_the_first = Showing::PickedColorsWithTheEyedropper;
    assert_eq!(hsl.showing(), ready_to_pick_the_first);
    assert_eq!(on_photo(&hsl.rt, [0.0, 0.0]), before);
    hsl.tap_the_photo(ON_BLUE);
    let id = hsl.id;
    assert!(hsl.shows(&keys::swatch(id, 0)) && hsl.shows(&keys::field(id)));
    assert!(hsl.shows(&a_fixed_color) && !hsl.shows_the_sliders());
    hsl.press_a_fixed_color();
    assert_eq!(hsl.showing(), Showing::FixedColors);
    assert!(!hsl.shows(&keys::swatch(id, 0)) && !hsl.shows(&keys::field(id)));
    assert!(hsl.shows_the_sliders() && !hsl.shows(keys::AREA));
}

#[test]
fn once_a_color_is_picked_the_button_only_opens_the_colors() {
    let mut hsl = Hsl::picking();
    hsl.tap_the_photo(ON_BLUE);
    hsl.press_a_fixed_color();
    for _ in 0..2 {
        hsl.press(keys::button);
        assert_eq!(hsl.showing(), Showing::PickedColors);
    }
    hsl.press(keys::show_area);
    assert!(hsl.covers(ON_BLUE), "the area needs no eyedropper");
    hsl.press_the_eyedropper_if_it_is_down();
    let selected = hsl.selected().unwrap();
    hsl.press(|id| keys::swatch(id, selected));
    let put_down_by_a_second_press = Showing::PickedColors;
    assert_eq!(hsl.showing(), put_down_by_a_second_press);
}

#[test]
fn back_puts_the_eyedropper_down_and_then_closes_the_tool() {
    let mut hsl = Hsl::picking();
    hsl.tap_the_photo(ON_BLUE);
    hsl.press_the_eyedropper_if_it_is_down();
    let back = |hsl: &mut Hsl| {
        hsl.rt.key(rune::KeyEvent::from(rune::Key::Escape));
        settled(&mut hsl.rt);
    };
    back(&mut hsl);
    assert_eq!(hsl.showing(), Showing::PickedColors);
    back(&mut hsl);
    assert_eq!(hsl.rt.state.open_tool_id(), None);
    let id = hsl.id;
    hsl.rt.update(move |s, _| s.open_the_committed_tool(id));
    settled(&mut hsl.rt);
    assert_eq!(hsl.showing(), Showing::FixedColors);
}

#[test]
fn a_faint_color_is_picked_and_covered_whole_but_not_what_is_beside_it() {
    const PALE_SKY: [u8; 3] = [215, 225, 232];
    const CREAM: [u8; 3] = [245, 240, 230];
    let mut hsl = Hsl::on_a_photo_of(&[PALE_SKY, CREAM, GREY]);
    hsl.press(keys::button);
    let (on_sky, on_cream) = (ON_RED_ORANGE, ON_BLUE);
    for (at, color, beside) in [(on_sky, PALE_SKY, on_cream), (on_cream, CREAM, on_sky)] {
        hsl.press_the_eyedropper_if_it_is_down();
        hsl.tap_the_photo(at);
        assert!(hsl.is_near(&hsl.colors()[0], color));
        let whole = (crate::masks::OVERLAY_ALPHA * 255.0) as u8;
        let covered = hsl.area_at(at).expect("the area is shown")[3];
        assert!(covered.abs_diff(whole) <= 2, "{color:?}: {covered}");
        assert!(!hsl.covers(beside) && !hsl.covers(ON_GREY));
    }
}

#[test]
fn two_fingers_still_zoom_the_photo_and_pick_no_color() {
    use rune::TouchPhase::{Ended, Moved, Started};
    let mut hsl = Hsl::picking();
    let (x, y) = on_photo(&hsl.rt, ON_BLUE);
    for (finger, side, phase, apart, at) in [
        (1, -1.0, Started, 30.0, 0.0),
        (2, 1.0, Started, 30.0, 0.01),
        (1, -1.0, Moved, 80.0, 0.02),
        (2, 1.0, Moved, 80.0, 0.03),
        (2, 1.0, Ended, 80.0, 0.04),
        (1, -1.0, Ended, 80.0, 0.05),
    ] {
        hsl.rt.touch(finger, phase, x + side * apart, y, at);
        hsl.rt.frame(1.0 / 60.0);
    }
    settled(&mut hsl.rt);
    assert!(hsl.rt.state.zoom().zoom > 1.8);
    assert!(hsl.colors().is_empty());
}

#[test]
fn an_area_still_rendering_when_its_photo_is_left_shows_no_failure() {
    let mut hsl = Hsl::picking();
    hsl.tap_the_photo(ON_BLUE);
    hsl.press(keys::show_area);
    let selected = hsl.selected().expect("the tap picked a color");
    let tolerance = PickedList::path_of(selected, TOLERANCE);
    let id = hsl.id;
    hsl.rt.update(|s, tx| {
        crate::set_param_value(
            s,
            id,
            &tolerance,
            ParamValue::Float(77.0),
            Progress::Completed,
        );
        area::poll(s, tx);
        assert!(s.color_pick.in_flight(), "the area renders");
        s.end_session();
    });
    settle(&mut hsl.rt, "the photo left", idle);
    hsl.rt.frame(1.0 / 60.0);
    assert_eq!(toast_text(&hsl.rt.state), "");
    let left = &hsl.rt.state.color_pick;
    assert_eq!((left.open_on, left.selected), (None, None));
}
