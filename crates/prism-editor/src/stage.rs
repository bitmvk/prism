use super::*;
use crate::UiIcon;
use crate::document::DrawnVersion;
use crate::frame_metrics::{FrameMetrics, Measured, Part};
use crate::geometry::ImageSize;
use crate::geometry::UvRect;
use crate::geometry::{StageChrome, StageInsets, StagePt, StageRect, StageSize};
use crate::needs::Needs;
use crate::photo_gesture::{DoubleTapDrag, PhotoGesture, PhotoGestureEnd, left_the_slop};
use crate::session::original::PressHeldStill;
use crate::session::view::{How, ViewTransform};
use crate::{ButtonFeel, IntoButton};
use prism_core::tool::Caller;

pub(crate) const HOLD_ORIGINAL_MS: u64 = 300;
pub(crate) const RENDER_ORIGINAL_AFTER_HOLDING_MS: u64 = 120;

pub(crate) const RUNE_TOUCH_SLOP_PT: f32 = 8.0;

pub(crate) use crate::photo_taps::{DOUBLE_TAP_WINDOW_SECS, PhotoTap};

pub(crate) const DOUBLE_TAP_FIT_TOLERANCE: f32 = 0.01;

pub(crate) const ZOOM_ANIM_SECS: f64 = 0.22;

pub(crate) const CROP_SETTLE_SECS: f64 = 0.35;

pub(crate) const DOUBLE_TAP_ZOOM_PTS_PER_DOUBLING: f32 = 140.0;

pub(crate) const MAX_ZOOM_PIXEL_SCALE: f32 = 32.0;

pub(crate) const ZOOMED_PAST_FIT: f32 = 1.001;

pub(crate) const MIN_ZOOM: f32 = 0.1;

pub(crate) const FIT_MARGIN: f32 = widgets::HIT_R / 2.0;

pub(crate) const STAGE_BEFORE_THE_FIRST_LAYOUT: StageSize = StageSize::new(370.0, 500.0);

#[derive(Clone, Copy, Debug, PartialEq)]
pub(crate) struct StageGeometry {
    stage: StageSize,
    dpi_scale: f32,
    covers: StageInsets,
    pub(crate) crop_pan: bool,
    pub(crate) free_pan: bool,
}

impl Default for StageGeometry {
    fn default() -> Self {
        Self {
            stage: STAGE_BEFORE_THE_FIRST_LAYOUT,
            dpi_scale: FrameMetrics::SCALE_BEFORE_THE_FIRST_LAYOUT,
            covers: StageInsets::NONE,
            crop_pan: false,
            free_pan: false,
        }
    }
}

impl StageGeometry {
    pub(crate) fn sync_layout(&mut self, stage: StageSize, dpi_scale: f32, covers: StageInsets) {
        if !stage.is_empty() {
            self.stage = stage;
        }
        if dpi_scale.is_finite() && dpi_scale > 0.0 {
            self.dpi_scale = dpi_scale;
        }
        self.covers = covers;
    }

    pub(crate) fn stage_size(&self) -> StageSize {
        self.stage
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum ZoomAgainstFit {
    Below,
    At,
    Past,
}

impl ZoomAgainstFit {
    pub(crate) fn of(zoom: f32) -> Self {
        if zoom > ZOOMED_PAST_FIT {
            Self::Past
        } else if zoom < 1.0 / ZOOMED_PAST_FIT {
            Self::Below
        } else {
            Self::At
        }
    }
}

#[derive(Clone, Copy, Debug)]
pub(crate) struct ZoomView {
    pub zoom: f32,
    pub pan: StagePt,
    pub(crate) geometry: StageGeometry,
}

impl Default for ZoomView {
    fn default() -> Self {
        Self::of(StageGeometry::default(), ViewTransform::FIT)
    }
}

impl ZoomView {
    pub(crate) fn of(geometry: StageGeometry, t: ViewTransform) -> Self {
        Self {
            zoom: t.zoom,
            pan: t.pan,
            geometry,
        }
    }

    pub(crate) fn transform(&self) -> ViewTransform {
        ViewTransform {
            zoom: self.zoom,
            pan: self.pan,
        }
    }

    pub(crate) fn against_fit(&self) -> ZoomAgainstFit {
        ZoomAgainstFit::of(self.zoom)
    }

    pub(crate) fn is_zoomed(&self) -> bool {
        self.against_fit() == ZoomAgainstFit::Past
    }

    pub(crate) fn is_at_fit(&self) -> bool {
        self.against_fit() == ZoomAgainstFit::At
    }

    pub(crate) fn double_tap_returns_to_fit(&self) -> bool {
        (self.zoom - 1.0).abs() > DOUBLE_TAP_FIT_TOLERANCE
    }

    #[cfg(test)]
    pub(crate) fn reset(&mut self) {
        self.zoom = 1.0;
        self.pan = StagePt::ORIGIN;
    }

    pub(crate) fn fit_rect(&self, stage: StageSize, aspect: crate::geometry::Aspect) -> StageRect {
        fit_in(stage, self.geometry.covers, aspect)
    }

    pub(crate) fn covers_in(&self, stage: StageSize) -> StageInsets {
        covers_in(self.geometry.covers, stage)
    }

    pub(crate) fn inset_in(&self, stage: StageSize) -> f32 {
        inset_in(stage)
    }

    pub(crate) fn stage_size(&self) -> StageSize {
        self.geometry.stage
    }

    pub(crate) fn clamp_pan(&self, stage: StageSize, img: StageSize, pan: StagePt) -> StagePt {
        if self.geometry.free_pan {
            return pan;
        }
        let StageInsets {
            top: t,
            right: r,
            bottom: b,
            left: l,
        } = self.covers_in(stage);
        let axis = |pan: f32, img: f32, side: f32, lo: f32, hi: f32| {
            let centre = (lo - hi) * 0.5;
            let reach = if self.geometry.crop_pan {
                img * 0.5
            } else {
                (img - (side - lo - hi)) * 0.5
            };
            if reach > 0.0 {
                pan.clamp(centre - reach, centre + reach)
            } else {
                centre
            }
        };
        StagePt::new(
            axis(pan.x, img.width, stage.width, l, r),
            axis(pan.y, img.height, stage.height, t, b),
        )
    }

    pub(crate) fn image_rect(
        &self,
        stage: StageSize,
        aspect: crate::geometry::Aspect,
    ) -> StageRect {
        let fit = self.fit_rect(stage, aspect);
        let w = fit.size.width * self.zoom;
        let h = fit.size.height * self.zoom;
        let pan = self.clamp_pan(stage, StageSize::new(w, h), self.pan);
        StageRect::new(
            StagePt::new(
                (stage.width - w) * 0.5 + pan.x,
                (stage.height - h) * 0.5 + pan.y,
            ),
            StageSize::new(w, h),
        )
    }

    pub(crate) fn natural_one_to_one_zoom(
        &self,
        frame_px: crate::geometry::ImageSize,
    ) -> Option<f32> {
        if frame_px.is_empty() {
            return None;
        }
        let stage = self.stage_size();
        let aspect = crate::geometry::Aspect::of_frame(frame_px);
        let fit = self.fit_rect(stage, aspect);
        let fit_px = fit.size.width * self.geometry.dpi_scale.max(0.5);
        (fit_px > 0.0).then(|| frame_px.width as f32 / fit_px)
    }

    pub(crate) fn one_to_one_zoom(&self, frame_px: crate::geometry::ImageSize) -> f32 {
        match self.natural_one_to_one_zoom(frame_px) {
            Some(natural) if natural > 1.05 => natural,
            _ => 2.0,
        }
    }

    pub(crate) fn max_zoom(&self, frame_px: crate::geometry::ImageSize) -> f32 {
        match self.natural_one_to_one_zoom(frame_px) {
            Some(natural) => (natural * MAX_ZOOM_PIXEL_SCALE).max(1.0),
            None => MAX_ZOOM_PIXEL_SCALE,
        }
    }

    pub(crate) fn pixel_scale(&self, frame_px: crate::geometry::ImageSize) -> f32 {
        if frame_px.is_empty() {
            return self.zoom;
        }
        let aspect = crate::geometry::Aspect::of_frame(frame_px);
        self.displayed_width_px(aspect) / frame_px.width as f32
    }

    pub(crate) fn compute_zoom_at(
        &self,
        next_zoom: f32,
        at: StagePt,
        aspect: crate::geometry::Aspect,
        frame_px: crate::geometry::ImageSize,
    ) -> (f32, StagePt) {
        if !next_zoom.is_finite() {
            return (self.zoom, self.pan);
        }
        let stage = self.stage_size();
        let next = next_zoom.clamp(MIN_ZOOM, self.max_zoom(frame_px));
        if ZoomAgainstFit::of(next) == ZoomAgainstFit::At {
            return (1.0, StagePt::ORIGIN);
        }
        let fit = self.fit_rect(stage, aspect);
        let cur_pan = self.clamp_pan(
            stage,
            StageSize::new(fit.size.width * self.zoom, fit.size.height * self.zoom),
            self.pan,
        );
        let ratio = next / self.zoom.max(1e-4);
        let a = at - stage.centre();
        let next_pan = a - (a - cur_pan) * ratio;
        (
            next,
            self.clamp_pan(
                stage,
                StageSize::new(fit.size.width * next, fit.size.height * next),
                next_pan,
            ),
        )
    }

    pub(crate) fn with_zoom_pan(&self, zoom: f32, pan: StagePt) -> Self {
        Self { zoom, pan, ..*self }
    }

    pub(crate) fn zoom_at(
        &mut self,
        next_zoom: f32,
        at: StagePt,
        aspect: crate::geometry::Aspect,
        frame_px: crate::geometry::ImageSize,
    ) {
        (self.zoom, self.pan) = self.compute_zoom_at(next_zoom, at, aspect, frame_px);
    }

    pub(crate) fn set_pan(&mut self, pan: StagePt, aspect: crate::geometry::Aspect) {
        if !self.is_zoomed() {
            self.pan = StagePt::ORIGIN;
            return;
        }
        let stage = self.stage_size();
        let fit = self.fit_rect(stage, aspect);
        self.pan = self.clamp_pan(
            stage,
            StageSize::new(fit.size.width * self.zoom, fit.size.height * self.zoom),
            pan,
        );
    }

    pub(crate) fn clamped_pan(&self, aspect: crate::geometry::Aspect) -> StagePt {
        let stage = self.stage_size();
        let fit = self.fit_rect(stage, aspect);
        self.clamp_pan(
            stage,
            StageSize::new(fit.size.width * self.zoom, fit.size.height * self.zoom),
            self.pan,
        )
    }

    pub(crate) fn fit_pan(&self) -> StagePt {
        let StageInsets {
            top: t,
            right: r,
            bottom: b,
            left: l,
        } = self.covers_in(self.stage_size());
        StagePt::new((l - r) * 0.5, (t - b) * 0.5)
    }

    pub(crate) fn reclamp(&mut self, aspect: crate::geometry::Aspect) {
        if self.is_zoomed() {
            self.pan = self.clamped_pan(aspect);
        }
    }

    pub(crate) fn center_on(&mut self, uv: crate::geometry::UvPt, aspect: crate::geometry::Aspect) {
        let stage = self.stage_size();
        let fit = self.fit_rect(stage, aspect);
        let (w, h) = (fit.size.width * self.zoom, fit.size.height * self.zoom);
        self.set_pan(StagePt::new((0.5 - uv.u) * w, (0.5 - uv.v) * h), aspect);
    }

    pub(crate) fn pan_by(&mut self, by: StagePt, aspect: crate::geometry::Aspect) {
        let base = self.clamped_pan(aspect);
        self.set_pan(base + by, aspect);
    }

    pub(crate) fn visible_uv(&self, aspect: crate::geometry::Aspect) -> crate::geometry::UvRect {
        let stage = self.stage_size();
        let img = self.image_rect(stage, aspect);
        let StageRect { origin, size } = img;
        if size.is_empty() {
            return UvRect::WHOLE;
        }
        let u0 = ((0.0 - origin.x) / size.width).clamp(0.0, 1.0);
        let v0 = ((0.0 - origin.y) / size.height).clamp(0.0, 1.0);
        let u1 = ((stage.width - origin.x) / size.width).clamp(u0, 1.0);
        let v1 = ((stage.height - origin.y) / size.height).clamp(v0, 1.0);
        UvRect::new(u0, v0, u1, v1)
    }

    pub(crate) fn displayed_width_px(&self, aspect: crate::geometry::Aspect) -> f32 {
        let stage = self.stage_size();
        let fit = self.fit_rect(stage, aspect);
        fit.size.width * self.zoom * self.geometry.dpi_scale.max(0.5)
    }

    pub(crate) fn fit_long_edge_px(&self, aspect: crate::geometry::Aspect) -> f32 {
        let stage = self.stage_size();
        if stage.is_empty() {
            return 0.0;
        }
        let fit = self.fit_rect(stage, aspect);
        (fit.size.width.max(fit.size.height) * self.geometry.dpi_scale.max(0.5)).max(0.0)
    }

    pub(crate) fn display_percent(&self, frame_px: crate::geometry::ImageSize) -> u32 {
        (self.pixel_scale(frame_px) * 100.0).round().max(1.0) as u32
    }
}

#[derive(Clone, Copy, Debug)]
pub(crate) struct ZoomAnim {
    pub(crate) start_clock: f64,
    pub(crate) duration: f64,
    pub(crate) from_zoom: f32,
    pub(crate) to_zoom: f32,
    pub(crate) from_pan: StagePt,
    pub(crate) to_pan: StagePt,
    pub(crate) to_fit: bool,
    pub(crate) free: bool,
    pub(crate) anchor: Option<StagePt>,
}

impl ZoomAnim {
    pub(crate) fn ends_on_tiles(&self) -> bool {
        ZoomAgainstFit::of(self.to_zoom) == ZoomAgainstFit::Past
    }
}

pub(crate) fn covers_in(covers: StageInsets, stage: StageSize) -> StageInsets {
    let cap = |v: f32, side: f32| v.min(side * 0.25).max(0.0);
    StageInsets {
        top: cap(covers.top, stage.height),
        right: cap(covers.right, stage.width),
        bottom: cap(covers.bottom, stage.height),
        left: cap(covers.left, stage.width),
    }
}

pub(crate) fn inset_in(stage: StageSize) -> f32 {
    FIT_MARGIN
        .min(stage.width * 0.25)
        .min(stage.height * 0.25)
        .max(0.0)
}

pub(crate) fn fit_in(
    stage: StageSize,
    covers: StageInsets,
    aspect: crate::geometry::Aspect,
) -> StageRect {
    let inset = inset_in(stage);
    let StageInsets {
        top: t,
        right: r,
        bottom: b,
        left: l,
    } = covers_in(covers, stage);
    let fit = aspect.fitted_in(StageRect::of_size(StageSize::new(
        stage.width - 2.0 * inset - l - r,
        stage.height - 2.0 * inset - t - b,
    )));
    StageRect::new(
        StagePt::new(fit.origin.x + inset + l, fit.origin.y + inset + t),
        fit.size,
    )
}

#[derive(Default)]
pub(crate) struct OnStage {
    pub(crate) target: StageTarget,
    pub(crate) anim: Option<StageAnim>,
    pub(crate) chrome_hidden: bool,
}

#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub(crate) struct StageTarget {
    pub(crate) chrome: StageChrome,
    pub(crate) covers: StageInsets,
    pub(crate) room: StageSize,
    pub(crate) safe: f32,
}

impl StageTarget {
    pub(crate) fn stage(&self) -> Option<StageSize> {
        let StageSize {
            width: w,
            height: h,
        } = self.room;
        (w > 0.0 && h > 0.0)
            .then(|| StageSize::new(w, (h - self.chrome.above - self.chrome.below).max(1.0)))
    }

    pub(crate) fn fit(&self, aspect: crate::geometry::Aspect) -> Option<StageRect> {
        Some(fit_in(self.stage()?, self.covers, aspect))
    }
}

#[derive(Clone, Copy, Debug)]
pub(crate) struct StageMove {
    pub(crate) photo_from: StageRect,
    pub(crate) photo_slide: StagePt,
}

impl StageMove {
    pub(crate) fn slides(&self) -> bool {
        self.photo_slide.x.abs() + self.photo_slide.y.abs() > PHOTO_SLIDE_SEEN_PT
    }
}

const PHOTO_SLIDE_SEEN_PT: f32 = 0.5;

#[derive(Clone, Copy, Debug)]
pub(crate) struct StageAnim {
    pub(crate) from_chrome: StageChrome,
    pub(crate) from_fit: StageRect,
    pub(crate) photo_slide: StagePt,
    pub(crate) p0: f32,
    pub(crate) start: f64,
    pub(crate) duration: f64,
    pub(crate) slope: Option<f32>,
    pub(crate) held: bool,
}

impl StageAnim {
    pub(crate) fn run(
        from_chrome: StageChrome,
        from_fit: StageRect,
        p0: f32,
        speed: Option<f32>,
        now: f64,
    ) -> Self {
        let rest = 1.0 - p0;
        let mut duration = PANEL_ANIM_SECS;
        let slope = speed.map(|v| {
            if rest <= 1e-4 {
                return 0.0;
            }
            let m = v * duration as f32 / rest;
            if m > 3.0 {
                duration = (3.0 * rest / v) as f64;
                3.0
            } else {
                m.max(-3.0)
            }
        });
        Self {
            from_chrome,
            from_fit,
            photo_slide: StagePt::ORIGIN,
            p0,
            start: now,
            duration: duration.max(1.0 / 120.0),
            slope,
            held: false,
        }
    }

    pub(crate) fn progress(&self, now: f64) -> f32 {
        if self.held {
            return self.p0;
        }
        let u = ((now - self.start) / self.duration).clamp(0.0, 1.0) as f32;
        let h = match self.slope {
            None => Easing::EASE_OUT.eval(u),
            Some(m) => m * (u - 2.0 * u * u + u * u * u) + 3.0 * u * u - 2.0 * u * u * u,
        };
        self.p0 + (1.0 - self.p0) * h
    }

    pub(crate) fn sliding_the_photo(self, photo_slide: StagePt) -> Self {
        Self {
            photo_slide,
            ..self
        }
    }

    pub(crate) fn photo_slide_at(&self, now: f64) -> StagePt {
        self.photo_slide * (1.0 - self.progress(now))
    }

    pub(crate) fn speed(&self, now: f64) -> f32 {
        const DT: f64 = 1e-3;
        (self.progress(now + DT) - self.progress(now)) / DT as f32
    }

    pub(crate) fn done(&self, now: f64) -> bool {
        !self.held && now >= self.start + self.duration
    }
}

fn lerp_n<const N: usize>(a: [f32; N], b: [f32; N], t: f32) -> [f32; N] {
    std::array::from_fn(|i| a[i] + (b[i] - a[i]) * t)
}

fn stacked(chrome: StageChrome, fit: StageRect) -> [f32; 6] {
    let [above, below] = chrome.to_array();
    let [x, y, w, h] = fit.to_xywh();
    [above, below, x, y, w, h]
}

fn unstacked([above, below, x, y, w, h]: [f32; 6]) -> (StageChrome, StageRect) {
    (
        StageChrome::new(above, below),
        StageRect::of_xywh([x, y, w, h]),
    )
}

pub(crate) fn chrome_target(s: &State, safe_bottom: f32) -> StageChrome {
    if !s.phone() {
        return StageChrome::NONE;
    }
    if s.session.stage.chrome_hidden {
        return StageChrome::new(0.0, safe_bottom);
    }
    StageChrome::new(
        HEADER_H,
        desired_panel_height(s) + rows_below_panel(s, safe_bottom),
    )
}

pub(crate) fn covers_target(_: &State) -> StageInsets {
    StageInsets::NONE
}

pub(crate) fn same_target(a: &StageTarget, b: &StageTarget) -> bool {
    let near = |x: &[f32], y: &[f32]| x.iter().zip(y).all(|(x, y)| (x - y).abs() < 0.5);
    near(&a.chrome.to_array(), &b.chrome.to_array())
        && near(&a.covers.to_array(), &b.covers.to_array())
        && near(&a.room.to_array(), &b.room.to_array())
        && near(&[a.safe], &[b.safe])
}

#[derive(Clone, Debug)]
pub(crate) struct CanvasDrag {
    pub instance: InstanceId,
    pub target: usize,
    pub comp: usize,
    pub start_val: crate::widgets::CanvasValue,
    pub start_pt: Pt,
    pub img: StageRect,
    pub slop: StagePt,
}

impl CanvasDrag {
    pub(crate) fn travel(&self, d: &Drag) -> StagePt {
        StagePt::travel_of_drag(d) - self.slop
    }
}

impl State {
    pub(crate) fn slop_of_a_press_that_may_be_a_tap(&self) -> f32 {
        match self.phone() {
            true => RUNE_TOUCH_SLOP_PT,
            false => crate::widgets::DRAG_SLOP,
        }
    }

    pub(crate) fn stop_showing_the_preview(&mut self) {
        self.has_preview = false;
        self.end_photo_gesture(PhotoGestureEnd::AllOfIt);
    }

    pub(crate) fn end_photo_gesture(&mut self, end: PhotoGestureEnd) {
        self.session.taps.forget();
        if end == PhotoGestureEnd::AllOfIt {
            photo_adjust::end(self);
            self.end_view_gesture();
        }
        self.session.drags.photo = self
            .session
            .drags
            .photo
            .take()
            .and_then(|gesture| gesture.after(end));
        if end == PhotoGestureEnd::ItsDoubleTapAndTheViewsAnimation {
            self.end_view_animation();
        }
    }

    pub(crate) fn zoom(&self) -> ZoomView {
        let mut geometry = self.geometry;
        geometry.crop_pan = matches!(crop_view(self), Some(CropView::Crop(_)));
        geometry.free_pan = self
            .session
            .drags
            .photo
            .as_ref()
            .is_some_and(PhotoGesture::frees_the_pan)
            || self.session.view.animation().is_some_and(|a| a.free);
        ZoomView::of(geometry, self.session.view.transform())
    }

    fn laid_out_zoom(&self) -> ZoomView {
        let z = self.zoom();
        let t = self.session.view.laid_out();
        let at = z.with_zoom_pan(t.zoom, t.pan);
        at.with_zoom_pan(t.zoom, at.clamped_pan(self.preview_aspect()))
    }

    pub(crate) fn view_how_now(&self) -> How {
        let view = &self.session.view;
        match (view.is_live(), view.animation().is_some()) {
            (false, _) => How::SettledWithoutRendering,
            (true, true) => How::AnimationFrame,
            (true, false) => How::GestureStep,
        }
    }

    pub(crate) fn set_view(&mut self, transform: ViewTransform, how: How) {
        if self.session.view.set(transform, how)
            == crate::session::view::GestureStepped::StartedMoving
        {
            self.end_original_hold_leaving_tile_work();
            self.tile_worker.cancel();
        }
        self.publish_live_transform();
        if how == How::ComesToRestAndRenders {
            self.render_what_the_view_shows();
        }
    }

    pub(crate) fn come_to_rest(&mut self) {
        self.set_view(self.session.view.transform(), How::ComesToRestAndRenders);
    }

    pub(crate) fn render_what_the_view_shows(&mut self) {
        if self.session.view.animation().is_some() {
            return;
        }
        if self.zoom().is_zoomed() {
            self.schedule_zoom_tiles();
        } else {
            self.finish_unzoom();
        }
    }

    pub(crate) fn change_view(&mut self, how: How, change: impl FnOnce(&mut ZoomView)) {
        let mut z = self.zoom();
        change(&mut z);
        self.set_view(z.transform(), how);
    }

    pub(crate) fn settle_view(&mut self) {
        self.set_view(self.session.view.transform(), How::SettledWithoutRendering);
    }

    pub(crate) fn end_view_gesture(&mut self) {
        self.session.view.end_gesture();
        self.publish_live_transform();
    }

    pub(crate) fn end_view_animation(&mut self) {
        self.session.view.end_animation();
        self.publish_live_transform();
    }

    pub(crate) fn animate_view(&mut self, anim: ZoomAnim) {
        self.session.view.animate(anim);
        self.publish_live_transform();
        match anim.ends_on_tiles() {
            true => self.schedule_zoom_tiles(),
            false => self.render_the_fit_an_animation_ends_at(),
        }
    }

    fn render_the_fit_an_animation_ends_at(&mut self) {
        if self.session.doc.rec().is_some()
            && (self.session.shown.fit.drawn() != self.session.doc.drawn_version()
                || !self.has_preview)
        {
            self.render_fit(Quality::Final);
        }
    }

    pub(crate) fn stage_now(&self, now: f64) -> (StageChrome, StageRect, [f32; 6]) {
        let target = self.session.stage.target;
        let aspect = self.preview_aspect();
        let stage = target.stage().unwrap_or_else(|| self.zoom().stage_size());
        let to_fit = fit_in(stage, target.covers, aspect);
        let Some(anim) = self.session.stage.anim else {
            return (target.chrome, to_fit, [0.0; 6]);
        };
        let from = stacked(anim.from_chrome, aspect.fitted_in(anim.from_fit));
        let to = stacked(target.chrome, to_fit);
        let (p, v) = (anim.progress(now), anim.speed(now));
        let d: [f32; 6] = std::array::from_fn(|i| to[i] - from[i]);
        let (chrome, fit) = unstacked(lerp_n(from, to, p));
        (chrome, fit, d.map(|d| d * v))
    }

    pub(crate) fn chrome_now(&self, safe_bottom: f32) -> StageChrome {
        let safe_moved = (safe_bottom - self.session.stage.target.safe).abs() >= 0.5;
        if self.session.stage.target.stage().is_none() || safe_moved {
            return chrome_target(self, safe_bottom);
        }
        StageChrome::of_array(self.stage_now(self.clock).0.to_array().map(|v| v.max(0.0)))
    }

    pub(crate) fn retarget_stage(&mut self, target: StageTarget, now: f64) {
        let was = &self.session.stage.target;
        let window = (0..2)
            .any(|i| (target.room.to_array()[i] - was.room.to_array()[i]).abs() >= 0.5)
            || (target.safe - was.safe).abs() >= 0.5;
        if was.stage().is_none() || window {
            self.session.stage.anim = None;
            self.session.stage.target = target;
            self.sync_stage_target();
            return;
        }
        let (chrome, fit, vel) = self.stage_now(now);
        let moved = self.move_the_stage_under_the_photo(target, fit, now);
        let fit = moved.photo_from;
        let to = stacked(
            target.chrome,
            target.fit(self.preview_aspect()).unwrap_or(fit),
        );
        let from = stacked(chrome, fit);
        let d: [f32; 6] = std::array::from_fn(|i| to[i] - from[i]);
        let dd: f32 = d.iter().map(|d| d * d).sum();
        let vv: f32 = vel.iter().map(|v| v * v).sum();
        self.session.stage.anim = (dd > 0.01 || moved.slides()).then(|| {
            let speed = (vv > 1.0 && dd > 0.01)
                .then(|| vel.iter().zip(&d).map(|(v, d)| v * d).sum::<f32>() / dd);
            StageAnim::run(chrome, fit, 0.0, speed, now).sliding_the_photo(moved.photo_slide)
        });
        self.publish_live_transform();
    }

    pub(crate) fn move_the_stage_under_the_photo(
        &mut self,
        target: StageTarget,
        photo_now: StageRect,
        now: f64,
    ) -> StageMove {
        let was = self.session.stage.target;
        let sliding = self.photo_slide_now(now);
        let held = self.zoomed_photo_held_still(&was, &target, sliding);
        let back_to_fit = held.filter(|v| v.zoom <= ZOOMED_PAST_FIT).map(|_| {
            let aspect = self.preview_aspect();
            let photo = self.zoom().image_rect(self.zoom().stage_size(), aspect);
            StageRect::new(photo.origin + sliding, photo.size)
        });
        self.session.stage.target = target;
        self.sync_stage_target();
        let unmoved = StageMove {
            photo_from: photo_now,
            photo_slide: StagePt::ORIGIN,
        };
        match (held, back_to_fit) {
            (_, Some(photo)) => {
                self.set_view(ViewTransform::FIT, How::ComesToRestAndRenders);
                StageMove {
                    photo_from: photo,
                    ..unmoved
                }
            }
            (Some(view), None) => StageMove {
                photo_slide: self.lay_out_the_held_photo(view),
                ..unmoved
            },
            (None, None) => unmoved,
        }
    }

    fn photo_slide_now(&self, now: f64) -> StagePt {
        self.session
            .stage
            .anim
            .map_or(StagePt::ORIGIN, |a| a.photo_slide_at(now))
    }

    fn zoomed_photo_held_still(
        &self,
        was: &StageTarget,
        to: &StageTarget,
        sliding: StagePt,
    ) -> Option<ViewTransform> {
        let z = self.zoom();
        let crops = |view: Option<CropView>| matches!(view, Some(CropView::Crop(_)));
        if !z.is_zoomed()
            || crops(crop_view(self))
            || crops(self.session.shown.fit.asked_crop_view())
        {
            return None;
        }
        let (old, new) = (was.stage()?, to.stage()?);
        let aspect = self.preview_aspect();
        let (old_fit, new_fit) = (
            fit_in(old, was.covers, aspect),
            fit_in(new, to.covers, aspect),
        );
        if old_fit.size.width <= 0.0 || new_fit.size.width <= 0.0 {
            return None;
        }
        let zoom = z.zoom * old_fit.size.width / new_fit.size.width;
        let centre_moved_by = StagePt::new(
            (old.width - new.width) * 0.5,
            was.chrome.above - to.chrome.above + (old.height - new.height) * 0.5,
        );
        Some(ViewTransform {
            zoom,
            pan: z.clamped_pan(aspect) + sliding + centre_moved_by,
        })
    }

    fn lay_out_the_held_photo(&mut self, held: ViewTransform) -> StagePt {
        let aspect = self.preview_aspect();
        let clamped = self
            .zoom()
            .with_zoom_pan(held.zoom, held.pan)
            .clamped_pan(aspect);
        self.set_view(
            ViewTransform {
                zoom: held.zoom,
                pan: clamped,
            },
            self.view_how_now(),
        );
        held.pan - clamped
    }

    pub(crate) fn stage_size(&self) -> Measured<StageSize> {
        match self.session.stage.target.stage() {
            Some(stage) => Measured::Measured(stage),
            None => self.metrics.stage,
        }
    }

    pub(crate) fn sync_stage_target(&mut self) {
        let stage = match self.stage_size() {
            Measured::Measured(stage) => stage,
            Measured::Unmeasured => self.zoom().stage_size(),
        };
        let (scale, covers) = (self.metrics.scale(), self.session.stage.target.covers);
        self.geometry.sync_layout(stage, scale, covers);
        self.publish_live_transform();
    }

    pub(crate) fn stage_anim_transform(&self) -> (f32, StagePt) {
        let Some(anim) = self.session.stage.anim else {
            return (1.0, StagePt::ORIGIN);
        };
        if self.laid_out_zoom().is_zoomed() {
            return (1.0, anim.photo_slide_at(self.clock));
        }
        let aspect = self.preview_aspect();
        let Some(stage) = self.session.stage.target.stage() else {
            return (1.0, StagePt::ORIGIN);
        };
        let to = fit_in(stage, self.session.stage.target.covers, aspect);
        let (_, cur, _) = self.stage_now(self.clock);
        if to.size.width <= 0.0 {
            return (1.0, StagePt::ORIGIN);
        }
        let k = cur.size.width / to.size.width;
        let o = stage.centre();
        let (ct, cc) = (to.centre(), cur.centre());
        (k, cc - o - (ct - o) * k)
    }

    pub(crate) fn publish_live_transform(&self) {
        let aspect = self.preview_aspect();
        let baked = self.laid_out_zoom();
        let (bz, bp) = (baked.zoom.max(1e-4), baked.pan);
        let lz = self.zoom().zoom;
        let lp = self.zoom().clamped_pan(aspect);
        let k_zoom = lz / bz;
        let ox = lp.x - bp.x * k_zoom;
        let oy = lp.y - bp.y * k_zoom;
        let (stage_s, stage_d) = self.stage_anim_transform();
        self.set_live_scale(k_zoom * stage_s);
        self.zoom_live_offset
            .set([ox * stage_s + stage_d.x, oy * stage_s + stage_d.y]);
    }

    pub(crate) fn crop_unsettled(&self) -> bool {
        self.session.view.crop.settle.is_some()
            && matches!(crop_view(self), Some(CropView::Crop(_)))
    }

    pub(crate) fn hold_crop_tiles(&mut self) {
        if matches!(crop_view(self), Some(CropView::Crop(_))) {
            if self.session.view.crop.settle != Some(f64::INFINITY) {
                self.tile_worker.cancel();
            }
            self.session.view.crop.settle = Some(f64::INFINITY);
        }
    }

    pub(crate) fn release_crop_tiles(&mut self) {
        if matches!(crop_view(self), Some(CropView::Crop(_))) {
            self.session.view.crop.settle = Some(self.clock + CROP_SETTLE_SECS);
        }
    }

    pub(crate) fn set_live_scale(&self, k: f32) {
        let k = k.max(1e-4);
        self.zoom_live_scale.set(k);
        self.handle_live_scale.set(1.0 / k);
        self.overlay_live_rect
            .set(overlay_rect(self.geometry.stage_size(), k).to_xywh());
    }

    pub(crate) fn line_layer(&self, lay: &StageLayout) -> widgets::LineLayer {
        widgets::LineLayer {
            stage: lay.size,
            img: lay.baked.image_rect(lay.size, lay.aspect),
            rect: self.overlay_live_rect.clone(),
            counter: self.handle_live_scale.clone(),
        }
    }

    pub(crate) fn begin_zoom_gesture(&mut self) {
        self.session.view.begin_gesture();
    }

    fn schedule_zoom_tiles(&mut self) {
        let next_crop_view = crop_view(self);
        if self.has_preview
            && self.session.doc.rec().is_some()
            && self.engine.get().is_some()
            && self.effective_tile_zoom().is_zoomed()
            && self.session.shown.fit.crop_view() == next_crop_view
            && self.session.shown.base_frame_px.width > 0
            && self.session.shown.base_frame_px.height > 0
        {
            self.session.shown.fit.ask_for(next_crop_view);
            let refit = (self.session.jobs.rendered.is_pending()
                && self.session.shown.fit.drawn() != self.session.doc.drawn_version())
                || self.base_shows_other_geometry(self.preview_record().as_deref());
            let Some(ticket) =
                self.ask_a_final_while_zoomed(next_crop_view, crate::preview::Route::Tiles)
            else {
                return;
            };
            self.session.shown.render_in_flight = None;
            self.schedule_tiles(tiles::TileNamespace::Edited, Quality::Final);
            if refit {
                let binned = self.session.shown.uses_binned_stage;
                let edit_rev = self.session.doc.drawn_version();
                self.request_fit_render(
                    crate::render::FitOf::TheDocument,
                    ticket,
                    Quality::Final,
                    next_crop_view,
                    edit_rev,
                    binned,
                    false,
                );
            }
        } else {
            self.render(Quality::Final);
        }
    }

    #[cfg(test)]
    pub(crate) fn reset_zoom(&mut self) {
        self.end_photo_gesture(PhotoGestureEnd::ItsDoubleTapAndTheViewsAnimation);
        self.end_original_hold();
        self.tile_worker.cancel();
        self.set_view(ViewTransform::FIT, How::ComesToRestAndRenders);
    }

    pub(crate) fn clear_zoom(&mut self) {
        self.set_view(ViewTransform::FIT, How::SettledWithoutRendering);
        self.tile_worker.cancel();
    }

    pub(crate) fn animate_reset_zoom(&mut self, tx: &mut Tx) {
        self.end_photo_gesture(PhotoGestureEnd::ItsPanAndDoubleTap);
        self.end_view_animation();
        self.end_original_hold();
        self.end_view_gesture();
        if self.zoom().is_at_fit() {
            self.set_view(ViewTransform::FIT, How::ComesToRestAndRenders);
            return;
        }
        let aspect = self.preview_aspect();
        let now = tx.clock().max(self.clock);
        self.tile_worker.cancel();
        self.session
            .rendered
            .tiles
            .clear_namespace(tiles::TileNamespace::Original);
        self.animate_view(ZoomAnim {
            start_clock: now,
            duration: ZOOM_ANIM_SECS,
            from_zoom: self.zoom().zoom,
            to_zoom: 1.0,
            from_pan: self.zoom().clamped_pan(aspect),
            to_pan: self.zoom().fit_pan(),
            to_fit: true,
            free: true,
            anchor: None,
        });
        tx.wake_after(Duration::ZERO);
        tx.instant();
    }

    pub(crate) fn start_double_tap_zoom(
        &mut self,
        anchor: StagePt,
        aspect: crate::geometry::Aspect,
        tx: &mut Tx,
    ) {
        self.end_photo_gesture(PhotoGestureEnd::ItsPanAndDoubleTap);
        self.end_view_gesture();
        self.end_original_hold();
        if self.zoom().double_tap_returns_to_fit() {
            self.animate_reset_zoom(tx);
            return;
        }
        let target = self.zoom().one_to_one_zoom(self.session.shown.frame_px);
        self.animate_zoom_to(target, anchor, aspect, tx);
    }

    pub(crate) fn animate_zoom_to(
        &mut self,
        target: f32,
        anchor: StagePt,
        aspect: crate::geometry::Aspect,
        tx: &mut Tx,
    ) {
        let (to_zoom, to_pan) =
            self.zoom()
                .compute_zoom_at(target, anchor, aspect, self.session.shown.frame_px);
        if ZoomAgainstFit::of(to_zoom) == ZoomAgainstFit::At {
            self.set_view(ViewTransform::FIT, How::ComesToRestAndRenders);
            return;
        }
        let now = tx.clock().max(self.clock);
        let from_pan = if self.zoom().is_zoomed() {
            self.zoom().clamped_pan(aspect)
        } else {
            StagePt::ORIGIN
        };
        self.animate_view(ZoomAnim {
            start_clock: now,
            duration: ZOOM_ANIM_SECS,
            from_zoom: self.zoom().zoom,
            to_zoom,
            from_pan,
            to_pan,
            to_fit: false,
            free: true,
            anchor: Some(anchor),
        });
        tx.wake_after(Duration::ZERO);
        tx.instant();
    }

    fn settle_free_pan(&mut self, aspect: crate::geometry::Aspect, now: f64) {
        let mut held = self.zoom();
        held.geometry.free_pan = false;
        let to_fit = held.is_at_fit();
        let to_pan = if to_fit {
            held.fit_pan()
        } else {
            held.clamped_pan(aspect)
        };
        let from_pan = held.pan;
        if (to_pan - from_pan).length() < 0.5 {
            let settled = match to_fit {
                true => ViewTransform::FIT,
                false => ViewTransform {
                    zoom: held.zoom,
                    pan: to_pan,
                },
            };
            self.set_view(settled, How::ComesToRestAndRenders);
            return;
        }
        self.animate_view(ZoomAnim {
            start_clock: now,
            duration: ZOOM_ANIM_SECS,
            from_zoom: self.zoom().zoom,
            to_zoom: self.zoom().zoom,
            from_pan,
            to_pan,
            to_fit,
            free: true,
            anchor: None,
        });
    }

    fn finish_unzoom(&mut self) {
        self.tile_worker.cancel();
        self.session
            .rendered
            .tiles
            .clear_namespace(tiles::TileNamespace::Original);
        if self.session.doc.rec().is_none() {
            return;
        }
        if self.session.shown.fit.drawn() != self.session.doc.drawn_version() || !self.has_preview {
            self.render(Quality::Final);
        } else {
            self.preview_asks.supersede();
            self.clear_render_busy();
        }
    }
}

pub(crate) fn the_open_crop_tool(s: &State) -> Option<(InstanceId, &ToolDef)> {
    let PanelView::Tool(id) = panel_view(s) else {
        return None;
    };
    Some((id, s.cropping_tool(id)?))
}

pub(crate) fn crop_view(s: &State) -> Option<CropView> {
    let (id, def) = the_open_crop_tool(s)?;
    if !s.find_instance(id)?.enabled() {
        return None;
    }
    let shows_rect = visible_specs(s, id, def)
        .iter()
        .any(|p| !p.hidden && kind_has_rect(&p.kind));
    (shows_rect && s.crop_view_can_be_drawn(id)).then_some(CropView::Crop(id))
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub(crate) enum CropView {
    Crop(InstanceId),
}

impl CropView {
    pub(crate) fn params(self, def: &ToolDef, p: &Params) -> HookOutcome<Params> {
        match self {
            CropView::Crop(_) => def.uncropped(Caller::Gesture, p),
        }
    }

    pub(crate) fn id(self) -> InstanceId {
        match self {
            CropView::Crop(id) => id,
        }
    }
}

pub(crate) fn handle_photo_drag(
    s: &mut State,
    d: &mut Drag,
    aspect: crate::geometry::Aspect,
    tx: &mut Tx,
) {
    if !s.has_preview {
        if d.phase == Phase::Up {
            s.end_photo_gesture(PhotoGestureEnd::AllOfIt);
        }
        return;
    }
    let now = tx.clock().max(s.clock);
    match d.phase {
        Phase::Down => {
            let zoom = s.zoom();
            let is_double_tap =
                s.session
                    .taps
                    .pressed_for_a_second_tap(now, StagePt::at_drag(d), || {
                        on_photo(&zoom, zoom.stage_size(), aspect, StagePt::at_drag(d))
                    });
            if is_double_tap {
                s.settle_view();
                s.end_original_hold();
                let start_pan = s.zoom().clamped_pan(aspect);
                s.session.drags.photo = Some(PhotoGesture::pressed_for_a_second_tap(
                    StagePt::new(d.x, d.y),
                    s.zoom().zoom,
                    start_pan,
                ));
                return;
            }
            s.end_view_animation();
            s.session.original.arm();
            tx.drag_repeat_after(Duration::from_millis(RENDER_ORIGINAL_AFTER_HOLDING_MS));
            if s.zoom().is_zoomed() {
                s.change_view(s.view_how_now(), |z| z.reclamp(aspect));
                s.session.drags.photo = Some(PhotoGesture::pressed(Some(s.zoom().pan)));
            } else {
                s.session.drags.photo = Some(PhotoGesture::pressed(None));
            }
        }
        Phase::Move => answer_a_view_step(s, tx, |s, tx| photo_drag_moved(s, d, aspect, tx)),
        Phase::Up => {
            let released = s.session.drags.photo.take();
            let was_gesture = s.session.view.gesture_running();
            s.end_view_gesture();
            s.cancel_original_speculation();
            let released = match released {
                Some(PhotoGesture::DoubleTapZoom(dtd)) => {
                    return double_tap_released(s, d, dtd, aspect, tx);
                }
                Some(PhotoGesture::Adjust(adjusting)) => {
                    return photo_adjust::released(s, adjusting, d, tx);
                }
                Some(PhotoGesture::PressSpent) => return,
                other => other,
            };
            if s.session.original.holding() {
                s.session.taps.forget_the_last_tap();
                s.end_original_hold();
                tx.instant();
                return;
            }
            let start = released.as_ref().and_then(PhotoGesture::pans_from);
            let slop_of_the_pan = match released {
                Some(PhotoGesture::Pan { slop, .. }) => Some(slop),
                _ => None,
            };
            let moved = slop_of_the_pan.is_some();
            if d.cancelled() {
                s.session.taps.forget_the_last_tap();
                if moved && let Some(start) = start {
                    s.change_view(How::ComesToRestAndRenders, |z| z.set_pan(start, aspect));
                    tx.instant();
                } else if was_gesture {
                    tx.instant();
                }
                return;
            }
            if let Some(slop) = slop_of_the_pan {
                s.session.taps.forget_the_last_tap();
                if let Some(start) = start {
                    s.change_view(How::ComesToRestAndRenders, |z| {
                        z.set_pan(start + StagePt::travel_of_drag(d) - slop, aspect)
                    });
                    tx.instant();
                }
                return;
            }
            let tap = d.dx.hypot(d.dy) < RUNE_TOUCH_SLOP_PT;
            let photo = on_photo(
                &s.zoom(),
                s.zoom().stage_size(),
                aspect,
                StagePt::start_of_drag(d),
            );
            if tap && tap_closes_panel(s) {
                close_open_panel(s);
                s.session.taps.tap_closed_a_panel(photo.then_some(PhotoTap {
                    at_secs: now,
                    stage_pt: StagePt::new(d.start_x, d.start_y),
                    closed_panel: true,
                }));
                tx.animated();
                return;
            }
            let on_the_photo = (tap && photo).then_some(PhotoTap {
                at_secs: now,
                stage_pt: StagePt::new(d.start_x, d.start_y),
                closed_panel: false,
            });
            let toggles_the_chrome =
                tap && (photo || s.session.stage.chrome_hidden) && can_toggle_chrome(s);
            if let Some(due_in) = s
                .session
                .taps
                .released(on_the_photo, toggles_the_chrome.then_some(now))
            {
                tx.wake_after(due_in);
            }
        }
    }
}

fn double_tap_released(
    s: &mut State,
    d: &Drag,
    dtd: DoubleTapDrag,
    aspect: crate::geometry::Aspect,
    tx: &mut Tx,
) {
    if d.cancelled() {
        if dtd.zooms {
            if ZoomAgainstFit::of(dtd.start_zoom) == ZoomAgainstFit::At {
                s.set_view(ViewTransform::FIT, How::ComesToRestAndRenders);
            } else {
                s.change_view(How::ComesToRestAndRenders, |z| {
                    *z = z.with_zoom_pan(dtd.start_zoom, dtd.start_pan);
                    z.reclamp(aspect);
                });
            }
            tx.instant();
        }
        return;
    }
    if dtd.zooms {
        s.settle_free_pan(aspect, tx.clock().max(s.clock));
        tx.wake_after(Duration::ZERO);
        tx.instant();
        return;
    }
    s.start_double_tap_zoom(dtd.anchor, aspect, tx);
}

fn photo_held_still(s: &mut State, offset: StagePt, tx: &mut Tx) -> Needs {
    let the_hold_is_armed = s.session.original.armed() && !s.session.original.holding();
    let still_a_hold_in_the_making =
        s.session.drags.photo.as_ref().is_some_and(|pressed| {
            pressed.becomes_a_hold_once_held_still(offset, the_hold_is_armed)
        });
    if !still_a_hold_in_the_making {
        return Needs::NOTHING;
    }
    match s.session.original.the_press_stayed_still() {
        None => Needs::NOTHING,
        Some(PressHeldStill::LongEnoughToRenderTheOriginal) => {
            s.speculate_original_tiles();
            tx.drag_repeat_after(Duration::from_millis(
                HOLD_ORIGINAL_MS - RENDER_ORIGINAL_AFTER_HOLDING_MS,
            ));
            Needs::NOTHING
        }
        Some(PressHeldStill::LongEnoughToShowTheOriginal) => {
            s.session.taps.forget_the_last_tap();
            s.session.drags.photo = Some(PhotoGesture::Tap { pans_from: None });
            s.start_original_hold();
            Needs::REBUILD
        }
    }
}

fn photo_drag_moved(
    s: &mut State,
    d: &Drag,
    aspect: crate::geometry::Aspect,
    tx: &mut Tx,
) -> Needs {
    if let Some(PhotoGesture::DoubleTapZoom(pressed)) = s.session.drags.photo {
        if tx.drag_repeat() {
            return Needs::NOTHING;
        }
        let pressed = PhotoGesture::DoubleTapZoom(pressed);
        let zooming = pressed
            .becomes_once_moved(StagePt::new(d.dx, d.dy))
            .unwrap_or(pressed);
        let PhotoGesture::DoubleTapZoom(dtd @ DoubleTapDrag { zooms: true, .. }) = zooming else {
            return Needs::NOTHING;
        };
        s.begin_zoom_gesture();
        let effective_dy = if d.dy.abs() > RUNE_TOUCH_SLOP_PT {
            d.dy - d.dy.signum() * RUNE_TOUCH_SLOP_PT
        } else {
            0.0
        };
        let factor = 2.0f32.powf(effective_dy / DOUBLE_TAP_ZOOM_PTS_PER_DOUBLING);
        s.session.drags.photo = Some(zooming);
        let base = s.zoom().with_zoom_pan(dtd.start_zoom, dtd.start_pan);
        let (next_zoom, next_pan) = base.compute_zoom_at(
            dtd.start_zoom * factor,
            dtd.anchor,
            aspect,
            s.session.shown.frame_px,
        );
        if ZoomAgainstFit::of(next_zoom) == ZoomAgainstFit::At {
            let stage = s.zoom().stage_size();
            let a = dtd.anchor - stage.centre();
            let k = 1.0 / dtd.start_zoom.max(1e-4);
            let pan = a - (a - dtd.start_pan) * k;
            s.set_view(ViewTransform { zoom: 1.0, pan }, How::GestureStep);
        } else {
            s.set_view(
                ViewTransform {
                    zoom: next_zoom,
                    pan: next_pan,
                },
                How::GestureStep,
            );
        }
        return Needs::NOTHING;
    }
    if s.session
        .drags
        .photo
        .as_ref()
        .is_some_and(PhotoGesture::spent)
    {
        return Needs::NOTHING;
    }
    if photo_adjust::active(s) {
        return match tx.drag_repeat() {
            true => Needs::NOTHING,
            false => photo_adjust::moved(s, d),
        };
    }
    if tx.drag_repeat() {
        return photo_held_still(s, StagePt::new(d.dx, d.dy), tx);
    }
    if s.session.original.holding() {
        return Needs::NOTHING;
    }
    if s.session
        .drags
        .photo
        .as_ref()
        .map_or(left_the_slop(StagePt::new(d.dx, d.dy)), |g| {
            g.may_start_an_adjust(StagePt::new(d.dx, d.dy))
        })
        && photo_adjust::start(s)
    {
        s.cancel_original_speculation();
        s.session.taps.forget_the_last_tap();
        photo_adjust::moved(s, d);
        return Needs::REBUILD;
    }
    let pans_from = s
        .session
        .drags
        .photo
        .as_ref()
        .and_then(PhotoGesture::pans_from);
    if left_the_slop(StagePt::new(d.dx, d.dy)) {
        s.session.taps.forget_the_last_tap();
        if pans_from.is_none() {
            s.cancel_original_speculation();
        }
    }
    let panning = match &s.session.drags.photo {
        Some(pan @ PhotoGesture::Pan { .. }) => Some(pan.clone()),
        Some(pressed) => pressed.becomes_once_moved(StagePt::new(d.dx, d.dy)),
        None => None,
    };
    let Some(PhotoGesture::Pan { from: start, slop }) = panning else {
        return Needs::NOTHING;
    };
    s.session.taps.forget_the_last_tap();
    s.session.drags.photo = Some(PhotoGesture::Pan { from: start, slop });
    s.begin_zoom_gesture();
    s.change_view(How::GestureStep, |z| {
        z.set_pan(start + StagePt::travel_of_drag(d) - slop, aspect)
    });
    Needs::NOTHING
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct WhatTheViewShows {
    laid_out_zoom: ZoomAgainstFit,
    animating: bool,
    holding_the_original: bool,
}

impl WhatTheViewShows {
    fn of(s: &State) -> Self {
        Self {
            laid_out_zoom: s.laid_out_zoom().against_fit(),
            animating: s.session.view.animation().is_some(),
            holding_the_original: s.session.original.holding(),
        }
    }
}

fn answer_a_view_step(s: &mut State, tx: &mut Tx, step: impl FnOnce(&mut State, &mut Tx) -> Needs) {
    let before = WhatTheViewShows::of(s);
    let rebuilds = step(s, tx).answer(tx);
    if rebuilds || WhatTheViewShows::of(s) != before {
        tx.instant();
    } else {
        tx.live_only();
    }
}

pub(crate) fn tap_closes_panel(s: &State) -> bool {
    s.phone()
        && !s.session.stage.chrome_hidden
        && !eyedropper::any_armed(s)
        && s.session.guides.open_instance().is_none()
        && panel_view(s) != PanelView::Hidden
}

pub(crate) fn close_open_panel(s: &mut State) {
    if pending_guides::defer_until_settled(s, close_open_panel) {
        return;
    }
    leave_guided(s);
    s.close_panels();
}

pub(crate) fn overlay_rect(
    StageSize {
        width: w,
        height: h,
    }: StageSize,
    k: f32,
) -> StageRect {
    StageRect::of_xywh([w * (1.0 - k) * 0.5, h * (1.0 - k) * 0.5, w * k, h * k])
}

pub(crate) fn on_photo(
    zoom: &ZoomView,
    stage: StageSize,
    aspect: crate::geometry::Aspect,
    p: StagePt,
) -> bool {
    let never_smaller_than_fit = zoom.with_zoom_pan(zoom.zoom.max(1.0), zoom.pan);
    never_smaller_than_fit.image_rect(stage, aspect).contains(p)
}

pub(crate) fn handle_photo_magnify(
    s: &mut State,
    e: MagnifyEvent,
    aspect: crate::geometry::Aspect,
    tx: &mut Tx,
) -> bool {
    if !s.has_preview {
        return false;
    }
    if let Some(CropView::Crop(id)) = crop_view(s) {
        s.session.drags.photo = match e.wheel || e.phase == GesturePhase::Ended {
            true => PhotoGesture::a_view_gesture_ends(
                s.session.drags.photo.take(),
                &PhotoGesture::CropPinch,
            ),
            false => PhotoGesture::a_view_gesture_steps(
                s.session.drags.photo.take(),
                PhotoGesture::CropPinch,
            ),
        };
        return crop_frame::pinch(s, id, e, tx);
    }
    answer_a_view_step(s, tx, |s, _| pinch_the_photo(s, e, aspect));
    true
}

fn pinch_the_photo(s: &mut State, e: MagnifyEvent, aspect: crate::geometry::Aspect) -> Needs {
    photo_adjust::end(s);
    s.end_photo_gesture(PhotoGestureEnd::ItsDoubleTapAndTheViewsAnimation);
    s.end_original_hold();
    let factor = (1.0 + e.delta).clamp(0.1, 10.0);
    let how = match (e.wheel, e.phase) {
        (true, _) | (false, GesturePhase::Ended) => How::ComesToRestAndRenders,
        (false, GesturePhase::Began | GesturePhase::Moved) => How::GestureStep,
    };
    s.session.drags.photo = match how {
        How::GestureStep => {
            PhotoGesture::a_view_gesture_steps(s.session.drags.photo.take(), PhotoGesture::Pinch)
        }
        _ => PhotoGesture::a_view_gesture_ends(s.session.drags.photo.take(), &PhotoGesture::Pinch),
    };
    if how == How::GestureStep {
        s.begin_zoom_gesture();
    }
    let frame_px = s.session.shown.frame_px;
    s.change_view(how, |z| {
        z.zoom_at(z.zoom * factor, StagePt::new(e.x, e.y), aspect, frame_px)
    });
    Needs::rebuild_if(how == How::ComesToRestAndRenders)
}

const WHEEL_ZOOM_SPAN: f32 = 200.0;
const WHEEL_NOTCH_ZOOM: f32 = 1.2;

fn wheel_zoom(e: WheelEvent) -> MagnifyEvent {
    let continuous = e.precise && !e.notch;
    let delta = if continuous {
        e.dy / WHEEL_ZOOM_SPAN
    } else {
        WHEEL_NOTCH_ZOOM.powf(e.dy.signum()) - 1.0
    };
    MagnifyEvent::new(delta)
        .at(e.x, e.y)
        .phase(e.phase)
        .wheel(!continuous)
}

pub(crate) fn zoom_by_a_notch(s: &mut State, direction: f32, tx: &mut Tx) -> bool {
    if crop_view(s).is_some() {
        return false;
    }
    let centre = s.zoom().stage_size().centre();
    let aspect = s.preview_aspect();
    let notch = MagnifyEvent::new(WHEEL_NOTCH_ZOOM.powf(direction) - 1.0)
        .at(centre.x, centre.y)
        .wheel(true);
    handle_photo_magnify(s, notch, aspect, tx)
}

pub(crate) fn handle_photo_wheel(
    s: &mut State,
    e: WheelEvent,
    aspect: crate::geometry::Aspect,
    tx: &mut Tx,
) -> bool {
    if !s.has_preview {
        return false;
    }
    if matches!(crop_view(s), Some(CropView::Crop(_))) {
        return true;
    }
    if e.touch {
        answer_a_view_step(s, tx, |s, _| pan_the_photo_with_two_fingers(s, e, aspect));
        return true;
    }
    if !s.zoom().is_zoomed() {
        return false;
    }
    answer_a_view_step(s, tx, |s, _| scroll_the_zoomed_photo(s, e, aspect));
    true
}

fn pan_the_photo_with_two_fingers(
    s: &mut State,
    e: WheelEvent,
    aspect: crate::geometry::Aspect,
) -> Needs {
    let was_active = s.session.view.gesture_running();
    photo_adjust::end(s);
    s.end_photo_gesture(PhotoGestureEnd::ItsDoubleTap);
    s.end_original_hold();
    let moved = e.dx != 0.0 || e.dy != 0.0;
    match e.phase {
        GesturePhase::Ended => {
            s.session.drags.photo = PhotoGesture::a_view_gesture_ends(
                s.session.drags.photo.take(),
                &PhotoGesture::Wheel,
            );
            s.end_view_gesture();
            if s.zoom().is_zoomed() && moved {
                s.change_view(How::ComesToRestAndRenders, |z| {
                    z.pan_by(StagePt::new(e.dx, e.dy), aspect)
                });
                return Needs::REBUILD;
            }
            if was_active || (s.zoom().is_zoomed() && !s.tile_worker.is_busy()) {
                s.render_what_the_view_shows();
                return Needs::REBUILD;
            }
            Needs::NOTHING
        }
        GesturePhase::Began | GesturePhase::Moved => {
            s.session.drags.photo = PhotoGesture::a_view_gesture_steps(
                s.session.drags.photo.take(),
                PhotoGesture::Wheel,
            );
            if s.zoom().is_zoomed() {
                s.begin_zoom_gesture();
                if moved {
                    s.change_view(How::GestureStep, |z| {
                        z.pan_by(StagePt::new(e.dx, e.dy), aspect)
                    });
                }
            }
            Needs::NOTHING
        }
    }
}

fn scroll_the_zoomed_photo(s: &mut State, e: WheelEvent, aspect: crate::geometry::Aspect) -> Needs {
    s.end_photo_gesture(PhotoGestureEnd::ItsDoubleTap);
    s.end_original_hold();
    let unphased = e.notch
        || !e.precise
        || (e.phase == GesturePhase::Moved && !s.session.view.gesture_running());
    let how = match (e.phase, unphased) {
        (GesturePhase::Ended, _) | (_, true) => How::ComesToRestAndRenders,
        (GesturePhase::Began | GesturePhase::Moved, false) => How::GestureStep,
    };
    s.session.drags.photo = match how {
        How::GestureStep => {
            PhotoGesture::a_view_gesture_steps(s.session.drags.photo.take(), PhotoGesture::Wheel)
        }
        _ => PhotoGesture::a_view_gesture_ends(s.session.drags.photo.take(), &PhotoGesture::Wheel),
    };
    if how == How::GestureStep {
        s.begin_zoom_gesture();
    }
    match e.dx != 0.0 || e.dy != 0.0 {
        true => s.change_view(how, |z| z.pan_by(StagePt::new(e.dx, e.dy), aspect)),
        false if how == How::ComesToRestAndRenders => {
            s.end_view_gesture();
            s.render_what_the_view_shows();
        }
        false => {}
    }
    Needs::rebuild_if(how == How::ComesToRestAndRenders)
}

pub(crate) struct StageLayout {
    pub(crate) size: StageSize,
    pub(crate) aspect: crate::geometry::Aspect,
    pub(crate) baked: ZoomView,
}

pub(crate) fn stage_layout(s: &State) -> StageLayout {
    StageLayout {
        size: s.zoom().stage_size(),
        aspect: s.preview_aspect(),
        baked: s.laid_out_zoom(),
    }
}

pub(crate) fn tool_canvas(s: &State, lay: &StageLayout, hide_visuals: bool) -> Option<(El, El)> {
    let PanelView::Tool(id) = panel_view(s) else {
        return None;
    };
    let (eng, _) = (s.engine.get()?, s.session.doc.rec()?);
    let inst = s.find_instance(id)?;
    let def = eng.registry().tool(inst.tool())?;
    let specs = visible_specs(s, id, def);
    if !inst.enabled() || s.session.shown.fit.crop_view() != crop_view(s) {
        return None;
    }
    let ctx = s.tool_ctx_cached(inst)?;
    if guides_tab_open(s, id, def)
        && (s.session.guides.open_instance() == Some(id) || !instance_guides(s, inst).is_empty())
    {
        return guide_canvas(s, id, def, inst, ctx, lay, hide_visuals);
    }
    if !has_canvas_targets(specs) {
        return None;
    }
    widgets::on_canvas(
        s,
        &*s.drawn_instance(id)?,
        &eng.registry().tool_arc(&def.id)?,
        specs,
        ctx.frame,
        lay.aspect,
        &s.line_layer(lay),
        hide_visuals,
    )
}

pub(crate) fn photo_stage(
    s: &State,
    k: &Kit,
    lay: &StageLayout,
    canvas: impl FnOnce(bool) -> Option<(El, El)>,
) -> El {
    let t = tok::theme(true);
    let stage_motion = Anim::INSTANT;
    let StageLayout {
        size: stage_size,
        aspect,
        baked: ref baked_zoom,
    } = *lay;
    let picture_on_stage = s.picture_on_stage();
    let preview = if let Some(picture) = picture_on_stage {
        let mut p = el()
            .key(crate::stage::keys::PREVIEW)
            .w_full()
            .grow(1.0)
            .min_h(0.0)
            .frame_motion(stage_motion)
            .on_drag(move |s: &mut State, d: &mut Drag, tx| handle_photo_drag(s, d, aspect, tx))
            .on_any_press(|s: &mut State, _, p: rune::PointerEvent, _: &mut Tx| {
                s.session.taps.cancel_the_chrome_toggle();
                if p.x < 0.0 || p.y < 0.0 || p.x > p.w || p.y > p.h {
                    s.session.taps.forget_the_last_tap();
                }
            });
        if !photo_adjust::active(s) {
            p = p
                .on_magnify(move |s: &mut State, e: MagnifyEvent, tx| {
                    if e.wheel && !s.phone() {
                        let pan = WheelEvent::new(0.0, e.delta * WHEEL_ZOOM_SPAN).phase(e.phase);
                        return handle_photo_wheel(s, pan, aspect, tx);
                    }
                    handle_photo_magnify(s, e, aspect, tx)
                })
                .on_wheel(move |s: &mut State, e: WheelEvent, tx| {
                    if !s.phone() && !e.touch {
                        return handle_photo_magnify(s, wheel_zoom(e), aspect, tx);
                    }
                    handle_photo_wheel(s, e, aspect, tx)
                });
        }
        let mut scale_layer = el()
            .key("preview-scale")
            .absolute(0.0, 0.0)
            .w_full()
            .h_full()
            .live_scale(&s.zoom_live_scale)
            .transition(Transition::none())
            .a11y_hidden();
        let mut original_pixels_ready = false;
        if baked_zoom.is_zoomed() {
            let [ix, iy, iw, ih] = baked_zoom.image_rect(stage_size, aspect).to_xywh();
            scale_layer = scale_layer.child(
                picture
                    .paint(el(), ImageFilter::Linear)
                    .key(crate::stage::keys::PREVIEW_FIT)
                    .absolute(ix, iy)
                    .size(iw, ih)
                    .transition(Transition::none())
                    .a11y_hidden(),
            );
            let display_frame = s.session.shown.base_frame_px;
            let display_crop = s.session.shown.fit.crop_view();
            if display_frame.width > 0 && display_frame.height > 0 {
                let pyramid = tiles::Pyramid::new(display_frame);
                let visible_uv = baked_zoom.visible_uv(aspect);
                let displayed_w = baked_zoom.displayed_width_px(aspect);
                let target_level = pyramid.target_level(displayed_w);
                let (tx0, tx1, ty0, ty1) = pyramid.visible_tile_range(target_level, visible_uv);

                let all_orig_ready = s.session.original.holding()
                    && (ty0..=ty1).all(|ty| {
                        (tx0..=tx1).all(|tx| {
                            let slot = tiles::TileGrid {
                                namespace: tiles::TileNamespace::Original,
                                crop: display_crop,
                                frame_px: display_frame,
                                level: target_level,
                            }
                            .tile(tx, ty);
                            s.session
                                .rendered
                                .tiles
                                .has_fresh(&slot, s.session.doc.drawn_version())
                        })
                    });
                original_pixels_ready = all_orig_ready;
                let best_uniform: Option<(u8, tiles::TileNamespace, DrawnVersion)> =
                    if all_orig_ready {
                        Some((
                            target_level,
                            tiles::TileNamespace::Original,
                            s.session.doc.drawn_version(),
                        ))
                    } else {
                        s.best_uniform_edited_level(&pyramid, visible_uv, target_level)
                            .map(|(lvl, rev)| (lvl, tiles::TileNamespace::Edited, rev))
                    };

                let push_level = |parent: El,
                                  lvl: u8,
                                  ns: tiles::TileNamespace,
                                  only_rev: DrawnVersion,
                                  include_margin: bool|
                 -> El {
                    let mut p = parent;
                    let (mut lx0, mut lx1, mut ly0, mut ly1) =
                        pyramid.visible_tile_range(lvl, visible_uv);
                    if include_margin {
                        let (gx, gy) = pyramid.grid_dims(lvl);
                        lx0 = lx0.saturating_sub(1);
                        ly0 = ly0.saturating_sub(1);
                        lx1 = lx1.saturating_add(1).min(gx - 1);
                        ly1 = ly1.saturating_add(1).min(gy - 1);
                    }
                    let shows_single_pixels = lvl == target_level
                        && pyramid.display_scale(lvl, displayed_w) >= 1.0 - 1e-3;
                    let filter = if shows_single_pixels {
                        ImageFilter::Nearest
                    } else {
                        ImageFilter::Linear
                    };
                    for ty in ly0..=ly1 {
                        for tx in lx0..=lx1 {
                            let slot = tiles::TileGrid {
                                namespace: ns,
                                crop: display_crop,
                                frame_px: display_frame,
                                level: lvl,
                            }
                            .tile(tx, ty);
                            let Some(tile) = s.session.rendered.tiles.get(&slot) else {
                                continue;
                            };
                            if tile.edit_rev != only_rev || tile.pixels.size() == (0, 0) {
                                continue;
                            }
                            let x0 = ix + tile.uv.u0 * iw;
                            let y0 = iy + tile.uv.v0 * ih;
                            let x1 = ix + tile.uv.u1 * iw;
                            let y1 = iy + tile.uv.v1 * ih;
                            p = p.child(
                                tile.pixels
                                    .paint(el(), filter)
                                    .key(keys::tile(&slot))
                                    .absolute(x0, y0)
                                    .size((x1 - x0).max(0.0), (y1 - y0).max(0.0))
                                    .transition(Transition::none())
                                    .a11y_hidden(),
                            );
                        }
                    }
                    p
                };

                if let Some((lvl, ns, rev)) = best_uniform {
                    scale_layer = push_level(scale_layer, lvl, ns, rev, true);
                } else {
                    for lvl in 0..target_level {
                        scale_layer = push_level(
                            scale_layer,
                            lvl,
                            tiles::TileNamespace::Edited,
                            s.session.shown.fit.drawn(),
                            false,
                        );
                    }
                    scale_layer = push_level(
                        scale_layer,
                        target_level,
                        tiles::TileNamespace::Edited,
                        s.session.shown.fit.drawn(),
                        false,
                    );
                }
            }
        } else {
            let orig_ready = s.original_fit_fresh()
                && s.session
                    .original
                    .fit()
                    .is_some_and(|o| o.pixels.size() != (0, 0));
            original_pixels_ready = s.session.original.holding() && orig_ready;
            let fit_pixels = if original_pixels_ready && let Some(orig) = s.session.original.fit() {
                &orig.pixels
            } else {
                picture
            };
            let unplaced = original_pixels_ready
                && s.session
                    .original
                    .fit()
                    .is_some_and(|o| o.without.is_none());
            let fit_aspect = match fit_pixels.size() {
                (w, h) if unplaced && w > 0 && h > 0 => {
                    crate::geometry::Aspect::of_frame(ImageSize::new(w, h))
                }
                _ => aspect,
            };
            let [x, y, w, h] = baked_zoom.image_rect(stage_size, fit_aspect).to_xywh();
            let (r, b) = (stage_size.width - x - w, stage_size.height - y - h);
            let fit = el().pin(Some(x), Some(y), Some(r), Some(b));
            scale_layer = scale_layer.child(
                fit_pixels
                    .paint_fit(fit.key(crate::stage::keys::PREVIEW_FIT))
                    .transition(Transition::none())
                    .a11y_hidden(),
            );
        }
        let mut canvas_input = None;
        let showing_original = s.session.original.holding() && original_pixels_ready;
        if !showing_original {
            scale_layer = scale_layer.children(crate::framing::overlay(s, lay));
        }
        if let Some((visuals, input)) = canvas(showing_original) {
            scale_layer = scale_layer.child(visuals);
            canvas_input = Some(input);
        }
        canvas_input = eyedropper::input(s, lay).or(canvas_input);
        let pan_layer = el()
            .key("preview-pan")
            .absolute(0.0, 0.0)
            .size(stage_size.width, stage_size.height)
            .live_offset(&s.zoom_live_offset)
            .transition(Transition::none())
            .a11y_hidden()
            .child(scale_layer);
        let clipped = el()
            .key(crate::stage::keys::PREVIEW_CLIP)
            .absolute(0.0, 0.0)
            .w_full()
            .h_full()
            .clip_soft(0.0)
            .instant_changes()
            .transition(Transition::none())
            .a11y_hidden()
            .child(pan_layer);
        p = p.child(clipped);
        p = p.children(library_ui::stage_photo(s, lay));
        if let Some(input) = canvas_input {
            p = p.child(input);
        }
        (p, original_pixels_ready)
    } else {
        let opening = s.open_in_flight() || s.session.doc.rec().is_some();
        let (msg, hint) = if opening {
            ("Opening…", "")
        } else {
            ("No photo yet", "Go back to the Library to pick one.")
        };
        let mut c = col()
            .key(crate::stage::keys::PREVIEW)
            .w_full()
            .grow(1.0)
            .min_h(0.0)
            .gap(10.0)
            .frame_motion(stage_motion)
            .center();
        if opening {
            c = c.child(
                el().key(crate::stage::keys::OPENING_LOADER)
                    .center()
                    .a11y_hidden()
                    .child(Loader::new().size(20.0).color(t.text_secondary).build(k)),
            );
        }
        c = c.child(text(msg).font(type_::BODY).color(t.text_secondary));
        if !hint.is_empty() {
            c = c.child(
                text(hint)
                    .font(type_::LABEL)
                    .color(t.text_secondary)
                    .opacity(0.7),
            );
        }
        (c.children(library_ui::stage_photo(s, lay)), false)
    };
    let (preview, original_pixels_ready) = preview;
    let mut preview = crate::chrome::measures_toast_area(
        crate::frame_metrics::measures(preview, Part::Stage, None),
        crate::chrome::ToastAreaPart::Stage,
    );
    if s.has_preview && s.session.original.holding() && !s.session.stage.chrome_hidden {
        let held = if s.hold_without().is_some() {
            "Mask off"
        } else {
            "Original"
        };
        let badge = if original_pixels_ready {
            el().key(crate::stage::keys::ORIGINAL_BADGE)
                .pin(Some(20.0), Some(10.0), None, None)
                .h(28.0)
                .px(10.0)
                .radius(14.0)
                .center()
                .fill(t.card.alpha(0.88))
                .border(1.0, t.card_border)
                .transition(Transition::none())
                .child(text(held).font(type_::LABEL).color(t.text).nowrap())
        } else {
            el().key(crate::stage::keys::ORIGINAL_BADGE)
                .pin(Some(20.0), Some(10.0), None, None)
                .h(28.0)
                .px(10.0)
                .radius(14.0)
                .center()
                .fill(t.card.alpha(0.72))
                .border(1.0, t.card_border.alpha(0.65))
                .transition(Transition::none())
                .child(
                    row()
                        .gap(6.0)
                        .center_y()
                        .child(
                            el().key(crate::stage::keys::ORIGINAL_BADGE_LOADING)
                                .center()
                                .child(Loader::new().size(12.0).color(t.text_secondary).build(k)),
                        )
                        .child(
                            text(held)
                                .font(type_::LABEL)
                                .color(t.text_secondary)
                                .nowrap(),
                        ),
                )
        };
        preview = preview.child(badge);
    }
    preview = preview.children(photo_adjust::overlay(s));
    if picture_on_stage.is_some()
        && !s.session.stage.chrome_hidden
        && (s.session.shown.show_render_indicator || s.waiting_on_open_or_export())
    {
        let indicator = takes_presses(el())
            .key(crate::stage::keys::RENDER_INDICATOR)
            .pin(None, Some(10.0), Some(20.0), None)
            .size(24.0, 24.0)
            .radius(12.0)
            .center()
            .fill(t.card.alpha(0.82))
            .border(1.0, t.card_border.alpha(0.7))
            .child(Loader::new().size(14.0).color(t.text).build(k))
            .a11y_hidden();
        preview = preview.child(indicator);
    }
    if s.has_preview
        && !s.session.stage.chrome_hidden
        && !matches!(crop_view(s), Some(CropView::Crop(_)))
        && (!baked_zoom.is_at_fit() || s.session.view.animation().is_some_and(|a| !a.to_fit))
        && !s.session.view.animation().is_some_and(|a| a.to_fit)
    {
        let reset_label = if baked_zoom.is_at_fit() {
            "Fit".into()
        } else {
            format!(
                "{}% · Fit",
                baked_zoom.display_percent(s.session.shown.frame_px)
            )
        };
        let pill = row()
            .key(crate::stage::keys::RESET_ZOOM_PILL)
            .h(28.0)
            .px(10.0)
            .gap(5.0)
            .radius(14.0)
            .center_y()
            .fill(t.card.alpha(0.90))
            .border(1.0, t.card_border)
            .box_shadow(Shadow {
                blur: 6.0,
                y: 2.0,
                color: Color::BLACK.alpha(0.35),
                ..Shadow::default()
            })
            .a11y_hidden()
            .child(icon(s, UiIcon::Reset, 13.0))
            .child(
                text(reset_label)
                    .font(TextStyle::new(11.0, 500.0))
                    .color(t.text)
                    .nowrap(),
            );
        let reset_btn = el()
            .pin(Some(12.0), None, None, Some(4.0))
            .min_w(44.0)
            .min_h(44.0)
            .py(8.0)
            .px(6.0)
            .center()
            .hover(t.hover)
            .press(t.press)
            .press_scale(0.96)
            .into_button(
                crate::stage::keys::RESET_ZOOM,
                "Reset zoom",
                ButtonFeel::Plain,
            )
            .el()
            .on_press(|s: &mut State, tx: &mut Tx| {
                s.animate_reset_zoom(tx);
            })
            .child(pill);
        preview = preview.child(reset_btn);
    }
    if picture_on_stage.is_some() {
        preview = col()
            .key(crate::stage::keys::PREVIEW_STAGE)
            .w_full()
            .grow(1.0)
            .min_h(0.0)
            .frame_motion(stage_motion)
            .child(preview);
    }
    preview
}

pub(crate) fn poll_panel_fling(s: &mut State, clock: f64, tx: &mut Tx) -> Needs {
    let Some(to) = s.panel_fling.step(clock, panel_view(s)) else {
        return Needs::NOTHING;
    };
    tx.scroll_to_y(crate::chrome::keys::PANEL, to);
    Needs::redraw_if(s.panel_fling.running())
}

pub(crate) fn poll_chrome_toggle(s: &mut State, clock: f64) -> Needs {
    if !s.session.taps.take_a_due_chrome_toggle(clock) {
        return Needs::NOTHING;
    }
    if !can_toggle_chrome(s) || s.session.original.holding() || s.session.original.armed() {
        return Needs::NOTHING;
    }
    s.session.stage.chrome_hidden = !s.session.stage.chrome_hidden;
    Needs::REBUILD
}

pub(crate) fn poll_zoom_animation(s: &mut State, clock: f64, tx: &mut Tx) -> Needs {
    let Some(anim) = s.session.view.animation() else {
        return Needs::NOTHING;
    };
    let aspect = s.preview_aspect();
    let stage = s.zoom().stage_size();
    let fit = s.zoom().fit_rect(stage, aspect);
    let u = if anim.duration > 0.0 {
        ((clock - anim.start_clock) / anim.duration).clamp(0.0, 1.0)
    } else {
        1.0
    };
    if u >= 1.0 {
        s.end_view_animation();
        if anim.to_fit {
            s.set_view(ViewTransform::FIT, How::ComesToRestAndRenders);
        } else {
            s.change_view(s.view_how_now(), |z| {
                *z = z.with_zoom_pan(anim.to_zoom, anim.to_pan);
                z.reclamp(aspect);
            });
        }
        tx.instant();
        return Needs::REBUILD;
    }
    let inv = 1.0 - u as f32;
    let ease = 1.0 - inv * inv * inv;
    let z = anim.from_zoom + (anim.to_zoom - anim.from_zoom) * ease;
    let pan = match anim.anchor {
        Some(at) => {
            let a = at - stage.centre();
            let held = |z: f32| {
                let k = z / anim.from_zoom.max(1e-4);
                a - (a - anim.from_pan) * k
            };
            let (now, end) = (held(z), held(anim.to_zoom));
            now + (anim.to_pan - end) * ease
        }
        None => anim.from_pan + (anim.to_pan - anim.from_pan) * ease,
    };
    let pan = s.zoom().clamp_pan(
        stage,
        StageSize::new(fit.size.width * z, fit.size.height * z),
        pan,
    );
    s.set_view(ViewTransform { zoom: z, pan }, How::AnimationFrame);
    Needs::REDRAW
}

pub(crate) fn poll_stage_motion(s: &mut State, clock: f64) -> Needs {
    let held = |s: &State| s.session.stage.anim.is_some_and(|a| a.held);
    let mut retargeted = false;
    if let Measured::Measured(room) = s.stage_room() {
        let target = StageTarget {
            chrome: chrome_target(s, s.safe_bottom_pt()),
            covers: covers_target(s),
            room,
            safe: s.safe_bottom_pt(),
        };
        if held(s) && s.panel_swipe.is_none() {
            release_panel(s, clock, 0.0, 0.0);
        }
        if !held(s) && !same_target(&target, &s.session.stage.target) {
            s.retarget_stage(target, clock);
            retargeted = true;
        }
    }
    let Some(anim) = s.session.stage.anim else {
        return Needs::rebuild_if(retargeted);
    };
    let done = anim.done(clock);
    if done {
        s.session.stage.anim = None;
        let aspect = s.preview_aspect();
        s.change_view(s.view_how_now(), |z| z.reclamp(aspect));
        if s.zoom().is_zoomed()
            && !s.session.view.is_live()
            && !s.visible_tiles_fresh(tiles::TileNamespace::Edited)
        {
            s.render_what_the_view_shows();
        }
    }
    s.publish_live_transform();
    Needs::REBUILD.and(Needs::redraw_if(!done && !anim.held))
}

pub(crate) mod keys {
    use crate::tiles::TileRef;

    pub(crate) const OPENING_LOADER: &str = "opening-loader";
    pub(crate) const ORIGINAL_BADGE: &str = "original-badge";
    pub(crate) const ORIGINAL_BADGE_LOADING: &str = "original-badge-loading";
    pub(crate) const PREVIEW: &str = "preview";
    pub(crate) const PREVIEW_CLIP: &str = "preview-clip";
    pub(crate) const PREVIEW_FIT: &str = "preview-fit";
    pub(crate) const PREVIEW_STAGE: &str = "preview-stage";
    pub(crate) const RENDER_INDICATOR: &str = "render-indicator";
    pub(crate) const RESET_ZOOM: &str = "reset-zoom";
    pub(crate) const RESET_ZOOM_PILL: &str = "reset-zoom-pill";

    pub(crate) fn tile(slot: &TileRef) -> String {
        format!("tile-{}-{}-{}", slot.level, slot.tx, slot.ty)
    }
}
