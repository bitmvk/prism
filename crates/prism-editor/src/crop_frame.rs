use crate::document::Progress;
use crate::geometry::{ConvexUvQuad, StagePt, UvPt, UvRect};
use crate::session::view::{CropDraft, CroppingInputs, How, ViewTransform};
use crate::{
    CropView, GesturePhase, InstanceId, MagnifyEvent, ParamValue, Params, Pt, Rect, State, Tx,
    ZOOM_ANIM_SECS, ZoomAnim, choose, crop_view, set_param_value, writes_that_change,
};
use prism_core::edit::Instance;
use prism_core::params::ParamPath;
use prism_core::tool::{Caller, Ctx};
use prism_core::tool::{CropControls, Handle, HandleShape, ToolDef};
use std::borrow::Cow;
use std::time::Duration;

#[derive(Clone, Debug, PartialEq)]
pub(crate) struct CropShape {
    pub(crate) rect: ParamValue,
    corners: Option<ParamValue>,
}

impl CropShape {
    fn of(params: &Params, controls: &CropControls) -> Option<Self> {
        Some(Self {
            rect: params.at(&controls.rect)?.clone(),
            corners: corners_path(controls).and_then(|path| params.at(path).cloned()),
        })
    }

    pub(crate) fn with_rect(self, rect: ParamValue) -> Self {
        Self { rect, ..self }
    }

    fn at(&self, controls: &CropControls, path: &ParamPath) -> Option<&ParamValue> {
        if *path == controls.rect {
            return Some(&self.rect);
        }
        self.corners
            .as_ref()
            .filter(|_| corners_path(controls) == Some(path))
    }

    fn into_choices(self, controls: &CropControls) -> Vec<(ParamPath, ParamValue)> {
        let corners = corners_path(controls).cloned().zip(self.corners);
        [(controls.rect.clone(), self.rect)]
            .into_iter()
            .chain(corners)
            .collect()
    }

    pub(crate) fn write_to(&self, def: &ToolDef, params: &mut Params) -> Option<()> {
        for (path, value) in self.clone().into_choices(def.crop_controls()?) {
            def.params.write_computed_value(params, &path, value).ok()?;
        }
        Some(())
    }

    pub(crate) fn dragged(
        &self,
        s: &State,
        id: InstanceId,
        def: &ToolDef,
        ctx: &Ctx,
        handle: &str,
        to: Pt,
    ) -> Option<Self> {
        let mut params = s.crop_view_params(id)?;
        self.write_to(def, &mut params)?;
        s.hook_value(def, def.drag(Caller::Gesture, &mut params, ctx, handle, to))?;
        Self::of(&params, def.crop_controls()?)
    }
}

fn corners_path(controls: &CropControls) -> Option<&ParamPath> {
    controls.perspective.as_ref().map(|p| &p.corners)
}

pub(crate) const CORNER_HANDLES: [&str; 4] = ["tl", "tr", "br", "bl"];

#[derive(Clone, Copy, Debug, PartialEq)]
pub(crate) struct CropOutline {
    pub(crate) bounds: Rect,
    pub(crate) corners: [Pt; 4],
}

impl CropOutline {
    pub(crate) fn of_rect(bounds: Rect) -> Self {
        Self {
            bounds,
            corners: [
                bounds.min,
                Pt::new(bounds.max.x, bounds.min.y),
                bounds.max,
                Pt::new(bounds.min.x, bounds.max.y),
            ],
        }
    }

    pub(crate) fn of_handles(handles: &[Handle]) -> Option<Self> {
        let mut outline = handles.iter().find_map(|h| match h.shape {
            HandleShape::Rect(bounds) => Some(Self::of_rect(bounds)),
            _ => None,
        })?;
        for (corner, name) in outline.corners.iter_mut().zip(CORNER_HANDLES) {
            if let Some(handle) = handles.iter().find(|h| h.id == name) {
                *corner = handle.at;
            }
        }
        Some(outline)
    }
}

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
            .filter(|draft| draft.instance == id);
        if view.is_none() && draft.is_none() {
            return Some(Cow::Borrowed(inst));
        }
        let mut drawn = view.unwrap_or_else(|| inst.params().clone());
        let def = self.engine.get()?.registry().tool(inst.tool())?;
        if let Some(draft) = draft {
            draft.shape.write_to(def, &mut drawn);
        }
        Some(Cow::Owned(inst.with_params(def, drawn).ok()?))
    }
}

pub(crate) fn shown_value(s: &State, id: InstanceId, path: &ParamPath) -> Option<ParamValue> {
    if crop_controls(s, id).is_some_and(|c| c.rect == *path) {
        return s.drawn_instance(id)?.params().at(path).cloned();
    }
    crate::current_value(s, id, path).cloned()
}

pub(crate) fn draft_value<'a>(
    s: &'a State,
    id: InstanceId,
    path: &ParamPath,
) -> Option<&'a ParamValue> {
    let draft = (s.session.view.crop.draft.as_ref()).filter(|draft| draft.instance == id)?;
    draft.shape.at(crop_controls(s, id)?, path)
}

pub(crate) fn shown_shape(s: &State, id: InstanceId) -> Option<CropShape> {
    CropShape::of(s.drawn_instance(id)?.params(), crop_controls(s, id)?)
}

pub(crate) fn set_crop_draft(s: &mut State, id: InstanceId, shape: CropShape) {
    s.session.view.crop.draft = Some(CropDraft {
        instance: id,
        shape,
        orphaned_at_secs: None,
    });
}

pub(crate) fn commit_shape(s: &mut State, id: InstanceId, shape: CropShape) {
    let Some(controls) = crop_controls(s, id) else {
        return;
    };
    let stored = (s.find_instance(id)).and_then(|inst| CropShape::of(inst.params(), controls));
    if stored.is_some_and(|stored| stored.corners == shape.corners) {
        let rect_path = controls.rect.clone();
        set_param_value(s, id, &rect_path, shape.rect, Progress::Completed);
    } else {
        let choices = shape.into_choices(controls);
        choose(s, id, choices, Progress::Completed);
    }
}

pub(crate) fn commit_crop_draft(s: &mut State) -> bool {
    let Some(CropDraft {
        instance: id,
        shape,
        ..
    }) = s.session.view.crop.draft.take()
    else {
        return false;
    };
    let Some(controls) = crop_controls(s, id) else {
        return false;
    };
    let before_the_draft = s
        .crop_view_params(id)
        .and_then(|p| CropShape::of(&p, controls));
    let unchanged = before_the_draft.is_some_and(|before| {
        let same_rect = match (&before.rect, &shape.rect) {
            (ParamValue::Rect(a), ParamValue::Rect(b)) => rects_equal_up_to_float_noise(a, b),
            (before, rect) => before == rect,
        };
        same_rect && before.corners == shape.corners
    });
    if unchanged {
        return false;
    }
    commit_shape(s, id, shape);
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
    let changes = writes_that_change(s, id, writes);
    if changes.is_empty() {
        return;
    }
    if !s.session.doc.history().in_gesture() {
        s.session.doc.history_mut().join_last();
    }
    choose(s, id, changes, Progress::Completed);
}

pub(crate) const CROP_ORPHAN_SECS: f64 = 0.3;

pub(crate) fn commit_orphaned_draft(s: &mut State, clock: f64, tx: &mut Tx) -> bool {
    let draft = s.session.view.crop.draft.as_ref();
    let Some(orphaned_at) = draft.and_then(|draft| draft.orphaned_at_secs) else {
        return false;
    };
    let secs_left = orphaned_at + CROP_ORPHAN_SECS - clock;
    if secs_left > 0.0 {
        tx.wake_after(Duration::from_secs_f64(secs_left));
        return false;
    }
    if s.session.view.gesture_running() {
        return false;
    }
    commit_crop_draft(s);
    true
}

fn crop_outline(s: &State, id: InstanceId) -> Option<(CropOutline, Rect)> {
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
    let outline = CropOutline::of_handles(&s.hook_value(
        def,
        def.callbacks.handles(Caller::Gesture, drawn.params(), &ctx),
    )?)?;
    (frame.width() > 0.0 && frame.height() > 0.0).then_some((outline, frame))
}

fn crop_box(s: &State, id: InstanceId) -> Option<(Rect, Rect)> {
    let (outline, frame) = crop_outline(s, id)?;
    Some((outline.bounds, frame))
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

pub(crate) fn framed_by_the_crop(
    s: &State,
    id: InstanceId,
) -> Option<(ConvexUvQuad, crate::geometry::Aspect)> {
    let (outline, frame) = crop_outline(s, id)?;
    let corners = outline.corners.map(|at| {
        UvPt::new(
            (at.x - frame.min.x) / frame.width(),
            (at.y - frame.min.y) / frame.height(),
        )
    });
    let def = s.cropping_tool(id)?;
    let ctx = s.tool_ctx_cached(s.find_instance(id)?)?;
    let output = s.hook_value(
        def,
        def.callbacks.bounds(
            Caller::Gesture,
            s.drawn_instance(id)?.params(),
            &ctx,
            ctx.frame,
        ),
    )?;
    let aspect = crate::geometry::Aspect::width_per_height(output.width(), output.height());
    Some((
        ConvexUvQuad::of_corners(corners),
        aspect.or_square_unless_usable(),
    ))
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

fn crop_controls(s: &State, id: InstanceId) -> Option<&CropControls> {
    s.cropping_tool(id)?.crop_controls()
}

pub(crate) fn pinch(s: &mut State, id: InstanceId, e: MagnifyEvent, tx: &mut Tx) -> bool {
    s.canvas_drag = None;
    if let Some(draft) = &mut s.session.view.crop.draft {
        draft.orphaned_at_secs = None;
    }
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
    if changed && let Some(shown) = shown_shape(s, id) {
        set_crop_draft(s, id, shown.with_rect(ParamValue::Rect(next)));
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
