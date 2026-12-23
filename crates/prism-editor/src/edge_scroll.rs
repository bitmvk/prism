use rune::Tx;
use std::time::Duration;

pub(crate) const STEP_PT: f32 = 6.0;
const TICK: Duration = Duration::from_millis(16);

#[derive(Clone, Copy, Debug)]
pub(crate) struct ScrolledView {
    pub(crate) from: f32,
    pub(crate) to: f32,
    pub(crate) edge_zone: f32,
    pub(crate) max_scroll: f32,
}

#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub(crate) struct EdgeScroll {
    pub(crate) scroll: f32,
    tick_due: bool,
}

impl EdgeScroll {
    pub(crate) fn from(scroll: f32) -> Self {
        Self {
            scroll,
            tick_due: false,
        }
    }

    pub(crate) fn follow(&mut self, finger: f32, view: ScrolledView, tx: &mut Tx) -> Option<f32> {
        let step = if finger < view.from + view.edge_zone {
            -STEP_PT
        } else if finger > view.to - view.edge_zone {
            STEP_PT
        } else {
            0.0
        };
        let next = |from: f32| (from + step).clamp(0.0, view.max_scroll.max(0.0));
        let was = self.scroll;
        if tx.drag_repeat() {
            self.tick_due = false;
            self.scroll = next(was);
        }
        if !self.tick_due && next(self.scroll) != self.scroll {
            self.tick_due = true;
            tx.drag_repeat_after(TICK);
        }
        (self.scroll != was).then_some(self.scroll)
    }
}
