use super::*;
use crate::UiIcon;
use rune::{GrowthSpec, Spring, StreamEdge, Transition, edge};

const GLIDE: Spring = Spring::new(0.13, 0.0);
const BODY_ENTER_SECS: f32 = 0.10;
const BODY_EXIT_SECS: f32 = 0.07;
const CHEVRON_TURN_SECS: f32 = 0.11;
const CHEVRON: f32 = 12.0;
const CHEVRON_SHUT: f32 = -std::f32::consts::FRAC_PI_2;

const HARD_EDGE: StreamEdge = StreamEdge {
    name: "hard",
    mask_max: 0.0,
    floor: 0.0,
    word_fade: 0.0,
    clip: true,
    ..edge::FEATHER
};

pub(super) fn stack() -> GrowthSpec {
    GrowthSpec {
        spring: GLIDE,
        edge: HARD_EDGE,
    }
}

pub(super) fn row(e: El) -> El {
    e.fold_glide(GLIDE)
}

pub(super) fn body(e: El) -> El {
    e.transition(Transition::opacity()).transition_motion(
        MotionCurve::tween(BODY_ENTER_SECS, Easing::EASE_OUT),
        MotionCurve::tween(BODY_EXIT_SECS, Easing::EASE_IN),
    )
}

pub(super) fn chevron(s: &State, open: bool) -> El {
    el().size(CHEVRON, CHEVRON)
        .center()
        .rotate(if open { 0.0 } else { CHEVRON_SHUT })
        .rotate_motion(MotionCurve::tween(CHEVRON_TURN_SECS, Easing::EASE_OUT))
        .opacity(0.7)
        .child(icon(s, UiIcon::Chevron, CHEVRON))
        .a11y_hidden()
}
