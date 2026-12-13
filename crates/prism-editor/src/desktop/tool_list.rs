use crate::Unavailable;
use super::*;
use crate::tool_row::{CATEGORIES, Cell, offered, open_cell};
use rune::{Edge, GrowthSpec, Transition};

const USED_DOT: f32 = 6.0;
const CHEVRON: f32 = 12.0;
const ACTION: f32 = 22.0;
const ACTION_ICON: f32 = 14.0;

fn open_tool(s: &State) -> Option<ToolId> {
    match panel_view(s) {
        PanelView::Tool(id) => s.find_instance(id).map(|i| i.tool().clone()),
        _ => None,
    }
}

pub(super) fn crops(s: &State, id: InstanceId) -> bool {
    s.find_instance(id)
        .is_some_and(|i| crate::editor::cropping_tool_id(s).as_ref() == Some(i.tool()))
}

fn listed(cell: &Cell) -> bool {
    matches!(cell, Cell::Tool(def) if def.crop_controls().is_none())
}

pub(super) fn opens_in_place(s: &State, id: InstanceId) -> bool {
    let (Some(eng), Some(inst)) = (s.engine.get(), s.find_instance(id)) else {
        return false;
    };
    offered(s, eng)
        .iter()
        .filter(|c| listed(c))
        .any(|c| matches!(c, Cell::Tool(def) if &def.id == inst.tool()))
}

pub(super) fn list(s: &State, k: &Kit, width: f32, scale: f32) -> El {
    let (Some(eng), Some(rec)) = (s.engine.get(), s.session.doc.rec()) else {
        return col();
    };
    let place = place(s);
    let cells = offered(s, eng);
    let open_tool = open_tool(s);
    let ordered = CATEGORIES
        .into_iter()
        .map(Some)
        .chain([None])
        .flat_map(|category| cells.iter().filter(move |c| c.category() == category))
        .filter(|c| listed(c));
    let mut c = col()
        .key("desk-tool-list")
        .w_full()
        .px(SIDE_PAD)
        .py(6.0)
        .growth(GrowthSpec::default());
    for cell in ordered {
        let Cell::Tool(def) = cell else {
            continue;
        };
        let open = open_tool.as_ref() == Some(&def.id);
        let used = !tool_instances(rec.entries_at(place), &def.id).is_empty();
        c = c.child(tool(s, k, cell, open, used, width, scale));
    }
    c
}

#[allow(clippy::too_many_arguments)]
fn tool(s: &State, k: &Kit, cell: &Cell, open: bool, used: bool, width: f32, scale: f32) -> El {
    let t = tok::theme(true);
    let (icon_id, _, name) = cell.look();
    let id = cell.id().to_string();
    let open_id = match panel_view(s) {
        PanelView::Tool(i) if open => Some(i),
        _ => None,
    };
    let title = open_id
        .and_then(|i| title(s, i))
        .unwrap_or_else(|| name.to_string());
    let press_id = id.clone();
    let head = row()
        .key(format!("desk-add-{id}"))
        .w_full()
        .h(ROW_H)
        .px(4.0)
        .gap(8.0)
        .center_y()
        .radius(5.0)
        .hover(hover_fill())
        .press(press_fill())
        .role("button")
        .expanded(open)
        .label(name.to_string())
        .help(if open { "Collapse" } else { "Open" })
        .child(
            el().key(format!("desk-chevron-{id}"))
                .size(CHEVRON, CHEVRON)
                .center()
                .rotate(if open {
                    0.0
                } else {
                    -std::f32::consts::FRAC_PI_2
                })
                .opacity(0.7)
                .child(icon(s, "ui:chevron", CHEVRON))
                .a11y_hidden(),
        )
        .child(icon(s, icon_id, ROW_ICON).key(format!("desk-icon-{id}")))
        .child(
            text(title)
                .key(format!("desk-name-{id}"))
                .font(ROW_FONT)
                .color(t.text)
                .grow(1.0)
                .min_w(0.0)
                .truncate()
                .a11y_hidden(),
        )
        .children((used && !open).then(|| {
            el().size(USED_DOT, USED_DOT)
                .radius(USED_DOT * 0.5)
                .fill(tok::accent(0, true))
                .help("In the stack")
        }))
        .children(open_id.into_iter().flat_map(|i| actions(s, i)))
        .on_press(move |s: &mut State| {
            if open {
                s.close_panels();
            } else {
                open_cell(s, &press_id);
            }
        });
    let mut c = col()
        .key(format!("desk-tool-{id}"))
        .w_full()
        .clip_rounded(0.0)
        .child(head);
    if open {
        let PanelParts { body, footer, .. } = panel(s, k, width, scale);
        c = c.child(
            col()
                .key(format!("desk-open-{id}"))
                .w_full()
                .pt(4.0)
                .pb(10.0)
                .transition(Transition::reveal(Edge::Bottom).fade_last(0.01))
                .child(body.transition(Transition::identity()))
                .children(footer.map(|f| f.transition(Transition::identity()))),
        );
    }
    c
}

fn title(s: &State, id: InstanceId) -> Option<String> {
    let (eng, rec, inst) = (s.engine.get()?, s.session.doc.rec()?, s.find_instance(id)?);
    let pending = s.session.doc.pending().is_some_and(|p| p.id() == id);
    (!pending).then(|| instance_name(eng, rec, inst))
}

fn actions(s: &State, id: InstanceId) -> Vec<El> {
    let (Some(eng), Some(rec), Some(inst)) = (s.engine.get(), s.session.doc.rec(), s.find_instance(id)) else {
        return Vec::new();
    };
    let Some(def) = eng.registry().tool(inst.tool()) else {
        return Vec::new();
    };
    let pending = s.session.doc.pending().is_some_and(|p| p.id() == id);
    let committed = siblings(rec, place(s), inst).len();
    let tool_id = inst.tool().clone();
    let action = |key: String, icon_id: &str, help: String| {
        el().key(key)
            .size(ACTION, ACTION)
            .radius(5.0)
            .center()
            .hover(hover_fill())
            .press(press_fill())
            .role("button")
            .label(help.clone())
            .help(help)
            .child(icon(s, icon_id, ACTION_ICON))
    };
    let live = |e: El| {
        if pending {
            e.unavailable()
        } else {
            e
        }
    };
    let mut out = Vec::new();
    if committed > 1 {
        out.push(
            action(
                format!("instance-dropdown-{}", inst.tool().0),
                "ui:chevron",
                format!("Switch between {committed} {}", def.name),
            )
            .expanded(s.instance_menu)
            .on_press(|s: &mut State| s.instance_menu = !s.instance_menu),
        );
    }
    out.push(
        action(
            format!("add-instance-{}", id.number()),
            "ui:add",
            format!("Add another {}", def.name),
        )
        .on_press(move |s: &mut State| {
            s.instance_menu = false;
            add_tool(s, &tool_id);
        }),
    );
    out.push(live(
        action(format!("reset-{}", id.number()), "ui:reset", "Reset".into())
            .on_press(move |s: &mut State| reset_entry(s, id)),
    ));
    out.push(live(
        action(
            format!("toggle-tool-{}", id.number()),
            if inst.enabled() { "ui:on" } else { "ui:off" },
            if inst.enabled() {
                "Hide this tool"
            } else {
                "Show this tool"
            }
            .into(),
        )
        .on_press(move |s: &mut State| toggle_entry(s, id)),
    ));
    out
}
