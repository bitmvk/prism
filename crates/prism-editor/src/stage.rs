//! The photo stage: [`ZoomView`], `photo_stage`, gestures, tap-to-close and the stage
//! layout.

use super::*;

/// Press-and-hold duration (milliseconds) on the photo before showing the original image.
pub(crate) const HOLD_ORIGINAL_MS: u64 = 300;

/// Maximum pointer movement (points) allowed during a photo tap or press-and-hold before it
/// becomes a pan (matches Android touchSlop / Rune TOUCH_SLOP = 8 pt).
pub(crate) const PHOTO_TOUCH_SLOP: f32 = 8.0;

/// Maximum interval (seconds) between two taps to count as a double-tap.
pub(crate) const DOUBLE_TAP_WINDOW_SECS: f64 = 0.42;

/// Maximum distance (points) between two photo taps to count as a double-tap (wide enough
/// for natural thumb/finger taps on phones, unlike desktop 4 pt click slop).
pub(crate) const DOUBLE_TAP_SLOP: f32 = 64.0;

/// Relative difference from fit zoom (1.0) above which double-tap returns to fit instead of
/// zooming to 100% (1%).
pub(crate) const DOUBLE_TAP_FIT_TOLERANCE: f32 = 0.01;

/// Duration of smooth double-tap and reset-zoom ease-out animations (seconds).
pub(crate) const ZOOM_ANIM_SECS: f64 = 0.22;

/// How long the crop view stays untouched after a crop gesture or edit before its sharp
/// (target-level) tiles render (seconds); see [`State::crop_settle`].
pub(crate) const CROP_SETTLE_SECS: f64 = 0.35;

/// Vertical drag distance (points) that doubles magnification during double-tap-and-drag zoom
/// (dragging down zooms in, dragging up zooms out, matching Google Photos).
pub(crate) const DOUBLE_TAP_ZOOM_PTS_PER_DOUBLING: f32 = 140.0;

/// Maximum magnification in physical display pixels per image pixel (3200%).
pub(crate) const MAX_ZOOM_PIXEL_SCALE: f32 = 32.0;

/// Margin kept around the photo while a crop or guides are edited, so the crop box's edges
/// and corner handles keep at least half their touch area ([`widgets::HIT_R`]) inside the
/// photo stage.
pub(crate) const CROP_FIT_INSET: f32 = widgets::HIT_R / 2.0;

/// Photo viewport zoom and pan state: `zoom == 1.0` is fit-to-stage, `pan` is the offset
/// (in stage points) of the zoomed image's centre from the stage centre.
#[derive(Clone, Debug)]
pub(crate) struct ZoomView {
    pub zoom: f32,
    pub pan: [f32; 2],
    pub(crate) drag_start_pan: Option<[f32; 2]>,
    pub(crate) drag_moved: bool,
    /// Last measured preview stage size in points (updated by `view` and gestures).
    pub(crate) stage: Cell<[f32; 2]>,
    /// Last observed window device pixels per point (updated by `view`).
    pub(crate) dpi_scale: Cell<f32>,
    /// Margin, in points, kept around the photo at fit on every side (updated by `view`):
    /// [`CROP_FIT_INSET`] while a crop is edited, so its edges and corner handles are not
    /// cut off by the stage's edges, else 0.
    pub(crate) fit_inset: Cell<f32>,
    /// Points of the stage's `[top, right, bottom, left]` edges that bars floating over the
    /// photo cover (updated by `view`): Mask mode's mask bar over the top. The photo fits in,
    /// and pans to every edge of, the rest of the stage, as it does in an uncovered stage.
    pub(crate) covers: Cell<[f32; 4]>,
    /// The clock at which [`Self::covers`] last changed: for [`PANEL_ANIM_SECS`] after, the
    /// photo at fit eases to its new place instead of jumping.
    pub(crate) covers_changed: Cell<f64>,
    /// True in the Crop & Rotate view (updated by `view` and `crop_frame`): the pan may go
    /// as far as centring any point of the photo, so a framed crop box stays centred up to
    /// the photo's edges (the crop move keeps the box on the photo).
    pub(crate) crop_pan: Cell<bool>,
    /// True while a double-tap drag zooms and while it then eases back in bounds
    /// ([`State::sync_free_pan`]): the pan is not clamped, so the photo point under the
    /// finger stays put instead of an edge sticking to the stage's edge.
    pub(crate) free_pan: Cell<bool>,
}

impl Default for ZoomView {
    fn default() -> Self {
        Self {
            zoom: 1.0,
            pan: [0.0, 0.0],
            drag_start_pan: None,
            drag_moved: false,
            stage: Cell::new([370.0, 500.0]),
            dpi_scale: Cell::new(1.0),
            fit_inset: Cell::new(0.0),
            covers: Cell::new([0.0; 4]),
            covers_changed: Cell::new(f64::NEG_INFINITY),
            crop_pan: Cell::new(false),
            free_pan: Cell::new(false),
        }
    }
}

impl ZoomView {
    pub(crate) fn is_zoomed(&self) -> bool {
        self.zoom > 1.001
    }

    /// Clear double-tap toggle rule: if current zoom differs from fit (`1.0`) by more than 1%,
    /// double-tap returns to fit; otherwise it zooms to 100%.
    pub(crate) fn double_tap_returns_to_fit(&self) -> bool {
        (self.zoom - 1.0).abs() > DOUBLE_TAP_FIT_TOLERANCE
    }

    pub(crate) fn reset(&mut self) {
        self.zoom = 1.0;
        self.pan = [0.0, 0.0];
        self.drag_start_pan = None;
        self.drag_moved = false;
    }

    pub(crate) fn sync_layout(&self, stage: [f32; 2], dpi_scale: f32) {
        if stage[0] > 0.0 && stage[1] > 0.0 {
            self.stage.set(stage);
        }
        if dpi_scale.is_finite() && dpi_scale > 0.0 {
            self.dpi_scale.set(dpi_scale);
        }
    }

    /// The photo's rect `[x, y, w, h]` at fit in a `stage_w × stage_h` stage: fit inside
    /// the part of the stage no bar covers ([`Self::covers`]) less [`Self::fit_inset`] on
    /// every side.
    pub(crate) fn fit_rect(&self, stage_w: f32, stage_h: f32, aspect: f32) -> [f32; 4] {
        let inset = self.inset_in([stage_w, stage_h]);
        let [t, r, b, l] = self.covers_in([stage_w, stage_h]);
        let fit = widgets::image_fit_rect(
            stage_w - 2.0 * inset - l - r,
            stage_h - 2.0 * inset - t - b,
            aspect,
        );
        [fit[0] + inset + l, fit[1] + inset + t, fit[2], fit[3]]
    }

    /// Sets [`Self::covers`] at clock `now`, noting when they change.
    pub(crate) fn set_covers(&self, covers: [f32; 4], now: f64) {
        if self.covers.replace(covers) != covers {
            self.covers_changed.set(now);
        }
    }

    /// Whether the covers changed within the last [`PANEL_ANIM_SECS`] before `now`.
    pub(crate) fn covers_moving(&self, now: f64) -> bool {
        now - self.covers_changed.get() < PANEL_ANIM_SECS
    }

    /// [`Self::covers`] as used in a `stage`: each at most a quarter of the stage across it.
    pub(crate) fn covers_in(&self, stage: [f32; 2]) -> [f32; 4] {
        let [t, r, b, l] = self.covers.get();
        let cap = |v: f32, side: f32| v.min(side * 0.25).max(0.0);
        [
            cap(t, stage[1]),
            cap(r, stage[0]),
            cap(b, stage[1]),
            cap(l, stage[0]),
        ]
    }

    pub(crate) fn set_fit_inset(&self, inset: f32) {
        self.fit_inset.set(inset);
    }

    pub(crate) fn set_crop_pan(&self, on: bool) {
        self.crop_pan.set(on);
    }

    /// [`Self::fit_inset`] as used in a `stage`: at most a quarter of either side.
    pub(crate) fn inset_in(&self, stage: [f32; 2]) -> f32 {
        self.fit_inset
            .get()
            .min(stage[0] * 0.25)
            .min(stage[1] * 0.25)
            .max(0.0)
    }

    pub(crate) fn stage_size(&self) -> [f32; 2] {
        rune::memo::layout_size("preview")
            .filter(|s| s[0] > 0.0 && s[1] > 0.0)
            .unwrap_or_else(|| self.stage.get())
    }

    /// Clamps `pan` so the zoomed image never exposes margin past its edges when larger
    /// than the stage, and stays centred along any axis where it fits inside the stage. Both
    /// go by the part of the stage no bar covers ([`Self::covers`]): each edge of the photo
    /// can be brought out from under a bar, and a photo that fits is centred in that part
    /// (so the pan is not zero at fit while a bar covers one side only). In the Crop view
    /// ([`Self::crop_pan`]) the pan may instead bring any point of the photo to the centre,
    /// so a crop box near the photo's edge can be framed centred. Under
    /// [`Self::free_pan`] the pan is left as it is.
    pub(crate) fn clamp_pan(&self, stage: [f32; 2], img_w: f32, img_h: f32, pan: [f32; 2]) -> [f32; 2] {
        if self.free_pan.get() {
            return pan;
        }
        let [t, r, b, l] = self.covers_in(stage);
        let axis = |pan: f32, img: f32, side: f32, lo: f32, hi: f32| {
            let centre = (lo - hi) * 0.5;
            let reach = if self.crop_pan.get() {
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

    /// Displayed image rect `[x, y, w, h]` inside a stage of `stage_w × stage_h` points.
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

    /// Exact zoom factor that displays 1 image pixel per physical screen pixel (100%), or
    /// `None` if `frame_px` or layout is not yet known.
    pub(crate) fn natural_one_to_one_zoom(&self, frame_px: (u32, u32)) -> Option<f32> {
        if frame_px.0 == 0 || frame_px.1 == 0 {
            return None;
        }
        let stage = self.stage_size();
        let aspect = frame_px.0 as f32 / frame_px.1 as f32;
        let fit = self.fit_rect(stage[0], stage[1], aspect);
        let fit_px = fit[2] * self.dpi_scale.get().max(0.5);
        (fit_px > 0.0).then(|| frame_px.0 as f32 / fit_px)
    }

    /// Zoom factor that displays the photo at 100% (1 image pixel per physical screen pixel).
    /// Falls back to 2× fit when the photo already fits at ≥100% (small photos).
    pub(crate) fn one_to_one_zoom(&self, frame_px: (u32, u32)) -> f32 {
        match self.natural_one_to_one_zoom(frame_px) {
            Some(natural) if natural > 1.05 => natural,
            _ => 2.0,
        }
    }

    /// Maximum allowed zoom factor: 3200% (32 physical screen pixels per image pixel).
    pub(crate) fn max_zoom(&self, frame_px: (u32, u32)) -> f32 {
        match self.natural_one_to_one_zoom(frame_px) {
            Some(natural) => (natural * MAX_ZOOM_PIXEL_SCALE).max(1.0),
            None => MAX_ZOOM_PIXEL_SCALE,
        }
    }

    /// Physical display pixels per full-resolution image pixel (`1.0` = 100%, `32.0` = 3200%).
    pub(crate) fn pixel_scale(&self, frame_px: (u32, u32)) -> f32 {
        if frame_px.0 == 0 || frame_px.1 == 0 {
            return self.zoom;
        }
        let aspect = frame_px.0 as f32 / frame_px.1 as f32;
        self.displayed_width_px(aspect) / frame_px.0 as f32
    }

    /// Computes `(next_zoom, next_pan)` that zooms to `next_zoom` keeping the image point
    /// under `at` (stage points) stationary, clamped to `1.0..=max_zoom` and stage bounds.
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

    /// Returns a lightweight clone positioned at `(zoom, pan)` (for querying target tile bounds
    /// during a zoom animation without mutating the displayed viewport).
    pub(crate) fn with_zoom_pan(&self, zoom: f32, pan: [f32; 2]) -> Self {
        let mut copy = self.clone();
        copy.zoom = zoom;
        copy.pan = pan;
        copy
    }

    /// Zooms to `next_zoom` keeping the image point under `at` (stage points) stationary.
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
            // At fit the photo stays centred in the uncovered stage ([`Self::clamp_pan`]).
            self.pan = [0.0, 0.0];
            return;
        }
        let stage = self.stage_size();
        let fit = self.fit_rect(stage[0], stage[1], aspect);
        self.pan = self.clamp_pan(stage, fit[2] * self.zoom, fit[3] * self.zoom, pan);
    }

    /// The current pan clamped for the current stage and image aspect (at fit: where the
    /// photo is centred, [`Self::clamp_pan`]).
    pub(crate) fn clamped_pan(&self, aspect: f32) -> [f32; 2] {
        let stage = self.stage_size();
        let fit = self.fit_rect(stage[0], stage[1], aspect);
        let zoom = self.zoom.max(1.0);
        self.clamp_pan(stage, fit[2] * zoom, fit[3] * zoom, self.pan)
    }

    /// Re-clamps `pan` in place for the current stage and `aspect` (called when a frame or
    /// the stage size changes).
    /// The pan at fit: the photo centred in the part of the stage no bar covers.
    pub(crate) fn fit_pan(&self) -> [f32; 2] {
        let [t, r, b, l] = self.covers_in(self.stage_size());
        [(l - r) * 0.5, (t - b) * 0.5]
    }

    pub(crate) fn reclamp(&mut self, aspect: f32) {
        if self.is_zoomed() {
            self.pan = self.clamped_pan(aspect);
        }
    }

    pub(crate) fn pan_by(&mut self, dx: f32, dy: f32, aspect: f32) {
        let base = self.clamped_pan(aspect);
        let next = [base[0] + dx, base[1] + dy];
        self.set_pan(next, aspect);
    }

    /// Normalised `[u0, v0, u1, v1]` of the full image currently visible inside the stage.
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

    /// Physical width (pixels) the full displayed image would occupy at the current zoom.
    pub(crate) fn displayed_width_px(&self, aspect: f32) -> f32 {
        let stage = self.stage_size();
        let fit = self.fit_rect(stage[0], stage[1], aspect);
        fit[2] * self.zoom * self.dpi_scale.get().max(0.5)
    }

    /// Physical long edge (pixels) of the image fitted to the stage, at no zoom.
    pub(crate) fn fit_long_edge_px(&self, aspect: f32) -> f32 {
        let stage = self.stage_size();
        if stage[0] <= 0.0 || stage[1] <= 0.0 {
            return 0.0;
        }
        let fit = self.fit_rect(stage[0], stage[1], aspect);
        (fit[2].max(fit[3]) * self.dpi_scale.get().max(0.5)).max(0.0)
    }

    /// Displayed zoom percentage relative to 1:1 image pixels (or fit zoom if frame unknown).
    pub(crate) fn display_percent(&self, frame_px: (u32, u32)) -> u32 {
        (self.pixel_scale(frame_px) * 100.0).round().max(1.0) as u32
    }
}

/// Smooth ease-out zoom/pan animation for double-tap toggle and the reset-zoom pill.
#[derive(Clone, Copy, Debug)]
pub(crate) struct ZoomAnim {
    pub(crate) start_clock: f64,
    pub(crate) duration: f64,
    pub(crate) from_zoom: f32,
    pub(crate) to_zoom: f32,
    pub(crate) from_pan: [f32; 2],
    pub(crate) to_pan: [f32; 2],
    pub(crate) to_fit: bool,
    /// The pan runs free of the bounds while it plays ([`ZoomView::free_pan`]), ending in
    /// bounds at `to_pan`: double-tap zooms, and easing a double-tap drag's free pan back.
    pub(crate) free: bool,
    /// A stage point the zoom holds still (a double tap's): the pan follows it, blending
    /// into `to_pan` by the end, instead of moving in a straight line.
    pub(crate) anchor: Option<[f32; 2]>,
}

/// Smooth ease-out photo stage & panel resize animation: transforms the photo layers via GPU
/// `live_scale` / `live_offset` in lockstep with the panel height tween with zero per-frame
/// re-renders, then settles sharp output once if the displayed size changed.
#[derive(Clone, Copy, Debug)]
pub(crate) struct StageAnim {
    pub(crate) start_clock: f64,
    pub(crate) duration: f64,
    pub(crate) from_panel_h: f32,
    pub(crate) to_panel_h: f32,
    pub(crate) from_stage_h: f32,
    pub(crate) to_stage_h: f32,
    pub(crate) stage_w: f32,
}

/// Second tap of a photo double-tap held down: releasing without dragging toggles fit ↔ 100%
/// with animation; dragging vertically continuously zooms in (down) or out (up) anchored at
/// `anchor` (Google Photos style).
#[derive(Clone, Copy, Debug)]
pub(crate) struct DoubleTapDrag {
    pub(crate) anchor: [f32; 2],
    pub(crate) start_zoom: f32,
    pub(crate) start_pan: [f32; 2],
    pub(crate) active: bool,
}

/// Active on-canvas Point/Rect handle drag state, kept for relative movement & cancel restore.
#[derive(Clone, Debug)]
pub(crate) struct CanvasDrag {
    /// The instance whose overlay started the drag. A tool switch clears the drag, and this
    /// also makes a stale handler a no-op instead of writing the new tool.
    pub instance: InstanceId,
    pub target: usize,
    pub comp: usize,
    pub start_val: ParamValue,
    pub start_pt: Pt,
    /// The displayed image rect `[x, y, w, h]` when the drag started: the drag maps through
    /// it to the end, even if a new preview of another shape lands meanwhile.
    pub img: [f32; 4],
}

impl State {
    pub(crate) fn clear_photo_tap(&mut self) {
        self.photo_last_tap = None;
        self.pending_chrome_toggle = None;
        self.double_tap_drag = None;
        self.zoom_anim = None;
        self.sync_free_pan();
    }

    /// Sets [`ZoomView::free_pan`] from the gesture state: on while a double-tap drag zooms
    /// or its release eases the pan back in bounds.
    pub(crate) fn sync_free_pan(&self) {
        let on = self.double_tap_drag.is_some_and(|d| d.active)
            || self.zoom_anim.is_some_and(|a| a.free);
        self.zoom.free_pan.set(on);
    }

    /// Live GPU `(scale, dy)` compensating for an active photo-stage resize animation so the
    /// photo layers shrink/grow smoothly in lockstep with the panel height tween.
    pub(crate) fn stage_anim_transform(&self) -> (f32, f32) {
        let Some(anim) = self.stage_anim else {
            return (1.0, 0.0);
        };
        let u = if anim.duration > 0.0 {
            ((self.clock - anim.start_clock) / anim.duration).clamp(0.0, 1.0)
        } else {
            1.0
        };
        let ease = Easing::EASE_OUT.eval(u as f32);
        let cur_h = (anim.from_stage_h + (anim.to_stage_h - anim.from_stage_h) * ease).max(1.0);
        let to_h = anim.to_stage_h.max(1.0);
        let aspect = self.preview_aspect();
        let fit_cur = self.zoom.fit_rect(anim.stage_w, cur_h, aspect);
        let fit_to = self.zoom.fit_rect(anim.stage_w, to_h, aspect);
        let s = if fit_to[2] > 0.0 {
            fit_cur[2] / fit_to[2]
        } else {
            1.0
        };
        let dy = (cur_h - to_h) * 0.5;
        (s, dy)
    }

    /// True from the handler that changes the panel height until `poll` starts the stage
    /// animation for it.
    pub(crate) fn stage_resize_pending(&self) -> bool {
        self.has_preview && (chrome_height(self) - self.chrome_h_target).abs() > 0.5
    }

    /// Height of the photo clip while the stage resizes, given the stage height `stage_h` the
    /// photo layers are laid out at; `None` fills the stage. The clip lands at once
    /// (`instant_changes`), but while a panel opens `zoom_live_scale` still draws the photo at
    /// the larger current stage size, so the clip keeps the larger of the start and target
    /// heights until the animation ends. (A clip on the stage tween would run about a frame
    /// apart from the live transform and cut into the photo.)
    pub(crate) fn photo_clip_h(&self, stage_h: f32) -> Option<f32> {
        if let Some(anim) = self.stage_anim {
            Some(anim.from_stage_h.max(anim.to_stage_h))
        } else if self.stage_resize_pending() && chrome_height(self) > self.chrome_h_target {
            // The stage is about to shrink: hold its current height for this frame.
            Some(stage_h)
        } else {
            None
        }
    }

    /// Updates the live GPU scale and offset on the photo layer group so the baked layout
    /// `(bz, bp)` renders at the current live `(s.zoom.zoom, clamped_pan)` composed with any
    /// active stage-resize animation, with zero `view()` rebuild or re-layout.
    pub(crate) fn sync_zoom_live(&self) {
        self.sync_free_pan();
        let aspect = self.preview_aspect();
        let (bz, bp) = self.zoom_baked.get();
        let bz = bz.max(1e-4);
        let lz = self.zoom.zoom.max(1.0);
        let lp = self.zoom.clamped_pan(aspect);
        let k_zoom = lz / bz;
        let ox = lp[0] - bp[0] * k_zoom;
        let oy = lp[1] - bp[1] * k_zoom;
        let (stage_s, stage_dy) = self.stage_anim_transform();
        self.set_live_scale(k_zoom * stage_s);
        self.zoom_live_offset
            .set([ox * stage_s, oy * stage_s + stage_dy]);
    }

    /// Whether the crop view is open and still settling ([`State::crop_settle`]).
    pub(crate) fn crop_unsettled(&self) -> bool {
        self.crop_settle.is_some() && matches!(crop_view(self), Some(CropView::Crop(_)))
    }

    /// A touch on the crop view (a press on the box or photo, a pinch): sharp tiles wait for
    /// it to end, and any in flight are dropped.
    pub(crate) fn hold_crop_tiles(&mut self) {
        if matches!(crop_view(self), Some(CropView::Crop(_))) {
            if self.crop_settle != Some(f64::INFINITY) {
                self.tile_worker.cancel();
            }
            self.crop_settle = Some(f64::INFINITY);
        }
    }

    /// A crop-view touch ended: sharp tiles render [`CROP_SETTLE_SECS`] from now unless
    /// another touch or edit comes first.
    pub(crate) fn release_crop_tiles(&mut self) {
        if matches!(crop_view(self), Some(CropView::Crop(_))) {
            self.crop_settle = Some(self.clock + CROP_SETTLE_SECS);
        }
    }

    /// Sets the photo layers' live scale, and the handles' counter-scale and the line
    /// layers' rect with it.
    pub(crate) fn set_live_scale(&self, k: f32) {
        let k = k.max(1e-4);
        self.zoom_live_scale.set(k);
        self.handle_live_scale.set(1.0 / k);
        self.overlay_live_rect
            .set(overlay_rect(self.overlay_stage.get(), k));
    }

    /// The line layers' geometry for the photo stage `lay` ([`widgets::LineLayer`]). Called
    /// by the view, which also records the stage size the layers' live rect follows.
    pub(crate) fn line_layer(&self, lay: &StageLayout) -> widgets::LineLayer {
        self.overlay_stage.set(lay.size);
        self.overlay_live_rect
            .set(overlay_rect(lay.size, self.zoom_live_scale.get()));
        widgets::LineLayer {
            stage: lay.size,
            img: lay.baked.image_rect(lay.size[0], lay.size[1], lay.aspect),
            rect: self.overlay_live_rect.clone(),
            counter: self.handle_live_scale.clone(),
        }
    }

    /// Marks the start of a live GPU zoom/pan gesture and cancels obsolete in-flight tile work
    /// once so `render_lock` is free when the gesture ends.
    pub(crate) fn begin_zoom_gesture(&mut self) {
        if !self.zoom_gesture_active {
            self.zoom_gesture_active = true;
            self.tile_worker.cancel();
            self.sync_render_indicator();
        }
    }

    /// Schedules sharp pyramid tiles immediately for the current (or animating-to) zoomed viewport
    /// without calling `Engine::render_size` on the UI thread when the fit base is already current.
    pub(crate) fn schedule_zoom_tiles(&mut self, quality: Quality) {
        let next_crop_view = crop_view(self);
        if self.has_preview
            && self.rec.is_some()
            && self.engine.is_some()
            && self.effective_tile_zoom().is_zoomed()
            && self.base_crop_view == next_crop_view
            && self.base_frame_px.0 > 0
            && self.base_frame_px.1 > 0
        {
            self.shown_crop_view = next_crop_view;
            // The bump drops a fit render still in flight; one the fit layer still needs
            // is requested again under the new generation, so a later zoom-out finds it.
            // So is one for a base of other geometry (a geometry drag's identity base, whose
            // release render the bump may have dropped after it ran): zooming out would show
            // it warped, with gaps.
            let refit = (self.rendered.is_pending() && self.fit_preview_rev != self.edit_rev)
                || self.base_shows_other_geometry(self.preview_record().as_ref());
            let generation = self.generation.fetch_add(1, Ordering::SeqCst) + 1;
            self.settle.cancel();
            self.render_in_flight = None;
            self.schedule_tiles(tiles::TileNamespace::Edited, quality);
            if refit {
                let binned = self.needs_full_proxy;
                let edit_rev = self.edit_rev;
                self.request_fit_render(
                    None,
                    generation,
                    Quality::Final,
                    next_crop_view,
                    edit_rev,
                    binned,
                    false,
                );
            }
        } else {
            self.render(quality);
        }
    }

    /// Resets zoom to fit immediately and refreshes the full-frame preview only if edits landed
    /// while zoomed in; otherwise the existing fit preview is already up to date.
    #[cfg(test)]
    pub(crate) fn reset_zoom(&mut self) {
        self.clear_photo_tap();
        self.end_original_hold();
        self.clear_zoom();
        self.finish_unzoom();
    }

    /// Puts the view back at fit at once, ending any zoom gesture or animation, without
    /// rendering (the caller renders the new view).
    pub(crate) fn clear_zoom(&mut self) {
        self.zoom_gesture_active = false;
        self.zoom_anim = None;
        self.sync_free_pan();
        self.zoom.reset();
        self.zoom_baked.set((1.0, [0.0, 0.0]));
        self.set_live_scale(1.0);
        self.zoom_live_offset.set([0.0, 0.0]);
        self.tile_worker.cancel();
    }

    /// Animates smoothly back to fit over [`ZOOM_ANIM_SECS`] (ease-out), transforming the photo
    /// layer group via a single GPU `Live` scale+offset with zero per-frame `view()` rebuilds.
    /// Used by double-tap-to-fit and the reset-zoom pill.
    pub(crate) fn animate_reset_zoom(&mut self, tx: &mut Tx) {
        self.clear_photo_tap();
        self.end_original_hold();
        self.zoom_gesture_active = false;
        self.zoom.drag_start_pan = None;
        self.zoom.drag_moved = false;
        if !self.zoom.is_zoomed() {
            self.zoom.reset();
            self.sync_zoom_live();
            self.finish_unzoom();
            return;
        }
        let aspect = self.preview_aspect();
        let now = tx.clock().max(self.clock);
        self.tile_worker.cancel();
        self.tile_cache
            .clear_namespace(tiles::TileNamespace::Original);
        self.zoom_anim = Some(ZoomAnim {
            start_clock: now,
            duration: ZOOM_ANIM_SECS,
            from_zoom: self.zoom.zoom,
            to_zoom: 1.0,
            from_pan: self.zoom.clamped_pan(aspect),
            to_pan: self.zoom.fit_pan(),
            to_fit: true,
            free: true,
            anchor: None,
        });
        self.sync_zoom_live();
        if self.rec.is_some() && (self.fit_preview_rev != self.edit_rev || !self.has_preview) {
            self.render_fit(Quality::Final);
        }
        tx.wake_after(Duration::ZERO);
        tx.instant();
    }

    /// Starts an animated double-tap zoom toggle (fit ↔ 100%) anchored at `anchor` (stage points).
    /// When zooming in, requests tiles ONCE for the destination view so they land as the animation
    /// ends while the existing pixels scale via a single GPU `Live` transform.
    pub(crate) fn start_double_tap_zoom(&mut self, anchor: [f32; 2], aspect: f32, tx: &mut Tx) {
        self.photo_last_tap = None;
        self.pending_chrome_toggle = None;
        self.double_tap_drag = None;
        self.zoom_gesture_active = false;
        self.cancel_original_speculation();
        self.end_original_hold();
        self.zoom.drag_start_pan = None;
        self.zoom.drag_moved = false;
        if self.zoom.double_tap_returns_to_fit() {
            self.animate_reset_zoom(tx);
            return;
        }
        let target = self.zoom.one_to_one_zoom(self.frame_px);
        let (to_zoom, to_pan) = self
            .zoom
            .compute_zoom_at(target, anchor, aspect, self.frame_px);
        if to_zoom <= 1.001 {
            self.zoom.reset();
            self.sync_zoom_live();
            self.finish_unzoom();
            return;
        }
        let now = tx.clock().max(self.clock);
        let from_pan = if self.zoom.is_zoomed() {
            self.zoom.clamped_pan(aspect)
        } else {
            [0.0, 0.0]
        };
        self.zoom_anim = Some(ZoomAnim {
            start_clock: now,
            duration: ZOOM_ANIM_SECS,
            from_zoom: self.zoom.zoom,
            to_zoom,
            from_pan,
            to_pan,
            to_fit: false,
            free: true,
            anchor: Some(anchor),
        });
        self.sync_zoom_live();
        // Schedule tiles ONCE for the target view while the animation runs.
        self.schedule_zoom_tiles(Quality::Final);
        tx.wake_after(Duration::ZERO);
        tx.instant();
    }

    /// Ends a double-tap drag's free pan ([`ZoomView::free_pan`]): eases the pan back in
    /// bounds at the same zoom (back to the centre at fit, then unzooms), or puts it there
    /// at once when it already is.
    fn settle_free_pan(&mut self, aspect: f32, now: f64) {
        self.zoom.free_pan.set(false);
        let to_fit = !self.zoom.is_zoomed();
        let to_pan = if to_fit {
            self.zoom.fit_pan()
        } else {
            self.zoom.clamped_pan(aspect)
        };
        let from_pan = self.zoom.pan;
        if (to_pan[0] - from_pan[0]).hypot(to_pan[1] - from_pan[1]) < 0.5 {
            if to_fit {
                self.zoom.reset();
                self.sync_zoom_live();
                self.finish_unzoom();
            } else {
                self.zoom.pan = to_pan;
                self.sync_zoom_live();
            }
            return;
        }
        self.zoom_anim = Some(ZoomAnim {
            start_clock: now,
            duration: ZOOM_ANIM_SECS,
            from_zoom: self.zoom.zoom,
            to_zoom: self.zoom.zoom,
            from_pan,
            to_pan,
            to_fit,
            free: true,
            anchor: None,
        });
        self.sync_zoom_live();
    }

    pub(crate) fn finish_unzoom(&mut self) {
        self.tile_worker.cancel();
        self.tile_cache
            .clear_namespace(tiles::TileNamespace::Original);
        if self.rec.is_none() {
            return;
        }
        if self.fit_preview_rev != self.edit_rev || !self.has_preview {
            // The batch in flight (cancelled above, its result dropped) holds
            // `render_lock`, so this render waits for it rather than developing alongside.
            self.render(Quality::Final);
        } else {
            // Cancel any superseded zoomed render cleanly.
            self.generation.fetch_add(1, Ordering::SeqCst);
            self.settle.cancel();
            self.clear_render_busy();
        }
    }
}

/// The geometry instance the preview shows differently from the edit: its crop is being
/// edited (its panel is open on parameters that hold its crop rect, the Crop & Rotate tab),
/// so it shows uncropped with every transform kept, under the crop box. (The Guided panel
/// shows the edit itself, cropped, under the guides.)
pub(crate) fn crop_view(s: &State) -> Option<CropView> {
    let PanelView::Tool(id) = panel_view(s) else {
        return None;
    };
    let inst = s.find_instance(id)?;
    if !inst.enabled {
        return None;
    }
    let def = s.engine.as_ref()?.registry().tool(&inst.tool)?;
    let shows_rect = visible_specs(s, id, def)
        .iter()
        .any(|p| !p.hidden && kind_has_rect(&p.kind));
    (def.changes_frame() && shows_rect && prism_tools::geometry_uncropped(&inst.params).is_some())
        .then_some(CropView::Crop(id))
}

/// A view in which the preview shows one geometry instance differently from the edit, so
/// it can be edited over the whole photo ([`crop_view`]).
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub(crate) enum CropView {
    /// Crop & Rotate: every transform, no crop, so the crop box can be drawn over it, and
    /// Constrain crop's Scale taken out (`prism_tools::geometry_uncropped`).
    Crop(InstanceId),
}

impl CropView {
    /// The params the preview renders instance `p` with in this view.
    pub(crate) fn params(self, p: &Params) -> Option<Params> {
        match self {
            CropView::Crop(_) => prism_tools::geometry_uncropped(p),
        }
    }

    pub(crate) fn id(self) -> InstanceId {
        match self {
            CropView::Crop(id) => id,
        }
    }
}

/// Photo pan (or, with a tool's sliders open, adjusting them: [`photo_adjust`]), animated
/// double-tap zoom, double-tap-and-drag continuous zoom (Google Photos style: drag down to
/// zoom in, drag up to zoom out), a single tap hiding or showing the controls (hiding and both
/// taps of a double-tap need the photo itself; while hidden, a tap anywhere on the stage shows
/// them), and press-and-hold "show original" (in Mask mode: the edit with the selected mask
/// off)
/// (shared by the preview surface and by `widgets::on_canvas` when a press misses all handles).
pub(crate) fn handle_photo_drag(s: &mut State, d: &mut Drag, aspect: f32, tx: &mut Tx) {
    if !s.has_preview {
        return;
    }
    if d.w > 0.0 && d.h > 0.0 {
        s.zoom.stage.set([d.w, d.h]);
    }
    let now = tx.clock().max(s.clock);
    match d.phase {
        Phase::Down => {
            s.pending_chrome_toggle = None;
            // Both taps of a double-tap land on the photo (the first one arms `photo_last_tap`
            // only there), so a second tap off it neither zooms nor starts a drag-zoom. After a
            // first tap that closed the panel, the photo has grown and moved under the finger:
            // the second tap only has to land near the first.
            let is_double_tap = s.photo_last_tap.is_some_and(|(t0, p0, closed_panel)| {
                let dt = now - t0;
                (0.0..=DOUBLE_TAP_WINDOW_SECS).contains(&dt)
                    && (d.x - p0[0]).hypot(d.y - p0[1]) <= DOUBLE_TAP_SLOP
                    && (closed_panel || on_photo(&s.zoom, drag_stage(s, d), aspect, [d.x, d.y]))
            });
            if is_double_tap {
                // Defer toggle vs continuous drag until Move or Up:
                // - Lifting without moving toggles fit <-> 100% with ease-out animation.
                // - Dragging vertically zooms continuously anchored at the double-tap point.
                // Never arm press-and-hold Original or pan on the second tap.
                s.photo_last_tap = None;
                s.zoom_anim = None;
                s.sync_free_pan();
                s.zoom_gesture_active = false;
                s.cancel_original_speculation();
                s.end_original_hold();
                s.zoom.drag_start_pan = None;
                s.zoom.drag_moved = false;
                // Where the photo shows now (at fit: centred in the part no bar covers).
                let start_pan = s.zoom.clamped_pan(aspect);
                s.double_tap_drag = Some(DoubleTapDrag {
                    anchor: [d.x, d.y],
                    start_zoom: s.zoom.zoom,
                    start_pan,
                    active: false,
                });
                return;
            }
            s.double_tap_drag = None;
            s.zoom_anim = None;
            s.sync_free_pan();
            s.hold_armed = true;
            tx.drag_repeat_after(Duration::from_millis(HOLD_ORIGINAL_MS));
            if s.zoom.is_zoomed() {
                s.zoom.reclamp(aspect);
                s.zoom.drag_start_pan = Some(s.zoom.pan);
                s.zoom.drag_moved = false;
                // Speculatively render Original for the visible tile set in ONE ROI batch as
                // soon as a single-finger press begins so it is ready by the 300 ms hold mark.
                s.speculate_original_tiles();
            } else {
                s.zoom.drag_start_pan = None;
                s.zoom.drag_moved = false;
            }
        }
        Phase::Move => {
            if let Some(mut dtd) = s.double_tap_drag {
                if tx.drag_repeat() {
                    tx.live_only();
                    return;
                }
                if !dtd.active {
                    if d.dx.hypot(d.dy) < PHOTO_TOUCH_SLOP {
                        tx.live_only();
                        return;
                    }
                    dtd.active = true;
                }
                let was_zoomed = s.zoom.is_zoomed();
                let was_ind = s.show_render_indicator;
                s.begin_zoom_gesture();
                let effective_dy = if d.dy.abs() > PHOTO_TOUCH_SLOP {
                    d.dy - d.dy.signum() * PHOTO_TOUCH_SLOP
                } else {
                    0.0
                };
                let factor = 2.0f32.powf(effective_dy / DOUBLE_TAP_ZOOM_PTS_PER_DOUBLING);
                // Zoom about the tap point without clamping; the release eases it in bounds.
                s.double_tap_drag = Some(dtd);
                s.sync_free_pan();
                let base = s.zoom.with_zoom_pan(dtd.start_zoom, dtd.start_pan);
                let (next_zoom, next_pan) =
                    base.compute_zoom_at(dtd.start_zoom * factor, dtd.anchor, aspect, s.frame_px);
                if next_zoom <= 1.001 {
                    // At fit the photo stays where the tap point took it; the release eases
                    // it back to the centre.
                    let stage = s.zoom.stage_size();
                    let a = [dtd.anchor[0] - stage[0] * 0.5, dtd.anchor[1] - stage[1] * 0.5];
                    let k = 1.0 / dtd.start_zoom.max(1e-4);
                    s.zoom.zoom = 1.0;
                    s.zoom.pan = [
                        a[0] - (a[0] - dtd.start_pan[0]) * k,
                        a[1] - (a[1] - dtd.start_pan[1]) * k,
                    ];
                } else {
                    s.zoom.zoom = next_zoom;
                    s.zoom.pan = next_pan;
                }
                s.sync_zoom_live();
                s.double_tap_drag = Some(dtd);
                if was_zoomed == s.zoom.is_zoomed() && was_ind == s.show_render_indicator {
                    tx.live_only();
                } else {
                    tx.instant();
                }
                return;
            }
            if s.photo_adjust.active() {
                if tx.drag_repeat() {
                    tx.live_only();
                } else {
                    photo_adjust::drag(s, d, tx);
                }
                return;
            }
            if tx.drag_repeat() {
                if s.hold_armed
                    && !s.holding_original
                    && !s.zoom.drag_moved
                    && d.dx.hypot(d.dy) < PHOTO_TOUCH_SLOP
                {
                    s.hold_armed = false;
                    s.photo_last_tap = None;
                    s.zoom.drag_start_pan = None;
                    s.start_original_hold();
                    tx.instant();
                } else {
                    tx.live_only();
                }
                return;
            }
            if s.holding_original {
                tx.live_only();
                return;
            }
            // Past the slop, a tool with sliders open turns the drag into an adjustment.
            if d.dx.hypot(d.dy) >= PHOTO_TOUCH_SLOP && !s.zoom.drag_moved && photo_adjust::start(s)
            {
                s.hold_armed = false;
                s.cancel_original_speculation();
                s.photo_last_tap = None;
                s.zoom.drag_start_pan = None;
                // Rebuild now: the photo drops its two-finger handlers while adjusting.
                tx.instant();
                photo_adjust::drag(s, d, tx);
                return;
            }
            if d.dx.hypot(d.dy) >= PHOTO_TOUCH_SLOP {
                if s.hold_armed {
                    s.cancel_original_speculation();
                }
                s.photo_last_tap = None;
            }
            let Some(start) = s.zoom.drag_start_pan else {
                tx.live_only();
                return;
            };
            if !s.zoom.drag_moved && d.dx.hypot(d.dy) < PHOTO_TOUCH_SLOP {
                tx.live_only();
                return;
            }
            let was_ind = s.show_render_indicator;
            s.cancel_original_speculation();
            s.photo_last_tap = None;
            s.zoom.drag_moved = true;
            s.begin_zoom_gesture();
            s.zoom.set_pan([start[0] + d.dx, start[1] + d.dy], aspect);
            s.sync_zoom_live();
            if was_ind == s.show_render_indicator {
                tx.live_only();
            } else {
                tx.instant();
            }
        }
        Phase::Up => {
            if let Some(dtd) = s.double_tap_drag.take() {
                s.zoom_gesture_active = false;
                s.sync_free_pan();
                if d.cancelled() {
                    if dtd.active {
                        if dtd.start_zoom <= 1.001 {
                            s.zoom.reset();
                            s.finish_unzoom();
                        } else {
                            s.zoom.zoom = dtd.start_zoom;
                            s.zoom.pan = dtd.start_pan;
                            s.zoom.reclamp(aspect);
                            s.schedule_zoom_tiles(Quality::Final);
                        }
                        tx.instant();
                    }
                    return;
                }
                if dtd.active {
                    let zoomed = s.zoom.is_zoomed();
                    s.settle_free_pan(aspect, tx.clock().max(s.clock));
                    if zoomed {
                        s.schedule_zoom_tiles(Quality::Final);
                    }
                    tx.wake_after(Duration::ZERO);
                    tx.instant();
                    return;
                }
                // Released without dragging: plain double-tap toggles fit <-> 100% with animation.
                s.start_double_tap_zoom(dtd.anchor, aspect, tx);
                return;
            }
            if s.photo_adjust.active() {
                s.hold_armed = false;
                photo_adjust::drag(s, d, tx);
                return;
            }
            let was_holding = s.holding_original;
            let was_armed = s.hold_armed;
            s.hold_armed = false;
            if was_holding {
                s.photo_last_tap = None;
                s.end_original_hold();
                s.zoom.drag_start_pan = None;
                s.zoom.drag_moved = false;
                tx.instant();
                return;
            }
            if was_armed {
                s.cancel_original_speculation();
            }
            let start = s.zoom.drag_start_pan.take();
            let moved = std::mem::take(&mut s.zoom.drag_moved);
            let was_gesture = std::mem::take(&mut s.zoom_gesture_active);
            if d.cancelled() {
                s.photo_last_tap = None;
                if moved && let Some(start) = start {
                    s.zoom.set_pan(start, aspect);
                    tx.instant();
                    s.schedule_zoom_tiles(Quality::Final);
                } else if was_gesture {
                    tx.instant();
                }
                return;
            }
            if moved {
                s.photo_last_tap = None;
                if let Some(start) = start {
                    s.zoom.set_pan([start[0] + d.dx, start[1] + d.dy], aspect);
                    tx.instant();
                    s.schedule_zoom_tiles(Quality::Final);
                }
                return;
            }
            // Clean single tap (no hold, no pan, within touch slop). With a bottom panel open,
            // a tap on the photo or the empty stage closes the panel and never toggles the
            // controls; one on the photo still arms a double-tap, so a second tap zooms.
            // Otherwise, on the photo itself it arms for double-tap, and on a plain photo
            // surface toggles the controls once no second tap follows. On the empty stage
            // around the photo it only shows hidden controls: hiding them, and zooming, take a
            // tap on the photo.
            let tap = d.dx.hypot(d.dy) < PHOTO_TOUCH_SLOP;
            let photo = on_photo(&s.zoom, drag_stage(s, d), aspect, [d.start_x, d.start_y]);
            if tap && tap_closes_panel(s) {
                close_open_panel(s);
                s.pending_chrome_toggle = None;
                s.photo_last_tap = photo.then_some((now, [d.start_x, d.start_y], true));
                tx.animated();
                return;
            }
            s.photo_last_tap = (tap && photo).then_some((now, [d.start_x, d.start_y], false));
            if tap && (photo || s.chrome_hidden) && can_toggle_chrome(s) {
                s.pending_chrome_toggle = Some(now);
                tx.wake_after(Duration::from_secs_f64(DOUBLE_TAP_WINDOW_SECS + 0.02));
            } else {
                s.pending_chrome_toggle = None;
            }
        }
    }
}

/// Whether a tap reaching the photo closes the open bottom panel: in the phone layout, one is
/// open and showing,
/// and no tool takes taps on the photo as input. A brush painting and a gradient being placed
/// never hand their taps to the photo; an armed eyedropper and the Guided Upright panel
/// (picking, deleting and drawing guides) hand some on, which stay theirs.
pub(crate) fn tap_closes_panel(s: &State) -> bool {
    s.phone()
        && !s.chrome_hidden
        && !eyedropper::any_armed(s)
        && s.guided_open.is_none()
        && panel_view(s) != PanelView::Hidden
}

/// Closes the open bottom panel, whichever it is: a selected mask layer's goes with it (its
/// mask is selected again).
pub(crate) fn close_open_panel(s: &mut State) {
    // Unapplied guides ask first; a swipe that opens the dialog springs the panel back.
    if pending_guides::hold(s, close_open_panel) {
        return;
    }
    leave_guided(s);
    close_panels(s);
}

/// `stage` (`[w, h]`) scaled by `k` about its centre, as `[x, y, w, h]` in the stage.
pub(crate) fn overlay_rect([w, h]: [f32; 2], k: f32) -> [f32; 4] {
    [w * (1.0 - k) * 0.5, h * (1.0 - k) * 0.5, w * k, h * k]
}

/// The size of the stage a photo drag `d` runs on.
pub(crate) fn drag_stage(s: &State, d: &Drag) -> [f32; 2] {
    if d.w > 0.0 && d.h > 0.0 {
        [d.w, d.h]
    } else {
        s.zoom.stage.get()
    }
}

/// Whether stage point `p` lies on the photo as `zoom` shows it in a `stage`, not on the empty
/// stage around it.
pub(crate) fn on_photo(zoom: &ZoomView, stage: [f32; 2], aspect: f32, p: [f32; 2]) -> bool {
    let [x, y, w, h] = zoom.image_rect(stage[0], stage[1], aspect);
    (x..=x + w).contains(&p[0]) && (y..=y + h).contains(&p[1])
}

/// Two-finger pinch (and Ctrl+wheel) zooming about the pinch midpoint. Transforms the whole
/// photo layer group via a single GPU `Live` scale+offset during the gesture (`tx.live_only`)
/// with zero `view()` rebuilds or engine/tile calls, then bakes and renders sharp tiles on end.
pub(crate) fn handle_photo_magnify(s: &mut State, e: MagnifyEvent, aspect: f32, tx: &mut Tx) -> bool {
    if !s.has_preview {
        return false;
    }
    // In the crop view a pinch resizes the crop, not the view.
    if let Some(CropView::Crop(id)) = crop_view(s) {
        return crop_frame::pinch(s, id, e, tx);
    }
    let was_zoomed = s.zoom.is_zoomed();
    let was_ind = s.show_render_indicator;
    let was_anim = s.zoom_anim.is_some();
    let was_holding = s.holding_original;
    // Not reached while adjusting (the photo drops this handler); a desktop gesture landing
    // before that rebuild ends the adjustment, keeping its value.
    photo_adjust::end(s);
    s.clear_photo_tap();
    s.cancel_original_speculation();
    s.end_original_hold();
    let factor = (1.0 + e.delta).clamp(0.1, 10.0);
    s.zoom
        .zoom_at(s.zoom.zoom * factor, [e.x, e.y], aspect, s.frame_px);
    if e.wheel {
        // Ctrl+wheel arrives as unphased `Moved` ticks and never sends `Ended`. Finish the
        // interaction each tick: without this `zoom_gesture_active` would stay set forever
        // and `poll` would suppress all sharp-tile scheduling.
        s.zoom_gesture_active = false;
        tx.instant();
        if s.zoom.is_zoomed() {
            s.schedule_zoom_tiles(Quality::Final);
        } else {
            s.finish_unzoom();
        }
        return true;
    }
    match e.phase {
        GesturePhase::Ended => {
            s.zoom_gesture_active = false;
            tx.instant();
            if s.zoom.is_zoomed() {
                s.schedule_zoom_tiles(Quality::Final);
            } else {
                s.finish_unzoom();
            }
        }
        GesturePhase::Began | GesturePhase::Moved => {
            s.begin_zoom_gesture();
            s.sync_zoom_live();
            if was_zoomed == s.zoom.is_zoomed()
                && was_ind == s.show_render_indicator
                && !was_anim
                && !was_holding
            {
                tx.live_only();
            } else {
                tx.instant();
            }
        }
    }
    true
}

/// Two-finger touch pan during pinch (and desktop trackpad pan while zoomed). Uses the same
/// live GPU offset path (`tx.live_only`) during the gesture and renders sharp tiles on end.
pub(crate) fn handle_photo_wheel(s: &mut State, e: WheelEvent, aspect: f32, tx: &mut Tx) -> bool {
    if !s.has_preview {
        return false;
    }
    // The crop view keeps its box framed: no two-finger or trackpad pan.
    if matches!(crop_view(s), Some(CropView::Crop(_))) {
        return true;
    }
    if e.touch {
        let was_active = s.zoom_gesture_active;
        let was_ind = s.show_render_indicator;
        let was_anim = s.zoom_anim.is_some();
        let was_holding = s.holding_original;
        // As in `handle_photo_magnify`: not reached while adjusting.
        photo_adjust::end(s);
        s.clear_photo_tap();
        s.cancel_original_speculation();
        s.end_original_hold();
        match e.phase {
            GesturePhase::Ended => {
                s.zoom_gesture_active = false;
                if s.zoom.is_zoomed() {
                    let moved = e.dx != 0.0 || e.dy != 0.0;
                    if moved {
                        s.zoom.pan_by(e.dx, e.dy, aspect);
                    }
                    if was_active || moved || !s.tile_worker.is_busy() {
                        tx.instant();
                        s.schedule_zoom_tiles(Quality::Final);
                    } else if !was_anim && !was_holding {
                        tx.live_only();
                    } else {
                        tx.instant();
                    }
                } else if was_active {
                    tx.instant();
                    s.finish_unzoom();
                } else if !was_anim && !was_holding {
                    tx.live_only();
                } else {
                    tx.instant();
                }
            }
            GesturePhase::Began | GesturePhase::Moved => {
                if s.zoom.is_zoomed() {
                    s.begin_zoom_gesture();
                    if e.dx != 0.0 || e.dy != 0.0 {
                        s.zoom.pan_by(e.dx, e.dy, aspect);
                    }
                    s.sync_zoom_live();
                    if was_ind == s.show_render_indicator && !was_anim && !was_holding {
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
    if !s.zoom.is_zoomed() {
        return false;
    }
    let was_ind = s.show_render_indicator;
    let was_anim = s.zoom_anim.is_some();
    let was_holding = s.holding_original;
    s.clear_photo_tap();
    s.cancel_original_speculation();
    s.end_original_hold();
    if e.dx != 0.0 || e.dy != 0.0 {
        s.zoom.pan_by(e.dx, e.dy, aspect);
    }
    // Notched mouse wheels and unphased wheel ticks never send `Ended`; a `Moved` with no
    // gesture already open is the same case. Finish immediately so sharp tiles are
    // scheduled instead of `zoom_gesture_active` wedging every later frame.
    let unphased =
        e.notch || !e.precise || (e.phase == GesturePhase::Moved && !s.zoom_gesture_active);
    match e.phase {
        GesturePhase::Ended => {
            s.zoom_gesture_active = false;
            tx.instant();
            s.schedule_zoom_tiles(Quality::Final);
        }
        GesturePhase::Began | GesturePhase::Moved => {
            if unphased {
                s.zoom_gesture_active = false;
                tx.instant();
                s.schedule_zoom_tiles(Quality::Final);
            } else {
                s.begin_zoom_gesture();
                s.sync_zoom_live();
                if was_ind == s.show_render_indicator && !was_anim && !was_holding {
                    tx.live_only();
                } else {
                    tx.instant();
                }
            }
        }
    }
    true
}

/// The photo stage's layout for one `view` pass.
pub(crate) struct StageLayout {
    /// Stage size in points.
    pub(crate) size: [f32; 2],
    pub(crate) aspect: f32,
    /// The zoom and pan the photo layers are laid out at; live gestures transform on top.
    pub(crate) baked: ZoomView,
}

pub(crate) fn stage_layout(s: &State, scale: f32) -> StageLayout {
    let size = if let Some(anim) = s.stage_anim {
        [anim.stage_w, anim.to_stage_h]
    } else if s.stage_resize_pending() {
        // Until `poll` starts the animation, keep the stage the photo was last laid out at:
        // the layout may already have landed at the new panel height (a tool switch can run
        // more than one view pass first), and `poll` animates from this size.
        s.zoom.stage.get()
    } else {
        rune::memo::layout_size("preview").unwrap_or_else(|| s.zoom.stage.get())
    };
    s.zoom.sync_layout(size, scale);
    s.zoom.set_fit_inset(if crop_view(s).is_some() {
        CROP_FIT_INSET
    } else {
        0.0
    });
    s.zoom
        .set_crop_pan(matches!(crop_view(s), Some(CropView::Crop(_))));
    // Mask mode's bar floats over the top of the photo ([`masks::top_bar`]).
    let bar = if s.masks.open() && !s.chrome_hidden {
        masks::BAR_H
    } else {
        0.0
    };
    s.zoom.set_covers([bar, 0.0, 0.0, 0.0], s.clock);
    let aspect = s.preview_aspect();
    // Auto-bake `(zoom, clamped_pan)` into the normal layout whenever no zoom/pan gesture or
    // zoom animation is running. During active gestures, zoom animations, and stage-resize
    // animations `zoom_live_scale` / `zoom_live_offset` transform the entire photo layer group on
    // the GPU without rebuilding `view()` or re-laying out tiles.
    let live_transform = s.zoom_gesture_active || s.zoom_anim.is_some();
    if !live_transform {
        let lp = s.zoom.clamped_pan(aspect);
        s.zoom_baked.set((s.zoom.zoom, lp));
        s.sync_zoom_live();
    }
    let (bz, bp) = s.zoom_baked.get();
    StageLayout {
        size,
        aspect,
        baked: s.zoom.with_zoom_pan(bz, bp),
    }
}

/// On-canvas handles for the open tool's Point/Rect params (committed or pending): the visuals,
/// which mount inside `preview-scale` so they follow the GPU parent transform during gestures
/// with zero Shape rebuilds, and the hit-test layer, which stays unscaled on `preview`.
pub(crate) fn tool_canvas(s: &State, lay: &StageLayout, hide_visuals: bool) -> Option<(El, El)> {
    let PanelView::Tool(id) = panel_view(s) else {
        return None;
    };
    let (eng, rec) = (s.engine.as_ref()?, s.rec.as_ref()?);
    let inst = s.find_instance(id)?;
    let def = eng.registry().tool(&inst.tool)?;
    let specs = visible_specs(s, id, def);
    if !inst.enabled || s.base_crop_view != crop_view(s) {
        return None;
    }
    let ctx = s.tool_ctx_cached(eng, rec, inst, s.pending_place(id))?;
    // Guided Upright lives on the Geometry tab and has its own interaction: crop handles
    // belong to the Crop & Rotate tab, where the preview is uncropped.
    if active_tab(s, id, def).is_some_and(|t| t.key == "geometry")
        && (s.guided_open == Some(id) || !instance_guides(inst).is_empty())
    {
        return guide_canvas(s, id, def, inst, ctx, lay, hide_visuals);
    }
    if !has_canvas_targets(specs) {
        return None;
    }
    widgets::on_canvas(
        &*s.drawn_instance(id)?,
        def,
        specs,
        ctx.frame,
        lay.aspect,
        &s.line_layer(lay),
        hide_visuals,
    )
}

/// The photo with everything over it (pills, toast, activity indicator), filling the space
/// between an editing view's top bar and its panel. `canvas` adds the view's own layers: one
/// drawn with the photo, transformed with it, and one taking input in stage points. It is told
/// whether the original photo is showing.
pub(crate) fn photo_stage(
    s: &State,
    k: &Kit,
    lay: &StageLayout,
    canvas: impl FnOnce(bool) -> Option<(El, El)>,
) -> El {
    let t = tok::theme(true);
    let stage_motion = MotionCurve::tween(PANEL_ANIM_SECS as f32, Easing::EASE_OUT);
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
            // Any press drops a photo tap's pending hide/show (a photo press re-arms its own),
            // and a press off the stage also ends its double-tap window (a press on the stage
            // but off the photo is checked by `handle_photo_drag`).
            .on_any_press(|s: &mut State, _, p: rune::PointerEvent, _: &mut Tx| {
                s.pending_chrome_toggle = None;
                if p.x < 0.0 || p.y < 0.0 || p.x > p.w || p.y > p.h {
                    s.photo_last_tap = None;
                }
            });
        // While one finger adjusts the open tool, the photo takes no two-finger gestures, so
        // Rune leaves a second finger out of it (no pinch or pan until both lift).
        if !s.photo_adjust.active() {
            p = p
                .on_magnify(move |s: &mut State, e, tx| handle_photo_magnify(s, e, aspect, tx))
                .on_wheel(move |s: &mut State, e, tx| handle_photo_wheel(s, e, aspect, tx));
        }
        // Keep `preview-clip`, `preview-pan`, `preview-scale`, and `preview-fit` mounted across
        // fit <-> zoom and original-hold swaps, with `instant_changes` + `Transition::none()` so
        // Rune never fades the photo out to background or springs its geometry behind gestures.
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
                // Upscaled fit preview always stays underneath until pyramid tiles land.
                s.preview
                    .paint(el(), ImageFilter::Linear)
                    .key("preview-fit")
                    .absolute(ix, iy)
                    .size(iw, ih)
                    .transition(Transition::none())
                    .a11y_hidden(),
            );
            let display_frame = s.base_frame_px;
            let display_crop = s.base_crop_view;
            if display_frame.0 > 0 && display_frame.1 > 0 {
                let pyramid = tiles::Pyramid::new(display_frame);
                let visible_uv = baked_zoom.visible_uv(aspect);
                let displayed_w = baked_zoom.displayed_width_px(aspect);
                let target_level = pyramid.target_level(displayed_w);
                let (tx0, tx1, ty0, ty1) = pyramid.visible_tile_range(target_level, visible_uv);

                let all_orig_ready = s.holding_original
                    && (ty0..=ty1).all(|ty| {
                        (tx0..=tx1).all(|tx| {
                            let slot = tiles::TileSlot {
                                ns: tiles::TileNamespace::Original,
                                crop_view: display_crop,
                                frame_px: display_frame,
                                level: target_level,
                                tx,
                                ty,
                            };
                            s.tile_cache.has_fresh(&slot, s.edit_rev)
                        })
                    });
                original_pixels_ready = all_orig_ready;
                // Enforce uniform `edit_rev` across the entire visible tile set: pick the
                // highest-revision, finest complete level in `0..=target_level` so a fresher
                // coarser pass swaps atomically first, then the target level swaps over it.
                let best_uniform: Option<(u8, tiles::TileNamespace, u64)> = if all_orig_ready {
                    Some((target_level, tiles::TileNamespace::Original, s.edit_rev))
                } else {
                    s.best_uniform_edited_level(&pyramid, visible_uv, target_level)
                        .map(|(lvl, rev)| (lvl, tiles::TileNamespace::Edited, rev))
                };

                let push_level = |parent: El,
                                  lvl: u8,
                                  ns: tiles::TileNamespace,
                                  only_rev: u64,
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
                            let slot = tiles::TileSlot {
                                ns,
                                crop_view: display_crop,
                                frame_px: display_frame,
                                level: lvl,
                                tx,
                                ty,
                            };
                            let Some(tile) = s.tile_cache.get(&slot) else {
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
                    // Also mount any already-cached 1-tile margin ring at the same revision so
                    // GPU-offset panning slides sharp pre-rendered tiles straight into view.
                    scale_layer = push_level(scale_layer, lvl, ns, rev, true);
                } else {
                    // While target-level tiles are still landing, show only tiles matching the
                    // fit layer's revision (`fit_preview_rev`) across coarser levels and any
                    // partial target tiles so the visible area never mixes two edit revisions.
                    for lvl in 0..target_level {
                        scale_layer = push_level(
                            scale_layer,
                            lvl,
                            tiles::TileNamespace::Edited,
                            s.fit_preview_rev,
                            false,
                        );
                    }
                    scale_layer = push_level(
                        scale_layer,
                        target_level,
                        tiles::TileNamespace::Edited,
                        s.fit_preview_rev,
                        false,
                    );
                }
            }
        } else {
            let orig_ready = s.original_fit_fresh()
                && s.original_fit
                    .as_ref()
                    .is_some_and(|o| o.pixels.size() != (0, 0));
            original_pixels_ready = s.holding_original && orig_ready;
            let fit_pixels = if original_pixels_ready && let Some(orig) = &s.original_fit {
                &orig.pixels
            } else {
                &s.preview
            };
            // Fit inside the stage less the fit inset and what bars cover (`ZoomView::fit_rect`).
            // When a bar comes or goes (Mask mode's, with the controls), the photo eases to
            // its new place, alongside the stage's own resize.
            let inset = baked_zoom.fit_inset.get();
            let covered = baked_zoom.covers.get().iter().any(|c| *c > 0.0);
            // The held original (not Mask mode's) keeps its own aspect: it has no geometry
            // (`shown_images`).
            let unplaced = original_pixels_ready
                && s.original_fit.as_ref().is_some_and(|o| o.without.is_none());
            let fit_aspect = match fit_pixels.size() {
                (w, h) if unplaced && w > 0 && h > 0 => w as f32 / h as f32,
                _ => aspect,
            };
            let fit = if inset > 0.0 || covered {
                let [x, y, w, h] = baked_zoom.fit_rect(stage_size[0], stage_size[1], fit_aspect);
                let (r, b) = (stage_size[0] - x - w, stage_size[1] - y - h);
                el().pin(Some(x), Some(y), Some(r), Some(b))
            } else {
                el().absolute(0.0, 0.0).w_full().h_full()
            };
            let fit = if baked_zoom.covers_moving(s.clock) {
                fit.frame_motion(MotionCurve::tween(PANEL_ANIM_SECS as f32, Easing::EASE_OUT))
            } else {
                fit
            };
            scale_layer = scale_layer.child(
                fit_pixels
                    .paint_fit(fit.key("preview-fit"))
                    .transition(Transition::none())
                    .a11y_hidden(),
            );
        }
        let mut canvas_input = None;
        if let Some((visuals, input)) = canvas(s.holding_original && original_pixels_ready) {
            scale_layer = scale_layer.child(visuals);
            canvas_input = Some(input);
        }
        // An armed eyedropper takes the photo's one-finger input from everything else.
        canvas_input = eyedropper::input(s, lay).or(canvas_input);
        let mut pan_layer = el()
            .key("preview-pan")
            .absolute(0.0, 0.0)
            .w_full()
            .h_full()
            .live_offset(&s.zoom_live_offset)
            .transition(Transition::none())
            .a11y_hidden()
            .child(scale_layer);
        // While the stage resizes, the photo layers keep the stage height the zoom and
        // `stage_anim_transform` math used, not the clip's or the stage's landed height.
        if s.stage_anim.is_some() || s.stage_resize_pending() {
            pan_layer = pan_layer.h(stage_size[1]);
        }
        let mut clipped = el()
            .key("preview-clip")
            .absolute(0.0, 0.0)
            .w_full()
            .h_full()
            .clip_soft(0.0)
            .frame_motion(stage_motion)
            .instant_changes()
            .transition(Transition::none())
            .a11y_hidden()
            .child(pan_layer);
        if let Some(h) = s.photo_clip_h(stage_size[1]) {
            clipped = clipped.h(h);
        }
        p = p.child(clipped);
        // The library photo's place, which it flies into and out of from its tile: over the
        // photo, under the controls.
        p = p.children(library_ui::stage_photo(s, lay));
        if let Some(input) = canvas_input {
            p = p.child(input);
        }
        (p, original_pixels_ready)
    } else {
        let opening = s.open_in_flight || s.rec.is_some();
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
    let (mut preview, original_pixels_ready) = preview;
    // Small "Original" pill while press-and-holding the photo: crisp once Original pixels are
    // actually on screen, or subtle loading state if the hold threshold was reached before
    // pixels finished rendering. In Mask mode it says the selected mask is off instead.
    if s.has_preview && s.holding_original && !s.chrome_hidden {
        let held = if s.hold_without().is_some() {
            "Mask off"
        } else {
            "Original"
        };
        let badge = if original_pixels_ready {
            el().key("original-badge")
                .pin(Some(10.0), Some(10.0), None, None)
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
                .pin(Some(10.0), Some(10.0), None, None)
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
    // Transient themed toast over the photo for real errors and export results (~3 s auto-dismiss).
    if !s.chrome_hidden
        && let Some(toast) = toast_host(s)
    {
        preview = preview.child(toast);
    }
    preview = preview.children(photo_adjust::overlay(s));
    // Subtle corner activity indicator: a render running longer than SLOW_RENDER_MS, or an
    // open or export the user is waiting on.
    if s.has_preview
        && !s.chrome_hidden
        && (s.show_render_indicator || s.waiting_on_open_or_export())
    {
        let indicator = takes_presses(el())
            .key("render-indicator")
            .pin(None, Some(10.0), Some(10.0), None)
            .size(24.0, 24.0)
            .radius(12.0)
            .center()
            .fill(t.card.alpha(0.82))
            .border(1.0, t.card_border.alpha(0.7))
            .child(Loader::new().size(14.0).color(t.text).build(k))
            .a11y_hidden();
        preview = preview.child(indicator);
    }
    // Compact reset-zoom pill over the photo: 28 dp visual height & smaller text inside a ≥ 44 dp
    // touch target via transparent padding. Label reads `baked_zoom` so `view()` stays invariant.
    // It sits in the bottom-left corner, clear of the stack button in the bottom-right. The
    // Crop view frames its box (`crop_frame`) and has no view zoom to reset; the pill would
    // also cover one of the box's corner handles.
    if s.has_preview
        && !s.chrome_hidden
        && !matches!(crop_view(s), Some(CropView::Crop(_)))
        && (s.zoom.is_zoomed() || s.zoom_anim.is_some_and(|a| !a.to_fit))
        && !s.zoom_anim.is_some_and(|a| a.to_fit)
    {
        let reset_label = if baked_zoom.is_zoomed() {
            format!("{}% · Fit", baked_zoom.display_percent(s.frame_px))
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
            .pin(Some(2.0), None, None, Some(4.0))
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
            .on_press_tx(|s: &mut State, tx: &mut Tx| {
                s.animate_reset_zoom(tx);
            })
            .child(pill);
        preview = preview.child(reset_btn);
    }
    // A small inset gives the on-canvas handles at the image edge room to draw whole. The
    // photo opening has it too, so its place doesn't move once the photo shows.
    col()
        .key("preview-stage")
        .w_full()
        .grow(1.0)
        .min_h(0.0)
        .px(10.0)
        .frame_motion(stage_motion)
        .child(preview)
}
