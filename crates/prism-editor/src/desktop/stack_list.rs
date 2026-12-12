use super::*;
use rune::PointerPress;

const DEPTH_INDENT: f32 = 16.0;
const TOGGLE_W: f32 = 22.0;

pub(super) fn list(s: &State, eng: &Engine, rec: &EditRecord) -> El {
    let t = tok::theme(true);
    let place = place(s);
    let mut c = col().key("desk-stack-list").w_full().gap(1.0);
    let top_first: Vec<&StackEntry> = rec.entries_at(place).iter().rev().collect();
    let raw = rec.raw().filter(|_| place == Place::Stack);
    if top_first.is_empty() && raw.is_none() {
        return c.child(
            text("No tools yet. Add one from the panel on the right.")
                .key("desk-stack-empty")
                .font(ROW_FONT)
                .color(t.text_secondary)
                .wrap()
                .py(4.0),
        );
    }
    for e in top_first {
        c = c.child(entry_row(s, eng, rec, e, place, 0));
        if let StackEntry::Masked(m) = e
            && place == Place::Stack
        {
            for sub in m.entries().iter().rev() {
                c = c.child(entry_row(s, eng, rec, sub, Place::Mask(m.id()), 1));
            }
        }
    }
    if let Some(raw) = raw {
        let demosaic = eng
            .registry()
            .tool(raw.demosaic.tool())
            .map_or_else(|| raw.demosaic.tool().0.clone(), |d| d.name.clone());
        c = c.child(
            row()
                .key("desk-entry-raw")
                .w_full()
                .h(ROW_H)
                .pl(TOGGLE_W + 4.0)
                .gap(6.0)
                .center_y()
                .radius(5.0)
                .fill(if s.raw_open {
                    selected_fill()
                } else {
                    Color::TRANSPARENT
                })
                .hover(hover_fill())
                .role("button")
                .label(format!("RAW, {demosaic}"))
                .child(icon(s, "ui:raw", ROW_ICON).opacity(0.7))
                .child(
                    text(format!("RAW · {demosaic}"))
                        .font(ROW_FONT)
                        .color(t.text_secondary)
                        .grow(1.0)
                        .min_w(0.0)
                        .truncate(),
                )
                .on_press(|s: &mut State| {
                    close_panels(s);
                    s.raw_open = true;
                    s.lens_profiles_open = false;
                }),
        );
    }
    c
}

fn entry_row(
    s: &State,
    eng: &Engine,
    rec: &EditRecord,
    entry: &StackEntry,
    place: Place,
    depth: u8,
) -> El {
    let t = tok::theme(true);
    let id = entry.id();
    let flag = match entry {
        StackEntry::Tool(inst) => crate::tool_sources_ui::row_flag(s, eng, inst),
        StackEntry::Masked(_) => None,
    };
    let missing = flag.as_ref().is_some_and(crate::tool_sources_ui::RowFlag::skipped);
    let name = flag.map(crate::tool_sources_ui::RowFlag::into_label).unwrap_or_else(|| entry_label(eng, rec, entry));
    let (icon_id, enabled) = match entry {
        StackEntry::Tool(inst) => (inst.tool().0.as_str(), inst.enabled()),
        StackEntry::Masked(m) => ("ui:mask", m.enabled),
    };
    let is_mask = matches!(entry, StackEntry::Masked(_));
    let selected = s.session.doc.pending().is_none() && s.selected == Some(id) || s.masks.open_mask() == Some(id);
    let open = move |s: &mut State| open_entry(s, id, place, is_mask, missing);
    let toggle = row()
        .key(format!("desk-entry-toggle-{}", id.number()))
        .w(TOGGLE_W)
        .h(ROW_H)
        .center()
        .radius(4.0)
        .hover(hover_fill())
        .role("switch")
        .checked(enabled)
        .label(format!("Show {name}"))
        .help(if enabled { "Hide" } else { "Show" })
        .child(
            icon(s, if enabled { "ui:on" } else { "ui:off" }, 14.0).opacity(if enabled {
                0.75
            } else {
                0.45
            }),
        )
        .on_press(move |s: &mut State| toggle_entry(s, id));
    let delete = row()
        .key(format!("desk-entry-delete-{}", id.number()))
        .w(TOGGLE_W)
        .h(ROW_H)
        .center()
        .radius(4.0)
        .hover(hover_fill())
        .group_opacity(0.0, 1.0)
        .role("button")
        .label(format!("Delete {name}"))
        .help("Delete (Del)")
        .child(icon(s, "ui:close", 13.0))
        .on_press(move |s: &mut State| remove_entry(s, id));
    let menu_name = name.clone();
    row()
        .key(format!("desk-entry-{}", id.number()))
        .w_full()
        .h(ROW_H)
        .pl(f32::from(depth) * DEPTH_INDENT)
        .gap(4.0)
        .center_y()
        .radius(5.0)
        .fill(if selected {
            selected_fill()
        } else {
            Color::TRANSPARENT
        })
        .hover(hover_fill())
        .hover_group()
        .role("button")
        .label(name.clone())
        .child(toggle)
        .child(icon(s, icon_id, ROW_ICON).opacity(if enabled && !missing { 1.0 } else { 0.45 }))
        .child(
            row()
                .key(format!("desk-entry-name-{}", id.number()))
                .grow(1.0)
                .min_w(0.0)
                .h(ROW_H)
                .pl(2.0)
                .center_y()
                .child(
                    text(name)
                        .font(ROW_FONT)
                        .color(if enabled { t.text } else { t.text_secondary })
                        .min_w(0.0)
                        .truncate()
                        .a11y_hidden(),
                ),
        )
        .child(delete)
        .on_press(open)
        .on_double_press(move |s: &mut State, tx: &mut Tx| rename_in_place(s, id, tx))
        .on_secondary_press(move |s: &mut State, at: PointerPress, tx: &mut Tx| {
            open_entry_menu(s, id, place, is_mask, missing, &menu_name, at, tx);
        })
}

pub(super) fn rename_at(s: &State, id: InstanceId) -> Option<rename::InlineAt> {
    let rec = s.session.doc.rec()?;
    if !s.sides.shown(Side::Left) {
        return None;
    }
    let depth = if rec.stack().iter().any(|e| e.id() == id) {
        0.0
    } else {
        DEPTH_INDENT
    };
    let lead = depth + TOGGLE_W + 4.0 + ROW_ICON + 4.0;
    Some(rename::InlineAt {
        anchor: format!("desk-entry-name-{}", id.number()),
        anchor_h: ROW_H,
        width: (s.sides.content_w(Side::Left) - lead - 4.0 - TOGGLE_W).max(60.0),
    })
}

fn rename_in_place(s: &mut State, id: InstanceId, tx: &mut Tx) {
    match rename_at(s, id) {
        Some(at) => rename::open_inline(s, id, at, tx),
        None => rename::open(s, id, tx.clock().max(s.clock)),
    }
}

fn open_entry(s: &mut State, id: InstanceId, place: Place, is_mask: bool, missing: bool) {
    s.session.drags.stack = None;
    if missing {
        crate::tool_sources_ui::open_missing(s, id);
    } else if is_mask {
        masks::enter(s, Some(id));
    } else if let Place::Mask(mask) = place
        && s.masks.open_mask() != Some(mask)
    {
        masks::enter(s, Some(mask));
        s.set_selected(Some(id));
    } else {
        switch_instance(s, id);
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Move {
    Up,
    Down,
}

pub(crate) fn move_target(s: &State, place: Place, id: InstanceId, to: Move) -> Option<usize> {
    let entries = s.session.doc.rec()?.entries_at(place);
    let at = index_of_entry(entries, id)?;
    match to {
        Move::Up => (at + 1 < entries.len()).then_some(at + 1),
        Move::Down => at.checked_sub(1),
    }
}

#[allow(clippy::too_many_arguments)]
fn open_entry_menu(
    s: &mut State,
    id: InstanceId,
    place: Place,
    is_mask: bool,
    missing: bool,
    name: &str,
    at: PointerPress,
    tx: &mut Tx,
) {
    let enabled = s.find_instance(id).map(|i| i.enabled()).or_else(|| {
        let rec = s.session.doc.rec()?;
        rec.find_mask_stack(id).map(|m| m.enabled)
    });
    let up = move_target(s, place, id, Move::Up);
    let down = move_target(s, place, id, Move::Down);
    let menu = context_menu([
        ("open", format!("Edit {name}"), true),
        ("rename", "Rename…".to_string(), !missing),
        (
            "toggle",
            if enabled == Some(false) {
                "Show"
            } else {
                "Hide"
            }
            .to_string(),
            enabled.is_some(),
        ),
        ("-", String::new(), true),
        ("up", "Move up".to_string(), up.is_some()),
        ("down", "Move down".to_string(), down.is_some()),
        ("-", String::new(), true),
        ("delete", "Delete".to_string(), true),
    ]);
    tx.popup_menu(
        menu,
        at,
        move |s: &mut State, picked: Option<&str>, tx: &mut Tx| match picked {
            Some("open") => open_entry(s, id, place, is_mask, missing),
            Some("rename") => rename_in_place(s, id, tx),
            Some("toggle") => toggle_entry(s, id),
            Some("up") => {
                if let Some(to) = up {
                    reorder_entry(s, place, id, to);
                }
            }
            Some("down") => {
                if let Some(to) = down {
                    reorder_entry(s, place, id, to);
                }
            }
            Some("delete") => remove_entry(s, id),
            _ => {}
        },
    );
}
