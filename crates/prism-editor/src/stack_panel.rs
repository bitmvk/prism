use super::*;
use crate::IconId;
use crate::UiIcon;
use crate::edge_scroll::{EdgeScroll, ScrolledView};
use crate::{Button, ButtonStyle};
use crate::{ButtonFeel, IntoButton};

pub(crate) const STACK_DRAG_ANIM_SECS: f32 = 0.18;

pub(crate) const STACK_ROW_H: f32 = 48.0;

pub(crate) const STACK_ROW_GAP: f32 = 4.0;

pub(crate) const STACK_ROW_PITCH: f32 = STACK_ROW_H + STACK_ROW_GAP;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum DragRow {
    Entry(InstanceId),
    AiTarget(prism_ml::Accelerator),
}

impl DragRow {
    fn key(self) -> String {
        match self {
            DragRow::Entry(id) => crate::stack_panel::keys::drag(id),
            DragRow::AiTarget(a) => format!("drag-ai-target-{}", a.name().to_ascii_lowercase()),
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub(crate) struct StackDrag {
    pub(crate) row: DragRow,
    pub(crate) from_display: usize,
    pub(crate) to_display: usize,
    pub(crate) dy: f32,
    pub(crate) pitch: f32,
    pub(crate) cross: Option<stack_move::Cross>,
    pub(crate) finger: FingerOnTheList,
}

#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub(crate) struct FingerOnTheList {
    pressed_at_y: f32,
    y: f32,
    scroll_at_press: f32,
    edge_scroll: EdgeScroll,
}

impl FingerOnTheList {
    fn pressed(s: &State, y: f32) -> Self {
        let scroll = s.panel_scroll.get().offset;
        Self {
            pressed_at_y: y,
            y,
            scroll_at_press: scroll,
            edge_scroll: EdgeScroll::from(scroll),
        }
    }

    fn moved(mut self, s: &State, row: DragRow, y: f32, tx: &mut Tx) -> Self {
        if !tx.drag_repeat() {
            self.y = y;
        }
        if let Some(view) = the_list_in_the_window(s, row)
            && let Some(scroll) = self.edge_scroll.follow(self.y, view, tx)
        {
            tx.scroll_to_y(crate::chrome::keys::PANEL, scroll);
        }
        self
    }

    fn travel_over_the_list(self) -> f32 {
        self.y - self.pressed_at_y + self.edge_scroll.scroll - self.scroll_at_press
    }
}

fn the_list_in_the_window(s: &State, row: DragRow) -> Option<ScrolledView> {
    let the_panel_scrolls_it = s.phone() && matches!(row, DragRow::Entry(_));
    let panel_top = s.pins.row.panel_top.filter(|_| the_panel_scrolls_it)?;
    Some(ScrolledView {
        from: panel_top + PANEL_HEADER_H,
        to: panel_top + crate::desired_panel_height(s),
        edge_zone: STACK_ROW_PITCH * 0.75,
        max_scroll: s.panel_scroll.get().max,
    })
}

impl StackDrag {
    pub(crate) fn is(&self, id: InstanceId) -> bool {
        self.row == DragRow::Entry(id)
    }

    pub(crate) fn entry(&self) -> Option<InstanceId> {
        match self.row {
            DragRow::Entry(id) => Some(id),
            DragRow::AiTarget(_) => None,
        }
    }
}

pub(crate) fn stack_panel(s: &State, eng: &Engine, rec: &EditRecord) -> PanelParts {
    let t = tok::theme(true);
    let place = place(s);
    let empty = match place {
        Place::Stack => "No tools yet. Tap a tool icon below.",
        Place::Mask(_) => "No adjustments yet. Tap a tool icon below.",
    };
    let header = match place {
        Place::Stack => crate::snapshots_ui::tabs(s),
        Place::Mask(_) => row()
            .key(crate::stack_panel::keys::STACK_HEADER)
            .w_full()
            .h(PANEL_HEADER_H)
            .center_y()
            .child(
                text("Adjustments · runs bottom to top")
                    .key("stack-header-title")
                    .font(type_::SECTION)
                    .color(t.text_secondary)
                    .grow(1.0),
            ),
    };
    let mut list = col()
        .key("panel-stack")
        .w_full()
        .gap(STACK_ROW_GAP)
        .pt(STACK_ROW_GAP);
    let visible: Vec<&StackEntry> = rec.entries_at(place).iter().rev().collect();
    let raw = rec.raw().filter(|_| place == Place::Stack);
    let has_raw = raw.is_some();
    if visible.is_empty() && !has_raw {
        return PanelParts::new(
            header,
            list.child(text(empty).font(type_::BODY).color(t.text_secondary)),
        );
    }

    let n = visible.len();
    let drag = s.session.drags.stack;
    let drag_in = |entries: &[&StackEntry]| drag.filter(|d| entries.iter().any(|e| d.is(e.id())));
    let top_drag = drag_in(&visible);
    let subs: Vec<Vec<&StackEntry>> = visible
        .iter()
        .map(|e| match e {
            StackEntry::Masked(m) => m.entries().iter().rev().collect(),
            StackEntry::Tool(_) => Vec::new(),
        })
        .collect();
    let pitches = pitches_of(&visible);
    let model = std::rc::Rc::new(stack_move::Model {
        groups: visible
            .iter()
            .zip(&subs)
            .map(|(e, sub)| stack_move::Group {
                id: e.id(),
                mask: matches!(e, StackEntry::Masked(_)),
                subs: sub
                    .iter()
                    .map(|e| stack_move::Sub {
                        id: e.id(),
                        movable: moves_between_lists(eng, e),
                        rows: rows_of(e),
                    })
                    .collect(),
                movable: moves_between_lists(eng, e),
            })
            .collect(),
    });
    let cross = drag.and_then(|d| Some((d, d.cross?)));
    let cross_fn = |id: InstanceId| -> CrossFn {
        let model = model.clone();
        std::rc::Rc::new(move |dy| model.cross(id, dy))
    };
    let shift = |id: InstanceId| {
        (cross.and_then(|(d, c)| Some(model.shift(id, d.entry()?, c)))).unwrap_or(0.0)
    };
    let glide = |r: El, y: f32| {
        r.offset(0.0, y)
            .offset_motion(MotionCurve::tween(STACK_DRAG_ANIM_SECS, Easing::EASE_OUT))
    };
    let flies = |r: El, id: InstanceId| {
        r.matched(format!("stack-entry-{}", id.number()))
            .matched_motion(MotionCurve::tween(STACK_DRAG_ANIM_SECS, Easing::EASE_OUT))
    };
    let indent = |id: InstanceId, sub: bool| match cross {
        Some((d, stack_move::Cross::Into { .. })) if d.is(id) && !sub => SUB_STACK_INDENT,
        Some((d, stack_move::Cross::Out { .. })) if d.is(id) => -SUB_STACK_INDENT,
        _ => 0.0,
    };
    let look = |r: El, id: InstanceId, sub: bool| {
        let r = match cross {
            Some((d, c)) if d.is(id) => {
                let refused = matches!(c, stack_move::Cross::Refused { .. });
                lift(r).opacity(if refused { 0.6 } else { 1.0 })
            }
            _ => r,
        };
        r.offset(indent(id, sub), 0.0)
            .offset_motion(MotionCurve::tween(STACK_DRAG_ANIM_SECS, Easing::EASE_OUT))
    };
    let held = |r: El, d: StackDrag, parent: f32| {
        r.offset(0.0, d.dy - parent)
            .offset_motion(Anim::INSTANT)
            .paint_order(10)
    };
    let accent = tok::accent(0, true);
    let target = |r: El, id: InstanceId| match cross.map(|(_, c)| c) {
        Some(stack_move::Cross::Into { mask, .. }) if mask == id => r.border(2.0, accent),
        Some(stack_move::Cross::Refused { mask }) if mask == id => r.border(2.0, DANGER),
        _ => r,
    };

    let mut rows = col()
        .key("stack-rows")
        .w_full()
        .gap(STACK_ROW_GAP)
        .growth(GrowthSpec::default());

    for (display_idx, (entry, sub)) in visible.iter().zip(&subs).enumerate() {
        let id = entry.id();
        let handle = drag_handle(
            drag,
            RowSlot {
                row: DragRow::Entry(id),
                index: display_idx,
                last_index: if has_raw { n } else { n.saturating_sub(1) },
                pitches: pitches.clone(),
            },
            &entry_label(s, eng, rec, entry),
            Some(cross_fn(id)),
            move |s, d| drop_stack_row(s, place, id, d, n, has_raw),
        );
        let r = target(stack_row(s, eng, rec, entry, handle), id);
        let place_top = |r: El| match cross {
            Some((d, _)) if d.is(id) => held(r, d, 0.0),
            Some(_) => glide(r, shift(id)),
            None => reorder_row(top_drag, DragRow::Entry(id), display_idx, n, r),
        };
        if sub.is_empty() {
            let r = row()
                .key(format!("entry-top-{}", id.number()))
                .w_full()
                .child(look(r, id, false));
            rows = rows.child(flies(place_top(r), id));
            continue;
        }
        let inner = Place::Mask(id);
        let sub_drag = drag_in(sub);
        let m = sub.len();
        let sub_pitches = pitches_of(sub);
        let holds = cross.is_some_and(|(d, _)| sub.iter().any(|e| d.is(e.id())));
        let base = if holds { 0.0 } else { shift(id) };
        let mut group = col()
            .key(format!("entry-group-{}", id.number()))
            .w_full()
            .gap(STACK_ROW_GAP)
            .child(if holds { glide(r, shift(id)) } else { r });
        for (i, e) in sub.iter().enumerate() {
            let sub_id = e.id();
            let handle = drag_handle(
                drag,
                RowSlot {
                    row: DragRow::Entry(sub_id),
                    index: i,
                    last_index: m - 1,
                    pitches: sub_pitches.clone(),
                },
                &entry_label(s, eng, rec, e),
                Some(cross_fn(sub_id)),
                move |s, d| match d.cross {
                    Some(c) => drop_across(s, place, sub_id, c),
                    None if d.to_display != d.from_display => {
                        reorder_entry(s, inner, sub_id, m - 1 - d.to_display);
                    }
                    None => {}
                },
            );
            let r = look(stack_row(s, eng, rec, e, handle), sub_id, true);
            let r = col()
                .key(format!("entry-sub-{}", sub_id.number()))
                .w_full()
                .gap(STACK_ROW_GAP)
                .pl(SUB_STACK_INDENT)
                .child(r)
                .children(rows_inside(s, eng, rec, e));
            let r = match cross {
                Some((d, _)) if d.is(sub_id) => held(r, d, base),
                Some(_) => glide(r, shift(sub_id) - base),
                None => reorder_row(sub_drag, DragRow::Entry(sub_id), i, m, r),
            };
            group = group.child(flies(r, sub_id));
        }
        rows = rows.child(if holds {
            glide(group, 0.0)
        } else {
            place_top(group)
        });
    }

    list = list.child(rows);

    if let Some(raw) = raw {
        if let Some(d) = top_drag
            && d.cross.is_none()
            && d.to_display >= n
        {
            list = list.child(
                el().key("stack-drop-indicator")
                    .w_full()
                    .h(3.0)
                    .radius(1.5)
                    .paint_order(20)
                    .fill(DANGER)
                    .a11y_hidden(),
            );
        }
        let raw_row = row()
            .key(crate::stack_panel::keys::ENTRY_RAW)
            .w_full()
            .h(STACK_ROW_H)
            .px(12.0)
            .gap(8.0)
            .center_y()
            .radius(12.0)
            .fill(t.bg.alpha(0.45))
            .hover(t.hover)
            .press(t.press)
            .opacity(0.85)
            .child(icon(s, UiIcon::Raw, 18.0))
            .child(
                text(format!("RAW · {}", demosaic_name(eng, raw)))
                    .font(type_::LABEL)
                    .color(t.text_secondary)
                    .grow(1.0),
            )
            .child(
                text("fixed")
                    .font(type_::LABEL)
                    .color(t.text_secondary)
                    .opacity(0.7),
            )
            .on_press(|s: &mut State| {
                s.open_panel(EditorPanel::Raw {
                    lens_profiles: false,
                });
            });
        list = list.child(raw_row);
    }
    PanelParts::new(header, list)
}

fn rows_of(entry: &StackEntry) -> usize {
    match entry {
        StackEntry::Tool(_) => 1,
        StackEntry::Masked(m) => 1 + m.entries().iter().map(rows_of).sum::<usize>(),
    }
}

fn pitches_of(entries: &[&StackEntry]) -> Pitches {
    let heights = entries.iter().map(|e| rows_of(e) as f32 * STACK_ROW_PITCH);
    heights.collect()
}

fn rows_inside(s: &State, eng: &Engine, rec: &EditRecord, entry: &StackEntry) -> Vec<El> {
    let StackEntry::Masked(m) = entry else {
        return Vec::new();
    };
    let nested = m.entries().iter().rev().map(|e| {
        let no_handle = el().size(HANDLE_W, STACK_ROW_H).a11y_hidden();
        col()
            .key(format!("entry-nested-{}", e.id().number()))
            .w_full()
            .gap(STACK_ROW_GAP)
            .pl(SUB_STACK_INDENT)
            .child(stack_row(s, eng, rec, e, no_handle))
            .children(rows_inside(s, eng, rec, e))
    });
    nested.collect()
}

const HANDLE_W: f32 = 32.0;

pub(crate) const SUB_STACK_INDENT: f32 = 28.0;

pub(crate) fn entry_label(s: &State, eng: &Engine, rec: &EditRecord, entry: &StackEntry) -> String {
    match entry {
        StackEntry::Tool(inst) => instance_name(eng, rec, inst),
        StackEntry::Masked(m) => s.mask_names().title(m.id()).to_string(),
    }
}

pub(crate) fn demosaic_name(eng: &Engine, raw: &RawBlock) -> String {
    let id = raw.demosaic.tool();
    (eng.registry().tool(id)).map_or_else(|| id.0.clone(), |d| d.name.clone())
}

pub(crate) fn row_name(
    s: &State,
    eng: &Engine,
    rec: &EditRecord,
    entry: &StackEntry,
) -> (String, bool) {
    let flag = match entry {
        StackEntry::Tool(inst) => crate::tool_sources_ui::row_flag(s, eng, inst),
        StackEntry::Masked(_) => None,
    };
    let missing = (flag.as_ref()).is_some_and(crate::tool_sources_ui::RowFlag::skipped);
    let name = flag.map_or_else(
        || entry_label(s, eng, rec, entry),
        crate::tool_sources_ui::RowFlag::into_label,
    );
    (name, missing)
}

pub(crate) fn open_row(s: &mut State, id: InstanceId, missing: bool) {
    if missing {
        s.session.drags.stack = None;
        crate::tool_sources_ui::open_missing(s, id);
    } else {
        open_entry(s, id);
    }
}

pub(crate) fn stack_row(
    s: &State,
    eng: &Engine,
    rec: &EditRecord,
    entry: &StackEntry,
    handle: El,
) -> El {
    let id = entry.id();
    let (name, missing) = row_name(s, eng, rec, entry);
    let delete_label = format!("Delete {name}");
    let (icon_id, enabled, edit_icon, edit_label) = match entry {
        StackEntry::Tool(inst) => (
            IconId::Tool(inst.tool()),
            inst.enabled(),
            UiIcon::Raw,
            "Edit tool",
        ),
        StackEntry::Masked(m) if m.preset().is_some() => (
            IconId::Ui(UiIcon::Preset),
            m.enabled,
            UiIcon::Preset,
            "Change preset",
        ),
        StackEntry::Masked(m) => (
            IconId::Ui(UiIcon::Mask),
            m.enabled,
            UiIcon::Mask,
            "Edit mask",
        ),
    };
    let row_btn = |key: String, ic: UiIcon, label: &str| entry_button(s, key, ic, label);
    let edit = move |s: &mut State| open_row(s, id, missing);
    entry_row(
        crate::stack_panel::keys::entry(id),
        s.open_committed_tool() == Some(id),
    )
    .child(handle)
    .child(icon(s, icon_id, 20.0).opacity(if missing { 0.4 } else { 1.0 }))
    .child(rename::name_button(s, id, name, enabled && !missing).h(48.0))
    .child(
        el().key(crate::stack_panel::keys::entry_open(id))
            .grow(1.0)
            .h(48.0)
            .a11y_hidden()
            .on_press(edit),
    )
    .child(row_btn(keys::stack_edit(id), edit_icon, edit_label).on_press(edit))
    .child(
        row_btn(
            keys::toggle(id),
            if enabled { UiIcon::On } else { UiIcon::Off },
            "Enable or disable",
        )
        .on_press(move |s: &mut State| toggle_entry(s, id)),
    )
    .child(
        row_btn(keys::remove(id), UiIcon::Close, &delete_label)
            .on_press(move |s: &mut State| remove_entry(s, id)),
    )
}

pub(crate) type Pitches = std::rc::Rc<[f32]>;

pub(crate) struct RowSlot {
    row: DragRow,
    index: usize,
    last_index: usize,
    pitches: Pitches,
}

impl RowSlot {
    pub(crate) fn among_single_rows(row: DragRow, index: usize, rows: usize) -> Self {
        Self {
            row,
            index,
            last_index: rows.saturating_sub(1),
            pitches: vec![STACK_ROW_PITCH; rows].into(),
        }
    }
}

pub(crate) fn drop_slot(pitches: &[f32], from: usize, dy: f32, max: usize) -> usize {
    let pitch = |i: usize| pitches.get(i).copied().unwrap_or(STACK_ROW_PITCH);
    let (mut to, mut travel) = (from, 0.0);
    if dy > 0.0 {
        while to < max && dy > travel + pitch(to + 1) * 0.5 {
            travel += pitch(to + 1);
            to += 1;
        }
    } else {
        while to > 0 && -dy > travel + pitch(to - 1) * 0.5 {
            travel += pitch(to - 1);
            to -= 1;
        }
    }
    to.min(max)
}

pub(crate) fn reorder_handle(
    drag: Option<StackDrag>,
    slot: RowSlot,
    name: &str,
    drop: impl Fn(&mut State, usize) + 'static,
) -> El {
    drag_handle(drag, slot, name, None, move |s, d| {
        if d.to_display != d.from_display {
            drop(s, d.to_display);
        }
    })
}

pub(crate) type CrossFn = std::rc::Rc<dyn Fn(f32) -> Option<stack_move::Cross>>;

pub(crate) fn drag_handle(
    drag: Option<StackDrag>,
    slot: RowSlot,
    name: &str,
    cross: Option<CrossFn>,
    drop: impl Fn(&mut State, StackDrag) + 'static,
) -> El {
    let RowSlot {
        row,
        index,
        last_index,
        pitches,
    } = slot;
    let t = tok::theme(true);
    let is_dragged = drag.is_some_and(|d| d.row == row);
    el().size(HANDLE_W, STACK_ROW_H)
        .center()
        .into_button(row.key(), format!("Reorder {name}"), ButtonFeel::Plain)
        .el()
        .touch_drags_at_once()
        .shape_with(move |sz, _| {
            widgets::grip_shape(
                sz,
                if is_dragged {
                    tok::accent(0, true)
                } else {
                    t.text_secondary.alpha(0.75)
                },
            )
        })
        .on_drag(move |s: &mut State, d: &mut Drag, tx| match d.phase {
            Phase::Down => {
                s.session.drags.stack = Some(StackDrag {
                    row,
                    from_display: index,
                    to_display: index,
                    dy: 0.0,
                    pitch: pitches.get(index).copied().unwrap_or(STACK_ROW_PITCH),
                    cross: None,
                    finger: FingerOnTheList::pressed(s, d.window_point()[1]),
                });
            }
            Phase::Move => {
                let Some(held) = s.session.drags.stack.filter(|held| held.row == row) else {
                    return;
                };
                tx.animated();
                let finger = held.finger.moved(s, row, d.window_point()[1], tx);
                let dy = finger.travel_over_the_list();
                s.session.drags.stack = Some(StackDrag {
                    row,
                    from_display: index,
                    to_display: drop_slot(&pitches, index, dy, last_index),
                    dy,
                    pitch: pitches.get(index).copied().unwrap_or(STACK_ROW_PITCH),
                    cross: cross.as_ref().and_then(|f| f(dy)),
                    finger,
                });
            }
            Phase::Up => {
                tx.animated();
                if let Some(active) = s.session.drags.stack.take()
                    && !d.cancelled()
                {
                    drop(s, active);
                }
            }
        })
}

pub(crate) fn reorder_row(
    drag: Option<StackDrag>,
    row: DragRow,
    index: usize,
    n: usize,
    r: El,
) -> El {
    let Some(d) = drag.filter(|d| d.row == row) else {
        let shift = drag.map_or(0.0, |d| {
            let to = d.to_display.min(n.saturating_sub(1));
            if d.from_display < to && index > d.from_display && index <= to {
                -d.pitch
            } else if to < d.from_display && index >= to && index < d.from_display {
                d.pitch
            } else {
                0.0
            }
        });
        return r
            .offset(0.0, shift)
            .offset_motion(MotionCurve::tween(STACK_DRAG_ANIM_SECS, Easing::EASE_OUT));
    };
    lifted_row(r, 0.0, d.dy)
}

pub(crate) fn lifted_row(r: El, x: f32, y: f32) -> El {
    lift(r)
        .offset(x, y)
        .offset_motion(Anim::INSTANT)
        .paint_order(10)
}

pub(crate) fn lift(r: El) -> El {
    r.fill(Color {
        r: 0.052,
        g: 0.056,
        b: 0.068,
        a: 1.0,
    })
    .box_shadow(Shadow {
        blur: 14.0,
        y: 6.0,
        color: Color::BLACK.alpha(0.55),
        ..Shadow::default()
    })
}

pub(crate) fn moves_between_lists(eng: &Engine, e: &StackEntry) -> bool {
    match e {
        StackEntry::Tool(i) => eng
            .registry()
            .tool(i.tool())
            .is_some_and(|d| addable(d) && !d.changes_frame()),
        StackEntry::Masked(_) => false,
    }
}

pub(crate) fn drop_stack_row(
    s: &mut State,
    place: Place,
    id: InstanceId,
    d: StackDrag,
    n: usize,
    has_raw: bool,
) {
    if let Some(c) = d.cross {
        return drop_across(s, place, id, c);
    }
    if d.to_display == d.from_display {
        return;
    }
    if has_raw && d.to_display >= n {
        s.toast_what_happened("Tools cannot move below RAW demosaic", ToastKind::Error);
        return;
    }
    reorder_entry(s, place, id, n.saturating_sub(1 + d.to_display));
}

pub(crate) fn drop_across(s: &mut State, place: Place, id: InstanceId, c: stack_move::Cross) {
    match c {
        stack_move::Cross::Into { mask, at } => {
            move_entry(s, id, Place::Mask(mask), at);
        }
        stack_move::Cross::Out { at } => {
            move_entry(s, id, place, at);
        }
        stack_move::Cross::Refused { .. } => {}
    }
}

pub(crate) fn entry_row(key: String, current: bool) -> El {
    let t = tok::theme(true);
    row()
        .key(key)
        .w_full()
        .h(STACK_ROW_H)
        .px(4.0)
        .gap(2.0)
        .center_y()
        .radius(12.0)
        .fill(if current {
            t.control_off
        } else {
            t.bg.alpha(0.55)
        })
}

pub(crate) fn entry_name(name: String, enabled: bool) -> El {
    let t = tok::theme(true);
    text(name)
        .font(type_::BODY)
        .color(if enabled { t.text } else { t.text_secondary })
        .grow(1.0)
        .min_w(0.0)
        .pl(4.0)
        .truncate()
}

pub(crate) fn entry_button<'i>(
    s: &State,
    key: String,
    ic: impl Into<IconId<'i>>,
    label: &str,
) -> El {
    Button::new(key, label, ButtonStyle::Entry).icon(s, ic).el()
}

pub(crate) mod keys {
    use prism_core::edit::InstanceId;

    pub(crate) const ENTRY_RAW: &str = "entry-raw";
    pub(crate) const STACK_HEADER: &str = "stack-header";

    pub(crate) fn entry(id: InstanceId) -> String {
        format!("entry-{}", id.number())
    }

    pub(crate) fn drag(id: InstanceId) -> String {
        format!("drag-{}", id.number())
    }

    pub(crate) fn entry_open(id: InstanceId) -> String {
        format!("entry-open-{}", id.number())
    }

    pub(crate) fn stack_edit(id: InstanceId) -> String {
        format!("stack-edit-{}", id.number())
    }

    pub(crate) fn remove(id: InstanceId) -> String {
        format!("remove-{}", id.number())
    }

    pub(crate) fn toggle(id: InstanceId) -> String {
        format!("toggle-{}", id.number())
    }
}
