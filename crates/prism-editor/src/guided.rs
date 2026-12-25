use super::*;
use crate::UiIcon;
use crate::geometry::{Aspect, StagePt, StageRect, StageSize};
use crate::widgets::LineLayer;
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
    New { start: Pt },
    Endpoint(usize, GuideEnd),
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum GuideEnd {
    Start,
    End,
}

impl Guide {
    fn end_mut(&mut self, end: GuideEnd) -> &mut Pt {
        match end {
            GuideEnd::Start => &mut self.start,
            GuideEnd::End => &mut self.end,
        }
    }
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
    (guides.iter())
        .map(|guide| {
            let line = guide.enabled.then(|| line_in_output(guide, &forward))??;
            Some(line_on_stage(line, out_frame, img))
        })
        .collect()
}

fn line_in_output(guide: &Guide, forward: impl Fn(Pt) -> Option<Pt>) -> Option<(Pt, Pt)> {
    Some((forward(guide.start)?, forward(guide.end)?))
}

fn line_on_stage((start, end): (Pt, Pt), out_frame: Rect, img: StageRect) -> GuideSegment {
    (
        widgets::image_to_local(start, out_frame, img),
        widgets::image_to_local(end, out_frame, img),
    )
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
    p.is_finite() && (0.0..=stage.width).contains(&p.x) && (0.0..=stage.height).contains(&p.y)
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
) -> Option<(usize, GuideEnd, StagePt)> {
    segments
        .iter()
        .enumerate()
        .filter_map(|(i, seg)| seg.map(|(a, b)| (i, a, b)))
        .flat_map(|(i, a, b)| [(i, GuideEnd::Start, a), (i, GuideEnd::End, b)])
        .filter(|&(_, _, at)| handle_on_stage(at, stage))
        .filter_map(|(i, end, at)| {
            let d = ((at.x - x).powi(2) + (at.y - y).powi(2)).sqrt();
            (d <= widgets::HIT_R).then_some((d, (i, end, at)))
        })
        .min_by(|a, b| a.0.total_cmp(&b.0))
        .map(|(_, nearest)| nearest)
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

struct GuideMapping {
    tool: Arc<ToolDef>,
    ctx: Ctx,
}

impl GuideMapping {
    fn output_frame(&self, s: &State, params: &Params) -> Option<Rect> {
        let bounds =
            (self.tool.callbacks).bounds(Caller::Gesture, params, &self.ctx, self.ctx.frame);
        let frame = s
            .hook_defined(&self.tool, bounds)?
            .map(|r| Rect::from_size(r.width().max(1e-4), r.height().max(1e-4)));
        Some(frame.unwrap_or(self.ctx.frame))
    }

    fn to_output(&self, s: &State, params: &Params, at: Pt) -> Option<Pt> {
        let forward = (self.tool.callbacks).forward(Caller::Gesture, params, &self.ctx, at);
        s.hook_value(&self.tool, forward)
    }

    fn back_from_output(&self, s: &State, params: &Params, at: Pt) -> Option<Pt> {
        let inverse = (self.tool.callbacks).inverse(Caller::Gesture, params, &self.ctx, at);
        Some(clamp_to_frame(
            s.hook_value(&self.tool, inverse)?,
            self.ctx.frame,
        ))
    }
}

struct DrawnGuides {
    guides: Vec<Guide>,
    lines_in_output: Vec<Option<(Pt, Pt)>>,
    out_frame: Rect,
    selected: Option<usize>,
    flash: f32,
}

impl DrawnGuides {
    fn on_stage(&self, img: StageRect) -> impl Iterator<Item = Option<GuideSegment>> {
        (self.lines_in_output.iter())
            .map(move |line| line.map(|line| line_on_stage(line, self.out_frame, img)))
    }

    fn handles(&self, img: StageRect, stage: StageSize) -> Vec<StagePt> {
        (self.guides.iter().zip(self.on_stage(img)))
            .filter(|(guide, _)| guide.enabled)
            .filter_map(|(_, segment)| segment)
            .flat_map(|(a, b)| [a, b])
            .filter(|at| handle_on_stage(*at, stage))
            .collect()
    }

    fn paint(&self, img: StageRect, stage: StageSize) -> Shape {
        let visible = clip_rect(img, StageRect::of_size(stage));
        let mut shape = Shape::new();
        for (i, (guide, segment)) in self.guides.iter().zip(self.on_stage(img)).enumerate() {
            let Some((a, b)) = segment.filter(|(a, b)| a.is_finite() && b.is_finite()) else {
                continue;
            };
            let is_selected = self.selected == Some(i);
            if is_selected && self.flash > 0.0 {
                shape = paint_flash(shape, (a, b), guide.enabled, self.flash);
            }
            shape = match guide.enabled {
                true => paint_enabled_guide(shape, (a, b), is_selected, visible),
                false => paint_disabled_guide(shape, (a, b), is_selected),
            };
        }
        shape
    }
}

fn paint_flash(shape: Shape, (a, b): GuideSegment, enabled: bool, flash: f32) -> Shape {
    let pulse = (flash * std::f32::consts::PI * 4.0).sin().abs() * flash;
    let strength = if enabled { 0.6 } else { 0.35 };
    let color = tok::accent(0, true).alpha(strength * pulse);
    shape.stroke(vec![a.to_array(), b.to_array()], 8.0, color)
}

fn paint_disabled_guide(shape: Shape, (a, b): GuideSegment, is_selected: bool) -> Shape {
    let color = if is_selected {
        tok::accent(0, true).alpha(0.6)
    } else {
        Color::WHITE.alpha(0.35)
    };
    shape.stroke(vec![a.to_array(), b.to_array()], 1.0, color)
}

fn paint_enabled_guide(
    mut shape: Shape,
    (a, b): GuideSegment,
    is_selected: bool,
    visible: StageRect,
) -> Shape {
    for (from, to) in guide_extensions(a, b, visible) {
        for dash in dashes(from, to, GUIDE_EXTENSION_DASH_PT, GUIDE_EXTENSION_GAP_PT) {
            let dash = vec![dash.0.to_array(), dash.1.to_array()];
            shape = shape
                .stroke(dash.clone(), 2.0, Color::BLACK.alpha(0.45))
                .stroke(dash, 1.0, Color::WHITE.alpha(0.85));
        }
    }
    let line = vec![a.to_array(), b.to_array()];
    let (width, color) = if is_selected {
        (1.5, tok::accent(0, true))
    } else {
        (1.0, Color::WHITE)
    };
    shape
        .stroke(line.clone(), 2.5, Color::BLACK.alpha(0.55))
        .stroke(line, width, color)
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
    let guides = pending_guides::shown(s, inst);
    let is_open = s.session.guides.open == Some(id);
    if guides.is_empty() && !is_open {
        return None;
    }
    if !(def.callbacks.defines(Hook::Forward) && def.callbacks.defines(Hook::Inverse)) {
        return None;
    }
    let mapping = GuideMapping {
        tool: s.engine.get()?.registry().tool_arc(&def.id)?,
        ctx,
    };
    let (guides, params) = match s.session.guides.drag().filter(|held| held.instance == id) {
        Some(held) => (held.guides.clone(), &held.params_at_down),
        None => (guides, inst.params()),
    };
    let flash = (s.session.guides.flash_until_secs - s.clock) / GUIDE_FLASH_SECS;
    let out_frame = mapping.output_frame(s, params)?;
    let drawn = DrawnGuides {
        lines_in_output: (guides.iter())
            .map(|guide| line_in_output(guide, |at| mapping.to_output(s, params, at)))
            .collect(),
        guides,
        out_frame,
        selected: s.session.guides.selected.filter(|_| is_open),
        flash: flash.clamp(0.0, 1.0) as f32,
    };
    let visuals = guide_visuals(id, drawn, &s.line_layer(lay), hide_visuals);
    Some((visuals, guide_input(id, mapping, out_frame, lay.aspect)))
}

fn guide_visuals(id: InstanceId, drawn: DrawnGuides, lines: &LineLayer, hide: bool) -> El {
    let handles = match hide {
        true => Vec::new(),
        false => drawn.handles(lines.img, lines.stage),
    };
    let guide_lines = widgets::photo_lines(keys::guide_lines(id), lines, move |img, [w, h], _| {
        match hide || w <= 0.0 || h <= 0.0 {
            true => Shape::new(),
            false => drawn.paint(img, StageSize::new(w, h)),
        }
    });
    let handles = (handles.into_iter().enumerate())
        .map(|(i, at)| widgets::handle_el(keys::guide_handle(i), at, &lines.counter));
    el().key(format!("guide-canvas-vis-{}", id.number()))
        .absolute(0.0, 0.0)
        .w_full()
        .h_full()
        .transition(Transition::none())
        .a11y_hidden()
        .child(guide_lines)
        .children(handles)
}

fn guide_input(id: InstanceId, mapping: GuideMapping, out_frame: Rect, aspect: Aspect) -> El {
    el().key(keys::guide_canvas(id))
        .absolute(0.0, 0.0)
        .w_full()
        .h_full()
        .touch_drags_at_once()
        .on_drag(move |s: &mut State, d: &mut Drag, tx| {
            if d.phase == Phase::Down {
                s.session.guides.drag = None;
                s.session.guides.photo_drag = None;
                if press_guides(s, id, &mapping, out_frame, aspect, d) == Press::OfThePhoto {
                    s.session.guides.photo_drag = Some(id);
                }
            }
            if s.session.guides.photo_drag == Some(id) {
                crate::handle_photo_drag(s, d, aspect, tx);
                if d.phase == Phase::Up {
                    s.session.guides.photo_drag = None;
                }
                return;
            }
            match d.phase {
                Phase::Down => {}
                Phase::Move => drag_a_guide(s, id, &mapping, d),
                Phase::Up => release_a_guide(s, id, &mapping, d),
            }
        })
        .a11y_hidden()
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Press {
    OfAGuide,
    OfThePhoto,
}

fn press_guides(
    s: &mut State,
    id: InstanceId,
    mapping: &GuideMapping,
    out_frame: Rect,
    aspect: Aspect,
    d: &Drag,
) -> Press {
    let Some(inst) = s.find_instance(id) else {
        return Press::OfAGuide;
    };
    let img = s.zoom().image_rect(StageSize::of_dragged(d), aspect);
    let params = inst.params().clone();
    let mut guides = pending_guides::shown(s, inst);
    let has_room = guides.len() < guides_at_most(s, inst);
    let segments = guide_screen_segments(&guides, out_frame, img, |at| {
        mapping.to_output(s, &params, at)
    });
    if d.clicks >= 2
        && let Some(index) = nearest_guide(&segments, d.x, d.y)
    {
        s.take_the_press_from_the_photo();
        guides.remove(index);
        pending_guides::apply(s, id, &guides);
        select_guide(s, id, None);
        return Press::OfAGuide;
    }
    let (target, endpoint_from_finger) =
        match nearest_guide_endpoint(&segments, StageSize::of_dragged(d), d.x, d.y) {
            Some((index, end, at)) => {
                select_guide(s, id, Some(index));
                (GuideTarget::Endpoint(index, end), at - StagePt::at_drag(d))
            }
            None => {
                let draws_a_guide =
                    s.session.guides.open == Some(id) && s.session.guides.armed && has_room;
                let Some(out) =
                    screen_to_output(d.x, d.y, img, out_frame).filter(|_| draws_a_guide)
                else {
                    return Press::OfThePhoto;
                };
                let Some(start) = mapping.back_from_output(s, &params, out) else {
                    return Press::OfAGuide;
                };
                (GuideTarget::New { start }, StagePt::ORIGIN)
            }
        };
    s.take_the_press_from_the_photo();
    s.session.guides.drag = Some(GuideDrag {
        instance: id,
        target,
        guides,
        params_at_down: params,
        endpoint_from_finger,
        past_touch_slop: false,
        img_rect: img,
        out_frame,
    });
    Press::OfAGuide
}

impl GuideDrag {
    fn under_the_finger(&self, s: &State, mapping: &GuideMapping, d: &Drag) -> Option<Pt> {
        let held = StagePt::at_drag(d) + self.endpoint_from_finger;
        let out = screen_to_output(held.x, held.y, self.img_rect, self.out_frame)?;
        mapping.back_from_output(s, &self.params_at_down, out)
    }

    fn move_to(&mut self, at: Pt) {
        let moved = match self.target {
            GuideTarget::Endpoint(index, end) => {
                (self.guides.get_mut(index)).map(|guide| guide.end_mut(end))
            }
            GuideTarget::New { start } => {
                if !self.past_touch_slop {
                    self.guides.push(Guide {
                        start,
                        end: at,
                        enabled: true,
                    });
                }
                self.guides.last_mut().map(|guide| &mut guide.end)
            }
        };
        *moved.expect("the guide held was there when it was pressed") = at;
        self.past_touch_slop = true;
    }
}

fn drag_a_guide(s: &mut State, id: InstanceId, mapping: &GuideMapping, d: &Drag) {
    let Some(mut held) = s.session.guides.drag.take().filter(|h| h.instance == id) else {
        return;
    };
    let slop = match held.target {
        GuideTarget::Endpoint(..) => widgets::DRAG_SLOP,
        GuideTarget::New { .. } => s.slop_of_a_press_that_may_be_a_tap(),
    };
    if (held.past_touch_slop || d.dx.hypot(d.dy) >= slop)
        && let Some(at) = held.under_the_finger(s, mapping, d)
    {
        held.move_to(at);
    }
    s.session.guides.drag = Some(held);
}

fn release_a_guide(s: &mut State, id: InstanceId, mapping: &GuideMapping, d: &Drag) {
    let Some(mut held) = s.session.guides.drag.take() else {
        return;
    };
    if held.instance != id || d.cancelled() || !held.past_touch_slop {
        return;
    }
    if let Some(at) = held.under_the_finger(s, mapping, d) {
        held.move_to(at);
    }
    let last = held.guides.len().checked_sub(1);
    pending_guides::stage(s, id, held.guides);
    if matches!(held.target, GuideTarget::New { .. }) {
        select_guide(s, id, last);
        s.session.guides.armed = false;
    }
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
