use super::*;

const ZOOMED_PAN: [f32; 2] = [12.0, -4.0];

fn after(start: PhotoGesture, offsets: &[[f32; 2]]) -> PhotoGesture {
    offsets.iter().fold(start, |gesture, &offset| gesture.moved(offset))
}

#[test]
fn a_press_on_the_zoomed_photo_stays_a_tap_within_the_slop_and_pans_past_it() {
    let pressed = PhotoGesture::pressed(Some(ZOOMED_PAN));
    let within = RUNE_TOUCH_SLOP_PT * 0.5;
    assert_eq!(after(pressed, &[[within, 0.0], [0.0, within]]), pressed);
    assert_eq!(after(pressed, &[[within, 0.0], [RUNE_TOUCH_SLOP_PT, 0.0]]), PhotoGesture::Pan { from: ZOOMED_PAN });
}

#[test]
fn a_pan_stays_a_pan_when_the_pointer_comes_back_within_the_slop() {
    let pressed = PhotoGesture::pressed(Some(ZOOMED_PAN));
    assert_eq!(after(pressed, &[[RUNE_TOUCH_SLOP_PT * 2.0, 0.0], [0.0, 0.0]]), PhotoGesture::Pan { from: ZOOMED_PAN });
}

#[test]
fn a_press_on_the_photo_at_fit_never_pans() {
    let pressed = PhotoGesture::pressed(None);
    assert_eq!(after(pressed, &[[RUNE_TOUCH_SLOP_PT * 4.0, 0.0]]), pressed);
    assert_eq!(pressed.pans_from(), None);
}

#[test]
fn a_gesture_without_its_pan_is_a_tap_that_pans_from_nowhere() {
    let panning = PhotoGesture::Pan { from: ZOOMED_PAN };
    assert_eq!(panning.without_its_pan(), PhotoGesture::Tap { pans_from: None });
}
