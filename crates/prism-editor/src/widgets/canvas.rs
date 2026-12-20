use super::*;
use crate::crop_frame::{CORNER_HANDLES, CropOutline, CropShape, shown_shape, shown_value};
use crate::document::Progress;
use crate::geometry::{StagePt, StageRect, StageSize};
use prism_core::tool::Caller;
use rune::{FillRule, Path};

#[derive(Clone)]
struct Target {
    path: ParamPath,
    kind: TargetKind,
    default: ParamValue,
    value: ParamValue,
}

#[derive(Clone, Copy)]
enum TargetKind {
    Point,
    Rect,
    Crop { corners: [Pt; 4] },
}

#[derive(Clone, Debug, PartialEq)]
pub(crate) enum CanvasValue {
    Param(ParamValue),
    Crop(CropShape),
}

impl CanvasValue {
    fn shown(s: &State, id: InstanceId, target: &Target) -> Option<Self> {
        match target.kind {
            TargetKind::Crop { .. } => shown_shape(s, id).map(Self::Crop),
            _ => shown_value(s, id, &target.path).map(Self::Param),
        }
    }

    fn commit(self, s: &mut State, id: InstanceId, target: &Target) {
        match self {
            Self::Param(value) => {
                set_param_value(s, id, &target.path, value, Progress::Completed);
            }
            Self::Crop(shape) => crate::crop_frame::commit_shape(s, id, shape),
        }
    }
}

impl Target {
    fn handles(&self, frame: Rect, img: StageRect) -> Vec<(usize, Pt)> {
        match (&self.kind, &self.value) {
            (TargetKind::Point, ParamValue::Point(p)) => vec![(0, clamp_point(*p, frame))],
            (TargetKind::Rect, ParamValue::Rect(r)) => {
                let corners = CropOutline::of_rect(clamp_rect(*r, frame)).corners;
                corners.into_iter().enumerate().collect()
            }
            (TargetKind::Crop { corners }, _) => corners
                .map(|c| clamp_point(c, frame))
                .into_iter()
                .enumerate()
                .collect(),
            _ => Vec::new(),
        }
        .into_iter()
        .filter(|(_, p)| {
            frame.width() > 0.0
                && frame.height() > 0.0
                && !img.size.is_empty()
                && p.x.is_finite()
                && p.y.is_finite()
        })
        .collect()
    }
}

fn collect_targets(specs: &[ParamSpec], params: &Params, out: &mut Vec<Target>) {
    for spec in specs {
        if spec.hidden {
            continue;
        }
        let Some(v) = params.at(&prism_core::ParamPath::key(&spec.key)) else {
            continue;
        };
        collect_kind(&spec.kind, v, &ParamPath::key(&spec.key), out);
    }
}

fn collect_kind(kind: &ParamKind, value: &ParamValue, path: &ParamPath, out: &mut Vec<Target>) {
    match (kind, value) {
        (ParamKind::Point { .. }, ParamValue::Point(_)) => out.push(Target {
            path: path.clone(),
            kind: TargetKind::Point,
            default: kind.default_value(),
            value: value.clone(),
        }),
        (ParamKind::Rect { .. }, ParamValue::Rect(_)) => out.push(Target {
            path: path.clone(),
            kind: TargetKind::Rect,
            default: kind.default_value(),
            value: value.clone(),
        }),
        (ParamKind::Struct { fields }, ParamValue::Struct(map)) => {
            for field in fields {
                if field.hidden {
                    continue;
                }
                if let Some(fv) = map.get(&field.key) {
                    collect_kind(&field.kind, fv, &path.clone().field(&field.key), out);
                }
            }
        }
        (ParamKind::List { item, .. }, ParamValue::List(items)) => {
            for (i, iv) in items.iter().enumerate() {
                collect_kind(item, iv, &path.clone().index(i), out);
            }
        }
        _ => {}
    }
}

#[allow(clippy::too_many_arguments)]
pub(crate) fn on_canvas(
    s: &State,
    inst: &Instance,
    def: &Arc<ToolDef>,
    specs: &[ParamSpec],
    frame: Rect,
    aspect: crate::geometry::Aspect,
    lines: &LineLayer,
    hide_visuals: bool,
) -> Option<(El, El)> {
    let id = inst.id();
    let mut targets = Vec::new();
    collect_targets(specs, inst.params(), &mut targets);
    if targets.is_empty() {
        return None;
    }
    let aspect = aspect.or_square_unless_usable();
    let tool_ctx = Ctx::new(1.0, Size::new(1, 1), frame);
    let uncropped = match def.crop_controls() {
        Some(_) => s.hook_value(def, def.uncropped(Caller::Gesture, inst.params())),
        None => None,
    };
    let is_geom_crop =
        uncropped.is_some() && targets.iter().any(|t| matches!(t.kind, TargetKind::Rect));
    let display_frame = match &uncropped {
        Some(p) if is_geom_crop => s
            .hook_defined(
                def,
                def.callbacks.bounds(Caller::Gesture, p, &tool_ctx, frame),
            )?
            .unwrap_or(frame),
        _ => frame,
    };
    if is_geom_crop {
        let handles = s.hook_defined(
            def,
            def.callbacks
                .handles(Caller::Gesture, inst.params(), &tool_ctx),
        )?;
        let crop_rect = def.crop_controls().map(|c| &c.rect);
        for target in (targets.iter_mut()).filter(|t| Some(&t.path) == crop_rect) {
            let (TargetKind::Rect, ParamValue::Rect(rect)) = (target.kind, &target.value) else {
                continue;
            };
            let outline = (handles.as_deref())
                .and_then(CropOutline::of_handles)
                .unwrap_or_else(|| CropOutline::of_rect(clamp_rect(*rect, display_frame)));
            target.value = ParamValue::Rect(outline.bounds);
            target.kind = TargetKind::Crop {
                corners: outline.corners,
            };
        }
    }
    let drag_cb = (is_geom_crop && def.callbacks.defines(Hook::Drag)).then(|| def.clone());
    let draw = targets.clone();
    let drag_targets = targets;
    let mut visuals = el()
        .key(format!("on-canvas-vis-{}", id.number()))
        .absolute(0.0, 0.0)
        .w_full()
        .h_full()
        .transition(rune::Transition::none())
        .a11y_hidden();
    if !hide_visuals {
        let handles = target_handle_points(&draw, lines.img, display_frame);
        visuals = visuals.child(photo_lines(
            crate::widgets::keys::on_canvas_lines(id),
            lines,
            move |img, _, _| targets_shape(&draw, img, display_frame),
        ));
        for (i, at) in handles.into_iter().enumerate() {
            visuals = visuals.child(handle_el(
                format!("handle-{}-{i}", id.number()),
                at,
                &lines.counter,
            ));
        }
    }
    let input = el()
        .key(crate::widgets::keys::on_canvas(id))
        .absolute(0.0, 0.0)
        .w_full()
        .h_full()
        .touch_drags_at_once()
        .on_drag(move |s: &mut State, d: &mut Drag, tx| {
            let img = s
                .zoom()
                .image_rect(crate::geometry::StageSize::of_dragged(d), aspect);
            match d.phase {
                Phase::Down => {
                    let hits = handle_hits(&drag_targets, display_frame, img);
                    let Some(hit_idx) = nearest_hit(&hits, d.x, d.y) else {
                        if !is_geom_crop {
                            crate::handle_photo_drag(s, d, aspect, tx);
                            d.data = -1.0;
                            return;
                        }
                        s.end_photo_gesture(
                            crate::photo_gesture::PhotoGestureEnd::ItsDoubleTapAndTheViewsAnimation,
                        );
                        s.cancel_original_speculation();
                        s.hold_crop_tiles();
                        d.data = 0.0;
                        if let Some(hit) = crop_move_grab(&drag_targets, display_frame, d.x, d.y)
                            && let Some(start_val) =
                                CanvasValue::shown(s, id, &drag_targets[hit.target])
                        {
                            s.canvas_drag = Some(CanvasDrag {
                                instance: id,
                                target: hit.target,
                                comp: hit.comp,
                                start_val,
                                start_pt: hit.pt,
                                img,
                                slop: StagePt::ORIGIN,
                            });
                            d.data = PENDING_MOVE;
                        }
                        return;
                    };
                    s.end_photo_gesture(
                        crate::photo_gesture::PhotoGestureEnd::ItsDoubleTapAndTheViewsAnimation,
                    );
                    s.cancel_original_speculation();
                    if is_geom_crop {
                        s.hold_crop_tiles();
                    }
                    let hit = &hits[hit_idx];
                    let Some(target) = drag_targets.get(hit.target) else {
                        d.data = 0.0;
                        return;
                    };
                    if d.clicks >= 2 && !is_geom_crop {
                        s.canvas_drag = None;
                        set_param_value(
                            s,
                            id,
                            &target.path,
                            target.default.clone(),
                            Progress::Completed,
                        );
                        d.data = -2.0;
                        return;
                    }
                    let Some(start_val) = CanvasValue::shown(s, id, target) else {
                        d.data = 0.0;
                        return;
                    };
                    s.canvas_drag = Some(CanvasDrag {
                        instance: id,
                        target: hit.target,
                        comp: hit.comp,
                        start_val,
                        start_pt: hit.pt,
                        img,
                        slop: StagePt::ORIGIN,
                    });
                    d.data = (hit_idx + 1) as f32;
                }
                Phase::Move => {
                    if d.data == -2.0 {
                        return;
                    }
                    if d.data == PENDING_MOVE {
                        let slop_pt = s.slop_of_a_press_that_may_be_a_tap();
                        if let Some(cd) = &mut s.canvas_drag {
                            cd.slop = crate::photo_gesture::part_within_the_slop(
                                StagePt::travel_of_drag(d),
                                slop_pt,
                            );
                        }
                        let starts_move = !tx.drag_repeat()
                            && d.dx.hypot(d.dy) >= slop_pt
                            && s.canvas_drag.as_ref().is_some_and(|cd| {
                                let at = |p: Option<Pt>| {
                                    p.zip(drag_cb.as_ref()).and_then(|(p, cb)| {
                                        crop_dragged_to(s, id, cd, p, cb, &tool_ctx)
                                    })
                                };
                                let new =
                                    at(crop_drag_point(cd, cd.travel(d), display_frame, cd.img));
                                new.is_some() && new != at(Some(cd.start_pt))
                            });
                        if !starts_move {
                            return;
                        }
                        d.data = 1.0;
                    }
                    if d.data == -1.0 {
                        crate::handle_photo_drag(s, d, aspect, tx);
                        return;
                    }
                    if d.data <= 0.0 {
                        return;
                    }
                    let Some(cd) = s.canvas_drag.clone() else {
                        return;
                    };
                    if cd.instance != id {
                        s.canvas_drag = None;
                        s.session.view.crop.draft = None;
                        return;
                    }
                    let Some(target) = drag_targets.get(cd.target) else {
                        s.canvas_drag = None;
                        return;
                    };
                    let moved = CanvasValue::shown(s, id, target).as_ref() != Some(&cd.start_val);
                    if d.dx.hypot(d.dy) < DRAG_SLOP && !moved {
                        return;
                    }
                    let new = if matches!(target.kind, TargetKind::Crop { .. })
                        && let Some(cb) = &drag_cb
                    {
                        crop_drag_point(&cd, cd.travel(d), display_frame, cd.img)
                            .and_then(|p| crop_dragged_to(s, id, &cd, p, cb, &tool_ctx))
                    } else {
                        apply_handle_drag(&cd, cd.travel(d), display_frame, cd.img)
                    };
                    if let Some(new) = new
                        && CanvasValue::shown(s, id, target).as_ref() != Some(&new)
                    {
                        tx.instant();
                        match new {
                            CanvasValue::Crop(shape) => {
                                crate::crop_frame::set_crop_draft(s, id, shape);
                                if cd.comp == CROP_MOVE {
                                    crate::crop_frame::follow(s, id);
                                } else {
                                    crate::crop_frame::keep_on_stage(s, id);
                                }
                            }
                            CanvasValue::Param(value) => {
                                set_param_value(s, id, &target.path, value, Progress::GestureStep);
                            }
                        }
                    }
                }
                Phase::Up => {
                    if is_geom_crop {
                        s.release_crop_tiles();
                    }
                    if d.data == -2.0 {
                        d.data = 0.0;
                        return;
                    }
                    if d.data == PENDING_MOVE {
                        s.canvas_drag = None;
                        d.data = 0.0;
                        return;
                    }
                    if d.data == -1.0 {
                        crate::handle_photo_drag(s, d, aspect, tx);
                        d.data = 0.0;
                        return;
                    }
                    if d.data <= 0.0 {
                        d.data = 0.0;
                        return;
                    }
                    d.data = 0.0;
                    let Some(cd) = s.canvas_drag.take() else {
                        return;
                    };
                    if is_geom_crop && s.session.view.gesture_running() {
                        s.end_view_gesture();
                        tx.instant();
                    }
                    if cd.instance != id {
                        return;
                    }
                    let Some(target) = drag_targets.get(cd.target) else {
                        crate::crop_frame::commit_crop_draft(s);
                        return;
                    };
                    let moved = CanvasValue::shown(s, id, target).as_ref() != Some(&cd.start_val);
                    if d.cancelled() && is_geom_crop && s.session.view.crop.draft.is_some() {
                        crate::crop_frame::orphan_crop_draft(s, tx.clock().max(s.clock));
                        return;
                    }
                    let draft = (s.session.view.crop.draft.take())
                        .map(|(_, shape)| CanvasValue::Crop(shape));
                    if d.cancelled() {
                        if moved
                            && let Some(now) = draft.or_else(|| CanvasValue::shown(s, id, target))
                        {
                            now.commit(s, id, target);
                        }
                        return;
                    }
                    if d.dx.hypot(d.dy) < DRAG_SLOP && !moved {
                        return;
                    }
                    let (new, value_at_drag_start) =
                        if matches!(target.kind, TargetKind::Crop { .. })
                            && let Some(cb) = &drag_cb
                        {
                            let at = |p: Pt| crop_dragged_to(s, id, &cd, p, cb, &tool_ctx);
                            (
                                crop_drag_point(&cd, cd.travel(d), display_frame, cd.img)
                                    .and_then(at),
                                at(cd.start_pt),
                            )
                        } else {
                            (
                                apply_handle_drag(&cd, cd.travel(d), display_frame, cd.img),
                                Some(cd.start_val.clone()),
                            )
                        };
                    if let Some(new) = new.or(draft)
                        && (moved || Some(&new) != value_at_drag_start.as_ref())
                    {
                        new.commit(s, id, target);
                    }
                }
            }
        })
        .a11y_hidden();
    Some((visuals, input))
}

fn crop_drag_point(cd: &CanvasDrag, by: StagePt, frame: Rect, img: StageRect) -> Option<Pt> {
    if cd.comp == CROP_MOVE {
        drag_point(cd, StagePt::ORIGIN - by, frame, img)
    } else {
        drag_point(cd, by, frame, img)
    }
}

fn drag_point(cd: &CanvasDrag, by: StagePt, frame: Rect, img: StageRect) -> Option<Pt> {
    if img.size.is_empty() {
        return None;
    }
    Some(clamp_point(
        Pt::new(
            cd.start_pt.x + by.x / img.size.width * frame.width(),
            cd.start_pt.y + by.y / img.size.height * frame.height(),
        ),
        frame,
    ))
}

fn crop_dragged_to(
    s: &State,
    id: InstanceId,
    cd: &CanvasDrag,
    p: Pt,
    def: &ToolDef,
    tool_ctx: &Ctx,
) -> Option<CanvasValue> {
    let CanvasValue::Crop(start) = &cd.start_val else {
        return None;
    };
    let real_ctx = s
        .engine
        .get()
        .zip(s.session.doc.rec())
        .and_then(|(eng, rec)| eng.tool_ctx(Caller::Gesture, rec, id).ok());
    let tool_ctx = real_ctx.as_ref().unwrap_or(tool_ctx);
    let handle = CORNER_HANDLES.get(cd.comp).unwrap_or(&WHOLE_CROP_HANDLE);
    start
        .dragged(s, id, def, tool_ctx, handle, p)
        .map(CanvasValue::Crop)
}

fn apply_handle_drag(
    cd: &CanvasDrag,
    by: StagePt,
    frame: Rect,
    img: StageRect,
) -> Option<CanvasValue> {
    let p = drag_point(cd, by, frame, img)?;
    match cd.start_val.clone() {
        CanvasValue::Param(start) => {
            value_dragged_to(start, cd.comp, p, frame).map(CanvasValue::Param)
        }
        CanvasValue::Crop(start) => value_dragged_to(start.rect.clone(), cd.comp, p, frame)
            .map(|rect| CanvasValue::Crop(start.with_rect(rect))),
    }
}

fn value_dragged_to(start: ParamValue, comp: usize, p: Pt, frame: Rect) -> Option<ParamValue> {
    match start {
        ParamValue::Point(_) => Some(ParamValue::Point(p)),
        ParamValue::Rect(mut r) => {
            r = clamp_rect(r, frame);
            let (xc, yc) = match comp {
                0 => (0, 1),
                1 => (2, 1),
                2 => (2, 3),
                _ => (0, 3),
            };
            set_rect_comp(&mut r, xc, p.x);
            set_rect_comp(&mut r, yc, p.y);
            if r.min.x > r.max.x {
                std::mem::swap(&mut r.min.x, &mut r.max.x);
            }
            if r.min.y > r.max.y {
                std::mem::swap(&mut r.min.y, &mut r.max.y);
            }
            Some(ParamValue::Rect(r))
        }
        _ => None,
    }
}

fn set_rect_comp(r: &mut Rect, comp: usize, v: f32) {
    match comp {
        0 => r.min.x = v,
        1 => r.min.y = v,
        2 => r.max.x = v,
        _ => r.max.y = v,
    }
}

struct Hit {
    target: usize,
    comp: usize,
    pt: Pt,
    at: StagePt,
}

const CROP_MOVE: usize = CORNER_HANDLES.len();
const WHOLE_CROP_HANDLE: &str = "rect";

const PENDING_MOVE: f32 = -3.0;

fn crop_move_grab(targets: &[Target], frame: Rect, x: f32, y: f32) -> Option<Hit> {
    targets.iter().enumerate().find_map(|(i, t)| {
        let (TargetKind::Crop { .. }, ParamValue::Rect(r)) = (&t.kind, &t.value) else {
            return None;
        };
        Some(Hit {
            target: i,
            comp: CROP_MOVE,
            pt: clamp_rect(*r, frame).center(),
            at: StagePt::new(x, y),
        })
    })
}

fn handle_hits(targets: &[Target], frame: Rect, img: StageRect) -> Vec<Hit> {
    let mut hits = Vec::new();
    for (i, target) in targets.iter().enumerate() {
        for (comp, p) in target.handles(frame, img) {
            hits.push(Hit {
                target: i,
                comp,
                pt: p,
                at: image_to_local(p, frame, img),
            });
        }
    }
    hits
}

fn nearest_hit(hits: &[Hit], x: f32, y: f32) -> Option<usize> {
    hits.iter()
        .enumerate()
        .filter_map(|(idx, h)| {
            let d = ((h.at.x - x).powi(2) + (h.at.y - y).powi(2)).sqrt();
            (d <= HIT_R).then_some((idx, d))
        })
        .min_by(|a, b| a.1.total_cmp(&b.1))
        .map(|(idx, _)| idx)
}

const SHADE_OUTSIDE_THE_CROP: f32 = 0.55;

fn targets_shape(targets: &[Target], img: StageRect, frame: Rect) -> Shape {
    let mut s = Shape::new();
    for target in targets {
        if matches!(target.kind, TargetKind::Point) {
            continue;
        }
        let outline: Vec<[f32; 2]> = (target.handles(frame, img).into_iter())
            .map(|(_, at)| image_to_local(at, frame, img).to_array())
            .collect();
        if matches!(target.kind, TargetKind::Crop { .. }) {
            let photo = [
                [img.origin.x, img.origin.y],
                [img.right(), img.origin.y],
                [img.right(), img.bottom()],
                [img.origin.x, img.bottom()],
            ];
            let photo_around_the_crop = with_contour(with_contour(Path::new(), &photo), &outline);
            s = s.fill_path_with(
                &photo_around_the_crop,
                FillRule::EvenOdd,
                Color::BLACK.alpha(SHADE_OUTSIDE_THE_CROP),
            );
        }
        let closed = true;
        s = s.stroke_with(outline, closed, 1.0, LineCap::Round, Color::WHITE);
    }
    s
}

fn with_contour(path: Path, points: &[[f32; 2]]) -> Path {
    let Some((first, rest)) = points.split_first() else {
        return path;
    };
    (rest.iter()).fold(path.move_to(*first), |path, at| path.line_to(*at))
}

fn target_handle_points(targets: &[Target], img: StageRect, frame: Rect) -> Vec<StagePt> {
    targets
        .iter()
        .flat_map(|t| t.handles(frame, img))
        .map(|(_, p)| image_to_local(p, frame, img))
        .collect()
}

fn handle_dot(s: Shape, at: [f32; 2]) -> Shape {
    s.fill(disc(at, PHOTO_HANDLE_R + 1.0), Color::BLACK.alpha(0.5))
        .fill(disc(at, PHOTO_HANDLE_R), Color::WHITE)
        .fill(disc(at, PHOTO_HANDLE_R - 2.0), tok::accent(0, true))
}

#[derive(Clone)]
pub(crate) struct LineLayer {
    pub stage: StageSize,
    pub img: StageRect,
    pub rect: Live<[f32; 4]>,
    pub counter: Live<f32>,
}

impl LineLayer {
    #[cfg(test)]
    pub(crate) fn at_rest(stage: StageSize, img: StageRect) -> Self {
        Self {
            stage,
            img,
            rect: Live::new(StageRect::of_size(stage).to_xywh()),
            counter: Live::new(1.0),
        }
    }
}

pub(crate) fn photo_lines(
    key: String,
    lines: &LineLayer,
    build: impl Fn(StageRect, [f32; 2], f32) -> Shape + 'static,
) -> El {
    let (stage, img) = (lines.stage, lines.img);
    el().key(key)
        .absolute(0.0, 0.0)
        .w_full()
        .h_full()
        .live_rect(&lines.rect)
        .live_scale(&lines.counter)
        .shape_with(move |[w, h], dpr| {
            let f = if stage.width > 0.0 {
                w / stage.width
            } else {
                1.0
            };
            build(img.scaled(f), [w, h], dpr)
        })
        .transition(rune::Transition::none())
        .a11y_hidden()
}

pub(crate) fn handle_el(key: String, at: StagePt, counter: &Live<f32>) -> El {
    let r = PHOTO_HANDLE_R + 1.0;
    el().key(key)
        .absolute(at.x - r, at.y - r)
        .size(r * 2.0, r * 2.0)
        .live_scale(counter)
        .shape_with(move |_, _| handle_dot(Shape::new(), [r, r]))
        .transition(rune::Transition::none())
        .a11y_hidden()
}

fn clamp_point(p: Pt, frame: Rect) -> Pt {
    Pt::new(
        p.x.clamp(frame.min.x, frame.max.x),
        p.y.clamp(frame.min.y, frame.max.y),
    )
}

fn clamp_rect(r: Rect, frame: Rect) -> Rect {
    let a = clamp_point(r.min, frame);
    let b = clamp_point(r.max, frame);
    Rect::new(
        Pt::new(a.x.min(b.x), a.y.min(b.y)),
        Pt::new(a.x.max(b.x), a.y.max(b.y)),
    )
}

pub(crate) fn image_to_local(p: Pt, frame: Rect, img: StageRect) -> StagePt {
    if frame.width() <= 0.0 || frame.height() <= 0.0 {
        return img.origin;
    }
    StagePt::new(
        img.origin.x + (p.x - frame.min.x) / frame.width() * img.size.width,
        img.origin.y + (p.y - frame.min.y) / frame.height() * img.size.height,
    )
}

pub(crate) fn local_to_image(x: f32, y: f32, frame: Rect, img: StageRect) -> Pt {
    if img.size.is_empty() {
        return frame.min;
    }
    Pt::new(
        (frame.min.x + (x - img.origin.x) / img.size.width * frame.width())
            .clamp(frame.min.x, frame.max.x),
        (frame.min.y + (y - img.origin.y) / img.size.height * frame.height())
            .clamp(frame.min.y, frame.max.y),
    )
}
