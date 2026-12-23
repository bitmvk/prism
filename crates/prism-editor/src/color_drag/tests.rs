use super::*;
use crate::app_tests::{element_rect, idle, open_via, opened, settle, tap};
use crate::history::Dir;
use crate::masks::tests::{Rt, on_photo, settled};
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
    fn on_a_photo_of_three_colors() -> Self {
        let img = image::RgbImage::from_fn(300, 200, |x, _| {
            image::Rgb([RED_ORANGE, BLUE, GREY][(x / 100) as usize])
        });
        let mut png = std::io::Cursor::new(Vec::new());
        img.write_to(&mut png, image::ImageFormat::Png).unwrap();
        let mut rt = opened();
        open_via(&mut rt, "thirds.png", png.into_inner());
        settle(&mut rt, "the photo", |s| {
            s.has_preview && idle(s) && s.session.photo.name == "thirds.png"
        });
        rt.update(|s, _| crate::add_tool(s, &ToolId::new("bitmvk.hsl")));
        settled(&mut rt);
        let id = rt.state.open_tool_id().expect("HSL is open");
        Self { rt, id }
    }

    fn dragging() -> Self {
        let mut hsl = Self::on_a_photo_of_three_colors();
        tap(&mut hsl.rt, &keys::button(hsl.id));
        settled(&mut hsl.rt);
        hsl
    }

    fn shows(&self, key: &str) -> bool {
        (self.rt.elements().iter()).any(|e| e.key.as_deref() == Some(key) && !e.exiting)
    }

    fn band(&self, band: usize) -> [f32; 3] {
        let bands = ColorBands::of_the_tool(&self.rt.state, self.id).unwrap();
        let params = self.rt.state.find_instance(self.id).unwrap().params();
        HslTrackKind::ALL.map(|part| bands.value(Some(params), band, part))
    }

    fn bands(&self) -> [[f32; 3]; 8] {
        std::array::from_fn(|band| self.band(band))
    }

    fn move_by(&mut self, (x, y): (f32, f32), [dx, dy]: [f32; 2]) {
        for step in 1..=6 {
            let t = step as f32 / 6.0;
            self.rt.pointer_move(x + dx * t, y + dy * t);
            self.rt.frame(1.0 / 60.0);
        }
    }

    fn drag_from(&mut self, at: (f32, f32), by: [f32; 2]) {
        self.rt.frame(1.0);
        self.rt.pointer_down(at.0, at.1);
        self.rt.frame(1.0 / 60.0);
        settle(&mut self.rt, "the touched color", |s| {
            !s.color_drag.in_flight()
        });
        self.move_by(at, by);
        self.rt.pointer_up(at.0 + by[0], at.1 + by[1]);
        settled(&mut self.rt);
    }

    fn drag_on_the_photo(&mut self, uv: [f32; 2], by: [f32; 2]) {
        let at = on_photo(&self.rt, uv);
        self.drag_from(at, by);
    }

    fn drag_the(&mut self, key: &str, by: [f32; 2]) {
        let [x, y, w, h] = element_rect(&self.rt, key);
        self.drag_from((x + w * 0.5, y + h * 0.5), by);
    }

    fn steps(&self) -> usize {
        self.rt.state.session.doc.history().len(Dir::Undo)
    }
}

const RED: usize = 0;
const ORANGE: usize = 1;
const BLUE_BAND: usize = 5;
const UNTOUCHED: [f32; 3] = [0.0; 3];

#[test]
fn a_drag_on_the_photo_changes_the_bands_of_the_touched_color_together_in_one_step() {
    let mut hsl = Hsl::dragging();
    let steps = hsl.steps();
    hsl.drag_on_the_photo(ON_RED_ORANGE, [60.0, -60.0]);
    let bands = hsl.bands();
    let [hue, saturation, luminance] = bands[RED];
    assert!(hue > 15.0 && saturation > 15.0, "{bands:?}");
    assert_eq!(luminance, 0.0);
    assert_eq!(bands[ORANGE], bands[RED]);
    assert!(
        bands[2..].iter().all(|band| *band == UNTOUCHED),
        "{bands:?}"
    );
    assert_eq!(hsl.steps(), steps + 1);

    hsl.drag_on_the_photo(ON_RED_ORANGE, [-60.0, 60.0]);
    assert_eq!(hsl.band(RED), UNTOUCHED, "a second drag adds to the first");
    tap(&mut hsl.rt, "undo");
    settled(&mut hsl.rt);
    assert_eq!(hsl.bands(), bands);
}

#[test]
fn a_mostly_sideways_drag_changes_only_the_hue_and_a_tap_changes_nothing() {
    let mut hsl = Hsl::dragging();
    hsl.drag_on_the_photo(ON_BLUE, [70.0, -20.0]);
    let [hue, saturation, _] = hsl.band(BLUE_BAND);
    assert!(hue > 20.0 && saturation == 0.0, "{hue} {saturation}");
    let (bands, steps) = (hsl.bands(), hsl.steps());
    hsl.drag_on_the_photo(ON_BLUE, [3.0, 2.0]);
    assert_eq!((hsl.bands(), hsl.steps()), (bands, steps));
}

#[test]
fn a_flick_that_lifts_before_the_color_is_known_still_changes_it() {
    let mut hsl = Hsl::dragging();
    let (x, y) = on_photo(&hsl.rt, ON_BLUE);
    hsl.rt.pointer_down(x, y);
    hsl.rt.pointer_move(x + 60.0, y);
    hsl.rt.pointer_up(x + 60.0, y);
    settled(&mut hsl.rt);
    assert!(hsl.band(BLUE_BAND)[0] > 20.0, "{:?}", hsl.bands());
    assert!(hsl.rt.state.color_drag.press.is_none());
}

#[test]
fn a_drag_on_grey_changes_nothing_and_says_so() {
    let mut hsl = Hsl::dragging();
    hsl.drag_on_the_photo(ON_GREY, [60.0, -60.0]);
    assert_eq!(hsl.bands(), [UNTOUCHED; 8]);
    let dragging = hsl.rt.state.session.picks.color_dragging(hsl.id);
    assert_eq!(dragging.unwrap().touched, Some(Touched::Grey));
    assert!(!hsl.shows(&keys::field(hsl.id)));
}

#[test]
fn after_lifting_the_field_and_the_strip_change_the_same_bands() {
    let mut hsl = Hsl::dragging();
    let (field, strip) = (keys::field(hsl.id), keys::strip(hsl.id));
    assert!(!hsl.shows(&field), "nothing is touched yet");
    hsl.drag_on_the_photo(ON_RED_ORANGE, [60.0, 0.0]);
    let [hue, ..] = hsl.band(RED);
    hsl.drag_the(&field, [0.0, 20.0]);
    let [same_hue, saturation, _] = hsl.band(RED);
    assert!(same_hue == hue && saturation < -10.0, "{:?}", hsl.bands());
    hsl.drag_the(&strip, [0.0, -20.0]);
    assert!(hsl.band(RED)[2] > 10.0);
    assert_eq!(hsl.band(ORANGE), hsl.band(RED));
    assert!(hsl.bands()[2..].iter().all(|band| *band == UNTOUCHED));
}

#[test]
fn with_luminance_chosen_a_drag_up_brightens_and_leaves_hue_and_saturation() {
    let mut hsl = Hsl::dragging();
    tap(&mut hsl.rt, &keys::changes(hsl.id, Changes::Luminance));
    settled(&mut hsl.rt);
    hsl.drag_on_the_photo(ON_BLUE, [30.0, -60.0]);
    let [hue, saturation, luminance] = hsl.band(BLUE_BAND);
    assert_eq!([hue, saturation], [0.0; 2]);
    assert!(luminance > 20.0, "{luminance}");
}

#[test]
fn a_cancelled_drag_is_taken_back() {
    let mut hsl = Hsl::dragging();
    let at = on_photo(&hsl.rt, ON_BLUE);
    hsl.rt.pointer_down(at.0, at.1);
    settle(&mut hsl.rt, "the touched color", |s| {
        !s.color_drag.in_flight()
    });
    hsl.move_by(at, [60.0, 0.0]);
    assert!(hsl.band(BLUE_BAND)[0] > 0.0);
    assert!(hsl.shows(keys::PILL));
    hsl.rt.cancel_pointer();
    settled(&mut hsl.rt);
    assert_eq!(hsl.bands(), [UNTOUCHED; 8]);
    assert!(!hsl.shows(keys::PILL));
}

#[test]
fn the_photo_keeps_its_place_and_back_or_a_swatch_turns_the_drag_off() {
    let mut hsl = Hsl::on_a_photo_of_three_colors();
    let photo = |hsl: &Hsl| on_photo(&hsl.rt, [0.0, 0.0]);
    let (before, button) = (photo(&hsl), keys::button(hsl.id));
    let red = widgets::band_swatch_key(hsl.id, &ParamPath::key("bands"), RED);
    for turns_it_off in [&red, &button] {
        tap(&mut hsl.rt, &button);
        settled(&mut hsl.rt);
        assert!(takes_the_photo(&hsl.rt.state) && hsl.shows(keys::INPUT));
        assert_eq!(photo(&hsl), before);
        tap(&mut hsl.rt, turns_it_off);
        settled(&mut hsl.rt);
        assert!(!takes_the_photo(&hsl.rt.state) && !hsl.shows(keys::INPUT));
    }
    tap(&mut hsl.rt, &button);
    hsl.rt.key(rune::KeyEvent::from(rune::Key::Escape));
    settled(&mut hsl.rt);
    assert!(!takes_the_photo(&hsl.rt.state));
    assert!(hsl.shows(&red), "back leaves the panel open");
}

#[test]
fn two_fingers_still_zoom_the_photo_and_change_no_color() {
    use rune::TouchPhase::{Ended, Moved, Started};
    let mut hsl = Hsl::dragging();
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
    assert_eq!(hsl.bands(), [UNTOUCHED; 8]);
}

#[test]
fn only_hsl_changes_colors_by_dragging_on_the_photo() {
    let eng = crate::app_tests::engine_with(vec![]);
    let with_bands: Vec<_> = (eng.registry().tools())
        .filter(|def| {
            (def.params.iter()).any(|spec| {
                let path = ParamPath::key(&spec.key);
                ColorBands::in_the_list(&path, &spec.label, &spec.kind).is_some()
            })
        })
        .map(|def| def.id.0.to_string())
        .collect();
    assert_eq!(with_bands, ["bitmvk.hsl"]);
}

#[test]
fn a_color_belongs_to_the_band_it_is_on_or_to_the_two_it_lies_between() {
    let eng = crate::app_tests::engine_with(vec![]);
    let hsl = eng.registry().tool(&ToolId::new("bitmvk.hsl")).unwrap();
    let list = hsl.params.iter().next().unwrap();
    let bands =
        ColorBands::in_the_list(&ParamPath::key(&list.key), &list.label, &list.kind).unwrap();
    let of = |hue: f32| -> Vec<usize> {
        let color = bands.touched_at_hue(hue);
        let shares: f32 = color.belongs_to.iter().map(|b| b.share).sum();
        assert!((shares - 1.0).abs() < 1e-5);
        color.belongs_to.iter().map(|b| b.band).collect()
    };
    for (band, hue) in bands.hues.iter().enumerate() {
        assert_eq!(of(*hue), [band]);
    }
    assert_eq!(of(40.0), [RED, ORANGE]);
    assert_eq!(of(2.0), [7, RED], "around the end of the circle");
}
