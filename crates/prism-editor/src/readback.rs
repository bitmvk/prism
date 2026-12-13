use crate::CropView;
use crate::desktop::scopes::{BuiltFromTheLook, ClipSource, LookConsumers};
use crate::document::DrawnVersion;
use crate::editor::{Histogram, histogram_of};
use crate::gpu_image::GpuImage;
use crate::render::Quality;
use prism_core::Engine;
use std::cell::Cell;
use std::sync::Arc;

pub(crate) const LOOK_LONG_EDGE_PX: u32 = 256;

thread_local! {
    static THIS_IS_THE_UI_THREAD: Cell<bool> = const { Cell::new(false) };
}

pub(crate) fn mark_this_as_the_ui_thread() {
    THIS_IS_THE_UI_THREAD.with(|ui| ui.set(true));
}

pub(crate) struct OffTheUiThread(());

impl OffTheUiThread {
    pub(crate) fn on_this_worker() -> Self {
        assert!(
            !THIS_IS_THE_UI_THREAD.with(Cell::get),
            "a blocking GPU readback runs on a worker, never on the UI thread (here: {:?})",
            std::thread::current().name()
        );
        Self(())
    }

    #[cfg(test)]
    pub(crate) fn checked_by_a_test() -> Self {
        Self(())
    }
}

pub(crate) struct PreviewPixels {
    pub(crate) edit_rev: DrawnVersion,
    pub(crate) crop_view: Option<CropView>,
    pub(crate) width: u32,
    pub(crate) height: u32,
    pub(crate) rgba: Vec<u8>,
}

impl PreviewPixels {
    pub(crate) fn read(
        image: &GpuImage,
        edit_rev: DrawnVersion,
        crop_view: Option<CropView>,
        worker: &OffTheUiThread,
    ) -> Option<Arc<Self>> {
        let (width, height, rgba) = image.to_rgba(worker)?;
        Some(Arc::new(Self {
            edit_rev,
            crop_view,
            width,
            height,
            rgba,
        }))
    }
}

pub(crate) struct PreviewLook {
    pub(crate) edit_rev: DrawnVersion,
    pub(crate) crop_view: Option<CropView>,
    pub(crate) width: u32,
    pub(crate) height: u32,
    pub(crate) rgba: Vec<u8>,
    pub(crate) histogram: Arc<Histogram>,
    pub(crate) sampled_from_long_edge: u32,
}

pub(crate) fn look_stride(width: u32, height: u32) -> u32 {
    width.max(height).div_ceil(LOOK_LONG_EDGE_PX).max(1)
}

impl PreviewLook {
    pub(crate) fn read(
        eng: &Engine,
        image: &GpuImage,
        edit_rev: DrawnVersion,
        crop_view: Option<CropView>,
        worker: &OffTheUiThread,
    ) -> Option<Arc<Self>> {
        let (w, h) = image.size();
        if w == 0 || h == 0 {
            return None;
        }
        let sampled = image.sampled_every(eng, look_stride(w, h))?;
        let (width, height, rgba) = sampled.to_rgba(worker)?;
        Some(Self::of_samples(
            edit_rev,
            crop_view,
            w.max(h),
            width,
            height,
            rgba,
        ))
    }

    pub(crate) fn sampled_from(pixels: &PreviewPixels) -> Option<Arc<Self>> {
        let (w, h) = (pixels.width, pixels.height);
        if w == 0 || h == 0 {
            return None;
        }
        let stride = look_stride(w, h);
        let (width, height) = (w.div_ceil(stride), h.div_ceil(stride));
        let mut rgba = Vec::with_capacity((width * height * 4) as usize);
        for y in (0..h).step_by(stride as usize) {
            for x in (0..w).step_by(stride as usize) {
                let i = ((y * w + x) * 4) as usize;
                rgba.extend_from_slice(&[
                    pixels.rgba[i],
                    pixels.rgba[i + 1],
                    pixels.rgba[i + 2],
                    u8::MAX,
                ]);
            }
        }
        Some(Self::of_samples(
            pixels.edit_rev,
            pixels.crop_view,
            w.max(h),
            width,
            height,
            rgba,
        ))
    }

    fn of_samples(
        edit_rev: DrawnVersion,
        crop_view: Option<CropView>,
        sampled_from_long_edge: u32,
        width: u32,
        height: u32,
        rgba: Vec<u8>,
    ) -> Arc<Self> {
        let histogram = Arc::new(histogram_of(width, height, &rgba));
        Arc::new(Self {
            edit_rev,
            crop_view,
            width,
            height,
            rgba,
            histogram,
            sampled_from_long_edge,
        })
    }

    fn may_replace(&self, published: Option<&Self>, crop_view_now: Option<CropView>) -> bool {
        if self.crop_view != crop_view_now {
            return false;
        }
        let Some(published) = published.filter(|p| p.crop_view == crop_view_now) else {
            return true;
        };
        match self.edit_rev.cmp(&published.edit_rev) {
            std::cmp::Ordering::Less => false,
            std::cmp::Ordering::Equal => {
                self.sampled_from_long_edge >= published.sampled_from_long_edge
            }
            std::cmp::Ordering::Greater => true,
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum ReadbacksWanted {
    Nothing,
    Look(LookConsumers),
    PixelsAndTheirLook(LookConsumers),
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(crate) struct PreviewConsumers {
    pub(crate) shown: LookConsumers,
    pub(crate) look_once_settled: bool,
    pub(crate) full_pixels: bool,
}

impl ReadbacksWanted {
    pub(crate) fn for_a_preview(quality: Quality, consumers: PreviewConsumers) -> Self {
        let settled = quality == Quality::Final;
        if settled && consumers.full_pixels {
            Self::PixelsAndTheirLook(consumers.shown)
        } else if consumers.shown.any() || (settled && consumers.look_once_settled) {
            Self::Look(consumers.shown)
        } else {
            Self::Nothing
        }
    }

    pub(crate) fn reads_at_least(self, wanted: Self) -> bool {
        wanted.depth() <= self.depth()
    }

    fn depth(self) -> ReadbackDepth {
        match self {
            Self::Nothing => ReadbackDepth::Nothing,
            Self::Look(_) => ReadbackDepth::TheLook,
            Self::PixelsAndTheirLook(_) => ReadbackDepth::FullPixels,
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
enum ReadbackDepth {
    Nothing,
    TheLook,
    FullPixels,
}

#[derive(Default)]
pub(crate) struct Readbacks {
    pub(crate) look: Option<Arc<PreviewLook>>,
    pub(crate) pixels: Option<Arc<PreviewPixels>>,
    pub(crate) built: Option<BuiltFromTheLook>,
}

impl Readbacks {
    pub(crate) fn of_a_preview(
        eng: &Engine,
        image: &GpuImage,
        edit_rev: DrawnVersion,
        crop_view: Option<CropView>,
        wanted: ReadbacksWanted,
        worker: &OffTheUiThread,
    ) -> Self {
        let (look, pixels, shown) = match wanted {
            ReadbacksWanted::Nothing => return Self::default(),
            ReadbacksWanted::Look(shown) => (
                PreviewLook::read(eng, image, edit_rev, crop_view, worker),
                None,
                shown,
            ),
            ReadbacksWanted::PixelsAndTheirLook(shown) => {
                let pixels = PreviewPixels::read(image, edit_rev, crop_view, worker);
                (
                    pixels.as_deref().and_then(PreviewLook::sampled_from),
                    pixels,
                    shown,
                )
            }
        };
        let built = look.as_ref().filter(|_| shown.any()).map(|look| {
            BuiltFromTheLook::build(
                ClipSource::of(look, pixels.as_ref()),
                look.clone(),
                shown,
                worker,
            )
        });
        Self {
            look,
            pixels,
            built,
        }
    }
}

#[derive(Default)]
pub(crate) struct Published {
    pub(crate) look: Option<Arc<PreviewLook>>,
    pub(crate) pixels: Option<Arc<PreviewPixels>>,
    pub(crate) built: Option<BuiltFromTheLook>,
}

impl Published {
    pub(crate) fn publish(
        &mut self,
        readbacks: Readbacks,
        crop_view_now: Option<CropView>,
    ) -> bool {
        if readbacks
            .look
            .as_ref()
            .is_some_and(|look| !look.may_replace(self.look.as_deref(), crop_view_now))
        {
            return false;
        }
        if let Some(look) = readbacks.look {
            crate::test_seam::note(crate::test_seam::Seen::PreviewLookPublished);
            self.look = Some(look);
        }
        if let Some(pixels) = readbacks.pixels {
            crate::test_seam::note(crate::test_seam::Seen::PreviewPixelsPublished);
            self.pixels = Some(pixels);
        }
        if let Some(built) = readbacks.built {
            self.built = Some(built);
        }
        true
    }
}

#[cfg(test)]
mod tests;
