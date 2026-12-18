use crate::geometry::StagePt;
use crate::photo_adjust::AdjustDrag;
use crate::stage::RUNE_TOUCH_SLOP_PT;

#[derive(Clone, Debug, PartialEq)]
pub(crate) enum PhotoGesture {
    Tap { pans_from: Option<StagePt> },
    DoubleTapZoom(DoubleTapDrag),
    Adjust(AdjustDrag),
    Pan { from: StagePt, slop: StagePt },
    CropPinch,
    Pinch,
    Wheel,
    PressSpent,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum PhotoGestureEnd {
    ItsDoubleTap,
    ItsDoubleTapAndTheViewsAnimation,
    ItsPanAndDoubleTap,
    AllOfIt,
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub(crate) struct DoubleTapDrag {
    pub(crate) anchor: StagePt,
    pub(crate) start_zoom: f32,
    pub(crate) start_pan: StagePt,
    pub(crate) zooms: bool,
}

pub(crate) fn left_the_slop(offset: StagePt) -> bool {
    offset.length() >= RUNE_TOUCH_SLOP_PT
}

pub(crate) fn part_within_the_slop(offset: StagePt, slop_pt: f32) -> StagePt {
    let length = offset.length();
    if length <= slop_pt {
        return offset;
    }
    offset * (slop_pt / length)
}

impl PhotoGesture {
    pub(crate) fn a_view_gesture_steps(current: Option<Self>, stepping: Self) -> Option<Self> {
        assert!(
            stepping.moves_only_the_view(),
            "{stepping:?} is a pointer gesture, which a press starts"
        );
        match current {
            None => Some(stepping),
            Some(view) if view.moves_only_the_view() => Some(stepping),
            pointer => pointer,
        }
    }

    pub(crate) fn a_view_gesture_ends(current: Option<Self>, ending: &Self) -> Option<Self> {
        current.filter(|live| live != ending)
    }

    pub(crate) fn edits_the_photo(&self) -> bool {
        match self {
            Self::Adjust(_) => true,
            Self::Tap { .. }
            | Self::DoubleTapZoom(_)
            | Self::Pan { .. }
            | Self::CropPinch
            | Self::Pinch
            | Self::Wheel
            | Self::PressSpent => false,
        }
    }

    fn moves_only_the_view(&self) -> bool {
        matches!(self, Self::CropPinch | Self::Pinch | Self::Wheel)
    }

    pub(crate) fn pressed(pan_when_zoomed: Option<StagePt>) -> Self {
        Self::Tap {
            pans_from: pan_when_zoomed,
        }
    }

    pub(crate) fn pressed_for_a_second_tap(
        anchor: StagePt,
        start_zoom: f32,
        start_pan: StagePt,
    ) -> Self {
        Self::DoubleTapZoom(DoubleTapDrag {
            anchor,
            start_zoom,
            start_pan,
            zooms: false,
        })
    }

    pub(crate) fn becomes_once_moved(&self, offset: StagePt) -> Option<Self> {
        match *self {
            Self::Tap {
                pans_from: Some(from),
            } if left_the_slop(offset) => Some(Self::Pan {
                from,
                slop: part_within_the_slop(offset, RUNE_TOUCH_SLOP_PT),
            }),
            Self::DoubleTapZoom(drag) if !drag.zooms && left_the_slop(offset) => {
                Some(Self::DoubleTapZoom(DoubleTapDrag {
                    zooms: true,
                    ..drag
                }))
            }
            _ => None,
        }
    }

    pub(crate) fn becomes_a_hold_once_held_still(
        &self,
        offset: StagePt,
        the_hold_is_armed: bool,
    ) -> bool {
        matches!(self, Self::Tap { .. }) && the_hold_is_armed && !left_the_slop(offset)
    }

    pub(crate) fn may_start_an_adjust(&self, offset: StagePt) -> bool {
        matches!(self, Self::Tap { .. }) && left_the_slop(offset)
    }

    pub(crate) fn pans_from(&self) -> Option<StagePt> {
        match *self {
            Self::Tap { pans_from } => pans_from,
            Self::Pan { from, .. } => Some(from),
            Self::DoubleTapZoom(_)
            | Self::Adjust(_)
            | Self::CropPinch
            | Self::Pinch
            | Self::Wheel
            | Self::PressSpent => None,
        }
    }

    pub(crate) fn frees_the_pan(&self) -> bool {
        matches!(self, Self::DoubleTapZoom(DoubleTapDrag { zooms: true, .. }))
    }

    pub(crate) fn once_its_hold_ends(self) -> Self {
        match self {
            Self::Tap { .. } => Self::PressSpent,
            other => other,
        }
    }

    pub(crate) fn spent(&self) -> bool {
        matches!(self, Self::PressSpent)
    }

    pub(crate) fn after(self, end: PhotoGestureEnd) -> Option<Self> {
        let a_press_that_pans_from_nowhere = Some(Self::Tap { pans_from: None });
        match end {
            PhotoGestureEnd::AllOfIt => None,
            PhotoGestureEnd::ItsDoubleTap | PhotoGestureEnd::ItsDoubleTapAndTheViewsAnimation => {
                match self {
                    Self::DoubleTapZoom(_) => a_press_that_pans_from_nowhere,
                    left @ (Self::Tap { .. }
                    | Self::Pan { .. }
                    | Self::Adjust(_)
                    | Self::CropPinch
                    | Self::Pinch
                    | Self::Wheel
                    | Self::PressSpent) => Some(left),
                }
            }
            PhotoGestureEnd::ItsPanAndDoubleTap => match self {
                Self::Tap { .. } | Self::Pan { .. } | Self::DoubleTapZoom(_) => {
                    a_press_that_pans_from_nowhere
                }
                left @ (Self::Adjust(_)
                | Self::CropPinch
                | Self::Pinch
                | Self::Wheel
                | Self::PressSpent) => Some(left),
            },
        }
    }
}

#[cfg(test)]
mod tests;
