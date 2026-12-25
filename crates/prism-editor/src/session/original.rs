use crate::gpu_image::GpuImage;
use crate::jobs::{AppWake, Background};
use crate::render::PreviewOut;
use crate::session::document::DrawnVersion;
use prism_core::edit::{InstanceId, RawBlock};
use std::sync::Arc;
use std::sync::atomic::{AtomicU64, Ordering};

pub(crate) type MaskOff = Option<(InstanceId, DrawnVersion)>;

pub(crate) struct OriginalFit {
    pub(crate) pixels: GpuImage,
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

pub(crate) struct Original {
    rendered: Background<Result<PreviewOut, String>>,
    wanted: Arc<AtomicU64>,
    fit: Option<OriginalFit>,
    asked_raw: Option<RawBlock>,
    asked_without: MaskOff,
    awaiting: Option<PressHeldStill>,
    holding: bool,
}

impl Original {
    pub(crate) fn new(wake: &AppWake) -> Self {
        Self {
            rendered: wake.background(),
            wanted: Arc::default(),
            fit: None,
            asked_raw: None,
            asked_without: None,
            awaiting: None,
            holding: false,
        }
    }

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

    pub(crate) fn into_fit(self) -> Option<OriginalFit> {
        self.fit
    }

    pub(crate) fn in_flight(&self) -> bool {
        self.rendered.in_flight()
    }

    pub(crate) fn is_asked_for(&self, raw: Option<&RawBlock>, without: MaskOff) -> bool {
        self.asked_raw.as_ref() == raw && self.asked_without == without
    }

    pub(crate) fn ask(
        &mut self,
        raw: Option<RawBlock>,
        without: MaskOff,
        render: impl FnOnce(&(dyn Fn() -> bool + Sync)) -> Result<PreviewOut, String> + Send + 'static,
    ) {
        self.asked_raw = raw;
        self.asked_without = without;
        let asked = self.wanted.fetch_add(1, Ordering::SeqCst) + 1;
        let wanted = self.wanted.clone();
        self.rendered
            .request(move || render(&|| wanted.load(Ordering::SeqCst) != asked));
    }

    pub(crate) fn supersede(&mut self) {
        self.wanted.fetch_add(1, Ordering::SeqCst);
        self.rendered.cancel();
    }

    pub(crate) fn forget(&mut self) {
        self.supersede();
        self.fit = None;
        self.asked_raw = None;
        self.asked_without = None;
    }

    pub(crate) fn drop_mask_off(&mut self) {
        if self.asked_without.take().is_some() {
            self.supersede();
        }
        if self.fit.as_ref().is_some_and(|o| o.without.is_some()) {
            self.fit = None;
        }
    }

    pub(crate) fn land(&mut self) -> Option<Result<(), String>> {
        Some(self.rendered.take()?.map(|out| {
            if out.image.size() != (0, 0) {
                self.fit = Some(OriginalFit {
                    pixels: out.image,
                    raw: self.asked_raw.clone(),
                    without: self.asked_without,
                });
            }
        }))
    }

    #[cfg(test)]
    pub(crate) fn generation(&self) -> u64 {
        self.wanted.load(Ordering::SeqCst)
    }
}
