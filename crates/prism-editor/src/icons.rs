use crate::{Pixels, svg_pixels, png_pixels};
use prism_core::Instance;
use prism_core::tool::{Icon, ToolDef, ToolId};
use std::collections::HashMap;

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub(crate) enum UiIcon {
    Open,
    Export,
    Stack,
    On,
    Off,
    Remove,
    Reset,
    Edit,
    Add,
    Close,
    Raw,
    Chevron,
    ChevronUp,
    Mask,
    Back,
    Undo,
    Redo,
    Pipette,
    Invert,
    MaskBackground,
    MaskOverlay,
    MaskLayers,
    More,
    Check,
    Settings,
    Import,
    Filter,
    Alert,
    Select,
    Grid,
    Pin,
    PinOff,
    Info,
    ChevronRight,
    Adjust,
    Search,
    Image,
    History,
    Folder,
    PanelLeft,
    PanelRight,
    Compare,
}

impl UiIcon {
    pub(crate) const ALL: [UiIcon; 42] = [
        UiIcon::Open,
        UiIcon::Export,
        UiIcon::Stack,
        UiIcon::On,
        UiIcon::Off,
        UiIcon::Remove,
        UiIcon::Reset,
        UiIcon::Edit,
        UiIcon::Add,
        UiIcon::Close,
        UiIcon::Raw,
        UiIcon::Chevron,
        UiIcon::ChevronUp,
        UiIcon::Mask,
        UiIcon::Back,
        UiIcon::Undo,
        UiIcon::Redo,
        UiIcon::Pipette,
        UiIcon::Invert,
        UiIcon::MaskBackground,
        UiIcon::MaskOverlay,
        UiIcon::MaskLayers,
        UiIcon::More,
        UiIcon::Check,
        UiIcon::Settings,
        UiIcon::Import,
        UiIcon::Filter,
        UiIcon::Alert,
        UiIcon::Select,
        UiIcon::Grid,
        UiIcon::Pin,
        UiIcon::PinOff,
        UiIcon::Info,
        UiIcon::ChevronRight,
        UiIcon::Adjust,
        UiIcon::Search,
        UiIcon::Image,
        UiIcon::History,
        UiIcon::Folder,
        UiIcon::PanelLeft,
        UiIcon::PanelRight,
        UiIcon::Compare,
    ];

    fn svg(self) -> &'static str {
        match self {
            UiIcon::Open => include_str!("../assets/ui/folder-open.svg"),
            UiIcon::Export => include_str!("../assets/ui/download.svg"),
            UiIcon::Stack => include_str!("../assets/ui/layers.svg"),
            UiIcon::On => include_str!("../assets/ui/eye.svg"),
            UiIcon::Off => include_str!("../assets/ui/eye-off.svg"),
            UiIcon::Remove => include_str!("../assets/ui/trash-2.svg"),
            UiIcon::Reset => include_str!("../assets/ui/rotate-ccw.svg"),
            UiIcon::Edit => include_str!("../assets/ui/pencil.svg"),
            UiIcon::Add => include_str!("../assets/ui/plus.svg"),
            UiIcon::Close => include_str!("../assets/ui/x.svg"),
            UiIcon::Raw => include_str!("../assets/ui/sliders-horizontal.svg"),
            UiIcon::Chevron => include_str!("../assets/ui/chevron-down.svg"),
            UiIcon::ChevronUp => include_str!("../assets/ui/chevron-up.svg"),
            UiIcon::Mask => include_str!("../assets/ui/circle-dashed.svg"),
            UiIcon::Back => include_str!("../assets/ui/arrow-left.svg"),
            UiIcon::Undo => include_str!("../assets/ui/undo-2.svg"),
            UiIcon::Redo => include_str!("../assets/ui/redo-2.svg"),
            UiIcon::Pipette => include_str!("../assets/ui/pipette.svg"),
            UiIcon::Invert => include_str!("../assets/ui/contrast.svg"),
            UiIcon::MaskBackground => include_str!("../assets/ui/mask-background.svg"),
            UiIcon::MaskOverlay => include_str!("../assets/ui/mask-overlay.svg"),
            UiIcon::MaskLayers => include_str!("../assets/ui/mask-layers.svg"),
            UiIcon::More => include_str!("../assets/ui/ellipsis-vertical.svg"),
            UiIcon::Check => include_str!("../assets/ui/check.svg"),
            UiIcon::Settings => include_str!("../assets/ui/settings.svg"),
            UiIcon::Import => include_str!("../assets/ui/image-plus.svg"),
            UiIcon::Filter => include_str!("../assets/ui/funnel.svg"),
            UiIcon::Alert => include_str!("../assets/ui/circle-alert.svg"),
            UiIcon::Select => include_str!("../assets/ui/list-checks.svg"),
            UiIcon::Grid => include_str!("../assets/ui/layout-grid.svg"),
            UiIcon::Pin => include_str!("../assets/ui/pin.svg"),
            UiIcon::PinOff => include_str!("../assets/ui/pin-off.svg"),
            UiIcon::Info => include_str!("../assets/ui/info.svg"),
            UiIcon::ChevronRight => include_str!("../assets/ui/chevron-right.svg"),
            UiIcon::Adjust => include_str!("../assets/ui/sliders-horizontal.svg"),
            UiIcon::Search => include_str!("../assets/ui/search.svg"),
            UiIcon::Image => include_str!("../assets/ui/image.svg"),
            UiIcon::History => include_str!("../assets/ui/clock.svg"),
            UiIcon::Folder => include_str!("../assets/ui/folder.svg"),
            UiIcon::PanelLeft => include_str!("../assets/ui/panel-left.svg"),
            UiIcon::PanelRight => include_str!("../assets/ui/panel-right.svg"),
            UiIcon::Compare => include_str!("../assets/ui/square-split-horizontal.svg"),
        }
    }
}

pub(crate) const A_TOOL_WITHOUT_ITS_ICON: UiIcon = UiIcon::Adjust;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum IconId<'a> {
    Ui(UiIcon),
    Tool(&'a ToolId),
    ToolOption(&'a ToolId, &'a str),
}

impl From<UiIcon> for IconId<'_> {
    fn from(icon: UiIcon) -> Self {
        IconId::Ui(icon)
    }
}

impl<'a> From<&'a ToolId> for IconId<'a> {
    fn from(tool: &'a ToolId) -> Self {
        IconId::Tool(tool)
    }
}

impl<'a> IconId<'a> {
    pub(crate) fn of_instance(def: &'a ToolDef, inst: &Instance) -> Self {
        match def.icon_file(inst.params()) {
            Some(file) => IconId::ToolOption(&def.id, file),
            None => IconId::Tool(&def.id),
        }
    }
}

pub(crate) struct Icons {
    ui: HashMap<UiIcon, Pixels>,
    tools: HashMap<ToolId, Pixels>,
    tool_options: HashMap<ToolId, HashMap<String, Pixels>>,
}

impl Icons {
    pub(crate) fn with_the_built_in_ones() -> Self {
        let ui = UiIcon::ALL
            .into_iter()
            .map(|icon| {
                let pixels = svg_pixels(icon.svg()).unwrap_or_else(|| panic!("the built-in icon {icon:?} is a drawable svg"));
                (icon, pixels)
            })
            .collect();
        Self { ui, tools: HashMap::new(), tool_options: HashMap::new() }
    }

    pub(crate) fn learn_the_icons_of<'a>(&mut self, tools: impl IntoIterator<Item = &'a ToolDef>) {
        let raster = |icon: &Icon| match icon {
            Icon::Svg(svg) => svg_pixels(svg),
            Icon::Raster(png) => png_pixels(png),
        };
        for def in tools {
            if let Some(p) = raster(&def.icon) {
                self.tools.insert(def.id.clone(), p);
            }
            let options = self.tool_options.entry(def.id.clone()).or_default();
            for (file, icon) in &def.option_icons {
                if let Some(p) = raster(icon) {
                    options.insert(file.clone(), p);
                }
            }
        }
    }

    pub(crate) fn pixels(&self, id: IconId) -> &Pixels {
        let tools = match id {
            IconId::Ui(icon) => return &self.ui[&icon],
            IconId::Tool(tool) => self.tools.get(tool),
            IconId::ToolOption(tool, file) => self.tool_options.get(tool).and_then(|o| o.get(file)),
        };
        tools.unwrap_or(&self.ui[&A_TOOL_WITHOUT_ITS_ICON])
    }

    #[cfg(test)]
    pub(crate) fn knows_the_tool(&self, tool: &ToolId) -> bool {
        self.tools.contains_key(tool)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_tool_whose_icon_never_loaded_draws_the_placeholder() {
        let icons = Icons::with_the_built_in_ones();
        let unknown = ToolId::new("tool.never.loaded");
        let placeholder = icons.pixels(A_TOOL_WITHOUT_ITS_ICON.into());
        assert!(std::ptr::eq(icons.pixels(IconId::Tool(&unknown)), placeholder));
        assert!(std::ptr::eq(icons.pixels(IconId::ToolOption(&unknown, "a.svg")), placeholder));
    }
}
