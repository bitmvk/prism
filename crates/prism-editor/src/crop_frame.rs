//! The Crop & Rotate view's framing and gestures, Lightroom-mobile style: the view is zoomed
//! so the crop box fills the stage (less [`crate::CROP_FIT_INSET`]), and gestures act on the
//! crop, not the view. A one-finger drag slides the photo under the box (`widgets::on_canvas`
//! moves the crop the other way, see [`follow`]), a pinch zooms the photo under the box
//! (resizing the crop about the point under the fingers, [`pinch`]), and a handle drag resizes the box (the
//! view zooming out live while the box would leave the stage, [`keep_on_stage`]), after
//! which the view animates so the box fills the stage again ([`keep_framed`]). While a
//! gesture runs, and for a moment after it ends, the zoomed view shows tiles a level coarser;
//! the sharp ones render once it settles (`State::crop_settle`).
//!
//! As in darktable's darkroom (`crop.c`), the box is view state while a gesture runs: the
//! gesture moves only [`State::crop_draft`] and the view, so nothing renders and the photo
//! under the box holds still. The edit takes the box once, when the gesture ends
//! ([`commit_crop_draft`]): one undo step. Sliders (Straighten, Rotate 90°, the Geometry
//! tab) still edit on every tick.
//!
//! Constrain crop belongs to the Geometry tab. Here the view shows the photo at Scale 100 %
//! with the box framing the same picture as the edit ([`State::crop_view_params`]), and the
//! box goes anywhere in the frame, white corners included: a committed box takes Scale back
//! to 100 % and keeps the picture it framed. Leaving the view with white in the box switches
//! Constrain off ([`leave`]).
use crate::{
    CROP_FIT_INSET, CropView, GesturePhase, InstanceId, MagnifyEvent, ParamValue, Params, Pt,
    Quality, Rect, Seg, State, Tx, ZOOM_ANIM_SECS, ZoomAnim, crop_view, set_param_value,
};
use prism_core::edit::Instance;
use prism_core::tool::HandleShape;
use std::borrow::Cow;
use std::time::Duration;

impl State {
    /// Geometry instance `id`'s params as the crop view edits them
    /// ([`prism_tools::geometry_crop_view`]: Constrain crop's Scale taken out, the box shrunk
    /// to frame the same picture). The box a gesture drafts and commits lives here, so the
    /// commit's refit keeps the picture in the box. `None` if `id` is not a geometry
    /// instance.
    pub(crate) fn crop_view_params(&self, id: InstanceId) -> Option<Params> {
        let (eng, rec) = (self.engine.as_ref()?, self.rec.as_ref()?);
        let inst = self.find_instance(id)?;
        let ctx = self.tool_ctx_cached(eng, rec, inst, self.pending_place(id))?;
        prism_tools::geometry_crop_view(&inst.params, ctx.frame)
    }

    /// Instance `id` as the crop view draws it: a geometry instance in
    /// [`Self::crop_view_params`], with the box of a running crop gesture
    /// ([`State::crop_draft`]) in place of its crop rect.
    pub(crate) fn drawn_instance(&self, id: InstanceId) -> Option<Cow<'_, Instance>> {
        let inst = self.find_instance(id)?;
        let view = self.crop_view_params(id);
        let draft = self.crop_draft.as_ref().filter(|(d, _)| *d == id);
        if view.is_none() && draft.is_none() {
            return Some(Cow::Borrowed(inst));
        }
        let mut drawn = inst.clone();
        if let Some(view) = view {
            drawn.params = view;
        }
        if let Some((_, rect)) = draft
            && let Some(ParamValue::Struct(crop)) = drawn.params.0.get_mut("crop")
        {
            crop.insert("rect".into(), rect.clone());
        }
        Some(Cow::Owned(drawn))
    }
}

/// The value at `path` of instance `id` as the crop view shows and edits it: the crop rect
/// of [`State::drawn_instance`], any other value as stored ([`crate::current_value`]).
pub(crate) fn shown_value(s: &State, id: InstanceId, path: &[Seg]) -> Option<ParamValue> {
    if path == rect_path() {
        return s.drawn_instance(id)?.params.get_at("crop.rect").cloned();
    }
    crate::current_value(s, id, path).cloned()
}

/// The draft box of instance `id`'s running crop gesture, if `path` is its crop rect.
pub(crate) fn draft_value<'a>(s: &'a State, id: InstanceId, path: &[Seg]) -> Option<&'a ParamValue> {
    let (d, rect) = s.crop_draft.as_ref()?;
    (*d == id && path == rect_path()).then_some(rect)
}

/// A crop gesture moves the box of instance `id` to `rect`: view state only, see the module
/// docs.
pub(crate) fn set_crop_draft(s: &mut State, id: InstanceId, rect: ParamValue) {
    s.crop_draft = Some((id, rect));
}

/// Ends a crop gesture: the box it moved goes into the edit as one Final step. The box is in
/// [`State::crop_view_params`] (Scale 100 %), and so is the edit after it. False
/// when there was nothing to write: no draft, or one back where the box was (pinched in and
/// out again).
pub(crate) fn commit_crop_draft(s: &mut State) -> bool {
    s.crop_draft_orphan = None;
    let Some((id, rect)) = s.crop_draft.take() else {
        return false;
    };
    let shown = s.crop_view_params(id);
    let stored = shown.as_ref().and_then(|p| p.get_at("crop.rect"));
    // Equal up to float noise: a pinch clamped back to the frame recomputes its corners.
    let same = match (stored, &rect) {
        (Some(ParamValue::Rect(a)), ParamValue::Rect(b)) => {
            let close = |x: f32, y: f32| (x - y).abs() <= 1e-5 * x.abs().max(y.abs()).max(1.0);
            close(a.min.x, b.min.x)
                && close(a.min.y, b.min.y)
                && close(a.max.x, b.max.x)
                && close(a.max.y, b.max.y)
        }
        (stored, rect) => stored == Some(rect),
    };
    if same {
        return false;
    }
    set_param_value(s, id, &rect_path(), rect, Quality::Final);
    true
}

/// Leaving instance `id`'s crop view (another tab, tool or panel): with Constrain crop on and
/// white inside the box (Crop & Rotate ignores Constrain), Constrain switches off, so the
/// edit says what it shows, in the newest undo step (the crop's). Called from `poll` before
/// the view changes.
pub(crate) fn leave(s: &mut State, id: InstanceId) {
    commit_crop_draft(s);
    let (Some(eng), Some(rec)) = (s.engine.as_ref(), s.rec.as_ref()) else {
        return;
    };
    let Some(inst) = s.find_instance(id) else {
        return;
    };
    let Some(ctx) = s.tool_ctx_cached(eng, rec, inst, s.pending_place(id)) else {
        return;
    };
    if prism_tools::geometry_constrain(&inst.params)
        && !prism_tools::geometry_crop_covered(&inst.params, &ctx)
    {
        let path = [Seg::Key("geometry".into()), Seg::Key("constrain".into())];
        // Part of the crop that put white in the box: one undo takes both back.
        if !s.history.in_gesture() {
            s.history.join_last();
        }
        set_param_value(s, id, &path, ParamValue::Bool(false), Quality::Final);
    }
}

/// How long (seconds) the draft of a crop drag a second finger cancelled waits for the
/// pinch to take it over before `poll` commits it on its own.
pub(crate) const CROP_ORPHAN_SECS: f64 = 0.3;

/// A second finger cancelled the crop drag: its draft waits for the pinch, which takes it
/// over and commits it once at its end ([`pinch`]). Committing here would refit and render
/// mid-pinch, then commit again.
pub(crate) fn orphan_crop_draft(s: &mut State, clock: f64) {
    if s.crop_draft.is_some() {
        s.crop_draft_orphan = Some(clock);
    }
}

/// Commits a cancelled drag's draft that no pinch took over within [`CROP_ORPHAN_SECS`]
/// (the second finger lifted without moving). Called from `poll`; true when it did.
pub(crate) fn commit_orphaned_draft(s: &mut State, clock: f64, tx: &mut Tx) -> bool {
    let Some(at) = s.crop_draft_orphan else {
        return false;
    };
    if s.zoom_gesture_active || clock < at + CROP_ORPHAN_SECS {
        tx.wake_after(Duration::from_secs_f64((at + CROP_ORPHAN_SECS - clock).max(0.0)));
        return false;
    }
    commit_crop_draft(s);
    true
}

/// Geometry instance `id`'s effective crop box (the draft of a running gesture, if any) and
/// the uncropped frame it lives in (the frame the crop view shows), both in the tool's frame
/// units.
fn crop_box(s: &State, id: InstanceId) -> Option<(Rect, Rect)> {
    let (eng, rec) = (s.engine.as_ref()?, s.rec.as_ref()?);
    let inst = s.find_instance(id)?;
    let def = eng.registry().tool(&inst.tool)?;
    let ctx = s.tool_ctx_cached(eng, rec, inst, s.pending_place(id))?;
    let drawn = s.drawn_instance(id)?;
    let uncropped = prism_tools::geometry_uncropped(&drawn.params)?;
    let frame = def.callbacks.bounds.as_ref()?(&uncropped, &ctx, ctx.frame);
    let rect = def.callbacks.handles.as_ref()?(&drawn.params, &ctx)
        .into_iter()
        .find_map(|h| match h.shape {
            HandleShape::Rect(r) => Some(r),
            _ => None,
        })?;
    (frame.width() > 0.0 && frame.height() > 0.0).then_some((rect, frame))
}

/// The box as fractions `[u0, v0, u1, v1]` of the uncropped photo, and that photo's aspect.
fn box_uv(rect: Rect, frame: Rect) -> ([f32; 4], f32) {
    let (w, h) = (frame.width(), frame.height());
    (
        [
            (rect.min.x - frame.min.x) / w,
            (rect.min.y - frame.min.y) / h,
            (rect.max.x - frame.min.x) / w,
            (rect.max.y - frame.min.y) / h,
        ],
        w / h,
    )
}

/// The zoom and pan that show box `uv` of a photo of `aspect` as large as the stage allows
/// less the fit inset, centred (as far as the pan clamp lets it).
fn framed(s: &State, uv: [f32; 4], aspect: f32) -> (f32, [f32; 2]) {
    let stage = s.zoom.stage_size();
    let fit = s.zoom.fit_rect(stage[0], stage[1], aspect);
    let inset = s.zoom.inset_in(stage);
    let (bw, bh) = (fit[2] * (uv[2] - uv[0]), fit[3] * (uv[3] - uv[1]));
    if bw <= 0.0 || bh <= 0.0 {
        return (1.0, [0.0, 0.0]);
    }
    let z = ((stage[0] - 2.0 * inset) / bw)
        .min((stage[1] - 2.0 * inset) / bh)
        .clamp(1.0, s.zoom.max_zoom(s.frame_px).max(1.0));
    if z <= 1.001 {
        return (1.0, [0.0, 0.0]);
    }
    let (w, h) = (fit[2] * z, fit[3] * z);
    let centre = [(uv[0] + uv[2]) * 0.5, (uv[1] + uv[3]) * 0.5];
    let pan = [w * (0.5 - centre[0]), h * (0.5 - centre[1])];
    (z, s.zoom.clamp_pan(stage, w, h, pan))
}

/// Shows instance `id`'s crop box framed: at once, or animated from the current view.
fn frame_box(s: &mut State, id: InstanceId, animate: bool, tx: &mut Tx) -> bool {
    let Some((rect, frame)) = crop_box(s, id) else {
        return false;
    };
    let (uv, aspect) = box_uv(rect, frame);
    s.zoom.set_fit_inset(CROP_FIT_INSET);
    s.zoom.set_crop_pan(true);
    let (z, pan) = framed(s, uv, aspect);
    s.crop_framed = Some((id, uv, s.zoom.stage_size()));
    let from_pan = s.zoom.clamped_pan(aspect);
    if (z - s.zoom.zoom).abs() < 1e-4
        && (pan[0] - from_pan[0]).abs() < 0.25
        && (pan[1] - from_pan[1]).abs() < 0.25
    {
        return false;
    }
    if animate {
        s.zoom_anim = Some(ZoomAnim {
            start_clock: tx.clock().max(s.clock),
            duration: ZOOM_ANIM_SECS,
            from_zoom: s.zoom.zoom,
            to_zoom: z,
            from_pan,
            to_pan: pan,
            to_fit: z <= 1.001,
            free: false,
            anchor: None,
        });
        s.sync_zoom_live();
        if z > 1.001 {
            s.schedule_zoom_tiles(Quality::Final);
        }
        tx.wake_after(Duration::ZERO);
    } else {
        if z <= 1.001 {
            s.zoom.reset();
        } else {
            s.zoom.zoom = z;
            s.zoom.pan = pan;
        }
        s.sync_zoom_live();
    }
    tx.instant();
    true
}

/// Keeps the crop view framed on its box while no crop gesture runs: at once on entering
/// the crop view, before the uncropped base lands (the box is where the cropped photo
/// already shows, warped into place, so nothing jumps), and whenever the view is off the
/// framing after that (animated): the box changed, a resize ended, the stage changed size,
/// or anything else moved the view. During a geometry slider drag (Straighten under
/// Constrain shrinks the box every tick) the view follows at once, with no tiles: the
/// drag's base is warped, and the release renders. Called from `poll`; true when the view
/// changed.
pub(crate) fn keep_framed(s: &mut State, tx: &mut Tx) -> bool {
    let Some(CropView::Crop(id)) = crop_view(s) else {
        s.crop_framed = None;
        return false;
    };
    let entering = !s.crop_framed.is_some_and(|(at, _, _)| at == id);
    if (!entering && (s.base_crop_view != Some(CropView::Crop(id)) || s.stage_anim.is_some()))
        || s.canvas_drag.is_some()
        || s.zoom_gesture_active
        || s.zoom_anim.is_some()
    {
        return false;
    }
    let animate = !entering && s.geometry_drag.is_none();
    frame_box(s, id, animate, tx)
}

/// During a crop move (one finger, `widgets::on_canvas`): pans the view with the box so it
/// stays where it is on screen and the photo slides under it with the finger. The view
/// is a live GPU transform until the gesture ends.
pub(crate) fn follow(s: &mut State, id: InstanceId) {
    let Some((rect, frame)) = crop_box(s, id) else {
        return;
    };
    let (uv, aspect) = box_uv(rect, frame);
    let (z, pan) = framed(s, uv, aspect);
    s.begin_zoom_gesture();
    if z <= 1.001 {
        s.zoom.reset();
    } else {
        s.zoom.zoom = z;
        s.zoom.pan = pan;
    }
    s.sync_zoom_live();
    s.crop_framed = Some((id, uv, s.zoom.stage_size()));
}

/// During a corner or edge drag that grows the box: when the box would reach past the
/// stage less the fit inset at the current view, zooms the view out live to frame it, so
/// the dragged handle stays on screen. A box that still fits leaves the view alone.
pub(crate) fn keep_on_stage(s: &mut State, id: InstanceId) {
    let Some((rect, frame)) = crop_box(s, id) else {
        return;
    };
    let (uv, aspect) = box_uv(rect, frame);
    let stage = s.zoom.stage_size();
    let inset = s.zoom.inset_in(stage);
    let img = s.zoom.image_rect(stage[0], stage[1], aspect);
    let x = |u: f32| img[0] + u * img[2];
    let y = |v: f32| img[1] + v * img[3];
    let tol = 0.5;
    let fits = x(uv[0]) >= inset - tol
        && y(uv[1]) >= inset - tol
        && x(uv[2]) <= stage[0] - inset + tol
        && y(uv[3]) <= stage[1] - inset + tol;
    if !fits {
        follow(s, id);
    }
}

fn rect_path() -> [Seg; 2] {
    [Seg::Key("crop".into()), Seg::Key("rect".into())]
}

/// A pinch in the crop view zooms the photo under the crop box: the crop is resized about
/// the photo point under the fingers by the inverse of the pinch (spreading the fingers crops tighter), keeping
/// its aspect, inside the photo and at least 2 % of its short side, and the view follows
/// so the box keeps filling the stage. The ticks move the draft box only; the end commits
/// it ([`commit_crop_draft`]).
pub(crate) fn pinch(s: &mut State, id: InstanceId, e: MagnifyEvent, tx: &mut Tx) -> bool {
    // A pinch takes over from a one-finger crop drag that started it, and its draft.
    s.canvas_drag = None;
    s.crop_draft_orphan = None;
    let ended = e.wheel || matches!(e.phase, GesturePhase::Ended);
    let Some((r, frame)) = crop_box(s, id) else {
        if ended {
            commit_crop_draft(s);
            s.zoom_gesture_active = false;
        }
        return true;
    };
    let factor = (1.0 + e.delta).clamp(0.1, 10.0);
    let (w, h) = (r.width().max(1e-6), r.height().max(1e-6));
    let min_side = frame.width().min(frame.height()) * 0.02;
    let k = (1.0 / factor)
        .min(frame.width() / w)
        .min(frame.height() / h)
        .max(min_side / w.min(h));
    let (nw, nh) = (w * k, h * k);
    // About the photo point under the fingers (kept inside the box): the view frames the
    // box, so that point stays where it is on screen. Then back inside the frame.
    let f = pinch_point(s, [e.x, e.y], frame, r).unwrap_or_else(|| r.center());
    let (x0, y0) = (f.x + (r.min.x - f.x) * k, f.y + (r.min.y - f.y) * k);
    let x0 = x0.clamp(frame.min.x, (frame.max.x - nw).max(frame.min.x));
    let y0 = y0.clamp(frame.min.y, (frame.max.y - nh).max(frame.min.y));
    let next = Rect::new(Pt::new(x0, y0), Pt::new(x0 + nw, y0 + nh));
    // Sharp tiles wait until the pinch ends and the view has stayed untouched a moment.
    if ended {
        s.release_crop_tiles();
    } else {
        s.hold_crop_tiles();
    }
    // A change under float noise (the box already clamped to the full frame) is none.
    let tol = 1e-5 * frame.width().max(frame.height());
    let changed = (next.min.x - r.min.x).abs() > tol
        || (next.min.y - r.min.y).abs() > tol
        || (next.max.x - r.max.x).abs() > tol
        || (next.max.y - r.max.y).abs() > tol;
    if changed {
        set_crop_draft(s, id, ParamValue::Rect(next));
    }
    // The end commits only a box that changed (here or in a drag the pinch took over from):
    // pinching out at the full frame changes nothing, and must not re-render the whole photo.
    if ended {
        commit_crop_draft(s);
        s.zoom_gesture_active = false;
        frame_after_pinch(s, id, tx);
    } else {
        follow(s, id);
        tx.instant();
    }
    true
}

/// The photo point (frame units) under stage point `at` in the crop view, kept inside the
/// box `r`; `None` before the view has a size.
fn pinch_point(s: &State, at: [f32; 2], frame: Rect, r: Rect) -> Option<Pt> {
    let stage = s.zoom.stage_size();
    let img = s.zoom.image_rect(stage[0], stage[1], frame.width() / frame.height());
    if !(img[2] > 0.0 && img[3] > 0.0 && at[0].is_finite() && at[1].is_finite()) {
        return None;
    }
    let p = crate::widgets::local_to_image(at[0], at[1], frame, img);
    Some(Pt::new(p.x.clamp(r.min.x, r.max.x), p.y.clamp(r.min.y, r.max.y)))
}

/// Ends a pinch: the view takes the framed zoom at once; coarser tiles follow, and the sharp
/// ones once the crop view settles ([`State::crop_settle`]).
fn frame_after_pinch(s: &mut State, id: InstanceId, tx: &mut Tx) {
    frame_box(s, id, false, tx);
    tx.instant();
    if s.zoom.is_zoomed() {
        s.schedule_zoom_tiles(Quality::Final);
    } else {
        s.finish_unzoom();
    }
}

/// The zoom and pan that frame instance `id`'s crop box now (for tests).
#[cfg(test)]
pub(crate) fn framed_for(s: &State, id: InstanceId) -> Option<(f32, [f32; 2])> {
    let (rect, frame) = crop_box(s, id)?;
    let (uv, aspect) = box_uv(rect, frame);
    Some(framed(s, uv, aspect))
}
