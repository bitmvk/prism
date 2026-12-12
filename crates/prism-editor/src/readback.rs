use crate::document::DrawnVersion;
use crate::editor::{Histogram, histogram_of};
use crate::gpu_image::GpuImage;
use crate::CropView;
use std::cell::Cell;
use std::sync::Arc;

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
    pub(crate) histogram: Arc<Histogram>,
}

impl PreviewPixels {
    pub(crate) fn read(
        image: &GpuImage,
        edit_rev: DrawnVersion,
        crop_view: Option<CropView>,
        worker: &OffTheUiThread,
    ) -> Option<Arc<Self>> {
        let (width, height, rgba) = image.to_rgba(worker)?;
        let histogram = Arc::new(histogram_of(width, height, &rgba));
        Some(Arc::new(Self { edit_rev, crop_view, width, height, rgba, histogram }))
    }
}
