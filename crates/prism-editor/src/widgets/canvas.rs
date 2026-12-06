//! On-canvas handles: draggable Point/Rect handles and crop boxes over the photo, the stage's\n//! overlay geometry and its on-photo lines.

use super::*;
use crate::crop_frame::shown_value;

// ── on-canvas handles ───────────────────────────────────────────────

/// Dragged position parameters of the selected tool, drawn over the preview image. Point
/// params get one handle; Rect params get an outline and four corner handles.
#[derive(Clone)]
struct Target {
    path: Vec<Seg>,
    kind: TargetKind,
    default: ParamValue,
    value: ParamValue,
}

#[derive(Clone, Copy)]
enum TargetKind {
    Point,
    Rect,
}

impl Target {
    fn handles(&self, frame: Rect, img: [f32; 4]) -> Vec<(usize, Pt)> {
        match (&self.kind, &self.value) {
            (TargetKind::Point, ParamValue::Point(p)) => vec![(0, clamp_point(*p, frame))],
            (TargetKind::Rect, ParamValue::Rect(r)) => {
                let r = clamp_rect(*r, frame);
                vec![
                    (0, r.min),
                    (1, Pt::new(r.max.x, r.min.y)),
                    (2, r.max),
                    (3, Pt::new(r.min.x, r.max.y)),
                ]
            }
            _ => Vec::new(),
        }
        .into_iter()
        .filter(|(_, p)| {
            frame.width() > 0.0
                && frame.height() > 0.0
                && img[2] > 0.0
                && img[3] > 0.0
                && p.x.is_finite()
                && p.y.is_finite()
        })
        .collect()
    }
}

fn collect_targets(specs: &[ParamSpec], params: &Params, base: &[Seg], out: &mut Vec<Target>) {
    for spec in specs {
        if spec.hidden {
            continue;
        }
        let Some(v) = params.value(&spec.key) else {
            continue;
        };
        let mut path = base.to_vec();
        path.push(Seg::Key(spec.key.clone()));
        collect_kind(&spec.kind, v, &path, out);
    }
}

fn collect_kind(kind: &ParamKind, value: &ParamValue, path: &[Seg], out: &mut Vec<Target>) {
    match (kind, value) {
        (ParamKind::Point { .. }, ParamValue::Point(_)) => out.push(Target {
            path: path.to_vec(),
            kind: TargetKind::Point,
            default: kind.default_value(),
            value: value.clone(),
        }),
        (ParamKind::Rect { .. }, ParamValue::Rect(_)) => out.push(Target {
            path: path.to_vec(),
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
                    let mut p = path.to_vec();
                    p.push(Seg::Key(field.key.clone()));
                    collect_kind(&field.kind, fv, &p, out);
                }
            }
        }
        (ParamKind::List { item, .. }, ParamValue::List(items)) => {
            for (i, iv) in items.iter().enumerate() {
                let mut p = path.to_vec();
                p.push(Seg::Index(i));
                collect_kind(item, iv, &p, out);
            }
        }
        _ => {}
    }
}

/// Returns `(visual_overlay, input_overlay)` for draggable Point/Rect handles over the preview
/// image. `visual_overlay` mounts inside `preview-scale` so handles and crop dimming follow the
/// single GPU parent transform during zoom/pan gestures and animations with zero `Shape` rebuilds;
/// `input_overlay` stays unscaled on the preview stage for exact stage-space hit-testing.
/// The outlines are [`photo_lines`] and the handles [`handle_el`]s, laid out by `lines`, so
/// neither grows while the photo scales live. Presses that miss all handles delegate to
/// photo zoom/pan gestures. `specs` are the parameters the panel shows (the open tab), so
/// only their handles appear.
pub(crate) fn on_canvas(
    inst: &Instance,
    def: &ToolDef,
    specs: &[ParamSpec],
    frame: Rect,
    aspect: f32,
    lines: &LineLayer,
    hide_visuals: bool,
) -> Option<(El, El)> {
    let id = inst.id;
    let mut targets = Vec::new();
    collect_targets(specs, &inst.params, &[], &mut targets);
    if targets.is_empty() {
        return None;
    }
    let aspect = if aspect.is_finite() && aspect > 0.0 {
        aspect
    } else {
        1.0
    };
    let tool_ctx = Ctx::new(1.0, Size::new(1, 1), frame);
    // A frame-changing tool's crop is edited over its uncropped output (the preview shows
    // the same, see `crate::crop_view`): handles live in the pre-crop frame, the box is the
    // effective crop the tool's `handles` report (aspect applied), and outside it is dimmed.
    let uncropped = def
        .changes_frame()
        .then(|| prism_tools::geometry_uncropped(&inst.params))
        .flatten();
    let is_geom_crop =
        uncropped.is_some() && targets.iter().any(|t| matches!(t.kind, TargetKind::Rect));
    let display_frame = match (&uncropped, &def.callbacks.bounds) {
        (Some(p), Some(bounds_cb)) if is_geom_crop => bounds_cb(p, &tool_ctx, frame),
        _ => frame,
    };
    if is_geom_crop
        && let Some(handles_cb) = &def.callbacks.handles
        && let Some(eff_r) = handles_cb(&inst.params, &tool_ctx)
            .into_iter()
            .find_map(|h| match h.shape {
                HandleShape::Rect(r) => Some(r),
                _ => None,
            })
        && let Some(t) = targets
            .iter_mut()
            .find(|t| matches!(t.kind, TargetKind::Rect))
    {
        t.value = ParamValue::Rect(eff_r);
    }
    let drag_cb = if is_geom_crop {
        def.callbacks.drag.clone()
    } else {
        None
    };
    let draw = targets.clone();
    let drag_targets = targets;
    let mut visuals = el()
        .key(format!("on-canvas-vis-{}", id.0))
        .absolute(0.0, 0.0)
        .w_full()
        .h_full()
        .transition(rune::Transition::none())
        .a11y_hidden();
    if !hide_visuals {
        let handles = target_handle_points(&draw, lines.img, display_frame);
        visuals = visuals.child(photo_lines(
            format!("on-canvas-lines-{}", id.0),
            lines,
            move |img, _, _| targets_shape(&draw, img, display_frame, is_geom_crop),
        ));
        for (i, at) in handles.into_iter().enumerate() {
            visuals = visuals.child(handle_el(
                format!("handle-{}-{i}", id.0),
                at,
                &lines.counter,
            ));
        }
    }
    let input = el()
        .key(format!("on-canvas-{}", id.0))
        .absolute(0.0, 0.0)
        .w_full()
        .h_full()
        .on_drag(move |s: &mut State, d: &mut Drag, tx| {
            let img = s.zoom.image_rect(d.w, d.h, aspect);
            match d.phase {
                Phase::Down => {
                    let hits = handle_hits(&drag_targets, display_frame, img);
                    let Some(hit_idx) = nearest_hit(&hits, d.x, d.y) else {
                        if !is_geom_crop {
                            // Missed all handles: delegate to photo pan / double-tap / hold.
                            crate::handle_photo_drag(s, d, aspect, tx);
                            d.data = -1.0;
                            return;
                        }
                        // The crop view (Lightroom-mobile style): any other press moves the
                        // crop once it passes DRAG_SLOP (`CROP_MOVE`), the photo sliding
                        // under the box with the finger. It never pans or zooms the view,
                        // and a hold or double-tap does nothing.
                        s.clear_photo_tap();
                        s.cancel_original_speculation();
                        s.hold_crop_tiles();
                        d.data = 0.0;
                        if let Some(hit) = crop_move_grab(&drag_targets, display_frame, d.x, d.y)
                            && let Some(start_val) =
                                shown_value(s, id, &drag_targets[hit.target].path)
                        {
                            s.canvas_drag = Some(CanvasDrag {
                                instance: id,
                                target: hit.target,
                                comp: hit.comp,
                                start_val,
                                start_pt: hit.pt,
                                img,
                            });
                            d.data = PENDING_MOVE;
                        }
                        return;
                    };
                    // Pressing a handle breaks any pending photo double-tap / Original hold.
                    s.clear_photo_tap();
                    s.cancel_original_speculation();
                    if is_geom_crop {
                        s.hold_crop_tiles();
                    }
                    let hit = &hits[hit_idx];
                    let Some(target) = drag_targets.get(hit.target) else {
                        d.data = 0.0;
                        return;
                    };
                    // A double-tap on a handle resets it; in the crop view a double-tap does
                    // nothing (the press is an ordinary handle drag).
                    if d.clicks >= 2 && !is_geom_crop {
                        s.canvas_drag = None;
                        set_param_value(
                            s,
                            id,
                            &target.path,
                            target.default.clone(),
                            Quality::Final,
                        );
                        d.data = -2.0;
                        return;
                    }
                    // Save start value and start handle coordinate without jumping.
                    let Some(start_val) = shown_value(s, id, &target.path) else {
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
                    });
                    d.data = (hit_idx + 1) as f32;
                }
                Phase::Move => {
                    if d.data == -2.0 {
                        return;
                    }
                    if d.data == PENDING_MOVE {
                        // Past DRAG_SLOP the press becomes a crop move, once the crop can
                        // move that way at all (a full-frame crop never does).
                        let starts_move = !tx.drag_repeat()
                            && d.dx.hypot(d.dy) >= DRAG_SLOP
                            && s.canvas_drag.as_ref().is_some_and(|cd| {
                                let at = |p: Option<Pt>| {
                                    p.zip(drag_cb.as_ref()).and_then(|(p, cb)| {
                                        apply_geometry_crop_drag(s, id, cd, p, cb, &tool_ctx)
                                    })
                                };
                                let new =
                                    at(crop_drag_point(cd, d.dx, d.dy, display_frame, cd.img));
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
                        s.crop_draft = None;
                        return;
                    }
                    let Some(target) = drag_targets.get(cd.target) else {
                        s.canvas_drag = None;
                        return;
                    };
                    let moved = shown_value(s, id, &target.path).as_ref() != Some(&cd.start_val);
                    if d.dx.hypot(d.dy) < DRAG_SLOP && !moved {
                        return;
                    }
                    let new = if matches!(target.kind, TargetKind::Rect)
                        && let Some(cb) = &drag_cb
                    {
                        crop_drag_point(&cd, d.dx, d.dy, display_frame, cd.img)
                            .and_then(|p| apply_geometry_crop_drag(s, id, &cd, p, cb, &tool_ctx))
                    } else {
                        apply_handle_drag(target.kind, &cd, d.dx, d.dy, display_frame, cd.img)
                    };
                    if let Some(new) = new
                        && shown_value(s, id, &target.path).as_ref() != Some(&new)
                    {
                        tx.instant();
                        if is_geom_crop && matches!(target.kind, TargetKind::Rect) {
                            // The box is view state until the release commits it (see
                            // `crop_frame`): nothing renders, Scale stays as it was.
                            crate::crop_frame::set_crop_draft(s, id, new);
                            if cd.comp == CROP_MOVE {
                                // The view pans with the crop so the box stays put.
                                crate::crop_frame::follow(s, id);
                            } else {
                                crate::crop_frame::keep_on_stage(s, id);
                            }
                        } else {
                            set_param_value(s, id, &target.path, new, Quality::Interactive);
                        }
                    }
                }
                Phase::Up => {
                    if is_geom_crop {
                        // Sharp tiles wait a moment after the crop view's last touch.
                        s.release_crop_tiles();
                    }
                    if d.data == -2.0 {
                        d.data = 0.0;
                        return;
                    }
                    if d.data == PENDING_MOVE {
                        // Never moved: a tap or hold in the crop view does nothing.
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
                    if is_geom_crop && s.zoom_gesture_active {
                        // A crop move's live view pan (or a growing resize's zoom-out) ends;
                        // sharp tiles follow (`poll`).
                        s.zoom_gesture_active = false;
                        tx.instant();
                    }
                    if cd.instance != id {
                        return;
                    }
                    let Some(target) = drag_targets.get(cd.target) else {
                        crate::crop_frame::commit_crop_draft(s);
                        return;
                    };
                    let moved = shown_value(s, id, &target.path).as_ref() != Some(&cd.start_val);
                    if d.cancelled() && is_geom_crop && s.crop_draft.is_some() {
                        // A second finger cancels the drag before its pinch begins: the
                        // pinch takes the draft over and commits it once at its end, or
                        // `poll` does if no pinch follows.
                        crate::crop_frame::orphan_crop_draft(s, tx.clock().max(s.clock));
                        return;
                    }
                    // The drag's box (view state while it ran) is committed below, if at all.
                    let draft = s.crop_draft.take().map(|(_, rect)| rect);
                    if d.cancelled() {
                        // A cancelled drag keeps what it did as one edit rather than
                        // snapping back.
                        if moved
                            && let Some(now) =
                                draft.or_else(|| shown_value(s, id, &target.path))
                        {
                            set_param_value(s, id, &target.path, now, Quality::Final);
                        }
                        return;
                    }
                    if d.dx.hypot(d.dy) < DRAG_SLOP && !moved {
                        // Single tap on a handle leaves it untouched.
                        return;
                    }
                    // `rest`: the value a drag back to the start writes (for a crop box, its
                    // effective rect, which may differ from the stored one).
                    let (new, rest) = if matches!(target.kind, TargetKind::Rect)
                        && let Some(cb) = &drag_cb
                    {
                        let at = |p: Pt| apply_geometry_crop_drag(s, id, &cd, p, cb, &tool_ctx);
                        (
                            crop_drag_point(&cd, d.dx, d.dy, display_frame, cd.img).and_then(at),
                            at(cd.start_pt),
                        )
                    } else {
                        (
                            apply_handle_drag(target.kind, &cd, d.dx, d.dy, display_frame, cd.img),
                            Some(cd.start_val.clone()),
                        )
                    };
                    // A drag that ends where it started (a box clamped in place) is no edit.
                    if let Some(new) = new.or(draft)
                        && (moved || Some(&new) != rest.as_ref())
                    {
                        set_param_value(s, id, &target.path, new, Quality::Final);
                    }
                }
            }
        })
        .a11y_hidden();
    Some((visuals, input))
}

/// The handle point a geometry crop drag moves to: a corner follows the finger; a crop move
/// (`CROP_MOVE`) goes the other way, since the photo slides under the box with the finger.
fn crop_drag_point(cd: &CanvasDrag, dx: f32, dy: f32, frame: Rect, img: [f32; 4]) -> Option<Pt> {
    if cd.comp == CROP_MOVE {
        drag_point(cd, -dx, -dy, frame, img)
    } else {
        drag_point(cd, dx, dy, frame, img)
    }
}

fn drag_point(cd: &CanvasDrag, dx: f32, dy: f32, frame: Rect, img: [f32; 4]) -> Option<Pt> {
    if img[2] <= 0.0 || img[3] <= 0.0 {
        return None;
    }
    Some(clamp_point(
        Pt::new(
            cd.start_pt.x + dx / img[2] * frame.width(),
            cd.start_pt.y + dy / img[3] * frame.height(),
        ),
        frame,
    ))
}

fn apply_geometry_crop_drag(
    s: &State,
    id: InstanceId,
    cd: &CanvasDrag,
    p: Pt,
    drag_cb: &DragFn,
    tool_ctx: &Ctx,
) -> Option<ParamValue> {
    // The crop view's params (Constrain's Scale out, the box to match), as the box is drawn.
    let mut params = s.crop_view_params(id)?;
    // The real context (lens focal length for the keystone maps) when the engine has it, so
    // a Constrain-clamped move tests coverage like the render does.
    let real_ctx = s
        .engine
        .as_ref()
        .zip(s.rec.as_ref())
        .and_then(|(eng, rec)| eng.tool_ctx(rec, id).ok());
    let tool_ctx = real_ctx.as_ref().unwrap_or(tool_ctx);
    // The geometry tool's crop lives in its `crop` struct; the core keeps nested mutable
    // traversal private, so replace the one field through the public `Params` map.
    let Some(ParamValue::Struct(crop)) = params.0.get_mut("crop") else {
        return None;
    };
    crop.insert("rect".into(), cd.start_val.clone());
    let handle_id = match cd.comp {
        0 => "tl",
        1 => "tr",
        2 => "br",
        CROP_MOVE => "rect",
        _ => "bl",
    };
    drag_cb(&mut params, tool_ctx, handle_id, p);
    params.get_at("crop.rect").cloned()
}

/// Applies a relative screen drag `(dx, dy)` to the grabbed Point or Rect corner.
fn apply_handle_drag(
    kind: TargetKind,
    cd: &CanvasDrag,
    dx: f32,
    dy: f32,
    frame: Rect,
    img: [f32; 4],
) -> Option<ParamValue> {
    let p = drag_point(cd, dx, dy, frame, img)?;
    match (kind, cd.start_val.clone()) {
        (TargetKind::Point, ParamValue::Point(_)) => Some(ParamValue::Point(p)),
        (TargetKind::Rect, ParamValue::Rect(mut r)) => {
            r = clamp_rect(r, frame);
            let (xc, yc) = match cd.comp {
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
    at: [f32; 2],
}

/// The `comp` of a crop box drag that moves the whole box (corners are 0..=3).
const CROP_MOVE: usize = 4;

/// `Drag::data` for a press in the crop view that has not moved yet: it becomes a crop move
/// once it passes DRAG_SLOP (see `on_canvas`).
const PENDING_MOVE: f32 = -3.0;

/// A crop move of the first Rect target's box, grabbed at its centre (the geometry tool's
/// `rect` handle), whatever was pressed (`at` records the press).
fn crop_move_grab(targets: &[Target], frame: Rect, x: f32, y: f32) -> Option<Hit> {
    targets.iter().enumerate().find_map(|(i, t)| {
        let (TargetKind::Rect, ParamValue::Rect(r)) = (&t.kind, &t.value) else {
            return None;
        };
        Some(Hit {
            target: i,
            comp: CROP_MOVE,
            pt: clamp_rect(*r, frame).center(),
            at: [x, y],
        })
    })
}

fn handle_hits(targets: &[Target], frame: Rect, img: [f32; 4]) -> Vec<Hit> {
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
            let d = ((h.at[0] - x).powi(2) + (h.at[1] - y).powi(2)).sqrt();
            (d <= HIT_R).then_some((idx, d))
        })
        .min_by(|a, b| a.1.total_cmp(&b.1))
        .map(|(idx, _)| idx)
}

/// Draws the Rect outlines for the photo at `img` (the handles are separate elements, see
/// [`handle_el`]); with
/// `dim_outside` (a crop box), the image outside each Rect is darkened so the kept part
/// stands out.
fn targets_shape(targets: &[Target], img: [f32; 4], frame: Rect, dim_outside: bool) -> Shape {
    let mut s = Shape::new();
    for target in targets {
        if let (TargetKind::Rect, ParamValue::Rect(r)) = (&target.kind, &target.value) {
            let r = clamp_rect(*r, frame);
            if dim_outside {
                let [a, b] = [
                    image_to_local(r.min, frame, img),
                    image_to_local(r.max, frame, img),
                ];
                let (x0, y0, x1, y1) = (img[0], img[1], img[0] + img[2], img[1] + img[3]);
                let quad = |l: f32, t: f32, r: f32, b: f32| vec![[l, t], [r, t], [r, b], [l, b]];
                let shade = Color::BLACK.alpha(0.55);
                s = s
                    .fill(quad(x0, y0, x1, a[1]), shade)
                    .fill(quad(x0, b[1], x1, y1), shade)
                    .fill(quad(x0, a[1], a[0], b[1]), shade)
                    .fill(quad(b[0], a[1], x1, b[1]), shade);
            }
            let tl = image_to_local(r.min, frame, img);
            let corners = [
                tl,
                image_to_local(Pt::new(r.max.x, r.min.y), frame, img),
                image_to_local(r.max, frame, img),
                image_to_local(Pt::new(r.min.x, r.max.y), frame, img),
                tl,
            ];
            s = s.stroke(corners.to_vec(), 1.0, Color::WHITE);
        }
    }
    s
}

/// Where [`targets_shape`]'s handles go, in overlay points for the photo at `img`
/// ([`handle_el`] draws them).
fn target_handle_points(targets: &[Target], img: [f32; 4], frame: Rect) -> Vec<[f32; 2]> {
    targets
        .iter()
        .flat_map(|t| t.handles(frame, img))
        .map(|(_, p)| image_to_local(p, frame, img))
        .collect()
}

/// Draws one round on-canvas handle.
fn handle_dot(s: Shape, at: [f32; 2]) -> Shape {
    s.fill(disc(at, PHOTO_HANDLE_R + 1.0), Color::BLACK.alpha(0.5))
        .fill(disc(at, PHOTO_HANDLE_R), Color::WHITE)
        .fill(disc(at, PHOTO_HANDLE_R - 2.0), tok::accent(0, true))
}

/// Where the photo stage's overlays draw: the stage they are laid out in, the photo's rect
/// there, and the live values that follow a pinch or zoom animation
/// (`State::overlay_live_rect` and `State::handle_live_scale`). Made by `State::line_layer`.
#[derive(Clone)]
pub(crate) struct LineLayer {
    pub stage: [f32; 2],
    /// The displayed photo `[x, y, w, h]` in `stage` at the baked zoom.
    pub img: [f32; 4],
    pub rect: Live<[f32; 4]>,
    pub counter: Live<f32>,
}

impl LineLayer {
    /// A layer that never scales live, for overlays outside the photo stage (tests).
    #[cfg(test)]
    pub(crate) fn at_rest(stage: [f32; 2], img: [f32; 4]) -> Self {
        Self {
            stage,
            img,
            rect: Live::new([0.0, 0.0, stage[0], stage[1]]),
            counter: Live::new(1.0),
        }
    }
}

/// On-photo lines (outlines, guides, gradient shapes) for an overlay mounted
/// inside `preview-scale`, keeping their width on screen while the photo scales live. The
/// layer is bound to `lines.rect` (the stage scaled by the photo's live scale about its
/// centre) and counter-scaled by `lines.counter`, so it sits where the scaled photo is but
/// is not itself scaled: Rune rebuilds its shape at the scaled size, and `build` draws
/// at nominal stroke widths. `build` gets the photo's rect in the layer, the layer's size
/// and the device scale. Strokes in a shape scaled with the photo would thicken with it.
pub(crate) fn photo_lines(
    key: String,
    lines: &LineLayer,
    build: impl Fn([f32; 4], [f32; 2], f32) -> Shape + 'static,
) -> El {
    let (stage, img) = (lines.stage, lines.img);
    el().key(key)
        .absolute(0.0, 0.0)
        .w_full()
        .h_full()
        .live_rect(&lines.rect)
        .live_scale(&lines.counter)
        .shape_with(move |[w, h], dpr| {
            let f = if stage[0] > 0.0 { w / stage[0] } else { 1.0 };
            build(img.map(|v| v * f), [w, h], dpr)
        })
        .transition(rune::Transition::none())
        .a11y_hidden()
}

/// One round on-photo handle centred on `at` (overlay points), for overlays mounted inside
/// `preview-scale`. Every such handle (crop corners, tool points, guide endpoints, mask
/// gradient handles) is its own element scaled by `counter` (`State::handle_live_scale`,
/// the inverse of the photo's live scale) about its centre: the centre rides the photo's
/// pinch or zoom animation while the dot keeps its size on screen. Drawn into the overlay's
/// own shape, a handle would grow and shrink with the photo until the gesture ended.
pub(crate) fn handle_el(key: String, at: [f32; 2], counter: &Live<f32>) -> El {
    let r = PHOTO_HANDLE_R + 1.0;
    el().key(key)
        .absolute(at[0] - r, at[1] - r)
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

/// A rect with its corners inside the frame, as the tool's callbacks clamp it (crop defaults
/// to a 100×100 rect and relies on that clamp, so the raw param can sit outside the frame).
fn clamp_rect(r: Rect, frame: Rect) -> Rect {
    let a = clamp_point(r.min, frame);
    let b = clamp_point(r.max, frame);
    Rect::new(
        Pt::new(a.x.min(b.x), a.y.min(b.y)),
        Pt::new(a.x.max(b.x), a.y.max(b.y)),
    )
}

/// The displayed image rect `[x, y, w, h]` when an image of `aspect` is fit inside `w × h`.
pub(crate) fn image_fit_rect(w: f32, h: f32, aspect: f32) -> [f32; 4] {
    let aspect = if aspect.is_finite() && aspect > 0.0 {
        aspect
    } else {
        1.0
    };
    if w <= 0.0 || h <= 0.0 {
        return [0.0, 0.0, 0.0, 0.0];
    }
    if w / h > aspect {
        let iw = h * aspect;
        [(w - iw) * 0.5, 0.0, iw, h]
    } else {
        let ih = w / aspect;
        [0.0, (h - ih) * 0.5, w, ih]
    }
}

/// Image (Pt) coordinates to points inside the overlay.
pub(crate) fn image_to_local(p: Pt, frame: Rect, img: [f32; 4]) -> [f32; 2] {
    if frame.width() <= 0.0 || frame.height() <= 0.0 {
        return [img[0], img[1]];
    }
    [
        img[0] + (p.x - frame.min.x) / frame.width() * img[2],
        img[1] + (p.y - frame.min.y) / frame.height() * img[3],
    ]
}

/// Points inside the overlay to image (Pt) coordinates, clamped to the tool's frame.
#[cfg(test)]
pub(crate) fn local_to_image(x: f32, y: f32, frame: Rect, img: [f32; 4]) -> Pt {
    if img[2] <= 0.0 || img[3] <= 0.0 {
        return frame.min;
    }
    Pt::new(
        (frame.min.x + (x - img[0]) / img[2] * frame.width()).clamp(frame.min.x, frame.max.x),
        (frame.min.y + (y - img[1]) / img[3] * frame.height()).clamp(frame.min.y, frame.max.y),
    )
}
