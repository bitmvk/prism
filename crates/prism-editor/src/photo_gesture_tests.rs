use super::*;

const ZOOMED_PAN: [f32; 2] = [12.0, -4.0];

fn after(start: PhotoGesture, offsets: &[[f32; 2]]) -> PhotoGesture {
    offsets.iter().fold(start, |gesture, &offset| gesture.becomes_once_moved(offset).unwrap_or(gesture))
}

#[test]
fn a_press_on_the_zoomed_photo_stays_a_tap_within_the_slop_and_pans_past_it() {
    let pressed = PhotoGesture::pressed(Some(ZOOMED_PAN));
    let within = RUNE_TOUCH_SLOP_PT * 0.5;
    assert_eq!(after(pressed.clone(), &[[within, 0.0], [0.0, within]]), pressed);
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
    assert_eq!(after(pressed.clone(), &[[RUNE_TOUCH_SLOP_PT * 4.0, 0.0]]), pressed);
    assert_eq!(pressed.pans_from(), None);
}

#[test]
fn a_gesture_without_its_pan_is_a_tap_that_pans_from_nowhere() {
    let panning = PhotoGesture::Pan { from: ZOOMED_PAN };
    assert_eq!(panning.without_its_pan(), PhotoGesture::Tap { pans_from: None });
}

#[test]
fn a_second_press_zooms_only_once_it_leaves_the_slop_and_then_keeps_zooming() {
    let pressed = PhotoGesture::pressed_for_a_second_tap([50.0, 60.0], 1.0, [0.0, 0.0]);
    let within = RUNE_TOUCH_SLOP_PT * 0.5;
    assert!(!after(pressed.clone(), &[[0.0, within]]).frees_the_pan(), "within the slop the second press is still a tap");
    let zooming = after(pressed, &[[0.0, RUNE_TOUCH_SLOP_PT], [0.0, 0.0]]);
    assert!(zooming.frees_the_pan(), "past the slop it zooms, and coming back does not stop it");
    assert_eq!(zooming.pans_from(), None, "a double-tap zoom never pans from a press");
}

#[test]
fn forgetting_the_double_tap_keeps_a_pan() {
    let panning = PhotoGesture::Pan { from: ZOOMED_PAN };
    assert_eq!(panning.clone().without_its_double_tap(), panning);
    let second = PhotoGesture::pressed_for_a_second_tap([0.0, 0.0], 2.0, ZOOMED_PAN);
    assert_eq!(second.without_its_double_tap(), PhotoGesture::Tap { pans_from: None });
}

#[test]
fn an_armed_press_held_still_holds_the_original_and_one_that_moved_or_panned_does_not() {
    let pressed = PhotoGesture::pressed(Some(ZOOMED_PAN));
    let within = [RUNE_TOUCH_SLOP_PT * 0.5, 0.0];
    assert_eq!(pressed.becomes_once_held_still(within, true), Some(PhotoGesture::HoldOriginal));
    assert_eq!(pressed.becomes_once_held_still(within, false), None, "a press whose hold was disarmed stays a tap");
    assert_eq!(pressed.becomes_once_held_still([RUNE_TOUCH_SLOP_PT, 0.0], true), None, "out of the slop it is no hold");
    let panning = after(pressed, &[[RUNE_TOUCH_SLOP_PT * 2.0, 0.0]]);
    assert_eq!(panning.becomes_once_held_still([0.0, 0.0], true), None, "a pan that comes back does not hold");
    assert_eq!(PhotoGesture::HoldOriginal.without_its_hold(), PhotoGesture::Tap { pans_from: None });
}

#[test]
fn only_a_press_that_leaves_the_slop_may_start_an_adjust() {
    let pressed = PhotoGesture::pressed(None);
    assert!(!pressed.may_start_an_adjust([RUNE_TOUCH_SLOP_PT * 0.5, 0.0]));
    assert!(pressed.may_start_an_adjust([RUNE_TOUCH_SLOP_PT, 0.0]));
    let panning = after(PhotoGesture::pressed(Some(ZOOMED_PAN)), &[[RUNE_TOUCH_SLOP_PT * 2.0, 0.0]]);
    assert!(!panning.may_start_an_adjust([RUNE_TOUCH_SLOP_PT * 2.0, 0.0]), "a pan never turns into an adjust");
    assert!(!PhotoGesture::HoldOriginal.may_start_an_adjust([RUNE_TOUCH_SLOP_PT * 2.0, 0.0]));
}

#[test]
fn a_pinch_takes_the_gesture_only_from_another_view_gesture_and_ends_only_itself() {
    let panning = PhotoGesture::Pan { from: ZOOMED_PAN };
    assert_eq!(PhotoGesture::a_view_gesture_steps(None, PhotoGesture::Pinch), Some(PhotoGesture::Pinch));
    assert_eq!(PhotoGesture::a_view_gesture_steps(Some(PhotoGesture::CropPinch), PhotoGesture::Pinch), Some(PhotoGesture::Pinch));
    assert_eq!(PhotoGesture::a_view_gesture_steps(Some(panning.clone()), PhotoGesture::Pinch), Some(panning.clone()), "a pressed pointer keeps its gesture");
    assert_eq!(PhotoGesture::a_view_gesture_ends(Some(PhotoGesture::Pinch), &PhotoGesture::Pinch), None);
    assert_eq!(PhotoGesture::a_view_gesture_ends(Some(panning.clone()), &PhotoGesture::Pinch), Some(panning));
}

#[test]
fn a_two_finger_touch_moves_the_slot_between_its_pinch_and_its_wheel() {
    let pinching = PhotoGesture::a_view_gesture_steps(None, PhotoGesture::Pinch);
    let wheeling = PhotoGesture::a_view_gesture_steps(pinching, PhotoGesture::Wheel);
    assert_eq!(wheeling, Some(PhotoGesture::Wheel), "the pan of the same fingers takes the slot");
    assert_eq!(PhotoGesture::a_view_gesture_ends(wheeling, &PhotoGesture::Pinch), Some(PhotoGesture::Wheel));
}

#[test]
fn only_an_adjust_edits_the_photo_so_only_it_keeps_an_undo_step_open() {
    let pressed = PhotoGesture::pressed(Some(ZOOMED_PAN));
    let panning = after(pressed.clone(), &[[RUNE_TOUCH_SLOP_PT * 2.0, 0.0]]);
    let view_only = [pressed, panning, PhotoGesture::HoldOriginal, PhotoGesture::pressed_for_a_second_tap([0.0, 0.0], 1.0, ZOOMED_PAN), PhotoGesture::CropPinch, PhotoGesture::Pinch, PhotoGesture::Wheel];
    assert!(view_only.iter().all(|g| !g.edits_the_photo()), "moving the view or holding the original edits nothing");
}
