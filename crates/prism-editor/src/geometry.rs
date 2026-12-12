#[derive(Clone, Copy, Debug, PartialEq, PartialOrd)]
pub(crate) struct Aspect(f32);

impl Aspect {
    pub(crate) const SQUARE: Self = Self(1.0);

    pub(crate) fn width_per_height(width: f32, height: f32) -> Self {
        Self(width / height)
    }

    pub(crate) fn of_ratio(width_per_height: f32) -> Self {
        Self(width_per_height)
    }

    pub(crate) fn of_frame((width, height): (u32, u32)) -> Self {
        Self(width as f32 / height.max(1) as f32)
    }

    pub(crate) fn ratio(self) -> f32 {
        self.0
    }

    pub(crate) fn width_at_height(self, height: f32) -> f32 {
        height * self.0
    }

    pub(crate) fn height_at_width(self, width: f32) -> f32 {
        width / self.0
    }

    pub(crate) fn or_square_unless_usable(self) -> Self {
        match self.0.is_finite() && self.0 > 0.0 {
            true => self,
            false => Self::SQUARE,
        }
    }
}
