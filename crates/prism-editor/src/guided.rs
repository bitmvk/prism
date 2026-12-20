use super::*;
use crate::UiIcon;
use crate::geometry::{StagePt, StageRect, StageSize};
use crate::{ButtonFeel, IntoButton};
use prism_core::tool::Caller;

pub(crate) const GUIDE_FLASH_SECS: f64 = 0.6;

pub(crate) const GUIDE_EXTENSION_DASH_PT: f32 = 6.0;

pub(crate) const GUIDE_EXTENSION_GAP_PT: f32 = 5.0;

#[derive(Clone, Copy, Debug, PartialEq)]
pub(crate) struct Guide {
    pub(crate) start: Pt,
    pub(crate) end: Pt,
    pub(crate) enabled: bool,
}

#[derive(Clone, Copy, Debug)]
pub(crate) enum GuideTarget {
    New,
    Endpoint(usize, usize),
}

#[derive(Default)]
pub(crate) struct Guides {
    open: Option<InstanceId>,
    armed: bool,
    selected: Option<usize>,
    flash_until_secs: f64,
    selected_len: usize,
    drag: Option<GuideDrag>,
    photo_drag: Option<InstanceId>,
    pub(crate) edits: pending_guides::GuideEdits,
}

impl Guides {
    pub(crate) fn open_instance(&self) -> Option<InstanceId> {
        self.open
    }

    pub(crate) fn armed(&self) -> bool {
        self.armed
    }

    pub(crate) fn disarm(&mut self) -> bool {
        std::mem::take(&mut self.armed)
    }

    pub(crate) fn selected(&self) -> Option<usize> {
        self.selected
    }

    pub(crate) fn flashing(&self) -> bool {
        self.flash_until_secs > 0.0
    }

    #[cfg(test)]
    pub(crate) fn flash_until_secs(&self) -> f64 {
        self.flash_until_secs
    }

    pub(crate) fn drag(&self) -> Option<&GuideDrag> {
        self.drag.as_ref()
    }

    pub(crate) fn cancel_drag(&mut self) -> Option<GuideDrag> {
        self.drag.take()
    }

    pub(crate) fn reopen(&mut self, id: InstanceId, selected: Option<usize>) {
        self.open = Some(id);
        self.selected = selected;
    }

    fn open(&mut self, id: InstanceId) {
        self.close();
        self.open = Some(id);
    }

    fn close(&mut self) -> bool {
        let was_open = self.open.take().is_some();
        self.armed = false;
        self.selected = None;
        self.flash_until_secs = 0.0;
        self.drag = None;
        was_open
    }

    pub(crate) fn end_drags(&mut self) {
        self.close();
        self.photo_drag = None;
    }
}

#[derive(Clone, Debug)]
pub(crate) struct GuideDrag {
    pub(crate) instance: InstanceId,
    pub(crate) target: GuideTarget,
    pub(crate) guides: Vec<Guide>,
    pub(crate) params_at_down: Params,
    pub(crate) new_guide_start: Pt,
    pub(crate) endpoint_from_finger: StagePt,
    pub(crate) past_touch_slop: bool,
    pub(crate) img_rect: StageRect,
    pub(crate) out_frame: Rect,
}

pub(crate) fn open_guided(s: &mut State, id: InstanceId) {
    s.session.guides.open(id);
    s.instance_menu = false;
    s.end_photo_gesture(crate::photo_gesture::PhotoGestureEnd::ItsDoubleTapAndTheViewsAnimation);
}

pub(crate) fn leave_guided(s: &mut State) -> bool {
    s.session.guides.close()
}

pub(crate) fn back_from_guided(s: &mut State) -> bool {
    if s.session.guides.open.is_none() {
        return false;
    }
    pending_guides::after_settled(s, |s| {
        leave_guided(s);
    });
    true
}

pub(crate) fn select_guide(s: &mut State, id: InstanceId, index: Option<usize>) {
    s.session.guides.selected = index;
    s.session.guides.selected_len = s
        .find_instance(id)
        .map_or(0, |i| pending_guides::shown(s, i).len());
}

pub(crate) fn guided_panel(s: &State, inst: &Instance) -> PanelParts {
    let t = tok::theme(true);
    let id = inst.id();
    let guides = pending_guides::shown(s, inst);
    let header = row()
        .key(crate::guided::keys::GUIDED_HEADER)
        .w_full()
        .h(PANEL_HEADER_H)
        .center_y()
        .child(
            panel_button(
                s,
                crate::guided::keys::guided_back(id),
                UiIcon::Back,
                "Back to Geometry",
            )
            .on_press(|s: &mut State| {
                pending_guides::after_settled(s, |s| {
                    leave_guided(s);
                });
            }),
        )
        .child(
            text("Guided Upright")
                .key(crate::guided::keys::GUIDED_TITLE)
                .font(type_::TITLE)
                .color(t.text)
                .grow(1.0)
                .min_w(0.0)
                .px(4.0)
                .truncate()
                .role("heading"),
        );
    let at_most = guides_at_most(s, inst);
    let full = guides.len() >= at_most;
    let drawing = s.session.guides.armed && !full;
    let add = row()
        .w_full()
        .h(STACK_ROW_H)
        .px(4.0)
        .gap(10.0)
        .center_y()
        .radius(12.0)
        .hover(t.hover)
        .press(t.press)
        .into_button(
            crate::guided::keys::guide_add(id),
            if full {
                format!("Add guide, at most {at_most}")
            } else {
                "Add guide".to_string()
            },
            ButtonFeel::Plain,
        )
        .el()
        .opacity(if full { 0.38 } else { 1.0 })
        .child(icon(s, UiIcon::Add, 20.0).a11y_hidden())
        .child(
            col()
                .grow(1.0)
                .min_w(0.0)
                .a11y_hidden()
                .child(text("Add guide").font(type_::BODY).color(t.text))
                .child(
                    text(if drawing {
                        "Drag on the photo along an edge".to_string()
                    } else {
                        format!("{}/{at_most}", guides.len())
                    })
                    .font(type_::LABEL)
                    .color(t.text_secondary)
                    .truncate(),
                ),
        )
        .on_press(move |s: &mut State| add_guide(s, id));
    let add = if drawing {
        add.fill(t.control_off)
    } else {
        add
    };
    let mut list = col()
        .key(crate::guided::keys::panel_guided(id))
        .w_full()
        .gap(STACK_ROW_GAP)
        .pt(STACK_ROW_GAP)
        .child(add);
    let map = s
        .engine
        .get()
        .zip(s.session.doc.rec())
        .and_then(|(eng, _)| {
            let def = eng.registry().tool(inst.tool())?;
            let ctx = s.tool_ctx_cached(inst)?;
            Some((def, ctx))
        });
    let shown = |at: Pt| match &map {
        Some((def, ctx)) => s
            .hook_value(
                def,
                def.callbacks
                    .forward(Caller::Gesture, inst.params(), ctx, at),
            )
            .unwrap_or(at),
        None => at,
    };
    for (i, guide) in guides.iter().enumerate() {
        let (a, b) = (shown(guide.start), shown(guide.end));
        let dx = (b.x - a.x).abs();
        let dy = (b.y - a.y).abs();
        let name = format!(
            "Guide {} · {}",
            i + 1,
            if dy >= dx { "vertical" } else { "horizontal" }
        );
        let select = move |s: &mut State| {
            select_guide(s, id, Some(i));
            s.session.guides.flash_until_secs = s.clock + GUIDE_FLASH_SECS;
        };
        list = list.child(
            entry_row(
                format!("guide-row-{i}"),
                s.session.guides.selected == Some(i),
            )
            .child(
                entry_name(name.clone(), guide.enabled)
                    .into_button(
                        format!("guide-name-{i}"),
                        format!("Select {name}"),
                        ButtonFeel::Plain,
                    )
                    .el()
                    .on_press(select),
            )
            .child(
                entry_button(
                    s,
                    format!("guide-toggle-{i}"),
                    if guide.enabled {
                        UiIcon::On
                    } else {
                        UiIcon::Off
                    },
                    if guide.enabled {
                        "Hide guide"
                    } else {
                        "Show guide"
                    },
                )
                .on_press(move |s: &mut State| {
                    let Some(mut guides) = s.find_instance(id).map(|i| pending_guides::shown(s, i))
                    else {
                        return;
                    };
                    if let Some(g) = guides.get_mut(i) {
                        g.enabled = !g.enabled;
                        pending_guides::apply(s, id, &guides);
                    }
                }),
            )
            .child(
                entry_button(
                    s,
                    format!("guide-delete-{i}"),
                    UiIcon::Remove,
                    "Delete guide",
                )
                .on_press(move |s: &mut State| {
                    let Some(mut guides) = s.find_instance(id).map(|i| pending_guides::shown(s, i))
                    else {
                        return;
                    };
                    if i < guides.len() {
                        guides.remove(i);
                        let selected = match s.session.guides.selected {
                            Some(sel) if sel == i => None,
                            Some(sel) if sel > i => Some(sel - 1),
                            other => other,
                        };
                        pending_guides::apply(s, id, &guides);
                        select_guide(s, id, selected);
                    }
                }),
            ),
        );
    }
    let fill = fill_path(s, id).and_then(|path| {
        let label = label_at(s.cropping_tool(id)?, &path)?;
        fill_toggle(s, id, &path, &label)
    });
    list = list.children(fill);
    PanelParts::new(header, list).with_footer(pending_guides::done_button(s, id))
}

pub(crate) fn add_guide(s: &mut State, id: InstanceId) {
    let room = s
        .find_instance(id)
        .is_some_and(|i| pending_guides::shown(s, i).len() < guides_at_most(s, i));
    s.session.guides.armed = !s.session.guides.armed && room;
    s.end_photo_gesture(crate::photo_gesture::PhotoGestureEnd::ItsDoubleTapAndTheViewsAnimation);
}

fn label_at(def: &ToolDef, path: &ParamPath) -> Option<String> {
    let top = def.params.iter().find(|p| p.key == path.top_key())?;
    match (&top.kind, path.segments()) {
        (_, [_]) => Some(top.label.clone()),
        (ParamKind::Struct { fields }, [_, PathSeg::Key(key)]) => fields
            .iter()
            .find(|f| f.key == *key)
            .map(|f| f.label.clone()),
        _ => None,
    }
}

pub(crate) fn line_guides<'a>(s: &'a State, inst: &Instance) -> Option<&'a LineGuides> {
    s.engine.get()?.registry().tool(inst.tool())?.line_guides()
}

pub(crate) fn guides_at_most(s: &State, inst: &Instance) -> usize {
    line_guides(s, inst).map_or(0, |g| g.at_most)
}

pub(crate) fn guides_tab_open(s: &State, id: InstanceId, def: &ToolDef) -> bool {
    let Some(guides) = def.line_guides() else {
        return false;
    };
    active_tab(s, id, def).is_some_and(|t| t.key == guides.lines.top_key())
}

pub(crate) fn instance_guides(s: &State, inst: &Instance) -> Vec<Guide> {
    let Some(guides) = line_guides(s, inst) else {
        return Vec::new();
    };
    let Some(ParamValue::List(items)) = inst.params().at(&guides.lines) else {
        return Vec::new();
    };
    let field = |v: &ParamValue, key: &str| match v {
        ParamValue::Struct(m) => m.get(key).cloned(),
        _ => None,
    };
    let point = |v: &ParamValue, key: &str| match field(v, key) {
        Some(ParamValue::Point(p)) => Some(p),
        _ => None,
    };
    items
        .iter()
        .filter_map(|v| {
            Some(Guide {
                start: point(v, "start")?,
                end: point(v, "end")?,
                enabled: !matches!(field(v, "enabled"), Some(ParamValue::Bool(false))),
            })
        })
        .take(guides.at_most)
        .collect()
}

pub(crate) fn guides_value(guides: &[Guide]) -> ParamValue {
    ParamValue::List(
        guides
            .iter()
            .map(|guide| {
                ParamValue::Struct(BTreeMap::from([
                    ("start".to_string(), ParamValue::Point(guide.start)),
                    ("end".to_string(), ParamValue::Point(guide.end)),
                    ("enabled".to_string(), ParamValue::Bool(guide.enabled)),
                ]))
            })
            .collect(),
    )
}

pub(crate) fn write_guides(s: &mut State, id: InstanceId, guides: &[Guide], progress: Progress) {
    let Some(path) = s
        .find_instance(id)
        .and_then(|i| line_guides(s, i))
        .map(|g| g.lines.clone())
    else {
        return;
    };
    set_param_value(s, id, &path, guides_value(guides), progress);
}

pub(crate) type GuideSegment = (StagePt, StagePt);

pub(crate) fn guide_screen_segments(
    guides: &[Guide],
    out_frame: Rect,
    img: StageRect,
    forward: impl Fn(Pt) -> Option<Pt>,
) -> Vec<Option<GuideSegment>> {
    guides
        .iter()
        .map(|guide| {
            let (a, b) = guide
                .enabled
                .then(|| Some((forward(guide.start)?, forward(guide.end)?)))??;
            Some((
                widgets::image_to_local(a, out_frame, img),
                widgets::image_to_local(b, out_frame, img),
            ))
        })
        .collect()
}

pub(crate) fn line_range(a: StagePt, b: StagePt, r: StageRect) -> Option<(f32, f32)> {
    let d = b - a;
    if d.length() < 1e-3 || r.size.is_empty() {
        return None;
    }
    let (mut t0, mut t1) = (f32::NEG_INFINITY, f32::INFINITY);
    for (p, q) in [
        (-d.x, a.x - r.origin.x),
        (d.x, r.right() - a.x),
        (-d.y, a.y - r.origin.y),
        (d.y, r.bottom() - a.y),
    ] {
        if p.abs() < 1e-9 {
            if q < 0.0 {
                return None;
            }
        } else if p < 0.0 {
            t0 = t0.max(q / p);
        } else {
            t1 = t1.min(q / p);
        }
    }
    (t0 <= t1).then_some((t0, t1))
}

pub(crate) fn handle_on_stage(p: StagePt, stage: StageSize) -> bool {
    p.x.is_finite()
        && p.y.is_finite()
        && (0.0..=stage.width).contains(&p.x)
        && (0.0..=stage.height).contains(&p.y)
}

pub(crate) fn clip_rect(a: StageRect, b: StageRect) -> StageRect {
    let x0 = a.origin.x.max(b.origin.x);
    let y0 = a.origin.y.max(b.origin.y);
    let x1 = a.right().min(b.right());
    let y1 = a.bottom().min(b.bottom());
    StageRect::of_xywh([x0, y0, (x1 - x0).max(0.0), (y1 - y0).max(0.0)])
}

pub(crate) fn guide_extensions(a: StagePt, b: StagePt, img: StageRect) -> Vec<GuideSegment> {
    let Some((t0, t1)) = line_range(a, b, img) else {
        return Vec::new();
    };
    let d = b - a;
    let at = |t: f32| a + d * t;
    let mut out = Vec::new();
    if t0 < 0.0 {
        out.push((at(t0), at(0.0f32.min(t1))));
    }
    if t1 > 1.0 {
        out.push((at(1.0f32.max(t0)), at(t1)));
    }
    out
}

pub(crate) const MAX_DASHES: f32 = 200.0;

pub(crate) fn dashes(from: StagePt, to: StagePt, dash: f32, gap: f32) -> Vec<GuideSegment> {
    let len = (to - from).length();
    if len <= 0.0 {
        return Vec::new();
    }
    let dir = StagePt::new((to.x - from.x) / len, (to.y - from.y) / len);
    let stretch = (len / ((dash + gap) * MAX_DASHES)).max(1.0);
    let (dash, gap) = (dash * stretch, gap * stretch);
    let at = |t: f32| from + dir * t;
    let mut out = Vec::new();
    let mut t = 0.0;
    while t < len {
        out.push((at(t), at((t + dash).min(len))));
        t += dash + gap;
    }
    out
}

pub(crate) fn segment_distance(p: StagePt, a: StagePt, b: StagePt) -> f32 {
    let (dx, dy) = (b.x - a.x, b.y - a.y);
    let len2 = dx * dx + dy * dy;
    if len2 <= 1e-6 {
        return ((p.x - a.x).powi(2) + (p.y - a.y).powi(2)).sqrt();
    }
    let t = (((p.x - a.x) * dx + (p.y - a.y) * dy) / len2).clamp(0.0, 1.0);
    ((p.x - (a.x + t * dx)).powi(2) + (p.y - (a.y + t * dy)).powi(2)).sqrt()
}

pub(crate) fn nearest_guide(segments: &[Option<GuideSegment>], x: f32, y: f32) -> Option<usize> {
    segments
        .iter()
        .enumerate()
        .filter_map(|(i, seg)| {
            let (a, b) = (*seg)?;
            let d = segment_distance(StagePt::new(x, y), a, b);
            (d <= widgets::HIT_R).then_some((i, d))
        })
        .min_by(|a, b| a.1.total_cmp(&b.1))
        .map(|(i, _)| i)
}

pub(crate) fn nearest_guide_endpoint(
    segments: &[Option<GuideSegment>],
    stage: StageSize,
    x: f32,
    y: f32,
) -> Option<(usize, usize)> {
    segments
        .iter()
        .enumerate()
        .filter_map(|(i, seg)| seg.map(|(a, b)| (i, a, b)))
        .flat_map(|(i, a, b)| [(i, 0, a), (i, 1, b)])
        .filter(|&(_, _, at)| handle_on_stage(at, stage))
        .filter_map(|(i, endpoint, at)| {
            let d = ((at.x - x).powi(2) + (at.y - y).powi(2)).sqrt();
            (d <= widgets::HIT_R).then_some((i, endpoint, d))
        })
        .min_by(|a, b| a.2.total_cmp(&b.2))
        .map(|(i, endpoint, _)| (i, endpoint))
}

pub(crate) fn screen_to_output(x: f32, y: f32, img: StageRect, out_frame: Rect) -> Option<Pt> {
    if img.size.is_empty() {
        return None;
    }
    Some(Pt::new(
        out_frame.min.x + (x - img.origin.x) / img.size.width * out_frame.width(),
        out_frame.min.y + (y - img.origin.y) / img.size.height * out_frame.height(),
    ))
}

pub(crate) fn clamp_to_frame(p: Pt, frame: Rect) -> Pt {
    Pt::new(
        p.x.clamp(frame.min.x, frame.max.x),
        p.y.clamp(frame.min.y, frame.max.y),
    )
}

pub(crate) fn guide_canvas(
    s: &State,
    id: InstanceId,
    def: &ToolDef,
    inst: &Instance,
    ctx: Ctx,
    lay: &StageLayout,
    hide_visuals: bool,
) -> Option<(El, El)> {
    let aspect = lay.aspect;
    let guides = pending_guides::shown(s, inst);
    let at_most = guides_at_most(s, inst);
    let armed = s.session.guides.open == Some(id);
    if guides.is_empty() && !armed {
        return None;
    }
    let selected = s.session.guides.selected.filter(|_| armed);
    let flash =
        ((s.session.guides.flash_until_secs - s.clock) / GUIDE_FLASH_SECS).clamp(0.0, 1.0) as f32;
    if !(def.callbacks.defines(Hook::Forward) && def.callbacks.defines(Hook::Inverse)) {
        return None;
    }
    let def = s.engine.get()?.registry().tool_arc(&def.id)?;
    let drag = s
        .session
        .guides
        .drag
        .as_ref()
        .filter(|cd| cd.instance == id);
    let (draw_guides, draw_params) = match drag {
        Some(cd) => (cd.guides.clone(), cd.params_at_down.clone()),
        None => (guides.clone(), inst.params().clone()),
    };
    let out_frame = s
        .hook_defined(
            &def,
            def.callbacks
                .bounds(Caller::Gesture, &draw_params, &ctx, ctx.frame),
        )?
        .map(|r| Rect::from_size(r.width().max(1e-4), r.height().max(1e-4)))
        .unwrap_or(ctx.frame);
    let forward_of = |params: &Params, at: Pt| {
        s.hook_value(
            &def,
            def.callbacks.forward(Caller::Gesture, params, &ctx, at),
        )
    };
    let drawn: Vec<Option<(Pt, Pt)>> = (draw_guides.iter())
        .map(|guide| {
            Some((
                forward_of(&draw_params, guide.start)?,
                forward_of(&draw_params, guide.end)?,
            ))
        })
        .collect();
    let lines = s.line_layer(lay);
    let handles: Vec<StagePt> = if hide_visuals {
        Vec::new()
    } else {
        let img = lines.img;
        let segments = guide_screen_segments(&draw_guides, out_frame, img, |at| {
            forward_of(&draw_params, at)
        });
        segments
            .into_iter()
            .flatten()
            .flat_map(|(a, b)| [a, b])
            .filter(|p| handle_on_stage(*p, lay.size))
            .collect()
    };
    let guide_lines = widgets::photo_lines(
        crate::guided::keys::guide_lines(id),
        &lines,
        move |img, [w, h], _| {
            if hide_visuals || w <= 0.0 || h <= 0.0 {
                return Shape::new();
            }
            let mut shape = Shape::new();
            let accent = tok::accent(0, true);
            for (i, guide) in draw_guides.iter().enumerate() {
                let Some((a, b)) = drawn[i] else {
                    continue;
                };
                if !(a.x.is_finite() && a.y.is_finite() && b.x.is_finite() && b.y.is_finite()) {
                    continue;
                }
                let a = widgets::image_to_local(a, out_frame, img);
                let b = widgets::image_to_local(b, out_frame, img);
                let line = vec![a.to_array(), b.to_array()];
                let is_selected = selected == Some(i);
                if is_selected && flash > 0.0 {
                    let pulse = (flash * std::f32::consts::PI * 4.0).sin().abs() * flash;
                    let strength = if guide.enabled { 0.6 } else { 0.35 };
                    shape = shape.stroke(line.clone(), 8.0, accent.alpha(strength * pulse));
                }
                if !guide.enabled {
                    let stroke = if is_selected {
                        accent.alpha(0.6)
                    } else {
                        Color::WHITE.alpha(0.35)
                    };
                    shape = shape.stroke(line, 1.0, stroke);
                    continue;
                }
                let visible = clip_rect(img, StageRect::of_size(StageSize::new(w, h)));
                for (from, to) in guide_extensions(a, b, visible) {
                    for dash in dashes(from, to, GUIDE_EXTENSION_DASH_PT, GUIDE_EXTENSION_GAP_PT) {
                        let dash = vec![dash.0.to_array(), dash.1.to_array()];
                        shape = shape
                            .stroke(dash.clone(), 2.0, Color::BLACK.alpha(0.45))
                            .stroke(dash, 1.0, Color::WHITE.alpha(0.85));
                    }
                }
                let stroke = if is_selected { accent } else { Color::WHITE };
                shape = shape
                    .stroke(line.clone(), 2.5, Color::BLACK.alpha(0.55))
                    .stroke(line, if is_selected { 1.5 } else { 1.0 }, stroke);
            }
            shape
        },
    );
    let mut visuals = el()
        .key(format!("guide-canvas-vis-{}", id.number()))
        .absolute(0.0, 0.0)
        .w_full()
        .h_full()
        .transition(Transition::none())
        .a11y_hidden()
        .child(guide_lines);
    for (i, at) in handles.into_iter().enumerate() {
        visuals = visuals.child(widgets::handle_el(
            crate::guided::keys::guide_handle(i),
            at,
            &lines.counter,
        ));
    }
    let drag_ctx = ctx.clone();
    let inverse_def = def.clone();
    let inverse_at = move |s: &State, params: &Params, out: Pt| {
        let at = s.hook_value(
            &inverse_def,
            inverse_def
                .callbacks
                .inverse(Caller::Gesture, params, &drag_ctx, out),
        )?;
        Some(clamp_to_frame(at, drag_ctx.frame))
    };
    let forward_at = move |s: &State, params: &Params, at: Pt| {
        s.hook_value(
            &def,
            def.callbacks.forward(Caller::Gesture, params, &ctx, at),
        )
    };
    let input = el()
        .key(crate::guided::keys::guide_canvas(id))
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
                    s.session.guides.drag = None;
                    s.session.guides.photo_drag = None;
                    let Some(inst) = s.find_instance(id) else {
                        return;
                    };
                    let params = inst.params().clone();
                    let committed = pending_guides::shown(s, inst);
                    let segments = guide_screen_segments(&committed, out_frame, img, |at| {
                        forward_at(s, &params, at)
                    });
                    if d.clicks >= 2
                        && let Some(i) = nearest_guide(&segments, d.x, d.y)
                    {
                        s.end_photo_gesture(
                            crate::photo_gesture::PhotoGestureEnd::ItsDoubleTapAndTheViewsAnimation,
                        );
                        s.cancel_original_speculation();
                        if i < committed.len() {
                            let mut guides = committed;
                            guides.remove(i);
                            pending_guides::apply(s, id, &guides);
                            select_guide(s, id, None);
                        }
                        return;
                    }
                    if let Some((index, endpoint)) =
                        nearest_guide_endpoint(&segments, StageSize::of_dragged(d), d.x, d.y)
                    {
                        s.end_photo_gesture(
                            crate::photo_gesture::PhotoGestureEnd::ItsDoubleTapAndTheViewsAnimation,
                        );
                        s.cancel_original_speculation();
                        select_guide(s, id, Some(index));
                        let endpoint_at = segments[index]
                            .map(|(start, end)| if endpoint == 0 { start } else { end })
                            .expect("a guide whose endpoint was pressed has a segment");
                        s.session.guides.drag = Some(GuideDrag {
                            instance: id,
                            target: GuideTarget::Endpoint(index, endpoint),
                            guides: committed,
                            params_at_down: params,
                            new_guide_start: Pt::default(),
                            endpoint_from_finger: endpoint_at - StagePt::at_drag(d),
                            past_touch_slop: false,
                            img_rect: img,
                            out_frame,
                        });
                        return;
                    }
                    let Some(out) = screen_to_output(d.x, d.y, img, out_frame) else {
                        s.session.guides.photo_drag = Some(id);
                        crate::handle_photo_drag(s, d, aspect, tx);
                        return;
                    };
                    let Some(at) = inverse_at(s, &params, out) else {
                        return;
                    };
                    if s.session.guides.open == Some(id)
                        && s.session.guides.armed
                        && committed.len() < at_most
                    {
                        s.end_photo_gesture(
                            crate::photo_gesture::PhotoGestureEnd::ItsDoubleTapAndTheViewsAnimation,
                        );
                        s.cancel_original_speculation();
                        s.session.guides.drag = Some(GuideDrag {
                            instance: id,
                            target: GuideTarget::New,
                            guides: committed,
                            params_at_down: params,
                            new_guide_start: at,
                            endpoint_from_finger: StagePt::ORIGIN,
                            past_touch_slop: false,
                            img_rect: img,
                            out_frame,
                        });
                        return;
                    }
                    s.session.guides.photo_drag = Some(id);
                    crate::handle_photo_drag(s, d, aspect, tx);
                }
                Phase::Move => {
                    if s.session.guides.photo_drag == Some(id) {
                        crate::handle_photo_drag(s, d, aspect, tx);
                        return;
                    }
                    let Some(mut cd) = s.session.guides.drag.clone() else {
                        return;
                    };
                    if cd.instance != id {
                        s.session.guides.drag = None;
                        return;
                    }
                    let held = StagePt::at_drag(d) + cd.endpoint_from_finger;
                    let Some(out) = screen_to_output(held.x, held.y, cd.img_rect, cd.out_frame)
                    else {
                        return;
                    };
                    let Some(at) = inverse_at(s, &cd.params_at_down, out) else {
                        return;
                    };
                    match cd.target {
                        GuideTarget::Endpoint(index, endpoint) => {
                            if !cd.past_touch_slop {
                                if d.dx.hypot(d.dy) < widgets::DRAG_SLOP {
                                    return;
                                }
                                cd.past_touch_slop = true;
                            }
                            if let Some(guide) = cd.guides.get_mut(index) {
                                if endpoint == 0 {
                                    guide.start = at;
                                } else {
                                    guide.end = at;
                                }
                            }
                        }
                        GuideTarget::New => {
                            if !cd.past_touch_slop {
                                if d.dx.hypot(d.dy) < s.slop_of_a_press_that_may_be_a_tap() {
                                    return;
                                }
                                if cd.guides.len() >= at_most {
                                    s.session.guides.drag = None;
                                    return;
                                }
                                cd.guides.push(Guide {
                                    start: cd.new_guide_start,
                                    end: at,
                                    enabled: true,
                                });
                                cd.past_touch_slop = true;
                            } else if let Some(guide) = cd.guides.last_mut() {
                                guide.end = at;
                            }
                        }
                    }
                    s.session.guides.drag = Some(cd);
                }
                Phase::Up => {
                    if s.session.guides.photo_drag == Some(id) {
                        crate::handle_photo_drag(s, d, aspect, tx);
                        s.session.guides.photo_drag = None;
                        return;
                    }
                    let Some(mut cd) = s.session.guides.drag.take() else {
                        return;
                    };
                    if cd.instance != id || d.cancelled() {
                        return;
                    }
                    let held = StagePt::at_drag(d) + cd.endpoint_from_finger;
                    if let Some(out) = screen_to_output(held.x, held.y, cd.img_rect, cd.out_frame)
                        && let Some(at) = inverse_at(s, &cd.params_at_down, out)
                    {
                        match cd.target {
                            GuideTarget::Endpoint(index, endpoint) if cd.past_touch_slop => {
                                if let Some(guide) = cd.guides.get_mut(index) {
                                    if endpoint == 0 {
                                        guide.start = at;
                                    } else {
                                        guide.end = at;
                                    }
                                }
                            }
                            GuideTarget::New if cd.past_touch_slop => {
                                if let Some(guide) = cd.guides.last_mut() {
                                    guide.end = at;
                                }
                            }
                            GuideTarget::Endpoint(..) | GuideTarget::New => {}
                        }
                    }
                    if cd.past_touch_slop {
                        pending_guides::stage(s, id, cd.guides.clone());
                    }
                    if matches!(cd.target, GuideTarget::New) && cd.past_touch_slop {
                        select_guide(s, id, cd.guides.len().checked_sub(1));
                        s.session.guides.armed = false;
                    }
                }
            }
        })
        .a11y_hidden();
    Some((visuals, input))
}

pub(crate) fn poll_guide_selection(s: &mut State, clock: f64) -> Needs {
    let mut needs = Needs::NOTHING;
    if s.session.guides.selected.is_some()
        && s.session
            .guides
            .open
            .and_then(|id| s.find_instance(id))
            .is_none_or(|i| pending_guides::shown(s, i).len() != s.session.guides.selected_len)
    {
        s.session.guides.selected = None;
        s.session.guides.flash_until_secs = 0.0;
        needs = Needs::REBUILD;
    }
    if s.session.guides.flash_until_secs > 0.0 {
        let flashing = clock < s.session.guides.flash_until_secs;
        if !flashing {
            s.session.guides.flash_until_secs = 0.0;
        }
        needs = Needs::REBUILD.and(Needs::redraw_if(flashing));
    }
    needs
}

pub(crate) mod keys {
    use prism_core::edit::InstanceId;

    pub(crate) const GUIDED_HEADER: &str = "guided-header";
    pub(crate) const GUIDED_TITLE: &str = "guided-title";

    pub(crate) fn guide_handle(index: usize) -> String {
        format!("guide-handle-{index}")
    }

    pub(crate) fn guide_add(id: InstanceId) -> String {
        format!("guide-add-{}", id.number())
    }

    pub(crate) fn guide_canvas(id: InstanceId) -> String {
        format!("guide-canvas-{}", id.number())
    }

    pub(crate) fn guided_back(id: InstanceId) -> String {
        format!("guided-back-{}", id.number())
    }

    pub(crate) fn panel_guided(id: InstanceId) -> String {
        format!("panel-guided-{}", id.number())
    }

    pub(crate) fn guide_lines(id: InstanceId) -> String {
        format!("guide-lines-{}", id.number())
    }

    pub(crate) fn guides_done(id: InstanceId) -> String {
        format!("guides-done-{}", id.number())
    }
}
