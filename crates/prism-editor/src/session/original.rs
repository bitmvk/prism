use crate::gpu_image::GpuImage;
use crate::session::SessionId;
use crate::session::document::DrawnVersion;
use prism_core::edit::{InstanceId, RawBlock};
use std::sync::Arc;
use std::sync::atomic::{AtomicU64, Ordering};

pub(crate) type MaskOff = Option<(InstanceId, DrawnVersion)>;

pub(crate) struct OriginalFit {
    pub(crate) pixels: GpuImage,
    pub(crate) session_id: SessionId,
    pub(crate) raw: Option<RawBlock>,
    pub(crate) without: MaskOff,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(crate) struct LetGo {
    pub(crate) was_armed: bool,
    pub(crate) was_holding: bool,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum PressHeldStill {
    LongEnoughToRenderTheOriginal,
    LongEnoughToShowTheOriginal,
}

#[derive(Default)]
pub(crate) struct Original {
    wanted: Arc<AtomicU64>,
    in_flight: Option<u64>,
    fit: Option<OriginalFit>,
    asked_raw: Option<RawBlock>,
    asked_without: MaskOff,
    awaiting: Option<PressHeldStill>,
    holding: bool,
}

impl Original {
    pub(crate) fn holding(&self) -> bool {
        self.holding
    }

    pub(crate) fn armed(&self) -> bool {
        self.awaiting.is_some()
    }

    pub(crate) fn arm(&mut self) {
        self.awaiting = Some(PressHeldStill::LongEnoughToRenderTheOriginal);
    }

    pub(crate) fn disarm(&mut self) {
        self.awaiting = None;
    }

    pub(crate) fn the_press_stayed_still(&mut self) -> Option<PressHeldStill> {
        let reached = self.awaiting.take();
        if reached == Some(PressHeldStill::LongEnoughToRenderTheOriginal) {
            self.awaiting = Some(PressHeldStill::LongEnoughToShowTheOriginal);
        }
        reached
    }

    pub(crate) fn hold(&mut self) {
        self.holding = true;
    }

    pub(crate) fn let_go(&mut self) -> LetGo {
        LetGo {
            was_armed: self.awaiting.take().is_some(),
            was_holding: std::mem::take(&mut self.holding),
        }
    }

    pub(crate) fn fit(&self) -> Option<&OriginalFit> {
        self.fit.as_ref()
    }

    pub(crate) fn in_flight(&self) -> Option<u64> {
        self.in_flight
    }

    pub(crate) fn rendering_stopped(&mut self) {
        self.in_flight = None;
    }

    pub(crate) fn is_asked_for(&self, raw: Option<&RawBlock>, without: MaskOff) -> bool {
        self.asked_raw.as_ref() == raw && self.asked_without == without
    }

    pub(crate) fn ask(&mut self, raw: Option<RawBlock>, without: MaskOff) -> (u64, Arc<AtomicU64>) {
        self.asked_raw = raw;
        self.asked_without = without;
        let generation = self.wanted.fetch_add(1, Ordering::SeqCst) + 1;
        self.in_flight = Some(generation);
        (generation, self.wanted.clone())
    }

    pub(crate) fn supersede(&mut self) {
        self.wanted.fetch_add(1, Ordering::SeqCst);
        self.in_flight = None;
    }

    pub(crate) fn forget(&mut self) {
        self.supersede();
        self.fit = None;
        self.asked_raw = None;
        self.asked_without = None;
    }

    pub(crate) fn drop_mask_off(&mut self) -> bool {
        let dropped = self.asked_without.take().is_some();
        if dropped {
            self.supersede();
        }
        if self.fit.as_ref().is_some_and(|o| o.without.is_some()) {
            self.fit = None;
        }
        dropped
    }

    pub(crate) fn land(&mut self, generation: u64, session_id: SessionId, pixels: GpuImage) {
        if generation == self.wanted.load(Ordering::SeqCst) {
            self.fit = Some(OriginalFit {
                pixels,
                session_id,
                raw: self.asked_raw.clone(),
                without: self.asked_without,
            });
        }
    }

    #[cfg(test)]
    pub(crate) fn generation(&self) -> u64 {
        self.wanted.load(Ordering::SeqCst)
    }
}
