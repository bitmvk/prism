use super::*;
use crate::UiIcon;
use crate::Unavailable;
use crate::document::OpenTool;
use crate::needs::Needs;
use crate::tool_row::{CATEGORIES, Cell, offered, open_cell};
use crate::{ButtonFeel, IntoButton};
use rune::Transition;

const USED_DOT: f32 = 6.0;
const ACTION: f32 = 22.0;
const ACTION_ICON: f32 = 14.0;

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub(crate) enum ListedIn {
    TheEditTab,
    MaskAdjustments,
}

impl ListedIn {
    fn of_the_current_place(s: &State) -> Option<Self> {
        if s.phone() {
            None
        } else if s.masks.open() {
            let mask = s.masks.open_mask()?;
            let still_there = s.session.doc.rec()?.has_place(Place::Mask(mask));
            still_there.then_some(Self::MaskAdjustments)
        } else {
            Some(Self::TheEditTab)
        }
    }
}

fn listed(cell: &Cell) -> bool {
    matches!(cell, Cell::Tool(def) if def.crop_controls().is_none())
}

fn is_listed(s: &State, tool: &ToolId) -> bool {
    let Some(eng) = s.engine.get() else {
        return false;
    };
    offered(s, eng)
        .iter()
        .filter(|c| listed(c))
        .any(|c| matches!(c, Cell::Tool(def) if &def.id == tool))
}

pub(super) fn opens_in_place(s: &State, id: InstanceId) -> bool {
    s.find_instance(id)
        .is_some_and(|inst| is_listed(s, inst.tool()))
}

fn section_of(s: &State, tool: &ToolId) -> Option<SectionId> {
    let list = ListedIn::of_the_current_place(s)?;
    Some(SectionId::Tool(list, tool.clone()))
}

pub(crate) fn its_section_is_open(s: &State, tool: &ToolId) -> bool {
    section_of(s, tool).is_some_and(|section| section.is_open(s))
}

pub(crate) fn open_the_section_of(s: &mut State, tool: &ToolId) {
    if let Some(section) = section_of(s, tool)
        && is_listed(s, tool)
    {
        section.set_open(s, true);
    }
}

pub(crate) fn close_the_section_of(s: &mut State, tool: &ToolId) {
    if let Some(section) = section_of(s, tool) {
        section.set_open(s, false);
    }
}

fn another_panel_has_the_photo(s: &State) -> bool {
    matches!(
        panel_view(s),
        PanelView::Layer(_) | PanelView::MaskFeather(_)
    )
}

pub(crate) fn follow_an_edit_of(s: &mut State, id: InstanceId) {
    if !another_panel_has_the_photo(s) {
        s.bring_the_tool_forward(id);
    }
}

pub(crate) fn give_the_photo_to(s: &mut State, id: InstanceId) {
    let beside = s.session.doc.tools_beside_the_open_one();
    if beside.iter().any(|tool| tool.id() == id) {
        s.bring_the_tool_forward(id);
        s.close_the_panels_beside_the_tool();
    }
}

pub(crate) fn toggle_the_presets(s: &mut State) {
    let open = SectionId::Presets.is_open(s);
    SectionId::Presets.set_open(s, !open);
}

pub(crate) fn open_the_presets(s: &mut State) {
    tabs::Tab::Edit.go(s);
    SectionId::Presets.set_open(s, true);
}

fn unfold(s: &mut State, tool: &ToolId) {
    if another_panel_has_the_photo(s) {
        open_the_section_of(s, tool);
        keep_a_tool_open_in_each_open_section(s);
    } else {
        open_cell(s, &tool.0);
    }
}

fn fold(s: &mut State, tool: &ToolId) {
    close_the_section_of(s, tool);
    let open = s.open_tool_id().and_then(|id| s.find_instance(id));
    if open.is_some_and(|inst| inst.tool() == tool) {
        s.close_the_tool();
        s.instance_menu = false;
        s.framing_menu = None;
    }
    keep_a_tool_open_in_each_open_section(s);
}

pub(super) fn instance_shown_for(s: &State, tool: &ToolId) -> Option<InstanceId> {
    let beside = s.session.doc.tools_beside_the_open_one();
    let is_of_the_tool =
        |id: &InstanceId| s.find_instance(*id).is_some_and(|inst| inst.tool() == tool);
    s.open_tool_id()
        .into_iter()
        .chain(beside.iter().rev().map(OpenTool::id))
        .find(is_of_the_tool)
}

fn still_belongs_in_its_section(s: &State, open: &OpenTool) -> bool {
    let Some(inst) = s.find_instance(open.id()) else {
        return false;
    };
    let tool = inst.tool();
    let is_in_this_list = match open {
        OpenTool::Pending(p) => p.place() == place(s) && crate::topmost(s, tool).is_none(),
        OpenTool::Committed(id) => s.session.doc.rec().is_some_and(|rec| {
            tools_reached_from(s, rec, place(s))
                .iter()
                .any(|i| i.id() == *id)
        }),
    };
    is_in_this_list
        && its_section_is_open(s, tool)
        && instance_shown_for(s, tool) == Some(open.id())
}

fn tools_whose_open_section_lacks_one(s: &State) -> Vec<ToolId> {
    let Some(list) = ListedIn::of_the_current_place(s) else {
        return Vec::new();
    };
    let mut tools: Vec<ToolId> = s
        .desk
        .sections_open
        .iter()
        .filter_map(|(section, open)| match section {
            SectionId::Tool(of, tool) if *open && *of == list => Some(tool),
            _ => None,
        })
        .filter(|tool| instance_shown_for(s, tool).is_none())
        .cloned()
        .collect();
    tools.sort();
    tools
}

pub(crate) fn keep_a_tool_open_in_each_open_section(s: &mut State) -> Needs {
    if s.session.doc.rec().is_none() || s.session.doc.history().in_gesture() {
        return Needs::NOTHING;
    }
    let Some(eng) = s.engine.cloned() else {
        return Needs::NOTHING;
    };
    let out_of_place: Vec<InstanceId> = s
        .session
        .doc
        .tools_beside_the_open_one()
        .iter()
        .filter(|open| !still_belongs_in_its_section(s, open))
        .map(OpenTool::id)
        .collect();
    let mut changed = s
        .session
        .close_tools_beside(|_, open| out_of_place.contains(&open.id()));
    let place = place(s);
    for tool in tools_whose_open_section_lacks_one(s) {
        if let Some(id) = crate::topmost(s, &tool) {
            s.session.doc.open_the_committed_beside(id);
        } else if let Some(def) = eng.registry().tool(&tool) {
            s.session.doc.mint_pending_beside(def, place);
        } else {
            continue;
        }
        changed = true;
    }
    Needs::rebuild_if(changed)
}

pub(super) fn list(s: &State, k: &Kit, width: f32, scale: f32) -> El {
    let (Some(eng), Some(rec), Some(listed_in)) = (
        s.engine.get(),
        s.session.doc.rec(),
        ListedIn::of_the_current_place(s),
    ) else {
        return col();
    };
    let reached = tools_reached_from(s, rec, place(s));
    let cells = offered(s, eng);
    let ordered = CATEGORIES
        .into_iter()
        .map(Some)
        .chain([None])
        .flat_map(|category| cells.iter().filter(move |c| c.category() == category))
        .filter(|c| listed(c));
    let mut c = col()
        .key(crate::desktop::keys::DESK_TOOL_LIST)
        .w_full()
        .px(SIDE_PAD)
        .py(6.0)
        .growth(fold::stack());
    if listed_in == ListedIn::TheEditTab {
        c = c.children(raw_section::view(s, k, eng, rec, width, scale));
        c = c.child(presets(s, k, width, scale));
    }
    for cell in ordered {
        let Cell::Tool(def) = cell else {
            continue;
        };
        let listed = ListedTool {
            def,
            section: SectionId::Tool(listed_in, def.id.clone()),
            used: reached.iter().any(|i| i.tool() == &def.id),
        };
        c = c.child(listed.el(s, k, eng, width, scale));
    }
    c
}

struct ListedTool<'a> {
    def: &'a ToolDef,
    section: SectionId,
    used: bool,
}

impl ListedTool<'_> {
    fn el(self, s: &State, k: &Kit, eng: &Engine, width: f32, scale: f32) -> El {
        let Self { def, section, used } = self;
        let id = &def.id;
        let cell = Cell::Tool(def);
        let (icon_id, _, name) = cell.look();
        let open = section.is_open(s);
        let open_id = instance_shown_for(s, id).filter(|_| open);
        let title = open_id
            .and_then(|i| title(s, i))
            .unwrap_or_else(|| name.to_string());
        let pressed = id.clone();
        let head = Head {
            id: &id.0,
            icon: icon_id,
            name,
            title,
            open,
            used,
            actions: open_id.map_or_else(Vec::new, |i| actions(s, i)),
        };
        let head = head.el(s).on_press(move |s: &mut State| {
            if open {
                fold(s, &pressed);
            } else {
                unfold(s, &pressed);
            }
        });
        let mut c = fold::row(col())
            .key(section.key())
            .w_full()
            .clip_rounded(0.0)
            .child(head);
        if let Some(PanelParts { body, footer, .. }) =
            open_id.and_then(|i| crate::tool_panel(s, eng, i, k, width, scale))
        {
            c = c.child(
                fold::body(col())
                    .key(format!("desk-open-{id}"))
                    .w_full()
                    .pt(4.0)
                    .pb(10.0)
                    .child(body.transition(Transition::identity()))
                    .children(footer.map(|f| f.transition(Transition::identity()))),
            );
        }
        c
    }
}

pub(super) struct Head<'a> {
    pub(super) id: &'a str,
    pub(super) icon: crate::IconId<'a>,
    pub(super) name: &'a str,
    pub(super) title: String,
    pub(super) open: bool,
    pub(super) used: bool,
    pub(super) actions: Vec<El>,
}

impl Head<'_> {
    pub(super) fn el(self, s: &State) -> El {
        let Self { id, open, .. } = self;
        row()
            .w_full()
            .h(ROW_H)
            .px(4.0)
            .gap(8.0)
            .center_y()
            .radius(5.0)
            .expanded(open)
            .into_button(
                format!("desk-add-{id}"),
                self.name.to_string(),
                ButtonFeel::Action,
            )
            .help(if open { "Collapse" } else { "Open" })
            .el()
            .child(fold::chevron(s, open).key(format!("desk-chevron-{id}")))
            .child(icon(s, self.icon, ROW_ICON).key(format!("desk-icon-{id}")))
            .child(
                text(self.title)
                    .key(format!("desk-name-{id}"))
                    .font(ROW_FONT)
                    .color(tok::theme(true).text)
                    .grow(1.0)
                    .min_w(0.0)
                    .truncate()
                    .a11y_hidden(),
            )
            .children((self.used && !open).then(|| {
                el().size(USED_DOT, USED_DOT)
                    .radius(USED_DOT * 0.5)
                    .fill(tok::accent(0, true))
                    .help("In the stack")
            }))
            .children(self.actions)
    }
}

pub(super) fn action(s: &State, key: String, icon_id: UiIcon, help: &str) -> El {
    el().size(ACTION, ACTION)
        .radius(5.0)
        .center()
        .into_button(key, help.to_string(), ButtonFeel::Action)
        .help(help.to_string())
        .el()
        .child(icon(s, icon_id, ACTION_ICON))
}

fn manage(s: &State, kind: crate::shelf::ShelfKind) -> El {
    let help = format!("Manage {}", kind.several());
    action(s, crate::strip::keys::manage(kind), UiIcon::Settings, &help)
        .on_press(move |s: &mut State| crate::settings_ui::open_at(s, kind.settings_page()))
}

fn presets(s: &State, k: &Kit, width: f32, scale: f32) -> El {
    let open = SectionId::Presets.is_open(s);
    let cell = Cell::Presets;
    let (icon_id, _, name) = cell.look();
    let on = crate::presets::of_the_photo(s);
    let mut actions = Vec::new();
    if open {
        actions.push(manage(s, crate::shelf::ShelfKind::Presets));
        actions.extend(on.map(|m| {
            let id = m.id();
            let (glyph, help) = crate::presets_ui::eye(m);
            action(s, crate::presets_ui::keys::TOGGLE.into(), glyph, help)
                .on_press(move |s: &mut State| toggle_entry(s, id))
        }));
    }
    let head = Head {
        id: cell.id(),
        icon: icon_id,
        name,
        title: name.to_string(),
        open,
        used: on.is_some(),
        actions,
    };
    fold::row(col())
        .key(SectionId::Presets.key())
        .w_full()
        .clip_rounded(0.0)
        .child(head.el(s).on_press(toggle_the_presets))
        .children(open.then(|| {
            fold::body(col())
                .key("desk-open-presets")
                .w_full()
                .pt(4.0)
                .pb(10.0)
                .child(crate::presets_ui::body(s, k, width, scale))
        }))
}

fn title(s: &State, id: InstanceId) -> Option<String> {
    let (eng, rec, inst) = (s.engine.get()?, s.session.doc.rec()?, s.find_instance(id)?);
    let pending = s.session.doc.is_pending(id);
    (!pending).then(|| instance_name(eng, rec, inst))
}

fn actions(s: &State, id: InstanceId) -> Vec<El> {
    let (Some(eng), Some(rec), Some(inst)) =
        (s.engine.get(), s.session.doc.rec(), s.find_instance(id))
    else {
        return Vec::new();
    };
    let Some(def) = eng.registry().tool(inst.tool()) else {
        return Vec::new();
    };
    let pending = s.session.doc.is_pending(id);
    let committed = siblings(rec, place(s), inst).len();
    let tool_id = inst.tool().clone();
    let action = |key: String, icon_id: UiIcon, help: String| action(s, key, icon_id, &help);
    let live = |e: El| {
        if pending { e.unavailable() } else { e }
    };
    let mut out = Vec::new();
    if committed > 1 {
        out.push(
            action(
                crate::tool_panel::keys::instance_dropdown(&inst.tool().0),
                UiIcon::Chevron,
                format!("Switch between {committed} {}", def.name),
            )
            .expanded(s.instance_menu && s.open_tool_id() == Some(id))
            .on_press(move |s: &mut State| {
                give_the_photo_to(s, id);
                s.instance_menu = !s.instance_menu;
            }),
        );
    }
    let shelf = crate::tool_panel::shelf_of(def);
    if let Some(kind) = shelf {
        out.push(manage(s, kind));
    }
    let add_another = || {
        action(
            crate::tool_panel::keys::add_instance(id),
            UiIcon::Add,
            format!("Add another {}", def.name),
        )
        .on_press(move |s: &mut State| {
            s.instance_menu = false;
            add_tool(s, &tool_id);
        })
    };
    let reset = || {
        let reset = action(
            crate::tool_panel::keys::reset(id),
            UiIcon::Reset,
            "Reset".into(),
        );
        live(reset.on_press(move |s: &mut State| reset_entry(s, id)))
    };
    if shelf.is_none() {
        out.extend([add_another(), reset()]);
    }
    out.push(live(
        action(
            crate::tool_panel::keys::toggle_tool(id),
            if inst.enabled() {
                UiIcon::On
            } else {
                UiIcon::Off
            },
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
