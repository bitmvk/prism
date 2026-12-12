use crate::photo_adjust::AdjustDrag;
use crate::stage::RUNE_TOUCH_SLOP_PT;

#[derive(Clone, Debug, PartialEq)]
pub(crate) enum PhotoGesture {
    Tap { pans_from: Option<[f32; 2]> },
    DoubleTapZoom(DoubleTapDrag),
    HoldOriginal,
    Adjust(AdjustDrag),
    Pan { from: [f32; 2] },
    CropPinch,
    Pinch,
    Wheel,
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub(crate) struct DoubleTapDrag {
    pub(crate) anchor: [f32; 2],
    pub(crate) start_zoom: f32,
    pub(crate) start_pan: [f32; 2],
    pub(crate) zooms: bool,
}

pub(crate) fn left_the_slop(offset: [f32; 2]) -> bool {
    offset[0].hypot(offset[1]) >= RUNE_TOUCH_SLOP_PT
}

impl PhotoGesture {
    pub(crate) fn a_view_gesture_steps(current: Option<Self>, stepping: Self) -> Option<Self> {
        assert!(stepping.moves_only_the_view(), "{stepping:?} is a pointer gesture, which a press starts");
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
            Self::Tap { .. } | Self::DoubleTapZoom(_) | Self::HoldOriginal | Self::Pan { .. } | Self::CropPinch | Self::Pinch | Self::Wheel => false,
        }
    }

    fn moves_only_the_view(&self) -> bool {
        matches!(self, Self::CropPinch | Self::Pinch | Self::Wheel)
    }

    pub(crate) fn pressed(pan_when_zoomed: Option<[f32; 2]>) -> Self {
        Self::Tap { pans_from: pan_when_zoomed }
    }

    pub(crate) fn pressed_for_a_second_tap(anchor: [f32; 2], start_zoom: f32, start_pan: [f32; 2]) -> Self {
        Self::DoubleTapZoom(DoubleTapDrag { anchor, start_zoom, start_pan, zooms: false })
    }

    pub(crate) fn becomes_once_moved(&self, offset: [f32; 2]) -> Option<Self> {
        match *self {
            Self::Tap { pans_from: Some(from) } if left_the_slop(offset) => Some(Self::Pan { from }),
            Self::DoubleTapZoom(drag) if !drag.zooms && left_the_slop(offset) => Some(Self::DoubleTapZoom(DoubleTapDrag { zooms: true, ..drag })),
            _ => None,
        }
    }

    pub(crate) fn becomes_once_held_still(&self, offset: [f32; 2], the_hold_is_armed: bool) -> Option<Self> {
        match self {
            Self::Tap { .. } if the_hold_is_armed && !left_the_slop(offset) => Some(Self::HoldOriginal),
            _ => None,
        }
    }

    pub(crate) fn may_start_an_adjust(&self, offset: [f32; 2]) -> bool {
        matches!(self, Self::Tap { .. }) && left_the_slop(offset)
    }

    pub(crate) fn pans_from(&self) -> Option<[f32; 2]> {
        match *self {
            Self::Tap { pans_from } => pans_from,
            Self::Pan { from } => Some(from),
            Self::DoubleTapZoom(_) | Self::HoldOriginal | Self::Adjust(_) | Self::CropPinch | Self::Pinch | Self::Wheel => None,
        }
    }

    pub(crate) fn frees_the_pan(&self) -> bool {
        matches!(self, Self::DoubleTapZoom(DoubleTapDrag { zooms: true, .. }))
    }

    pub(crate) fn without_its_hold(self) -> Self {
        match self {
            Self::HoldOriginal => Self::Tap { pans_from: None },
            other => other,
        }
    }

    pub(crate) fn without_its_double_tap(self) -> Self {
        match self {
            Self::DoubleTapZoom(_) => Self::Tap { pans_from: None },
            other => other,
        }
    }

    pub(crate) fn without_its_pan(self) -> Self {
        match self {
            Self::Tap { .. } | Self::Pan { .. } | Self::DoubleTapZoom(_) => Self::Tap { pans_from: None },
            other @ (Self::HoldOriginal | Self::Adjust(_) | Self::CropPinch | Self::Pinch | Self::Wheel) => other,
        }
    }
}

#[cfg(test)]
#[path = "photo_gesture_tests.rs"]
mod tests;
