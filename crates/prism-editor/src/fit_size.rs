use crate::frame_metrics::Measured;
use crate::geometry::{Aspect, ImageSize};
use crate::needs::Needs;
use crate::render::{PREVIEW_LONG_EDGE, Quality};
use crate::stage::ZoomView;
use crate::state::State;
use crate::tiles::Pyramid;
use prism_core::{RenderScale, Size};
use rune::Tx;

pub(crate) const MAX_FIT_PREVIEW_LONG_EDGE: f32 = 4096.0;

pub(crate) const FIT_RESIZE_SETTLE_MS: u64 = 120;

const RESIZE_TOO_SMALL_TO_SEE_PX: u32 = 1;

const LAYOUT_ROUNDING_PX: f32 = 0.01;

#[derive(Clone, Copy, Debug)]
pub(crate) struct FitRoom {
    stage: Measured<ZoomView>,
    longest_texture_px: f32,
}

impl FitRoom {
    pub(crate) const UNMEASURED: Self = Self {
        stage: Measured::Unmeasured,
        longest_texture_px: MAX_FIT_PREVIEW_LONG_EDGE,
    };

    #[cfg(test)]
    pub(crate) fn showing(zoom: ZoomView) -> Self {
        Self {
            stage: Measured::Measured(zoom),
            longest_texture_px: MAX_FIT_PREVIEW_LONG_EDGE,
        }
    }

    pub(crate) fn long_edge_on_screen(&self, aspect: Aspect) -> f32 {
        let on_screen = match self.stage {
            Measured::Measured(stage) => stage.fit_long_edge_px(aspect),
            Measured::Unmeasured => 0.0,
        };
        if on_screen > 0.0 {
            (on_screen - LAYOUT_ROUNDING_PX)
                .ceil()
                .clamp(1.0, self.longest_texture_px)
        } else {
            PREVIEW_LONG_EDGE
        }
    }

    pub(crate) fn long_edge_of(&self, frame: ImageSize) -> u32 {
        let on_screen = self.long_edge_on_screen(Aspect::of_frame(frame)) as u32;
        on_screen.min(frame.width.max(frame.height)).max(1)
    }

    pub(crate) fn scale_of(&self, frame: Size) -> RenderScale {
        let long_edge = self.long_edge_of(ImageSize::new(frame.w, frame.h));
        RenderScale::fitting(long_edge as f32, frame)
    }

    pub(crate) fn develop_long_edge_of(&self, frame: ImageSize) -> f32 {
        (self.long_edge_of(frame) as f32).max(PREVIEW_LONG_EDGE)
    }

    pub(crate) fn develop_scale_of(&self, frame: Size) -> RenderScale {
        let frame_px = ImageSize::new(frame.w, frame.h);
        let fit = RenderScale::fitting(self.develop_long_edge_of(frame_px), frame).get();
        match self.scale_the_zoomed_tiles_show(frame_px) {
            Some(zoomed) => RenderScale::new(fit.max(zoomed)),
            None => RenderScale::new(fit),
        }
    }

    fn scale_the_zoomed_tiles_show(&self, frame: ImageSize) -> Option<f32> {
        let Measured::Measured(zoom) = self.stage else {
            return None;
        };
        if !zoom.is_zoomed() || frame.is_empty() {
            return None;
        }
        let pyramid = Pyramid::new(frame);
        let level = pyramid.target_level(zoom.displayed_width_px(Aspect::of_frame(frame)));
        let scale = pyramid.level_scale(level);
        (scale < 1.0).then_some(scale)
    }
}

#[derive(Clone, Copy, Debug)]
pub(crate) struct PreviewDetail {
    pub(crate) fit: FitRoom,
    pub(crate) interactive_long_edge: f32,
}

impl State {
    pub(crate) fn fit_room(&self) -> FitRoom {
        let longest_texture_px = self.engine.get().map_or(MAX_FIT_PREVIEW_LONG_EDGE, |eng| {
            let device = eng.gpu().device.limits().max_texture_dimension_2d;
            MAX_FIT_PREVIEW_LONG_EDGE.min(device as f32)
        });
        FitRoom {
            stage: match self.stage_size() {
                Measured::Measured(_) => Measured::Measured(self.zoom()),
                Measured::Unmeasured => Measured::Unmeasured,
            },
            longest_texture_px,
        }
    }

    pub(crate) fn drag_long_edge(&self) -> f32 {
        let on_screen = self.fit_room().long_edge_on_screen(self.preview_aspect());
        (on_screen * self.drag_detail().screen_share).max(1.0)
    }

    pub(crate) fn preview_detail(&self) -> PreviewDetail {
        PreviewDetail {
            fit: self.fit_room(),
            interactive_long_edge: self.drag_long_edge(),
        }
    }

    fn fit_long_edge_the_stage_now_shows(&self) -> u32 {
        self.fit_room()
            .long_edge_of(self.session.shown.base_frame_px)
    }

    fn the_stage_outgrew_or_shrank_the_fit_to(&self) -> Option<u32> {
        let shown = &self.session.shown;
        if !self.has_preview || shown.fit_long_edge == 0 || shown.base_frame_px.is_empty() {
            return None;
        }
        let now = self.fit_long_edge_the_stage_now_shows();
        (now.abs_diff(shown.fit_long_edge) > RESIZE_TOO_SMALL_TO_SEE_PX).then_some(now)
    }

    fn the_fit_is_at_rest(&self) -> bool {
        self.session.doc.rec().is_some()
            && !self.session.doc.gesture_running()
            && self.session.drags.geometry.is_none()
            && !self.zoom().is_zoomed()
            && self.session.view.animation().is_none()
            && self.session.stage.anim.is_none()
            && self.base_is_current(crate::stage::crop_view(self))
            && !self.open_in_flight()
            && !self.session.shown.uses_binned_stage
            && !self.session.jobs.rendered.is_pending()
            && self.session.shown.render_in_flight.is_none()
            && !self.preview_asks.settle_is_pending()
    }

    fn the_long_edge_to_resize_the_fit_to(&self) -> Option<u32> {
        self.the_stage_outgrew_or_shrank_the_fit_to()
            .filter(|_| self.the_fit_is_at_rest())
    }

    pub(crate) fn a_fit_resize_is_owed(&self) -> bool {
        self.session.jobs.fit_resize.is_pending()
            || self.the_long_edge_to_resize_the_fit_to().is_some()
    }

    pub(crate) fn wake_to_resize_the_fit(&self) {
        if self.the_stage_outgrew_or_shrank_the_fit_to().is_some() {
            self.wake.wake();
        }
    }

    pub(crate) fn no_fit_renders_at_this_size(&mut self) {
        self.session.shown.fit_long_edge = self.fit_long_edge_the_stage_now_shows();
    }
}

pub(crate) fn resize_the_fit_once_the_stage_settled(
    s: &mut State,
    clock: f64,
    tx: &mut Tx,
) -> Needs {
    let wanted = s.the_long_edge_to_resize_the_fit_to();
    let settling = &mut s.session.jobs.fit_resize;
    let Some(long_edge) = wanted else {
        settling.cancel();
        return Needs::NOTHING;
    };
    if settling.pending() != Some(&long_edge) {
        settling.request(long_edge);
    }
    if settling.take_due(clock, tx).is_none() {
        return Needs::NOTHING;
    }
    s.preview_asks.forget_the_ask();
    s.render_inner(Quality::Final, true, false);
    Needs::REBUILD
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;
    use crate::geometry::{StageInsets, StageSize};
    use crate::session::view::ViewTransform;
    use crate::stage::{FIT_MARGIN, StageGeometry};

    const DISPLAY_SCALE: f32 = 2.0;

    pub(crate) fn room_showing_px(width: f32, height: f32) -> FitRoom {
        let with_margins = |px: f32| px / DISPLAY_SCALE + 2.0 * FIT_MARGIN;
        let mut geometry = StageGeometry::default();
        geometry.sync_layout(
            StageSize::new(with_margins(width), with_margins(height)),
            DISPLAY_SCALE,
            StageInsets::NONE,
        );
        FitRoom::showing(ZoomView::of(geometry, ViewTransform::FIT))
    }

    #[test]
    fn a_photo_fits_at_the_physical_pixels_its_stage_shows() {
        let room = room_showing_px(2400.0, 1800.0);
        assert_eq!(room.long_edge_of(ImageSize::new(6000, 4000)), 2400);
        assert_eq!(room.long_edge_of(ImageSize::new(4000, 6000)), 1800);
        let small = room_showing_px(900.0, 900.0);
        assert_eq!(small.long_edge_of(ImageSize::new(6000, 4000)), 900);
    }

    #[test]
    fn a_fit_is_never_larger_than_its_photo_or_the_largest_preview() {
        let room = room_showing_px(7680.0, 4320.0);
        assert_eq!(room.long_edge_of(ImageSize::new(1200, 800)), 1200);
        assert_eq!(
            room.long_edge_of(ImageSize::new(12000, 8000)),
            MAX_FIT_PREVIEW_LONG_EDGE as u32
        );
        assert_eq!(room.long_edge_of(ImageSize::EMPTY), 1);
    }

    #[test]
    fn an_unmeasured_stage_fits_at_the_default_preview_size() {
        assert_eq!(
            FitRoom::UNMEASURED.long_edge_of(ImageSize::new(6000, 4000)),
            PREVIEW_LONG_EDGE as u32
        );
    }

    #[test]
    fn every_fit_up_to_the_default_preview_size_develops_the_same_base() {
        let frame = ImageSize::new(6000, 4000);
        let develops = |px: f32| room_showing_px(px, px).develop_long_edge_of(frame);
        assert_eq!(develops(600.0), PREVIEW_LONG_EDGE);
        assert_eq!(develops(1599.0), PREVIEW_LONG_EDGE);
        assert_eq!(develops(2400.0), 2400.0);
    }
}
