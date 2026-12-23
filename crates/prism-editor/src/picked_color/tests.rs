use super::*;
use crate::app_tests::{element_rect, idle, open_via, opened, settle, tap};
use crate::masks::tests::{Rt, on_photo, settled, tap_at};
use crate::readback::OffTheUiThread;

const HSL: &str = "bitmvk.hsl";
const ON_RED: [f32; 2] = [0.25, 0.5];
const ON_BLUE: [f32; 2] = [0.75, 0.5];

struct Hsl {
    rt: Rt,
    id: InstanceId,
}

impl Hsl {
    fn on_a_red_and_blue_photo() -> Self {
        let img = image::RgbImage::from_fn(320, 200, |x, _| {
            image::Rgb(if x < 160 {
                [190, 60, 50]
            } else {
                [50, 80, 190]
            })
        });
        let mut png = std::io::Cursor::new(Vec::new());
        img.write_to(&mut png, image::ImageFormat::Png).unwrap();
        let mut rt = opened();
        open_via(&mut rt, "halves.png", png.into_inner());
        settle(&mut rt, "the photo", |s| {
            s.has_preview && idle(s) && s.session.photo.name == "halves.png"
        });
        rt.update(|s, _| crate::add_tool(s, &ToolId::new(HSL)));
        settled(&mut rt);
        let id = rt.state.open_committed_tool().unwrap();
        Self { rt, id }
    }

    fn pick(&mut self, uv: [f32; 2]) {
        let at = on_photo(&self.rt, uv);
        tap_at(&mut self.rt, at);
        settled(&mut self.rt);
    }

    fn shows(&self, key: &str) -> bool {
        (self.rt.elements().iter()).any(|e| e.key.as_deref() == Some(key) && !e.exiting)
    }

    fn slider_is_shown(&self, field: &str) -> bool {
        self.shows(&crate::params::param_key(
            self.id,
            &ParamPath::key("picked").field(field),
        ))
    }

    fn covered(&self, [u, v]: [f32; 2]) -> f32 {
        let area = shown_area(&self.rt.state).expect("the area is shown");
        assert!(crate::gpu_image::drawn_over_what_is_below(
            &self.rt.state,
            area
        ));
        let read = OffTheUiThread::checked_by_a_test();
        let (w, h, rgba) = area.to_rgba(&read).unwrap();
        let (x, y) = ((u * w as f32) as usize, (v * h as f32) as usize);
        f32::from(rgba[(y * w as usize + x) * 4 + 3]) / 255.0
    }
}

#[test]
fn picking_a_color_shows_the_part_of_the_photo_it_changes() {
    let mut hsl = Hsl::on_a_red_and_blue_photo();
    tap(&mut hsl.rt, &keys::swatch(hsl.id));
    settled(&mut hsl.rt);
    assert!(eyedropper::any_armed(&hsl.rt.state), "nothing picked yet");
    assert!(!hsl.slider_is_shown("hue"));

    hsl.pick(ON_BLUE);
    assert!(hsl.slider_is_shown("tolerance") && hsl.slider_is_shown("feather"));
    assert!(hsl.shows(keys::AREA));
    assert!(hsl.covered(ON_BLUE) > 0.3, "{}", hsl.covered(ON_BLUE));
    assert_eq!(hsl.covered(ON_RED), 0.0);

    tap(&mut hsl.rt, &keys::view(hsl.id, PickedColorView::Changes));
    settled(&mut hsl.rt);
    for changed in ["hue", "sat", "lum"] {
        assert!(hsl.slider_is_shown(changed), "{changed}");
    }
    assert!(!hsl.shows(keys::AREA));
}

#[test]
fn the_area_follows_the_finger_before_the_color_is_picked() {
    let mut hsl = Hsl::on_a_red_and_blue_photo();
    tap(&mut hsl.rt, &keys::swatch(hsl.id));
    settled(&mut hsl.rt);
    let (from, to) = (on_photo(&hsl.rt, ON_RED), on_photo(&hsl.rt, ON_BLUE));
    hsl.rt.pointer_down(from.0, from.1);
    let follows = |hsl: &mut Hsl, what: &str| {
        settle(&mut hsl.rt, what, |s| {
            idle(s) && wanted(s).is_some() && wanted(s) == s.picked_area.shown
        });
    };
    follows(&mut hsl, "the red area");
    assert!(hsl.covered(ON_RED) > 0.3 && hsl.covered(ON_BLUE) == 0.0);
    hsl.rt.pointer_move(to.0, to.1);
    hsl.rt.frame(1.0 / 60.0);
    follows(&mut hsl, "the blue area");
    assert!(hsl.covered(ON_BLUE) > 0.3 && hsl.covered(ON_RED) == 0.0);
    hsl.rt.pointer_up(to.0, to.1);
    settled(&mut hsl.rt);
}

#[test]
fn a_band_closes_the_picked_color_and_puts_the_eyedropper_away() {
    let mut hsl = Hsl::on_a_red_and_blue_photo();
    let swatch = keys::swatch(hsl.id);
    tap(&mut hsl.rt, &swatch);
    settled(&mut hsl.rt);
    let [_, _, w, h] = element_rect(&hsl.rt, &swatch);
    assert!(w >= 36.0 && h >= 48.0, "{w} x {h}");
    let red = widgets::band_swatch_key(hsl.id, &ParamPath::key("bands"), 0);
    tap(&mut hsl.rt, &red);
    settled(&mut hsl.rt);
    assert!(!eyedropper::any_armed(&hsl.rt.state));
    assert!(!hsl.shows(&keys::heading(hsl.id)));
}
