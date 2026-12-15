use crate::document::Progress;
use crate::geometry::StagePt;
use crate::geometry::UvRect;
use crate::session::view::{CroppingInputs, How, ViewTransform};
use crate::{
    CropView, GesturePhase, InstanceId, MagnifyEvent, ParamValue, Params, Pt, Rect, State, Tx,
    ZOOM_ANIM_SECS, ZoomAnim, crop_view, set_param_value,
};
use prism_core::edit::Instance;
use prism_core::params::ParamPath;
use prism_core::tool::Caller;
use prism_core::tool::{HandleShape, ToolDef, ToolId};
use std::borrow::Cow;
use std::time::Duration;

impl State {
    pub(crate) fn cropping_tool(&self, id: InstanceId) -> Option<&ToolDef> {
        let def = self
            .engine
            .get()?
            .registry()
            .tool(self.find_instance(id)?.tool())?;
        def.crop_controls().is_some().then_some(def)
    }

    pub(crate) fn crop_view_params(&self, id: InstanceId) -> Option<Params> {
        self.cropping_outcome(id).flatten()
    }

    pub(crate) fn crop_view_can_be_drawn(&self, id: InstanceId) -> bool {
        self.cropping_outcome(id).is_some()
    }

    fn cropping_outcome(&self, id: InstanceId) -> Option<Option<Params>> {
        let engine_epoch = self.engine.with_epoch().map(|at| at.epoch);
        let inputs = CroppingInputs {
            content: self.session.doc.content_version(),
            instance: id,
            engine_epoch,
        };
        self.session.view.cropping.for_inputs(inputs, || {
            self.session.doc.rec()?;
            let inst = self.find_instance(id)?;
            let def = self.cropping_tool(id)?;
            let ctx = self.tool_ctx_cached(inst)?;
            self.hook_defined(def, def.cropping(Caller::Gesture, inst.params(), &ctx))
        })
    }

    pub(crate) fn drawn_instance(&self, id: InstanceId) -> Option<Cow<'_, Instance>> {
        let inst = self.find_instance(id)?;
        let view = self.crop_view_params(id);
        let draft = self
            .session
            .view
            .crop
            .draft
            .as_ref()
            .filter(|(d, _)| *d == id);
        if view.is_none() && draft.is_none() {
            return Some(Cow::Borrowed(inst));
        }
        let mut drawn = view.unwrap_or_else(|| inst.params().clone());
        if let Some((_, rect)) = draft {
            write_crop_rect(self, inst.tool(), &mut drawn, rect.clone());
        }
        let def = self.engine.get()?.registry().tool(inst.tool())?;
        Some(Cow::Owned(inst.with_params(def, drawn).ok()?))
    }
}

pub(crate) fn write_crop_rect(
    s: &State,
    tool: &ToolId,
    params: &mut Params,
    rect: ParamValue,
) -> Option<()> {
    let def = s.engine.get()?.registry().tool(tool)?;
    let path = &def.crop_controls()?.rect;
    def.params.write_computed_value(params, path, rect).ok()
}

pub(crate) fn shown_value(s: &State, id: InstanceId, path: &ParamPath) -> Option<ParamValue> {
    if rect_path(s, id).as_ref() == Some(path) {
        return s.drawn_instance(id)?.params().at(path).cloned();
    }
    crate::current_value(s, id, path).cloned()
}

pub(crate) fn draft_value<'a>(
    s: &'a State,
    id: InstanceId,
    path: &ParamPath,
) -> Option<&'a ParamValue> {
    let (d, rect) = s.session.view.crop.draft.as_ref()?;
    (*d == id && rect_path(s, id).as_ref() == Some(path)).then_some(rect)
}

pub(crate) fn set_crop_draft(s: &mut State, id: InstanceId, rect: ParamValue) {
    s.session.view.crop.draft = Some((id, rect));
}

pub(crate) fn commit_crop_draft(s: &mut State) -> bool {
    s.session.view.crop.draft_orphaned_secs = None;
    let Some((id, rect)) = s.session.view.crop.draft.take() else {
        return false;
    };
    let Some(path) = rect_path(s, id) else {
        return false;
    };
    let shown = s.crop_view_params(id);
    let stored = shown.as_ref().and_then(|p| p.at(&path));
    let unchanged = match (stored, &rect) {
        (Some(ParamValue::Rect(a)), ParamValue::Rect(b)) => rects_equal_up_to_float_noise(a, b),
        (stored, rect) => stored == Some(rect),
    };
    if unchanged {
        return false;
    }
    set_param_value(s, id, &path, rect, Progress::Completed);
    true
}

fn rects_equal_up_to_float_noise(a: &Rect, b: &Rect) -> bool {
    let close = |x: f32, y: f32| (x - y).abs() <= 1e-5 * x.abs().max(y.abs()).max(1.0);
    close(a.min.x, b.min.x)
        && close(a.min.y, b.min.y)
        && close(a.max.x, b.max.x)
        && close(a.max.y, b.max.y)
}

const MIN_CROP_SIDE_OF_FRAME_SHORT_SIDE: f32 = 0.02;

pub(crate) fn leave(s: &mut State, id: InstanceId) {
    commit_crop_draft(s);
    let Some(inst) = s.find_instance(id) else {
        return;
    };
    let Some(def) = s.cropping_tool(id) else {
        return;
    };
    let Some(ctx) = s.tool_ctx_cached(inst) else {
        return;
    };
    let Some(writes) = s.hook_value(def, def.cropped(Caller::Gesture, inst.params(), &ctx)) else {
        return;
    };
    if writes.is_empty() {
        return;
    }
    if !s.session.doc.history().in_gesture() {
        s.session.doc.history_mut().join_last();
    }
    for (path, value) in writes.iter() {
        set_param_value(s, id, path, value.clone(), Progress::Completed);
    }
}

pub(crate) const CROP_ORPHAN_SECS: f64 = 0.3;

pub(crate) fn orphan_crop_draft(s: &mut State, clock: f64) {
    if s.session.view.crop.draft.is_some() {
        s.session.view.crop.draft_orphaned_secs = Some(clock);
    }
}

pub(crate) fn commit_orphaned_draft(s: &mut State, clock: f64, tx: &mut Tx) -> bool {
    let Some(at) = s.session.view.crop.draft_orphaned_secs else {
        return false;
    };
    if s.session.view.gesture_running() || clock < at + CROP_ORPHAN_SECS {
        tx.wake_after(Duration::from_secs_f64(
            (at + CROP_ORPHAN_SECS - clock).max(0.0),
        ));
        return false;
    }
    commit_crop_draft(s);
    true
}

fn crop_box(s: &State, id: InstanceId) -> Option<(Rect, Rect)> {
    let inst = s.find_instance(id)?;
    let def = s.cropping_tool(id)?;
    let ctx = s.tool_ctx_cached(inst)?;
    let drawn = s.drawn_instance(id)?;
    let uncropped = s.hook_value(def, def.uncropped(Caller::Gesture, drawn.params()))?;
    let frame = s.hook_value(
        def,
        def.callbacks
            .bounds(Caller::Gesture, &uncropped, &ctx, ctx.frame),
    )?;
    let rect = s
        .hook_value(
            def,
            def.callbacks.handles(Caller::Gesture, drawn.params(), &ctx),
        )?
        .into_iter()
        .find_map(|h| match h.shape {
            HandleShape::Rect(r) => Some(r),
            _ => None,
        })?;
    (frame.width() > 0.0 && frame.height() > 0.0).then_some((rect, frame))
}

fn box_uv(rect: Rect, frame: Rect) -> (UvRect, crate::geometry::Aspect) {
    let (w, h) = (frame.width(), frame.height());
    (
        UvRect::new(
            (rect.min.x - frame.min.x) / w,
            (rect.min.y - frame.min.y) / h,
            (rect.max.x - frame.min.x) / w,
            (rect.max.y - frame.min.y) / h,
        ),
        crate::geometry::Aspect::width_per_height(w, h),
    )
}

pub(crate) fn crop_uv(s: &State, id: InstanceId) -> Option<UvRect> {
    let (rect, frame) = crop_box(s, id)?;
    Some(box_uv(rect, frame).0)
}

fn framed(
    s: &State,
    uv: crate::geometry::UvRect,
    aspect: crate::geometry::Aspect,
) -> (f32, StagePt) {
    let stage = s.zoom().stage_size();
    let fit = s.zoom().fit_rect(stage, aspect);
    let inset = s.zoom().inset_in(stage);
    let (bw, bh) = (
        fit.size.width * (uv.u1 - uv.u0),
        fit.size.height * (uv.v1 - uv.v0),
    );
    if bw <= 0.0 || bh <= 0.0 {
        return (1.0, StagePt::ORIGIN);
    }
    let z = ((stage.width - 2.0 * inset) / bw)
        .min((stage.height - 2.0 * inset) / bh)
        .clamp(1.0, s.zoom().max_zoom(s.session.shown.frame_px).max(1.0));
    if z <= 1.001 {
        return (1.0, StagePt::ORIGIN);
    }
    let (w, h) = (fit.size.width * z, fit.size.height * z);
    let centre = [(uv.u0 + uv.u1) * 0.5, (uv.v0 + uv.v1) * 0.5];
    let pan = StagePt::new(w * (0.5 - centre[0]), h * (0.5 - centre[1]));
    (
        z,
        s.zoom()
            .clamp_pan(stage, crate::geometry::StageSize::new(w, h), pan),
    )
}

fn frame_box(s: &mut State, id: InstanceId, animate: bool, tx: &mut Tx) -> bool {
    let Some((rect, frame)) = crop_box(s, id) else {
        return false;
    };
    let (uv, aspect) = box_uv(rect, frame);
    let (z, pan) = framed(s, uv, aspect);
    s.session.view.crop.framed = Some((id, uv, s.zoom().stage_size()));
    let from_pan = s.zoom().clamped_pan(aspect);
    if (z - s.zoom().zoom).abs() < 1e-4
        && (pan.x - from_pan.x).abs() < 0.25
        && (pan.y - from_pan.y).abs() < 0.25
    {
        return false;
    }
    if animate {
        s.animate_view(ZoomAnim {
            start_clock: tx.clock().max(s.clock),
            duration: ZOOM_ANIM_SECS,
            from_zoom: s.zoom().zoom,
            to_zoom: z,
            from_pan,
            to_pan: pan,
            to_fit: z <= 1.001,
            free: false,
            anchor: None,
        });
        tx.wake_after(Duration::ZERO);
    } else {
        let framed = match z <= 1.001 {
            true => ViewTransform::FIT,
            false => ViewTransform { zoom: z, pan },
        };
        s.set_view(framed, s.view_how_now());
    }
    tx.instant();
    true
}

pub(crate) fn keep_framed(s: &mut State, tx: &mut Tx) -> bool {
    let Some(CropView::Crop(id)) = crop_view(s) else {
        s.session.view.crop.framed = None;
        return false;
    };
    let entering = !s
        .session
        .view
        .crop
        .framed
        .is_some_and(|(at, _, _)| at == id);
    if (!entering
        && (s.session.shown.fit.crop_view() != Some(CropView::Crop(id))
            || s.session.stage.anim.is_some()))
        || s.canvas_drag.is_some()
        || s.session.view.gesture_running()
        || s.session.view.animation().is_some()
    {
        return false;
    }
    let animate = !entering && s.session.drags.geometry.is_none();
    frame_box(s, id, animate, tx)
}

pub(crate) fn follow(s: &mut State, id: InstanceId) {
    let Some((rect, frame)) = crop_box(s, id) else {
        return;
    };
    let (uv, aspect) = box_uv(rect, frame);
    let (z, pan) = framed(s, uv, aspect);
    s.begin_zoom_gesture();
    let framed = match z <= 1.001 {
        true => ViewTransform::FIT,
        false => ViewTransform { zoom: z, pan },
    };
    s.set_view(framed, How::GestureStep);
    s.session.view.crop.framed = Some((id, uv, s.zoom().stage_size()));
}

pub(crate) fn keep_on_stage(s: &mut State, id: InstanceId) {
    let Some((rect, frame)) = crop_box(s, id) else {
        return;
    };
    let (uv, aspect) = box_uv(rect, frame);
    let stage = s.zoom().stage_size();
    let inset = s.zoom().inset_in(stage);
    let img = s.zoom().image_rect(stage, aspect);
    let x = |u: f32| img.origin.x + u * img.size.width;
    let y = |v: f32| img.origin.y + v * img.size.height;
    let tol = 0.5;
    let fits = x(uv.u0) >= inset - tol
        && y(uv.v0) >= inset - tol
        && x(uv.u1) <= stage.width - inset + tol
        && y(uv.v1) <= stage.height - inset + tol;
    if !fits {
        follow(s, id);
    }
}

fn rect_path(s: &State, id: InstanceId) -> Option<ParamPath> {
    Some(s.cropping_tool(id)?.crop_controls()?.rect.clone())
}

pub(crate) fn pinch(s: &mut State, id: InstanceId, e: MagnifyEvent, tx: &mut Tx) -> bool {
    s.canvas_drag = None;
    s.session.view.crop.draft_orphaned_secs = None;
    let ended = e.wheel || matches!(e.phase, GesturePhase::Ended);
    let Some((r, frame)) = crop_box(s, id) else {
        if ended {
            commit_crop_draft(s);
            s.end_view_gesture();
        }
        return true;
    };
    let factor = (1.0 + e.delta).clamp(0.1, 10.0);
    let (w, h) = (r.width().max(1e-6), r.height().max(1e-6));
    let min_side = frame.width().min(frame.height()) * MIN_CROP_SIDE_OF_FRAME_SHORT_SIDE;
    let k = (1.0 / factor)
        .min(frame.width() / w)
        .min(frame.height() / h)
        .max(min_side / w.min(h));
    let (nw, nh) = (w * k, h * k);
    let f = pinch_point(s, StagePt::new(e.x, e.y), frame, r).unwrap_or_else(|| r.center());
    let (x0, y0) = (f.x + (r.min.x - f.x) * k, f.y + (r.min.y - f.y) * k);
    let x0 = x0.clamp(frame.min.x, (frame.max.x - nw).max(frame.min.x));
    let y0 = y0.clamp(frame.min.y, (frame.max.y - nh).max(frame.min.y));
    let next = Rect::new(Pt::new(x0, y0), Pt::new(x0 + nw, y0 + nh));
    if ended {
        s.release_crop_tiles();
    } else {
        s.hold_crop_tiles();
    }
    let float_noise = 1e-5 * frame.width().max(frame.height());
    let changed = (next.min.x - r.min.x).abs() > float_noise
        || (next.min.y - r.min.y).abs() > float_noise
        || (next.max.x - r.max.x).abs() > float_noise
        || (next.max.y - r.max.y).abs() > float_noise;
    if changed {
        set_crop_draft(s, id, ParamValue::Rect(next));
    }
    if ended {
        commit_crop_draft(s);
        s.end_view_gesture();
        frame_after_pinch(s, id, tx);
    } else {
        follow(s, id);
        tx.instant();
    }
    true
}

fn pinch_point(s: &State, at: StagePt, frame: Rect, r: Rect) -> Option<Pt> {
    let stage = s.zoom().stage_size();
    let img = s.zoom().image_rect(
        stage,
        crate::geometry::Aspect::width_per_height(frame.width(), frame.height()),
    );
    if img.size.is_empty() || !(at.x.is_finite() && at.y.is_finite()) {
        return None;
    }
    let p = crate::widgets::local_to_image(at.x, at.y, frame, img);
    Some(Pt::new(
        p.x.clamp(r.min.x, r.max.x),
        p.y.clamp(r.min.y, r.max.y),
    ))
}

fn frame_after_pinch(s: &mut State, id: InstanceId, tx: &mut Tx) {
    frame_box(s, id, false, tx);
    tx.instant();
    s.come_to_rest();
}

#[cfg(test)]
pub(crate) fn framed_for(s: &State, id: InstanceId) -> Option<(f32, StagePt)> {
    let (rect, frame) = crop_box(s, id)?;
    let (uv, aspect) = box_uv(rect, frame);
    Some(framed(s, uv, aspect))
}
