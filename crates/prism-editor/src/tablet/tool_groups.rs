use super::*;
use crate::tool_row::{Cell, offered};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum ToolGroup {
    Crop,
    Light,
    Color,
    Curve,
    Detail,
    Effects,
}

impl ToolGroup {
    pub(crate) const ALL: [ToolGroup; 6] = [
        ToolGroup::Crop,
        ToolGroup::Light,
        ToolGroup::Color,
        ToolGroup::Curve,
        ToolGroup::Detail,
        ToolGroup::Effects,
    ];

    pub(crate) fn of(def: &ToolDef) -> Option<Self> {
        if has_curve_group(&shown_kinds(def)) {
            return Some(ToolGroup::Curve);
        }
        match def.category? {
            Category::Geometry | Category::Optics => Some(ToolGroup::Crop),
            Category::Light => Some(ToolGroup::Light),
            Category::Color => Some(ToolGroup::Color),
            Category::Detail => Some(ToolGroup::Detail),
            Category::Effects => Some(ToolGroup::Effects),
            Category::Masking => None,
        }
    }

    pub(crate) fn title(self) -> &'static str {
        match self {
            ToolGroup::Crop => "Crop",
            ToolGroup::Light => "Light",
            ToolGroup::Color => "Color",
            ToolGroup::Curve => "Curve",
            ToolGroup::Detail => "Detail",
            ToolGroup::Effects => "Effects",
        }
    }

    pub(super) fn icon(self) -> UiIcon {
        match self {
            ToolGroup::Crop => UiIcon::Crop,
            ToolGroup::Light => UiIcon::Light,
            ToolGroup::Color => UiIcon::Color,
            ToolGroup::Curve => UiIcon::Curve,
            ToolGroup::Detail => UiIcon::Detail,
            ToolGroup::Effects => UiIcon::Effects,
        }
    }

    pub(super) fn needs_a_histogram_beside_it(self) -> bool {
        match self {
            ToolGroup::Light | ToolGroup::Color => true,
            ToolGroup::Crop | ToolGroup::Curve | ToolGroup::Detail | ToolGroup::Effects => false,
        }
    }

    pub(super) fn tools<'a>(self, s: &State, eng: &'a Engine) -> Vec<&'a ToolDef> {
        offered(s, eng)
            .into_iter()
            .filter_map(|cell| match cell {
                Cell::Tool(def) => Some(def),
                Cell::Masks => None,
            })
            .filter(|def| ToolGroup::of(def) == Some(self))
            .collect()
    }

    pub(super) fn is_used(self, s: &State, eng: &Engine, rec: &EditRecord) -> bool {
        self.tools(s, eng).iter().any(|def| in_the_stack(rec, def))
    }

    pub(super) fn tool_to_open(self, s: &State, eng: &Engine, rec: &EditRecord) -> Option<ToolId> {
        let tools = self.tools(s, eng);
        let last_opened = tools
            .iter()
            .find(|def| s.last_tool.as_ref() == Some(&def.id));
        let used = || tools.iter().find(|def| in_the_stack(rec, def));
        last_opened
            .or_else(used)
            .or_else(|| tools.first())
            .map(|def| def.id.clone())
    }
}

pub(super) fn in_the_stack(rec: &EditRecord, def: &ToolDef) -> bool {
    !tool_instances(rec.entries_at(Place::Stack), &def.id).is_empty()
}
