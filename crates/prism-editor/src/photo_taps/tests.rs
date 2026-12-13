use super::*;
use crate::geometry::StagePt;

fn tap_at(at_secs: f64, stage_pt: [f32; 2]) -> PhotoTap {
    PhotoTap {
        at_secs,
        stage_pt: StagePt::of_array(stage_pt),
        closed_panel: false,
    }
}

#[test]
fn a_tap_toggles_the_chrome_only_once_the_double_tap_window_passes() {
    let mut taps = Taps::default();
    let wake = taps.released(Some(tap_at(1.0, [10.0, 10.0])), Some(1.0));
    assert!(
        wake.is_some_and(|w| w.as_secs_f64() > DOUBLE_TAP_WINDOW_SECS),
        "the app wakes once the window has passed"
    );
    assert!(
        !taps.take_a_due_chrome_toggle(1.0 + DOUBLE_TAP_WINDOW_SECS),
        "not within the window"
    );
    assert!(taps.take_a_due_chrome_toggle(1.0 + DOUBLE_TAP_WINDOW_SECS + 0.01));
    assert!(
        !taps.take_a_due_chrome_toggle(5.0),
        "a toggle comes due once"
    );
}

#[test]
fn a_second_press_near_the_first_tap_within_the_window_is_a_double_tap_and_cancels_the_toggle() {
    let mut taps = Taps::default();
    let _ = taps.released(Some(tap_at(1.0, [10.0, 10.0])), Some(1.0));
    assert!(taps.pressed_for_a_second_tap(1.2, StagePt::new(20.0, 10.0), || true));
    assert!(
        !taps.take_a_due_chrome_toggle(9.0),
        "the double tap cancels the chrome toggle"
    );
    assert!(
        !taps.pressed_for_a_second_tap(1.3, StagePt::new(20.0, 10.0), || true),
        "the double tap used the first tap"
    );
}

#[test]
fn a_press_too_late_too_far_or_off_the_photo_is_no_second_tap() {
    let first = tap_at(1.0, [10.0, 10.0]);
    let pressed = |now: f64, at: [f32; 2], on_photo: bool| {
        let mut taps = Taps::default();
        let _ = taps.released(Some(first), None);
        taps.pressed_for_a_second_tap(now, StagePt::of_array(at), || on_photo)
    };
    assert!(
        !pressed(1.0 + DOUBLE_TAP_WINDOW_SECS + 0.01, [10.0, 10.0], true),
        "too late"
    );
    assert!(
        !pressed(1.1, [10.0 + DOUBLE_TAP_SLOP_PT + 1.0, 10.0], true),
        "too far"
    );
    assert!(!pressed(1.1, [10.0, 10.0], false), "off the photo");
}

#[test]
fn a_tap_that_closed_a_panel_starts_a_double_tap_even_off_the_photo() {
    let mut taps = Taps::default();
    taps.tap_closed_a_panel(Some(PhotoTap {
        closed_panel: true,
        ..tap_at(1.0, [10.0, 10.0])
    }));
    assert!(
        !taps.chrome_toggle_asked(),
        "closing a panel toggles no chrome"
    );
    assert!(taps.pressed_for_a_second_tap(1.1, StagePt::new(10.0, 10.0), || false));
}

#[test]
fn any_press_cancels_a_pending_chrome_toggle_but_keeps_the_tap() {
    let mut taps = Taps::default();
    let _ = taps.released(Some(tap_at(1.0, [10.0, 10.0])), Some(1.0));
    taps.cancel_the_chrome_toggle();
    assert!(!taps.take_a_due_chrome_toggle(9.0));
    assert!(taps.last_tap().is_some());
    taps.forget();
    assert!(taps.last_tap().is_none());
}
