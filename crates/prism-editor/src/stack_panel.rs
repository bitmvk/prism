//! The stack panel: its rows, drag-to-reorder and drops across lists.

use super::*;

/// Duration of stack drag-and-drop sibling shift and drop-glide ease-out animation (seconds).
pub(crate) const STACK_DRAG_ANIM_SECS: f32 = 0.18;

/// Stack row layout dimensions (points), shared between layout and drag-and-drop hit math.
pub(crate) const STACK_ROW_H: f32 = 48.0;

pub(crate) const STACK_ROW_GAP: f32 = 4.0;

pub(crate) const STACK_ROW_PITCH: f32 = STACK_ROW_H + STACK_ROW_GAP;

/// Active drag-and-drop reorder gesture of the stack panel or a mask's layer list.
#[derive(Clone, Copy, Debug, PartialEq)]
pub(crate) struct StackDrag {
    /// The dragged stack entry or mask layer.
    pub(crate) id: InstanceId,
    /// Visual row index (0 = top of list).
    pub(crate) from_display: usize,
    /// Target visual row index (0..len; in the stack, `len` means dragged into the RAW block).
    pub(crate) to_display: usize,
    /// Vertical pointer offset from drag start, in points.
    pub(crate) dy: f32,
    /// Height of the dragged row with the gap after it: how far the others move aside.
    pub(crate) pitch: f32,
    /// In the stack panel, where the row lands when that is another list (into a mask, or
    /// out of one), or the mask that refuses it; `to_display` then means nothing.
    pub(crate) cross: Option<stack_move::Cross>,
}

/// The tools of the place being edited as a bottom-to-top stack: last-applied at the top,
/// first-applied at the bottom (with any RAW demosaic block fixed below it). Flat, borderless
/// rows animate smoothly into their new slots during drag, and a dropped row glides from the
/// finger into its final slot.
pub(crate) fn stack_panel(s: &State, eng: &Engine, rec: &EditRecord) -> PanelParts {
    let t = tok::theme(true);
    let place = place(s);
    let (title, empty) = match place {
        Place::Stack => ("Stack", "No tools yet. Tap a tool icon below."),
        Place::Mask(_) => ("Adjustments", "No adjustments yet. Tap a tool icon below."),
    };
    let header = row()
        .key("stack-header")
        .w_full()
        .h(PANEL_HEADER_H)
        .center_y()
        .child(
            text(format!("{title} · runs bottom to top"))
                .key("stack-header-title")
                .font(type_::SECTION)
                .color(t.text_secondary)
                .grow(1.0),
        );
    let mut list = col()
        .key("panel-stack")
        .w_full()
        .gap(STACK_ROW_GAP)
        .pt(STACK_ROW_GAP);
    // Display top-to-bottom as last-applied to first-applied.
    let visible: Vec<&StackEntry> = place.entries(rec).iter().rev().collect();
    let raw = rec.raw.as_ref().filter(|_| place == Place::Stack);
    let has_raw = raw.is_some();
    if visible.is_empty() && !has_raw {
        return PanelParts::new(
            header,
            list.child(text(empty).font(type_::BODY).color(t.text_secondary)),
        );
    }

    let n = visible.len();
    let drag = s.stack_drag;
    // A drag moves rows within one list (the stack, or one mask's adjustments), or an
    // adjustment between them ([`stack_move`]).
    let drag_in = |entries: &[&StackEntry]| drag.filter(|d| entries.iter().any(|e| d.id == e.id()));
    let top_drag = drag_in(&visible);
    // Each row's adjustments are listed under it, so rows differ in height.
    let subs: Vec<Vec<&StackEntry>> = visible
        .iter()
        .map(|e| match e {
            StackEntry::Masked(m) => m.entries.iter().rev().collect(),
            StackEntry::Tool(_) => Vec::new(),
        })
        .collect();
    let pitches: Pitches = subs
        .iter()
        .map(|sub| (1 + sub.len()) as f32 * STACK_ROW_PITCH)
        .collect();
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
    // During a drag between lists, how far row `id` moves aside.
    let shift = |id: InstanceId| cross.map_or(0.0, |(d, c)| model.shift(id, d.id, c));
    let glide = |r: El, y: f32| {
        r.offset(0.0, y)
            .offset_motion(MotionCurve::tween(STACK_DRAG_ANIM_SECS, Easing::EASE_OUT))
    };
    // A row that may land in another list flies there from where it was released: moving
    // between lists remounts it under its new parent.
    let flies = |r: El, id: InstanceId| {
        r.matched(format!("stack-entry-{}", id.0))
            .matched_motion(MotionCurve::tween(STACK_DRAG_ANIM_SECS, Easing::EASE_OUT))
    };
    // How far row `id` sits from its list's indent while held: indented while it would land
    // inside a mask, out-dented while it would leave one.
    let indent = |id: InstanceId, sub: bool| match cross {
        Some((d, stack_move::Cross::Into { .. })) if d.id == id && !sub => SUB_STACK_INDENT,
        Some((d, stack_move::Cross::Out { .. })) if d.id == id => -SUB_STACK_INDENT,
        _ => 0.0,
    };
    // A row's look inside its slot: lifted while held across lists (dimmed where it is
    // refused), and shifted sideways by its indent. The indent eases while the finger moves it up and
    // down at once, so the look carries the sideways offset and the slot the vertical one.
    let look = |r: El, id: InstanceId, sub: bool| {
        let r = match cross {
            Some((d, c)) if d.id == id => {
                let refused = matches!(c, stack_move::Cross::Refused { .. });
                lift(r).opacity(if refused { 0.6 } else { 1.0 })
            }
            _ => r,
        };
        r.offset(indent(id, sub), 0.0)
            .offset_motion(MotionCurve::tween(STACK_DRAG_ANIM_SECS, Easing::EASE_OUT))
    };
    // The held row's slot, `parent` points below where its list puts it: it follows the
    // finger.
    let held = |r: El, d: StackDrag, parent: f32| {
        r.offset(0.0, d.dy - parent)
            .offset_motion(Anim::INSTANT)
            .paint_order(10)
    };
    let accent = tok::accent(0, true);
    // A mask's row under a held adjustment shows it will take it, or that it can't.
    let target = |r: El, id: InstanceId| match cross.map(|(_, c)| c) {
        Some(stack_move::Cross::Into { mask, .. }) if mask == id => r.border(2.0, accent),
        Some(stack_move::Cross::Refused { mask }) if mask == id => r.border(2.0, ERROR_RED),
        _ => r,
    };

    let mut rows = col()
        .key("stack-rows")
        .w_full()
        .gap(STACK_ROW_GAP)
        .growth(GrowthSpec::default());

    for (display_idx, (entry, sub)) in visible.iter().zip(&subs).enumerate() {
        let id = entry.id();
        let max_drag = if has_raw { n } else { n.saturating_sub(1) };
        let handle = drag_handle(
            drag,
            id,
            display_idx,
            max_drag,
            pitches.clone(),
            &entry_label(eng, rec, entry),
            Some(cross_fn(id)),
            move |s, d| drop_stack_row(s, place, id, d, n, has_raw),
        );
        let r = target(stack_row(s, eng, rec, entry, place, handle), id);
        let place_top = |r: El| match cross {
            Some((d, _)) if d.id == id => held(r, d, 0.0),
            Some(_) => glide(r, shift(id)),
            None => reorder_row(top_drag, id, display_idx, n, r),
        };
        if sub.is_empty() {
            // Its slot stays the same element while it is held, so the indent eases.
            let r = row()
                .key(format!("entry-top-{}", id.0))
                .w_full()
                .child(look(r, id, false));
            rows = rows.child(flies(place_top(r), id));
            continue;
        }
        // A mask's adjustments, indented under it: their own list, run bottom to top.
        let inner = Place::Mask(id);
        let sub_drag = drag_in(sub);
        let m = sub.len();
        // While one of its entries is held outside its list, the group stays put and each of
        // its rows moves on its own, so the held one follows the finger exactly (not offset
        // by the group's glide).
        let holds = cross.is_some_and(|(d, _)| sub.iter().any(|e| e.id() == d.id));
        let base = if holds { 0.0 } else { shift(id) };
        let mut group = col()
            .key(format!("entry-group-{}", id.0))
            .w_full()
            .gap(STACK_ROW_GAP)
            .child(if holds { glide(r, shift(id)) } else { r });
        for (i, e) in sub.iter().enumerate() {
            let sub_id = e.id();
            let handle = drag_handle(
                drag,
                sub_id,
                i,
                m - 1,
                uniform_pitches(m),
                &entry_label(eng, rec, e),
                Some(cross_fn(sub_id)),
                move |s, d| match d.cross {
                    Some(c) => drop_across(s, place, sub_id, c),
                    None if d.to_display != d.from_display => {
                        reorder_entry(s, inner, sub_id, m - 1 - d.to_display);
                    }
                    None => {}
                },
            );
            let r = stack_row(s, eng, rec, e, inner, handle);
            // Keyed, so a row landing among them is a new element (its flight's destination)
            // rather than taking over a neighbour's.
            let r = row()
                .key(format!("entry-sub-{}", sub_id.0))
                .w_full()
                .pl(SUB_STACK_INDENT)
                .child(look(r, sub_id, true));
            let r = match cross {
                Some((d, _)) if d.id == sub_id => held(r, d, base),
                Some(_) => glide(r, shift(sub_id) - base),
                None => reorder_row(sub_drag, sub_id, i, m, r),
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

    // Fixed RAW demosaic block at the bottom of the stack when editing a RAW photo.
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
                    .fill(ERROR_RED)
                    .a11y_hidden(),
            );
        }
        let demosaic_name = eng
            .registry()
            .tool(&raw.demosaic.tool)
            .map(|d| d.name.clone())
            .unwrap_or_else(|| raw.demosaic.tool.0.clone());
        let raw_row = row()
            .key("entry-raw")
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
            .child(icon(s, "ui:raw", 18.0))
            .child(
                text(format!("RAW · {demosaic_name}"))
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
                close_panels(s);
                s.raw_open = true;
                s.lens_profiles_open = false;
            });
        list = list.child(raw_row);
    }
    PanelParts::new(header, list)
}

/// How far the stack panel indents a mask's adjustments under it.
pub(crate) const SUB_STACK_INDENT: f32 = 28.0;

/// A stack entry's name.
pub(crate) fn entry_label(eng: &Engine, rec: &EditRecord, entry: &StackEntry) -> String {
    match entry {
        StackEntry::Tool(inst) => instance_name(eng, rec, inst),
        StackEntry::Masked(m) => masks::mask_title(rec, m.id),
    }
}

/// A stack panel row of `entry`, in the list of `place`: its handle, icon and name (tapping the
/// name renames it), and the buttons editing, showing or hiding, and deleting it (×, last). A mask's edit
/// enters Mask mode with it selected; an adjustment in a mask enters it with that mask selected
/// and the adjustment open.
pub(crate) fn stack_row(
    s: &State,
    eng: &Engine,
    rec: &EditRecord,
    entry: &StackEntry,
    place: Place,
    handle: El,
) -> El {
    let id = entry.id();
    let mut name = entry_label(eng, rec, entry);
    // A tool render skips (missing, or older than the edit) is drawn dimmed and says so; its
    // edit button explains, and offers to install it.
    let skipped = match entry {
        StackEntry::Tool(inst) => eng.skip_of(inst).map(|why| (inst, why)),
        StackEntry::Masked(_) => None,
    };
    if let Some((inst, why)) = skipped {
        let base = match inst.name.as_deref().map(str::trim).filter(|n| !n.is_empty()) {
            Some(own) => own.to_string(),
            None => crate::tool_sources::tool_name(s, &inst.tool.0),
        };
        name = crate::tool_sources_ui::skipped_label(&base, why);
    }
    let delete_label = format!("Delete {name}");
    // The pencil means rename (beside the name), so the edit buttons use the icons of what
    // they open.
    let (icon_id, enabled, edit_icon, edit_label) = match entry {
        StackEntry::Tool(inst) => (inst.tool.0.as_str(), inst.enabled, "ui:raw", "Edit tool"),
        StackEntry::Masked(m) => ("ui:mask", m.enabled, "ui:mask", "Edit mask"),
    };
    let is_mask = matches!(entry, StackEntry::Masked(_));
    // Within the place being edited an adjustment opens in place; under a mask of the photo's
    // stack it opens in Mask mode on that mask.
    let mask = match place {
        Place::Mask(mask) if s.masks.open_mask() != Some(mask) => Some(mask),
        _ => None,
    };
    let row_btn =
        |key: &str, ic: &str, label: &str| entry_button(s, format!("{key}-{}", id.0), ic, label);
    let missing = skipped.is_some();
    let edit = move |s: &mut State| {
        s.stack_drag = None;
        if missing {
            crate::tool_sources_ui::open_missing(s, id);
        } else if is_mask {
            masks::enter(s, Some(id));
        } else if let Some(mask) = mask {
            masks::enter(s, Some(mask));
            s.set_selected(Some(id));
        } else {
            switch_instance(s, id);
        }
    };
    entry_row(format!("entry-{}", id.0), s.selected == Some(id))
        .child(handle)
        .child(icon(s, icon_id, 20.0).opacity(if missing { 0.4 } else { 1.0 }))
        .child(rename::name_button(s, id, name, enabled && !missing).h(48.0))
        // The blank rest of the row opens it, as the edit button does (as a mask layer's row).
        .child(
            el().key(format!("entry-open-{}", id.0))
                .grow(1.0)
                .h(48.0)
                .a11y_hidden()
                .on_press(edit),
        )
        .child(row_btn("stack-edit", edit_icon, edit_label).on_press(edit))
        .child(
            row_btn(
                "toggle",
                if enabled { "ui:on" } else { "ui:off" },
                "Enable or disable",
            )
            .on_press(move |s: &mut State| toggle_entry(s, id)),
        )
        // Deleting needs no confirmation: undo brings the entry back.
        .child(
            row_btn("remove", "ui:close", &delete_label)
                .on_press(move |s: &mut State| remove_entry(s, id)),
        )
}

/// Each row's height with the gap after it, top to bottom, in a reorderable list.
pub(crate) type Pitches = std::rc::Rc<[f32]>;

/// [`Pitches`] of `n` plain rows.
pub(crate) fn uniform_pitches(n: usize) -> Pitches {
    vec![STACK_ROW_PITCH; n].into()
}

/// The slot that row `from`, dragged `dy` points, lands in: past every row whose middle it
/// crossed, up to `max`. Slots past the last row (the RAW block) are one plain row high.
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

/// The drag handle of row `index` in a reorderable list (the stack, a mask's adjustments or
/// layers). `drag` is the active drag, `max` the last index a row may be dragged to, `pitches`
/// the rows' heights, and `drop` moves the row to where it was released when that is another
/// index.
pub(crate) fn reorder_handle(
    drag: Option<StackDrag>,
    id: InstanceId,
    index: usize,
    max: usize,
    pitches: Pitches,
    name: &str,
    drop: impl Fn(&mut State, usize) + 'static,
) -> El {
    drag_handle(drag, id, index, max, pitches, name, None, move |s, d| {
        if d.to_display != d.from_display {
            drop(s, d.to_display);
        }
    })
}

/// Works out where a stack panel row dragged some points lands outside its own list
/// ([`stack_move::Model::cross`]).
pub(crate) type CrossFn = std::rc::Rc<dyn Fn(f32) -> Option<stack_move::Cross>>;

/// [`reorder_handle`], whose drag may also land in another list (`cross`), and whose `drop`
/// gets the released drag to land.
#[allow(clippy::too_many_arguments)]
pub(crate) fn drag_handle(
    drag: Option<StackDrag>,
    id: InstanceId,
    index: usize,
    max: usize,
    pitches: Pitches,
    name: &str,
    cross: Option<CrossFn>,
    drop: impl Fn(&mut State, StackDrag) + 'static,
) -> El {
    let t = tok::theme(true);
    let is_dragged = drag.is_some_and(|d| d.id == id);
    el().key(format!("drag-{}", id.0))
        .size(32.0, 48.0)
        .center()
        .role("button")
        .label(format!("Reorder {name}"))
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
                s.stack_drag = Some(StackDrag {
                    id,
                    from_display: index,
                    to_display: index,
                    dy: 0.0,
                    pitch: pitches.get(index).copied().unwrap_or(STACK_ROW_PITCH),
                    cross: None,
                });
            }
            Phase::Move => {
                // Rune snaps drag-move commits by default; request animated commits so
                // sibling rows tween smoothly (`STACK_DRAG_ANIM_SECS`) to open the gap
                // while the dragged row tracks the finger via `offset_motion(Anim::INSTANT)`.
                tx.animated();
                s.stack_drag = Some(StackDrag {
                    id,
                    from_display: index,
                    to_display: drop_slot(&pitches, index, d.dy, max),
                    dy: d.dy,
                    pitch: pitches.get(index).copied().unwrap_or(STACK_ROW_PITCH),
                    cross: cross.as_ref().and_then(|f| f(d.dy)),
                });
            }
            Phase::Up => {
                tx.animated();
                if let Some(active) = s.stack_drag.take()
                    && !d.cancelled()
                {
                    drop(s, active);
                }
            }
        })
}

/// Positions row `index` of `n` in a reorderable list during `drag`, a drag in that list: the
/// dragged row is lifted and follows the finger, the others shift to open a gap at the drop
/// slot.
pub(crate) fn reorder_row(drag: Option<StackDrag>, id: InstanceId, index: usize, n: usize, r: El) -> El {
    let Some(d) = drag.filter(|d| d.id == id) else {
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

/// A dragged row, lifted and following the finger `(x, y)` points from its place.
pub(crate) fn lifted_row(r: El, x: f32, y: f32) -> El {
    lift(r)
        .offset(x, y)
        .offset_motion(Anim::INSTANT)
        .paint_order(10)
}

/// A dragged row's look: an opaque elevated surface, so it never bleeds sibling text through it.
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

/// Whether stack entry `e` may go inside a mask, or out of one: an adjustment, a tool the
/// tool row offers that leaves the frame alone (not geometry, not a RAW tool, and not a mask).
pub(crate) fn moves_between_lists(eng: &Engine, e: &StackEntry) -> bool {
    match e {
        StackEntry::Tool(i) => eng
            .registry()
            .tool(&i.tool)
            .is_some_and(|d| addable(d) && !d.changes_frame()),
        StackEntry::Masked(_) => false,
    }
}

/// Lands the stack panel's top-level row `id`, of `n` (above RAW when `has_raw`), released
/// as `d`: in another list, or at its slot in the stack.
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
        s.show_toast("Tools cannot move below RAW demosaic", ToastKind::Error);
        return;
    }
    // Map the visual index back to an entry index (reversed).
    reorder_entry(s, place, id, n.saturating_sub(1 + d.to_display));
}

/// Lands a row of the stack panel listing `place` dragged into another list
/// ([`stack_move::Cross`]): into a mask, or out of one into `place`.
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

/// The shared look of a tool-instance row (stack panel, instance dropdown, mask lists): a rounded
/// card, highlighted when it is the open instance.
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

/// An instance row's name, dimmed when the instance is disabled.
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

/// A borderless 48 dp action button on an instance row.
pub(crate) fn entry_button(s: &State, key: String, ic: &str, label: &str) -> El {
    let t = tok::theme(true);
    el().key(key)
        .size(48.0, 48.0)
        .radius(12.0)
        .center()
        .hover(t.hover)
        .press(t.press)
        .press_scale(0.94)
        .role("button")
        .label(label.to_string())
        .child(icon(s, ic, 19.0))
}
