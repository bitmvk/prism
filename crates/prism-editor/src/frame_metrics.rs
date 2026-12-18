use rune::El;

#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub(crate) enum Measured<T> {
    #[default]
    Unmeasured,
    Measured(T),
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Part {
    Window,
    Stage,
    ChromeTop,
    ChromeBottom,
}

pub(crate) type WindowRect = [f32; 4];

#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub(crate) struct FrameMetrics {
    pub(crate) window: Measured<[f32; 2]>,
    pub(crate) scale: Measured<f32>,
    pub(crate) safe_area: Measured<[f32; 4]>,
    pub(crate) stage: Measured<crate::geometry::StageSize>,
    pub(crate) chrome_top: Measured<f32>,
    pub(crate) chrome_bottom: Measured<f32>,
}

impl FrameMetrics {
    pub(crate) const SCALE_BEFORE_THE_FIRST_LAYOUT: f32 = 1.0;

    fn record(
        &mut self,
        part: Part,
        rect: WindowRect,
        scale: f32,
        safe_area: Option<[f32; 4]>,
    ) -> bool {
        let before = *self;
        let [_, _, w, h] = rect;
        match part {
            Part::Window => self.window = Measured::Measured([w, h]),
            Part::Stage => self.stage = Measured::Measured(crate::geometry::StageSize::new(w, h)),
            Part::ChromeTop => self.chrome_top = Measured::Measured(h),
            Part::ChromeBottom => self.chrome_bottom = Measured::Measured(h),
        }
        self.scale = Measured::Measured(scale);
        if let Some(safe_area) = safe_area {
            self.safe_area = Measured::Measured(safe_area);
        }
        *self != before
    }

    pub(crate) fn scale(&self) -> f32 {
        match self.scale {
            Measured::Measured(scale) => scale,
            Measured::Unmeasured => Self::SCALE_BEFORE_THE_FIRST_LAYOUT,
        }
    }

    pub(crate) fn safe_area(&self) -> [f32; 4] {
        match self.safe_area {
            Measured::Measured(insets) => insets,
            Measured::Unmeasured => [0.0; 4],
        }
    }

    pub(crate) fn safe_bottom(&self) -> f32 {
        let [_, _, bottom, _] = self.safe_area();
        bottom
    }

    pub(crate) fn window_width(&self) -> Option<f32> {
        match self.window {
            Measured::Measured([w, _]) => Some(w),
            Measured::Unmeasured => None,
        }
    }

    pub(crate) fn window_height(&self) -> Measured<f32> {
        match self.window {
            Measured::Measured([_, h]) => Measured::Measured(h),
            Measured::Unmeasured => Measured::Unmeasured,
        }
    }

    pub(crate) fn stage_room(&self, with_chrome: bool) -> Measured<crate::geometry::StageSize> {
        let Measured::Measured(crate::geometry::StageSize {
            width: w,
            height: h,
        }) = self.stage
        else {
            return Measured::Unmeasured;
        };
        let chrome = match (with_chrome, self.chrome_top, self.chrome_bottom) {
            (false, ..) => 0.0,
            (true, Measured::Measured(top), Measured::Measured(bottom)) => top + bottom,
            (true, ..) => return Measured::Unmeasured,
        };
        match w > 0.0 {
            true => Measured::Measured(crate::geometry::StageSize::new(w, h + chrome)),
            false => Measured::Unmeasured,
        }
    }
}

pub(crate) fn measures(e: El, part: Part, safe_area: Option<[f32; 4]>) -> El {
    e.chain_on_layout_tx(move |s: &mut crate::State, rect, tx| {
        if s.metrics.record(part, rect, tx.scale(), safe_area) {
            s.metrics_changed();
        } else {
            tx.live_only();
        }
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_stage_that_moves_without_resizing_changes_no_metrics() {
        let mut metrics = FrameMetrics::default();
        let scale = FrameMetrics::SCALE_BEFORE_THE_FIRST_LAYOUT;
        assert!(metrics.record(Part::Stage, [0.0, 0.0, 800.0, 600.0], scale, None));
        assert!(
            !metrics.record(Part::Stage, [240.0, 40.0, 800.0, 600.0], scale, None),
            "a move syncs nothing"
        );
        assert!(metrics.record(Part::Stage, [240.0, 40.0, 700.0, 600.0], scale, None));
    }
}
