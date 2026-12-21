use crate::{DRAG_LEVEL_DROP, DRAG_SCREEN_SHARE};

#[derive(Clone, Copy, Debug, PartialEq)]
pub(crate) struct DragDetail {
    pub(crate) screen_share: f32,
    pub(crate) level_drop: u8,
}

impl DragDetail {
    pub(crate) const FULL: Self = Self {
        screen_share: 1.0,
        level_drop: 0,
    };
    pub(crate) const HALF: Self = Self {
        screen_share: 0.5,
        level_drop: 2,
    };
    pub(crate) const THIRD: Self = Self {
        screen_share: DRAG_SCREEN_SHARE,
        level_drop: DRAG_LEVEL_DROP,
    };
    pub(crate) const QUARTER: Self = Self {
        screen_share: 0.25,
        level_drop: 4,
    };

    fn pixels_per_pixel_of(self, lighter: Self) -> f32 {
        (self.screen_share / lighter.screen_share).powi(2)
    }
}

pub(crate) const DETAILS_SHARPEST_FIRST: [DragDetail; 4] = [
    DragDetail::FULL,
    DragDetail::HALF,
    DragDetail::THIRD,
    DragDetail::QUARTER,
];

#[cfg(test)]
pub(crate) const LIGHTEST_DETAIL: DragDetail =
    DETAILS_SHARPEST_FIRST[DETAILS_SHARPEST_FIRST.len() - 1];

pub(crate) const DRAG_SLOW_MS: f32 = 14.0;

pub(crate) const DRAG_FAST_MS: f32 = 7.0;

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(crate) struct PacedDragDetail {
    rung: usize,
}

impl PacedDragDetail {
    const LIGHTEST: usize = DETAILS_SHARPEST_FIRST.len() - 1;

    pub(crate) fn now(self) -> DragDetail {
        DETAILS_SHARPEST_FIRST[self.rung]
    }

    pub(crate) fn an_interactive_render_took(&mut self, ms: u64) {
        let ms = ms as f32;
        if ms > DRAG_SLOW_MS {
            self.rung = (self.rung + 1).min(Self::LIGHTEST);
            return;
        }
        let Some(sharper) = self.rung.checked_sub(1) else {
            return;
        };
        let at_the_sharper = ms * DETAILS_SHARPEST_FIRST[sharper].pixels_per_pixel_of(self.now());
        if at_the_sharper < DRAG_FAST_MS {
            self.rung = sharper;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn after(renders_ms: &[u64]) -> DragDetail {
        let mut detail = PacedDragDetail::default();
        for &ms in renders_ms {
            detail.an_interactive_render_took(ms);
        }
        detail.now()
    }

    #[test]
    fn a_drag_is_at_full_detail_until_a_render_misses_a_sixtieth_of_a_second() {
        assert_eq!(PacedDragDetail::default().now(), DragDetail::FULL);
        assert_eq!(after(&[4, 10, 14]), DragDetail::FULL, "within the budget");
    }

    #[test]
    fn each_slow_render_steps_one_rung_lighter_and_stops_at_a_quarter() {
        assert_eq!(after(&[30]), DragDetail::HALF);
        assert_eq!(after(&[30, 30]), DragDetail::THIRD);
        assert_eq!(after(&[30, 30, 30]), DragDetail::QUARTER);
        assert_eq!(after(&[30, 30, 30, 30, 30]), LIGHTEST_DETAIL);
    }

    #[test]
    fn a_lighter_drag_that_would_be_slow_at_full_detail_stays_lighter() {
        let full_ms = 20;
        let at_half = full_ms / 4;
        assert_eq!(
            after(&[full_ms, at_half, at_half, at_half]),
            DragDetail::HALF,
            "the cheaper render alone doesn't bring back a detail that was too slow"
        );
    }

    #[test]
    fn fast_renders_climb_back_to_full_detail() {
        assert_eq!(after(&[30, 30, 30, 1]), DragDetail::THIRD);
        assert_eq!(after(&[30, 30, 30, 1, 1]), DragDetail::HALF);
        assert_eq!(after(&[30, 30, 30, 1, 1, 1]), DragDetail::FULL);
    }

    #[test]
    fn every_level_drop_is_the_whole_number_of_sqrt2_levels_nearest_its_screen_share() {
        for detail in DETAILS_SHARPEST_FIRST {
            let levels = (1.0 / detail.screen_share).log(std::f32::consts::SQRT_2);
            assert_eq!(detail.level_drop, levels.round() as u8, "{detail:?}");
        }
    }
}
