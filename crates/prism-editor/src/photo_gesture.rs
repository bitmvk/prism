use crate::stage::RUNE_TOUCH_SLOP_PT;

#[derive(Clone, Copy, Debug, PartialEq)]
pub(crate) enum PhotoGesture {
    Tap { pans_from: Option<[f32; 2]> },
    Pan { from: [f32; 2] },
}

pub(crate) fn left_the_slop(offset: [f32; 2]) -> bool {
    offset[0].hypot(offset[1]) >= RUNE_TOUCH_SLOP_PT
}

impl PhotoGesture {
    pub(crate) fn pressed(pan_when_zoomed: Option<[f32; 2]>) -> Self {
        Self::Tap { pans_from: pan_when_zoomed }
    }

    pub(crate) fn moved(self, offset: [f32; 2]) -> Self {
        match self {
            Self::Tap { pans_from: Some(from) } if left_the_slop(offset) => Self::Pan { from },
            other => other,
        }
    }

    pub(crate) fn pans_from(self) -> Option<[f32; 2]> {
        match self {
            Self::Tap { pans_from } => pans_from,
            Self::Pan { from } => Some(from),
        }
    }

    pub(crate) fn without_its_pan(self) -> Self {
        match self {
            Self::Tap { .. } | Self::Pan { .. } => Self::Tap { pans_from: None },
        }
    }
}

#[cfg(test)]
#[path = "photo_gesture_tests.rs"]
mod tests;
