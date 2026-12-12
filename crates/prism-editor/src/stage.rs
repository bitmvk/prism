use crate::document::DrawnVersion;
use prism_core::tool::Caller;
use super::*;
use crate::frame_metrics::{FrameMetrics, Measured, Part};
use crate::photo_gesture::{DoubleTapDrag, PhotoGesture, left_the_slop};
use crate::session::view::{How, ViewTransform};

pub(crate) const HOLD_ORIGINAL_MS: u64 = 300;

pub(crate) const RUNE_TOUCH_SLOP_PT: f32 = 8.0;

pub(crate) use crate::photo_taps::{DOUBLE_TAP_WINDOW_SECS, PhotoTap};

pub(crate) const DOUBLE_TAP_FIT_TOLERANCE: f32 = 0.01;

pub(crate) const ZOOM_ANIM_SECS: f64 = 0.22;

pub(crate) const CROP_SETTLE_SECS: f64 = 0.35;

pub(crate) const DOUBLE_TAP_ZOOM_PTS_PER_DOUBLING: f32 = 140.0;

pub(crate) const MAX_ZOOM_PIXEL_SCALE: f32 = 32.0;

pub(crate) const FIT_MARGIN: f32 = widgets::HIT_R / 2.0;

pub(crate) const STAGE_BEFORE_THE_FIRST_LAYOUT: [f32; 2] = [370.0, 500.0];

#[derive(Clone, Copy, Debug, PartialEq)]
pub(crate) struct StageGeometry {
    stage: [f32; 2],
    dpi_scale: f32,
    covers: [f32; 4],
    pub(crate) crop_pan: bool,
    pub(crate) free_pan: bool,
}

impl Default for StageGeometry {
    fn default() -> Self {
        Self {
            stage: STAGE_BEFORE_THE_FIRST_LAYOUT,
            dpi_scale: FrameMetrics::SCALE_BEFORE_THE_FIRST_LAYOUT,
            covers: [0.0; 4],
            crop_pan: false,
            free_pan: false,
        }
    }
}

impl StageGeometry {
    pub(crate) fn sync_layout(&mut self, stage: [f32; 2], dpi_scale: f32, covers: [f32; 4]) {
        if stage[0] > 0.0 && stage[1] > 0.0 {
            self.stage = stage;
        }
        if dpi_scale.is_finite() && dpi_scale > 0.0 {
            self.dpi_scale = dpi_scale;
        }
        self.covers = covers;
    }

    pub(crate) fn stage_size(&self) -> [f32; 2] {
        self.stage
    }
}

#[derive(Clone, Copy, Debug)]
pub(crate) struct ZoomView {
    pub zoom: f32,
    pub pan: [f32; 2],
    pub(crate) geometry: StageGeometry,
}

impl Default for ZoomView {
    fn default() -> Self {
        Self::of(StageGeometry::default(), ViewTransform::FIT)
    }
}

impl ZoomView {
    pub(crate) fn of(geometry: StageGeometry, t: ViewTransform) -> Self {
        Self { zoom: t.zoom, pan: t.pan, geometry }
    }

    pub(crate) fn transform(&self) -> ViewTransform {
        ViewTransform { zoom: self.zoom, pan: self.pan }
    }

    pub(crate) fn is_zoomed(&self) -> bool {
        self.zoom > 1.001
    }

    pub(crate) fn double_tap_returns_to_fit(&self) -> bool {
        (self.zoom - 1.0).abs() > DOUBLE_TAP_FIT_TOLERANCE
    }

    pub(crate) fn reset(&mut self) {
        self.zoom = 1.0;
        self.pan = [0.0, 0.0];
    }

    pub(crate) fn fit_rect(&self, stage_w: f32, stage_h: f32, aspect: f32) -> [f32; 4] {
        fit_in([stage_w, stage_h], self.geometry.covers, aspect)
    }

    pub(crate) fn covers_in(&self, stage: [f32; 2]) -> [f32; 4] {
        covers_in(self.geometry.covers, stage)
    }

    pub(crate) fn inset_in(&self, stage: [f32; 2]) -> f32 {
        inset_in(stage)
    }

    pub(crate) fn stage_size(&self) -> [f32; 2] {
        self.geometry.stage
    }

    pub(crate) fn clamp_pan(&self, stage: [f32; 2], img_w: f32, img_h: f32, pan: [f32; 2]) -> [f32; 2] {
        if self.geometry.free_pan {
            return pan;
        }
        let [t, r, b, l] = self.covers_in(stage);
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
        [
            axis(pan[0], img_w, stage[0], l, r),
            axis(pan[1], img_h, stage[1], t, b),
        ]
    }

    pub(crate) fn image_rect(&self, stage_w: f32, stage_h: f32, aspect: f32) -> [f32; 4] {
        let fit = self.fit_rect(stage_w, stage_h, aspect);
        let w = fit[2] * self.zoom;
        let h = fit[3] * self.zoom;
        let pan = self.clamp_pan([stage_w, stage_h], w, h, self.pan);
        [
            (stage_w - w) * 0.5 + pan[0],
            (stage_h - h) * 0.5 + pan[1],
            w,
            h,
        ]
    }

    pub(crate) fn natural_one_to_one_zoom(&self, frame_px: (u32, u32)) -> Option<f32> {
        if frame_px.0 == 0 || frame_px.1 == 0 {
            return None;
        }
        let stage = self.stage_size();
        let aspect = frame_px.0 as f32 / frame_px.1 as f32;
        let fit = self.fit_rect(stage[0], stage[1], aspect);
        let fit_px = fit[2] * self.geometry.dpi_scale.max(0.5);
        (fit_px > 0.0).then(|| frame_px.0 as f32 / fit_px)
    }

    pub(crate) fn one_to_one_zoom(&self, frame_px: (u32, u32)) -> f32 {
        match self.natural_one_to_one_zoom(frame_px) {
            Some(natural) if natural > 1.05 => natural,
            _ => 2.0,
        }
    }

    pub(crate) fn max_zoom(&self, frame_px: (u32, u32)) -> f32 {
        match self.natural_one_to_one_zoom(frame_px) {
            Some(natural) => (natural * MAX_ZOOM_PIXEL_SCALE).max(1.0),
            None => MAX_ZOOM_PIXEL_SCALE,
        }
    }

    pub(crate) fn pixel_scale(&self, frame_px: (u32, u32)) -> f32 {
        if frame_px.0 == 0 || frame_px.1 == 0 {
            return self.zoom;
        }
        let aspect = frame_px.0 as f32 / frame_px.1 as f32;
        self.displayed_width_px(aspect) / frame_px.0 as f32
    }

    pub(crate) fn compute_zoom_at(
        &self,
        next_zoom: f32,
        at: [f32; 2],
        aspect: f32,
        frame_px: (u32, u32),
    ) -> (f32, [f32; 2]) {
        if !next_zoom.is_finite() {
            return (self.zoom, self.pan);
        }
        let stage = self.stage_size();
        let next = next_zoom.clamp(1.0, self.max_zoom(frame_px));
        if next <= 1.001 {
            return (1.0, [0.0, 0.0]);
        }
        let fit = self.fit_rect(stage[0], stage[1], aspect);
        let cur_pan = self.clamp_pan(stage, fit[2] * self.zoom, fit[3] * self.zoom, self.pan);
        let ratio = next / self.zoom.max(1e-4);
        let a = [at[0] - stage[0] * 0.5, at[1] - stage[1] * 0.5];
        let next_pan = [
            a[0] - (a[0] - cur_pan[0]) * ratio,
            a[1] - (a[1] - cur_pan[1]) * ratio,
        ];
        (
            next,
            self.clamp_pan(stage, fit[2] * next, fit[3] * next, next_pan),
        )
    }

    pub(crate) fn with_zoom_pan(&self, zoom: f32, pan: [f32; 2]) -> Self {
        Self { zoom, pan, ..*self }
    }

    pub(crate) fn zoom_at(
        &mut self,
        next_zoom: f32,
        at: [f32; 2],
        aspect: f32,
        frame_px: (u32, u32),
    ) {
        if !next_zoom.is_finite() {
            return;
        }
        let (next, pan) = self.compute_zoom_at(next_zoom, at, aspect, frame_px);
        if next <= 1.001 {
            self.reset();
            return;
        }
        self.zoom = next;
        self.pan = pan;
    }

    pub(crate) fn set_pan(&mut self, pan: [f32; 2], aspect: f32) {
        if !self.is_zoomed() {
            self.pan = [0.0, 0.0];
            return;
        }
        let stage = self.stage_size();
        let fit = self.fit_rect(stage[0], stage[1], aspect);
        self.pan = self.clamp_pan(stage, fit[2] * self.zoom, fit[3] * self.zoom, pan);
    }

    pub(crate) fn clamped_pan(&self, aspect: f32) -> [f32; 2] {
        let stage = self.stage_size();
        let fit = self.fit_rect(stage[0], stage[1], aspect);
        let zoom = self.zoom.max(1.0);
        self.clamp_pan(stage, fit[2] * zoom, fit[3] * zoom, self.pan)
    }

    pub(crate) fn fit_pan(&self) -> [f32; 2] {
        let [t, r, b, l] = self.covers_in(self.stage_size());
        [(l - r) * 0.5, (t - b) * 0.5]
    }

    pub(crate) fn reclamp(&mut self, aspect: f32) {
        if self.is_zoomed() {
            self.pan = self.clamped_pan(aspect);
        }
    }

    pub(crate) fn center_on(&mut self, uv: [f32; 2], aspect: f32) {
        let stage = self.stage_size();
        let fit = self.fit_rect(stage[0], stage[1], aspect);
        let (w, h) = (fit[2] * self.zoom, fit[3] * self.zoom);
        self.set_pan([(0.5 - uv[0]) * w, (0.5 - uv[1]) * h], aspect);
    }

    pub(crate) fn pan_by(&mut self, dx: f32, dy: f32, aspect: f32) {
        let base = self.clamped_pan(aspect);
        let next = [base[0] + dx, base[1] + dy];
        self.set_pan(next, aspect);
    }

    pub(crate) fn visible_uv(&self, aspect: f32) -> [f32; 4] {
        let stage = self.stage_size();
        let img = self.image_rect(stage[0], stage[1], aspect);
        if img[2] <= 0.0 || img[3] <= 0.0 {
            return [0.0, 0.0, 1.0, 1.0];
        }
        let u0 = ((0.0 - img[0]) / img[2]).clamp(0.0, 1.0);
        let v0 = ((0.0 - img[1]) / img[3]).clamp(0.0, 1.0);
        let u1 = ((stage[0] - img[0]) / img[2]).clamp(u0, 1.0);
        let v1 = ((stage[1] - img[1]) / img[3]).clamp(v0, 1.0);
        [u0, v0, u1, v1]
    }

    pub(crate) fn displayed_width_px(&self, aspect: f32) -> f32 {
        let stage = self.stage_size();
        let fit = self.fit_rect(stage[0], stage[1], aspect);
        fit[2] * self.zoom * self.geometry.dpi_scale.max(0.5)
    }

    pub(crate) fn fit_long_edge_px(&self, aspect: f32) -> f32 {
        let stage = self.stage_size();
        if stage[0] <= 0.0 || stage[1] <= 0.0 {
            return 0.0;
        }
        let fit = self.fit_rect(stage[0], stage[1], aspect);
        (fit[2].max(fit[3]) * self.geometry.dpi_scale.max(0.5)).max(0.0)
    }

    pub(crate) fn display_percent(&self, frame_px: (u32, u32)) -> u32 {
        (self.pixel_scale(frame_px) * 100.0).round().max(1.0) as u32
    }
}

#[derive(Clone, Copy, Debug)]
pub(crate) struct ZoomAnim {
    pub(crate) start_clock: f64,
    pub(crate) duration: f64,
    pub(crate) from_zoom: f32,
    pub(crate) to_zoom: f32,
    pub(crate) from_pan: [f32; 2],
    pub(crate) to_pan: [f32; 2],
    pub(crate) to_fit: bool,
    pub(crate) free: bool,
    pub(crate) anchor: Option<[f32; 2]>,
}

pub(crate) fn covers_in(covers: [f32; 4], stage: [f32; 2]) -> [f32; 4] {
    let [t, r, b, l] = covers;
    let cap = |v: f32, side: f32| v.min(side * 0.25).max(0.0);
    [
        cap(t, stage[1]),
        cap(r, stage[0]),
        cap(b, stage[1]),
        cap(l, stage[0]),
    ]
}

pub(crate) fn inset_in(stage: [f32; 2]) -> f32 {
    FIT_MARGIN.min(stage[0] * 0.25).min(stage[1] * 0.25).max(0.0)
}

pub(crate) fn fit_in(stage: [f32; 2], covers: [f32; 4], aspect: f32) -> [f32; 4] {
    let inset = inset_in(stage);
    let [t, r, b, l] = covers_in(covers, stage);
    let fit = widgets::image_fit_rect(
        stage[0] - 2.0 * inset - l - r,
        stage[1] - 2.0 * inset - t - b,
        aspect,
    );
    [fit[0] + inset + l, fit[1] + inset + t, fit[2], fit[3]]
}

#[derive(Default)]
pub(crate) struct OnStage {
    pub(crate) target: StageTarget,
    pub(crate) anim: Option<StageAnim>,
    pub(crate) chrome_hidden: bool,
}

#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub(crate) struct StageTarget {
    pub(crate) chrome: [f32; 2],
    pub(crate) covers: [f32; 4],
    pub(crate) room: [f32; 2],
    pub(crate) safe: f32,
}

impl StageTarget {
    pub(crate) fn stage(&self) -> Option<[f32; 2]> {
        let [w, h] = self.room;
        (w > 0.0 && h > 0.0).then(|| [w, (h - self.chrome[0] - self.chrome[1]).max(1.0)])
    }

    pub(crate) fn fit(&self, aspect: f32) -> Option<[f32; 4]> {
        Some(fit_in(self.stage()?, self.covers, aspect))
    }
}

#[derive(Clone, Copy, Debug)]
pub(crate) struct StageAnim {
    pub(crate) from_chrome: [f32; 2],
    pub(crate) from_fit: [f32; 4],
    pub(crate) p0: f32,
    pub(crate) start: f64,
    pub(crate) duration: f64,
    pub(crate) slope: Option<f32>,
    pub(crate) held: bool,
}

impl StageAnim {
    pub(crate) fn run(from_chrome: [f32; 2], from_fit: [f32; 4], p0: f32, speed: Option<f32>, now: f64) -> Self {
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

fn conform(rect: [f32; 4], aspect: f32) -> [f32; 4] {
    let fit = widgets::image_fit_rect(rect[2], rect[3], aspect);
    [rect[0] + fit[0], rect[1] + fit[1], fit[2], fit[3]]
}

pub(crate) fn chrome_target(s: &State, safe_bottom: f32) -> [f32; 2] {
    if !s.phone() {
        return [0.0, 0.0];
    }
    if s.session.stage.chrome_hidden {
        return [0.0, safe_bottom];
    }
    [HEADER_H, desired_panel_height(s) + rows_below_panel(s, safe_bottom)]
}

pub(crate) fn covers_target(_: &State) -> [f32; 4] {
    [0.0; 4]
}

pub(crate) fn same_target(a: &StageTarget, b: &StageTarget) -> bool {
    let near = |x: &[f32], y: &[f32]| x.iter().zip(y).all(|(x, y)| (x - y).abs() < 0.5);
    near(&a.chrome, &b.chrome)
        && near(&a.covers, &b.covers)
        && near(&a.room, &b.room)
        && near(&[a.safe], &[b.safe])
}

#[derive(Clone, Debug)]
pub(crate) struct CanvasDrag {
    pub instance: InstanceId,
    pub target: usize,
    pub comp: usize,
    pub start_val: ParamValue,
    pub start_pt: Pt,
    pub img: [f32; 4],
}

impl State {
    pub(crate) fn clear_photo_tap(&mut self) {
        self.forget_the_photo_tap();
        self.end_view_animation();
    }

    fn forget_the_photo_tap(&mut self) {
        self.session.taps.forget();
        self.session.drags.photo = self.session.drags.photo.take().map(PhotoGesture::without_its_double_tap);
    }

    pub(crate) fn zoom(&self) -> ZoomView {
        let mut geometry = self.geometry;
        geometry.crop_pan = matches!(crop_view(self), Some(CropView::Crop(_)));
        geometry.free_pan = self.session.drags.photo.as_ref().is_some_and(PhotoGesture::frees_the_pan)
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
        if self.session.view.set(transform, how) == crate::session::view::GestureStepped::StartedMoving {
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
        match anim.to_fit {
            true => self.render_the_fit_an_animation_ends_at(),
            false => self.schedule_zoom_tiles(),
        }
    }

    fn render_the_fit_an_animation_ends_at(&mut self) {
        if self.session.doc.rec().is_some() && (self.session.shown.fit_preview_rev != self.session.doc.drawn_version() || !self.has_preview) {
            self.render_fit(Quality::Final);
        }
    }

    pub(crate) fn stage_now(&self, now: f64) -> ([f32; 2], [f32; 4], [f32; 6]) {
        let target = self.session.stage.target;
        let aspect = self.preview_aspect();
        let stage = target.stage().unwrap_or_else(|| self.zoom().stage_size());
        let to_fit = fit_in(stage, target.covers, aspect);
        let Some(anim) = self.session.stage.anim else {
            return (target.chrome, to_fit, [0.0; 6]);
        };
        let from_fit = conform(anim.from_fit, aspect);
        let (p, v) = (anim.progress(now), anim.speed(now));
        let d: [f32; 6] = std::array::from_fn(|i| match i {
            0 | 1 => target.chrome[i] - anim.from_chrome[i],
            _ => to_fit[i - 2] - from_fit[i - 2],
        });
        (
            lerp_n(anim.from_chrome, target.chrome, p),
            lerp_n(from_fit, to_fit, p),
            d.map(|d| d * v),
        )
    }

    pub(crate) fn chrome_now(&self, safe_bottom: f32) -> [f32; 2] {
        let safe_moved = (safe_bottom - self.session.stage.target.safe).abs() >= 0.5;
        if self.session.stage.target.stage().is_none() || safe_moved {
            return chrome_target(self, safe_bottom);
        }
        self.stage_now(self.clock).0.map(|v| v.max(0.0))
    }

    pub(crate) fn retarget_stage(&mut self, target: StageTarget, now: f64) {
        let was = &self.session.stage.target;
        let window = (0..2).any(|i| (target.room[i] - was.room[i]).abs() >= 0.5)
            || (target.safe - was.safe).abs() >= 0.5;
        if was.stage().is_none() || window {
            self.session.stage.anim = None;
            self.session.stage.target = target;
            self.sync_stage_target();
            return;
        }
        let (chrome, fit, vel) = self.stage_now(now);
        let to_fit = target.fit(self.preview_aspect()).unwrap_or(fit);
        let d: [f32; 6] = std::array::from_fn(|i| match i {
            0 | 1 => target.chrome[i] - chrome[i],
            _ => to_fit[i - 2] - fit[i - 2],
        });
        let dd: f32 = d.iter().map(|d| d * d).sum();
        let vv: f32 = vel.iter().map(|v| v * v).sum();
        self.session.stage.target = target;
        self.session.stage.anim = (dd > 0.01).then(|| {
            let speed = (vv > 1.0).then(|| vel.iter().zip(&d).map(|(v, d)| v * d).sum::<f32>() / dd);
            StageAnim::run(chrome, fit, 0.0, speed, now)
        });
        self.sync_stage_target();
    }

    pub(crate) fn stage_size(&self) -> Measured<[f32; 2]> {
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

    pub(crate) fn stage_anim_transform(&self) -> (f32, [f32; 2]) {
        if self.session.stage.anim.is_none() {
            return (1.0, [0.0, 0.0]);
        }
        let aspect = self.preview_aspect();
        let Some(stage) = self.session.stage.target.stage() else {
            return (1.0, [0.0, 0.0]);
        };
        let to = fit_in(stage, self.session.stage.target.covers, aspect);
        let (_, cur, _) = self.stage_now(self.clock);
        if to[2] <= 0.0 {
            return (1.0, [0.0, 0.0]);
        }
        let k = cur[2] / to[2];
        let o = [stage[0] * 0.5, stage[1] * 0.5];
        let centre = |r: [f32; 4]| [r[0] + r[2] * 0.5, r[1] + r[3] * 0.5];
        let (ct, cc) = (centre(to), centre(cur));
        (
            k,
            [cc[0] - o[0] - k * (ct[0] - o[0]), cc[1] - o[1] - k * (ct[1] - o[1])],
        )
    }

    pub(crate) fn publish_live_transform(&self) {
        let aspect = self.preview_aspect();
        let baked = self.laid_out_zoom();
        let (bz, bp) = (baked.zoom.max(1e-4), baked.pan);
        let lz = self.zoom().zoom.max(1.0);
        let lp = self.zoom().clamped_pan(aspect);
        let k_zoom = lz / bz;
        let ox = lp[0] - bp[0] * k_zoom;
        let oy = lp[1] - bp[1] * k_zoom;
        let (stage_s, stage_d) = self.stage_anim_transform();
        self.set_live_scale(k_zoom * stage_s);
        self.zoom_live_offset
            .set([ox * stage_s + stage_d[0], oy * stage_s + stage_d[1]]);
    }

    pub(crate) fn crop_unsettled(&self) -> bool {
        self.session.view.crop.settle.is_some() && matches!(crop_view(self), Some(CropView::Crop(_)))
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
            .set(overlay_rect(self.geometry.stage_size(), k));
    }

    pub(crate) fn line_layer(&self, lay: &StageLayout) -> widgets::LineLayer {
        widgets::LineLayer {
            stage: lay.size,
            img: lay.baked.image_rect(lay.size[0], lay.size[1], lay.aspect),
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
            && self.session.shown.base_crop_view == next_crop_view
            && self.session.shown.base_frame_px.0 > 0
            && self.session.shown.base_frame_px.1 > 0
        {
            self.session.shown.shown_crop_view = next_crop_view;
            let refit = (self.session.jobs.rendered.is_pending() && self.session.shown.fit_preview_rev != self.session.doc.drawn_version())
                || self.base_shows_other_geometry(self.preview_record().as_deref());
            let Some(ticket) = self.ask_a_final_while_zoomed(next_crop_view, crate::preview::Route::Tiles) else {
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
        self.clear_photo_tap();
        self.end_original_hold();
        self.tile_worker.cancel();
        self.set_view(ViewTransform::FIT, How::ComesToRestAndRenders);
    }

    pub(crate) fn clear_zoom(&mut self) {
        self.set_view(ViewTransform::FIT, How::SettledWithoutRendering);
        self.tile_worker.cancel();
    }

    pub(crate) fn animate_reset_zoom(&mut self, tx: &mut Tx) {
        self.clear_photo_tap();
        self.end_original_hold();
        self.end_view_gesture();
        self.session.drags.photo = self.session.drags.photo.take().map(PhotoGesture::without_its_pan);
        if !self.zoom().is_zoomed() {
            self.set_view(ViewTransform::FIT, How::ComesToRestAndRenders);
            return;
        }
        let aspect = self.preview_aspect();
        let now = tx.clock().max(self.clock);
        self.tile_worker.cancel();
        self.session.rendered.tiles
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

    pub(crate) fn start_double_tap_zoom(&mut self, anchor: [f32; 2], aspect: f32, tx: &mut Tx) {
        self.session.taps.forget();
        self.end_view_gesture();
        self.end_original_hold();
        self.session.drags.photo = self.session.drags.photo.take().map(PhotoGesture::without_its_pan);
        if self.zoom().double_tap_returns_to_fit() {
            self.animate_reset_zoom(tx);
            return;
        }
        let target = self.zoom().one_to_one_zoom(self.session.shown.frame_px);
        self.animate_zoom_to(target, anchor, aspect, tx);
    }

    pub(crate) fn animate_zoom_to(&mut self, target: f32, anchor: [f32; 2], aspect: f32, tx: &mut Tx) {
        let (to_zoom, to_pan) = self
            .zoom()
            .compute_zoom_at(target, anchor, aspect, self.session.shown.frame_px);
        if to_zoom <= 1.001 {
            self.set_view(ViewTransform::FIT, How::ComesToRestAndRenders);
            return;
        }
        let now = tx.clock().max(self.clock);
        let from_pan = if self.zoom().is_zoomed() {
            self.zoom().clamped_pan(aspect)
        } else {
            [0.0, 0.0]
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

    fn settle_free_pan(&mut self, aspect: f32, now: f64) {
        let was_zoomed = self.zoom().is_zoomed();
        let mut held = self.zoom();
        held.geometry.free_pan = false;
        let to_fit = !held.is_zoomed();
        let to_pan = if to_fit { held.fit_pan() } else { held.clamped_pan(aspect) };
        let from_pan = held.pan;
        if (to_pan[0] - from_pan[0]).hypot(to_pan[1] - from_pan[1]) < 0.5 {
            match (to_fit, was_zoomed) {
                (true, _) => self.set_view(ViewTransform::FIT, How::ComesToRestAndRenders),
                (false, true) => self.set_view(ViewTransform { zoom: held.zoom, pan: to_pan }, How::ComesToRestAndRenders),
                (false, false) => self.set_view(ViewTransform { zoom: held.zoom, pan: to_pan }, self.view_how_now()),
            }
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
        self.session.rendered.tiles
            .clear_namespace(tiles::TileNamespace::Original);
        if self.session.doc.rec().is_none() {
            return;
        }
        if self.session.shown.fit_preview_rev != self.session.doc.drawn_version() || !self.has_preview {
            self.render(Quality::Final);
        } else {
            self.preview_asks.supersede();
            self.clear_render_busy();
        }
    }
}

pub(crate) fn crop_view(s: &State) -> Option<CropView> {
    let PanelView::Tool(id) = panel_view(s) else {
        return None;
    };
    let inst = s.find_instance(id)?;
    if !inst.enabled() {
        return None;
    }
    let def = s.cropping_tool(id)?;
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

pub(crate) fn handle_photo_drag(s: &mut State, d: &mut Drag, aspect: f32, tx: &mut Tx) {
    if !s.has_preview {
        return;
    }
    let now = tx.clock().max(s.clock);
    match d.phase {
        Phase::Down => {
            let zoom = s.zoom();
            let is_double_tap =
                s.session.taps.pressed_for_a_second_tap(now, [d.x, d.y], || on_photo(&zoom, zoom.stage_size(), aspect, [d.x, d.y]));
            if is_double_tap {
                s.settle_view();
                s.end_original_hold();
                let start_pan = s.zoom().clamped_pan(aspect);
                s.session.drags.photo = Some(PhotoGesture::pressed_for_a_second_tap([d.x, d.y], s.zoom().zoom, start_pan));
                return;
            }
            s.end_view_animation();
            s.session.original.arm();
            tx.drag_repeat_after(Duration::from_millis(HOLD_ORIGINAL_MS));
            if s.zoom().is_zoomed() {
                s.change_view(s.view_how_now(), |z| z.reclamp(aspect));
                s.session.drags.photo = Some(PhotoGesture::pressed(Some(s.zoom().pan)));
                s.speculate_original_tiles();
            } else {
                s.session.drags.photo = Some(PhotoGesture::pressed(None));
            }
        }
        Phase::Move => {
            if let Some(PhotoGesture::DoubleTapZoom(pressed)) = s.session.drags.photo {
                if tx.drag_repeat() {
                    tx.live_only();
                    return;
                }
                let pressed = PhotoGesture::DoubleTapZoom(pressed);
                let zooming = pressed.becomes_once_moved([d.dx, d.dy]).unwrap_or(pressed);
                let PhotoGesture::DoubleTapZoom(dtd @ DoubleTapDrag { zooms: true, .. }) = zooming else {
                    tx.live_only();
                    return;
                };
                let was_zoomed = s.zoom().is_zoomed();
                s.begin_zoom_gesture();
                let effective_dy = if d.dy.abs() > RUNE_TOUCH_SLOP_PT {
                    d.dy - d.dy.signum() * RUNE_TOUCH_SLOP_PT
                } else {
                    0.0
                };
                let factor = 2.0f32.powf(effective_dy / DOUBLE_TAP_ZOOM_PTS_PER_DOUBLING);
                s.session.drags.photo = Some(zooming);
                let base = s.zoom().with_zoom_pan(dtd.start_zoom, dtd.start_pan);
                let (next_zoom, next_pan) =
                    base.compute_zoom_at(dtd.start_zoom * factor, dtd.anchor, aspect, s.session.shown.frame_px);
                if next_zoom <= 1.001 {
                    let stage = s.zoom().stage_size();
                    let a = [dtd.anchor[0] - stage[0] * 0.5, dtd.anchor[1] - stage[1] * 0.5];
                    let k = 1.0 / dtd.start_zoom.max(1e-4);
                    let pan = [a[0] - (a[0] - dtd.start_pan[0]) * k, a[1] - (a[1] - dtd.start_pan[1]) * k];
                    s.set_view(ViewTransform { zoom: 1.0, pan }, How::GestureStep);
                } else {
                    s.set_view(ViewTransform { zoom: next_zoom, pan: next_pan }, How::GestureStep);
                }
                if was_zoomed == s.zoom().is_zoomed() {
                    tx.live_only();
                } else {
                    tx.instant();
                }
                return;
            }
            if photo_adjust::active(s) {
                if tx.drag_repeat() {
                    tx.live_only();
                } else {
                    photo_adjust::drag(s, d, tx);
                }
                return;
            }
            if tx.drag_repeat() {
                let the_hold_is_armed = s.session.original.armed() && !s.session.original.holding();
                if let Some(pressed @ PhotoGesture::Tap { .. }) = &s.session.drags.photo
                    && pressed.becomes_once_held_still([d.dx, d.dy], the_hold_is_armed) == Some(PhotoGesture::HoldOriginal)
                {
                    s.session.original.disarm();
                    s.session.taps.forget_the_last_tap();
                    s.session.drags.photo = Some(PhotoGesture::Tap { pans_from: None });
                    s.start_original_hold();
                    if s.session.original.holding() {
                        s.session.drags.photo = Some(PhotoGesture::HoldOriginal);
                    }
                    tx.instant();
                } else {
                    tx.live_only();
                }
                return;
            }
            if s.session.original.holding() {
                tx.live_only();
                return;
            }
            if s.session.drags.photo.as_ref().map_or(left_the_slop([d.dx, d.dy]), |g| g.may_start_an_adjust([d.dx, d.dy])) && photo_adjust::start(s)
            {
                s.cancel_original_speculation();
                s.session.taps.forget_the_last_tap();
                tx.instant();
                photo_adjust::drag(s, d, tx);
                return;
            }
            let pans_from = s.session.drags.photo.as_ref().and_then(PhotoGesture::pans_from);
            if left_the_slop([d.dx, d.dy]) {
                s.session.taps.forget_the_last_tap();
                if pans_from.is_none() {
                    s.cancel_original_speculation();
                }
            }
            let panning = match &s.session.drags.photo {
                Some(pan @ PhotoGesture::Pan { .. }) => Some(pan.clone()),
                Some(pressed) => pressed.becomes_once_moved([d.dx, d.dy]),
                None => None,
            };
            let Some(PhotoGesture::Pan { from: start }) = panning else {
                tx.live_only();
                return;
            };
            s.session.taps.forget_the_last_tap();
            s.session.drags.photo = Some(PhotoGesture::Pan { from: start });
            s.begin_zoom_gesture();
            s.change_view(How::GestureStep, |z| z.set_pan([start[0] + d.dx, start[1] + d.dy], aspect));
            tx.live_only();
        }
        Phase::Up => {
            if let Some(PhotoGesture::DoubleTapZoom(dtd)) = s.session.drags.photo {
                s.session.drags.photo = None;
                s.end_view_gesture();
                if d.cancelled() {
                    if dtd.zooms {
                        if dtd.start_zoom <= 1.001 {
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
                return;
            }
            if photo_adjust::active(s) {
                s.session.original.disarm();
                photo_adjust::drag(s, d, tx);
                s.session.drags.photo = None;
                return;
            }
            if s.session.original.holding() {
                s.session.taps.forget_the_last_tap();
                s.end_original_hold();
                s.session.drags.photo = None;
                tx.instant();
                return;
            }
            s.cancel_original_speculation();
            let released = s.session.drags.photo.take();
            let start = released.as_ref().and_then(PhotoGesture::pans_from);
            let moved = matches!(released, Some(PhotoGesture::Pan { .. }));
            let was_gesture = s.session.view.gesture_running();
            s.end_view_gesture();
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
            if moved {
                s.session.taps.forget_the_last_tap();
                if let Some(start) = start {
                    s.change_view(How::ComesToRestAndRenders, |z| z.set_pan([start[0] + d.dx, start[1] + d.dy], aspect));
                    tx.instant();
                }
                return;
            }
            let tap = d.dx.hypot(d.dy) < RUNE_TOUCH_SLOP_PT;
            let photo = on_photo(&s.zoom(), s.zoom().stage_size(), aspect, [d.start_x, d.start_y]);
            if tap && tap_closes_panel(s) {
                close_open_panel(s);
                s.session.taps.tap_closed_a_panel(photo.then_some(PhotoTap {
                    at_secs: now,
                    stage_pt: [d.start_x, d.start_y],
                    closed_panel: true,
                }));
                tx.animated();
                return;
            }
            let on_the_photo = (tap && photo).then_some(PhotoTap { at_secs: now, stage_pt: [d.start_x, d.start_y], closed_panel: false });
            let toggles_the_chrome = tap && (photo || s.session.stage.chrome_hidden) && can_toggle_chrome(s);
            if let Some(due_in) = s.session.taps.released(on_the_photo, toggles_the_chrome.then_some(now)) {
                tx.wake_after(due_in);
            }
        }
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
    close_panels(s);
}

pub(crate) fn overlay_rect([w, h]: [f32; 2], k: f32) -> [f32; 4] {
    [w * (1.0 - k) * 0.5, h * (1.0 - k) * 0.5, w * k, h * k]
}

pub(crate) fn on_photo(zoom: &ZoomView, stage: [f32; 2], aspect: f32, p: [f32; 2]) -> bool {
    let [x, y, w, h] = zoom.image_rect(stage[0], stage[1], aspect);
    (x..=x + w).contains(&p[0]) && (y..=y + h).contains(&p[1])
}

pub(crate) fn handle_photo_magnify(s: &mut State, e: MagnifyEvent, aspect: f32, tx: &mut Tx) -> bool {
    if !s.has_preview {
        return false;
    }
    if let Some(CropView::Crop(id)) = crop_view(s) {
        s.session.drags.photo = match e.wheel || e.phase == GesturePhase::Ended {
            true => PhotoGesture::a_view_gesture_ends(s.session.drags.photo.take(), &PhotoGesture::CropPinch),
            false => PhotoGesture::a_view_gesture_steps(s.session.drags.photo.take(), PhotoGesture::CropPinch),
        };
        return crop_frame::pinch(s, id, e, tx);
    }
    let was_zoomed = s.zoom().is_zoomed();
    let was_anim = s.session.view.animation().is_some();
    let was_holding = s.session.original.holding();
    photo_adjust::end(s);
    s.clear_photo_tap();
    s.end_original_hold();
    let factor = (1.0 + e.delta).clamp(0.1, 10.0);
    let how = match (e.wheel, e.phase) {
        (true, _) | (false, GesturePhase::Ended) => How::ComesToRestAndRenders,
        (false, GesturePhase::Began | GesturePhase::Moved) => How::GestureStep,
    };
    s.session.drags.photo = match how {
        How::GestureStep => PhotoGesture::a_view_gesture_steps(s.session.drags.photo.take(), PhotoGesture::Pinch),
        _ => PhotoGesture::a_view_gesture_ends(s.session.drags.photo.take(), &PhotoGesture::Pinch),
    };
    if how == How::GestureStep {
        s.begin_zoom_gesture();
    }
    if how == How::ComesToRestAndRenders {
        tx.instant();
    }
    let frame_px = s.session.shown.frame_px;
    s.change_view(how, |z| z.zoom_at(z.zoom * factor, [e.x, e.y], aspect, frame_px));
    if how == How::GestureStep {
        if was_zoomed == s.zoom().is_zoomed() && !was_anim && !was_holding {
            tx.live_only();
        } else {
            tx.instant();
        }
    }
    true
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

pub(crate) fn handle_photo_wheel(s: &mut State, e: WheelEvent, aspect: f32, tx: &mut Tx) -> bool {
    if !s.has_preview {
        return false;
    }
    if matches!(crop_view(s), Some(CropView::Crop(_))) {
        return true;
    }
    if e.touch {
        let was_active = s.session.view.gesture_running();
        let was_anim = s.session.view.animation().is_some();
        let was_holding = s.session.original.holding();
        photo_adjust::end(s);
        s.forget_the_photo_tap();
        s.end_original_hold();
        s.session.drags.photo = match e.phase {
            GesturePhase::Ended => PhotoGesture::a_view_gesture_ends(s.session.drags.photo.take(), &PhotoGesture::Wheel),
            GesturePhase::Began | GesturePhase::Moved => PhotoGesture::a_view_gesture_steps(s.session.drags.photo.take(), PhotoGesture::Wheel),
        };
        match e.phase {
            GesturePhase::Ended => {
                s.end_view_gesture();
                if s.zoom().is_zoomed() {
                    let moved = e.dx != 0.0 || e.dy != 0.0;
                    if moved {
                        tx.instant();
                        s.change_view(How::ComesToRestAndRenders, |z| z.pan_by(e.dx, e.dy, aspect));
                    } else if was_active || !s.tile_worker.is_busy() {
                        tx.instant();
                        s.render_what_the_view_shows();
                    } else if !was_anim && !was_holding {
                        tx.live_only();
                    } else {
                        tx.instant();
                    }
                } else if was_active {
                    tx.instant();
                    s.render_what_the_view_shows();
                } else if !was_anim && !was_holding {
                    tx.live_only();
                } else {
                    tx.instant();
                }
            }
            GesturePhase::Began | GesturePhase::Moved => {
                if s.zoom().is_zoomed() {
                    s.begin_zoom_gesture();
                    if e.dx != 0.0 || e.dy != 0.0 {
                        s.change_view(How::GestureStep, |z| z.pan_by(e.dx, e.dy, aspect));
                    }
                    if !was_anim && !was_holding {
                        tx.live_only();
                    } else {
                        tx.instant();
                    }
                } else if !was_anim && !was_holding {
                    tx.live_only();
                } else {
                    tx.instant();
                }
            }
        }
        return true;
    }
    if !s.zoom().is_zoomed() {
        return false;
    }
    let was_anim = s.session.view.animation().is_some();
    let was_holding = s.session.original.holding();
    s.forget_the_photo_tap();
    s.end_original_hold();
    let unphased =
        e.notch || !e.precise || (e.phase == GesturePhase::Moved && !s.session.view.gesture_running());
    let how = match (e.phase, unphased) {
        (GesturePhase::Ended, _) | (_, true) => How::ComesToRestAndRenders,
        (GesturePhase::Began | GesturePhase::Moved, false) => How::GestureStep,
    };
    s.session.drags.photo = match how {
        How::GestureStep => PhotoGesture::a_view_gesture_steps(s.session.drags.photo.take(), PhotoGesture::Wheel),
        _ => PhotoGesture::a_view_gesture_ends(s.session.drags.photo.take(), &PhotoGesture::Wheel),
    };
    if how == How::GestureStep {
        s.begin_zoom_gesture();
    }
    if how == How::ComesToRestAndRenders {
        tx.instant();
    }
    match e.dx != 0.0 || e.dy != 0.0 {
        true => s.change_view(how, |z| z.pan_by(e.dx, e.dy, aspect)),
        false if how == How::ComesToRestAndRenders => {
            s.end_view_gesture();
            s.render_what_the_view_shows();
        }
        false => {}
    }
    if how == How::GestureStep {
        if !was_anim && !was_holding {
            tx.live_only();
        } else {
            tx.instant();
        }
    }
    true
}

pub(crate) struct StageLayout {
    pub(crate) size: [f32; 2],
    pub(crate) aspect: f32,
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
    if !inst.enabled() || s.session.shown.base_crop_view != crop_view(s) {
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
    let preview = if s.has_preview {
        let mut p = el()
            .key("preview")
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
            let [ix, iy, iw, ih] = baked_zoom.image_rect(stage_size[0], stage_size[1], aspect);
            scale_layer = scale_layer.child(
                s.preview
                    .paint(el(), ImageFilter::Linear)
                    .key("preview-fit")
                    .absolute(ix, iy)
                    .size(iw, ih)
                    .transition(Transition::none())
                    .a11y_hidden(),
            );
            let display_frame = s.session.shown.base_frame_px;
            let display_crop = s.session.shown.base_crop_view;
            if display_frame.0 > 0 && display_frame.1 > 0 {
                let pyramid = tiles::Pyramid::new(display_frame);
                let visible_uv = baked_zoom.visible_uv(aspect);
                let displayed_w = baked_zoom.displayed_width_px(aspect);
                let target_level = pyramid.target_level(displayed_w);
                let (tx0, tx1, ty0, ty1) = pyramid.visible_tile_range(target_level, visible_uv);

                let all_orig_ready = s.session.original.holding()
                    && (ty0..=ty1).all(|ty| {
                        (tx0..=tx1).all(|tx| {
                            let slot = tiles::TileGrid { namespace: tiles::TileNamespace::Original, crop: display_crop, frame_px: display_frame, level: target_level }.tile(tx, ty);
                            s.session.rendered.tiles.has_fresh(&slot, s.session.doc.drawn_version())
                        })
                    });
                original_pixels_ready = all_orig_ready;
                let best_uniform: Option<(u8, tiles::TileNamespace, DrawnVersion)> = if all_orig_ready {
                    Some((target_level, tiles::TileNamespace::Original, s.session.doc.drawn_version()))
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
                    let filter = if pyramid.display_scale(lvl, displayed_w) >= 1.0 - 1e-3 {
                        ImageFilter::Nearest
                    } else {
                        ImageFilter::Linear
                    };
                    for ty in ly0..=ly1 {
                        for tx in lx0..=lx1 {
                            let slot = tiles::TileGrid { namespace: ns, crop: display_crop, frame_px: display_frame, level: lvl }.tile(tx, ty);
                            let Some(tile) = s.session.rendered.tiles.get(&slot) else {
                                continue;
                            };
                            if tile.edit_rev != only_rev || tile.pixels.size() == (0, 0) {
                                continue;
                            }
                            let x0 = ix + tile.uv[0] * iw;
                            let y0 = iy + tile.uv[1] * ih;
                            let x1 = ix + tile.uv[2] * iw;
                            let y1 = iy + tile.uv[3] * ih;
                            p = p.child(
                                tile.pixels
                                    .paint(el(), filter)
                                    .key(format!("tile-{lvl}-{tx}-{ty}"))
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
                            s.session.shown.fit_preview_rev,
                            false,
                        );
                    }
                    scale_layer = push_level(
                        scale_layer,
                        target_level,
                        tiles::TileNamespace::Edited,
                        s.session.shown.fit_preview_rev,
                        false,
                    );
                }
            }
        } else {
            let orig_ready = s.original_fit_fresh()
                && s.session.original.fit().is_some_and(|o| o.pixels.size() != (0, 0));
            original_pixels_ready = s.session.original.holding() && orig_ready;
            let fit_pixels = if original_pixels_ready && let Some(orig) = s.session.original.fit() {
                &orig.pixels
            } else {
                &s.preview
            };
            let unplaced = original_pixels_ready
                && s.session.original.fit().is_some_and(|o| o.without.is_none());
            let fit_aspect = match fit_pixels.size() {
                (w, h) if unplaced && w > 0 && h > 0 => w as f32 / h as f32,
                _ => aspect,
            };
            let [x, y, w, h] = baked_zoom.fit_rect(stage_size[0], stage_size[1], fit_aspect);
            let (r, b) = (stage_size[0] - x - w, stage_size[1] - y - h);
            let fit = el().pin(Some(x), Some(y), Some(r), Some(b));
            scale_layer = scale_layer.child(
                fit_pixels
                    .paint_fit(fit.key("preview-fit"))
                    .transition(Transition::none())
                    .a11y_hidden(),
            );
        }
        let mut canvas_input = None;
        if let Some((visuals, input)) = canvas(s.session.original.holding() && original_pixels_ready) {
            scale_layer = scale_layer.child(visuals);
            canvas_input = Some(input);
        }
        canvas_input = eyedropper::input(s, lay).or(canvas_input);
        let pan_layer = el()
            .key("preview-pan")
            .absolute(0.0, 0.0)
            .size(stage_size[0], stage_size[1])
            .live_offset(&s.zoom_live_offset)
            .transition(Transition::none())
            .a11y_hidden()
            .child(scale_layer);
        let clipped = el()
            .key("preview-clip")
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
            .key("preview")
            .w_full()
            .grow(1.0)
            .min_h(0.0)
            .gap(10.0)
            .frame_motion(stage_motion)
            .center();
        if opening {
            c = c.child(
                el().key("opening-loader")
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
    let mut preview = crate::frame_metrics::measures(preview, Part::Stage, None);
    if s.has_preview && s.session.original.holding() && !s.session.stage.chrome_hidden {
        let held = if s.hold_without().is_some() {
            "Mask off"
        } else {
            "Original"
        };
        let badge = if original_pixels_ready {
            el().key("original-badge")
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
            el().key("original-badge")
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
                            el().key("original-badge-loading")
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
    if !s.session.stage.chrome_hidden
        && let Some(toast) = toast_host(s)
    {
        preview = preview.child(toast);
    }
    preview = preview.children(photo_adjust::overlay(s));
    if s.has_preview
        && !s.session.stage.chrome_hidden
        && (s.session.shown.show_render_indicator || s.waiting_on_open_or_export())
    {
        let indicator = takes_presses(el())
            .key("render-indicator")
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
        && (s.zoom().is_zoomed() || s.session.view.animation().is_some_and(|a| !a.to_fit))
        && !s.session.view.animation().is_some_and(|a| a.to_fit)
    {
        let reset_label = if baked_zoom.is_zoomed() {
            format!("{}% · Fit", baked_zoom.display_percent(s.session.shown.frame_px))
        } else {
            "Fit".into()
        };
        let pill = row()
            .key("reset-zoom-pill")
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
            .child(icon(s, "ui:reset", 13.0))
            .child(
                text(reset_label)
                    .font(TextStyle::new(11.0, 500.0))
                    .color(t.text)
                    .nowrap(),
            );
        let reset_btn = el()
            .key("reset-zoom")
            .pin(Some(12.0), None, None, Some(4.0))
            .min_w(44.0)
            .min_h(44.0)
            .py(8.0)
            .px(6.0)
            .center()
            .hover(t.hover)
            .press(t.press)
            .press_scale(0.96)
            .role("button")
            .label("Reset zoom")
            .on_press(|s: &mut State, tx: &mut Tx| {
                s.animate_reset_zoom(tx);
            })
            .child(pill);
        preview = preview.child(reset_btn);
    }
    if s.has_preview {
        preview = col()
            .key("preview-stage")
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
    tx.scroll_to_y("panel", to);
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
    let fit = s.zoom().fit_rect(stage[0], stage[1], aspect);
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
    let lerp = |a: f32, b: f32| a + (b - a) * ease;
    let pan = match anim.anchor {
        Some(at) => {
            let a = [at[0] - stage[0] * 0.5, at[1] - stage[1] * 0.5];
            let held = |z: f32| {
                let k = z / anim.from_zoom.max(1e-4);
                [
                    a[0] - (a[0] - anim.from_pan[0]) * k,
                    a[1] - (a[1] - anim.from_pan[1]) * k,
                ]
            };
            let (now, end) = (held(z), held(anim.to_zoom));
            [
                now[0] + (anim.to_pan[0] - end[0]) * ease,
                now[1] + (anim.to_pan[1] - end[1]) * ease,
            ]
        }
        None => [
            lerp(anim.from_pan[0], anim.to_pan[0]),
            lerp(anim.from_pan[1], anim.to_pan[1]),
        ],
    };
    let pan = s.zoom().clamp_pan(stage, fit[2] * z, fit[3] * z, pan);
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
    }
    s.publish_live_transform();
    Needs::REBUILD.and(Needs::redraw_if(!done && !anim.held))
}
