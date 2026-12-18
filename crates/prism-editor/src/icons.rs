use crate::{Pixels, png_pixels, svg_pixels};
use prism_core::Instance;
use prism_core::tool::{Icon, ToolDef, ToolId};
use std::collections::HashMap;
use std::hash::{Hash, Hasher};
use std::sync::{Mutex, OnceLock};

macro_rules! ui_icons {
    ($($icon:ident => $file:literal,)*) => {
        #[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
        pub(crate) enum UiIcon {
            $($icon,)*
        }

        impl UiIcon {
            pub(crate) const ALL: &[UiIcon] = &[$(UiIcon::$icon,)*];

            fn svg(self) -> &'static str {
                match self {
                    $(UiIcon::$icon => include_str!(concat!("../assets/ui/", $file)),)*
                }
            }
        }
    };
}

ui_icons! {
    Open => "folder-open.svg",
    Export => "download.svg",
    Stack => "layers.svg",
    On => "eye.svg",
    Off => "eye-off.svg",
    Remove => "trash-2.svg",
    Reset => "rotate-ccw.svg",
    Edit => "pencil.svg",
    Add => "plus.svg",
    Close => "x.svg",
    Raw => "sliders-horizontal.svg",
    Chevron => "chevron-down.svg",
    ChevronUp => "chevron-up.svg",
    Mask => "circle-dashed.svg",
    Back => "arrow-left.svg",
    Undo => "undo-2.svg",
    Redo => "redo-2.svg",
    Pipette => "pipette.svg",
    Invert => "contrast.svg",
    MaskBackground => "mask-background.svg",
    MaskOverlay => "mask-overlay.svg",
    MaskLayers => "mask-layers.svg",
    More => "ellipsis-vertical.svg",
    Check => "check.svg",
    Settings => "settings.svg",
    Import => "image-plus.svg",
    Filter => "funnel.svg",
    Alert => "circle-alert.svg",
    Select => "list-checks.svg",
    Grid => "layout-grid.svg",
    Pin => "pin.svg",
    PinOff => "pin-off.svg",
    Info => "info.svg",
    ChevronRight => "chevron-right.svg",
    Adjust => "sliders-horizontal.svg",
    Search => "search.svg",
    Image => "image.svg",
    History => "clock.svg",
    Folder => "folder.svg",
    PanelLeft => "panel-left.svg",
    PanelRight => "panel-right.svg",
    Compare => "square-split-horizontal.svg",
    Crop => "crop.svg",
    Light => "sun.svg",
    Color => "palette.svg",
    Curve => "spline.svg",
    Detail => "triangle.svg",
    Effects => "sparkles.svg",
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

fn svg_rgba(svg: &str) -> Option<(u32, u32, Vec<u8>)> {
    let px = svg_pixels(svg)?;
    px.with_rgba(|w, h, rgba| (w, h, rgba.to_vec()))
}

fn png_rgba(png: &[u8]) -> Option<(u32, u32, Vec<u8>)> {
    let px = png_pixels(png)?;
    px.with_rgba(|w, h, rgba| (w, h, rgba.to_vec()))
}

fn pixels_from_rgba((w, h, rgba): &(u32, u32, Vec<u8>)) -> Pixels {
    let px = Pixels::new();
    px.set(*w, *h, rgba.clone());
    px
}

fn cached_ui_rgba() -> &'static HashMap<UiIcon, (u32, u32, Vec<u8>)> {
    static UI: OnceLock<HashMap<UiIcon, (u32, u32, Vec<u8>)>> = OnceLock::new();
    UI.get_or_init(|| {
        UiIcon::ALL
            .iter()
            .map(|&icon| {
                let rgba = svg_rgba(icon.svg())
                    .unwrap_or_else(|| panic!("the built-in icon {icon:?} is a drawable svg"));
                (icon, rgba)
            })
            .collect()
    })
}

fn raster_cached(icon: &Icon) -> Option<Pixels> {
    static RASTER: OnceLock<Mutex<HashMap<u64, Option<(u32, u32, Vec<u8>)>>>> = OnceLock::new();
    let mut hasher = std::collections::hash_map::DefaultHasher::new();
    match icon {
        Icon::Svg(svg) => {
            0u8.hash(&mut hasher);
            svg.hash(&mut hasher);
        }
        Icon::Raster(png) => {
            1u8.hash(&mut hasher);
            png.hash(&mut hasher);
        }
    }
    let key = hasher.finish();
    let cache = RASTER.get_or_init(|| Mutex::new(HashMap::new()));
    if let Some(found) = cache.lock().unwrap_or_else(|p| p.into_inner()).get(&key) {
        return found.as_ref().map(pixels_from_rgba);
    }
    let built = match icon {
        Icon::Svg(svg) => svg_rgba(svg),
        Icon::Raster(png) => png_rgba(png),
    };
    let out = built.as_ref().map(pixels_from_rgba);
    cache
        .lock()
        .unwrap_or_else(|p| p.into_inner())
        .insert(key, built);
    out
}

impl Icons {
    pub(crate) fn with_the_built_in_ones() -> Self {
        let ui = cached_ui_rgba()
            .iter()
            .map(|(&icon, rgba)| (icon, pixels_from_rgba(rgba)))
            .collect();
        Self {
            ui,
            tools: HashMap::new(),
            tool_options: HashMap::new(),
        }
    }

    pub(crate) fn learn_the_icons_of<'a>(&mut self, tools: impl IntoIterator<Item = &'a ToolDef>) {
        for def in tools {
            if let Some(p) = raster_cached(&def.icon) {
                self.tools.insert(def.id.clone(), p);
            }
            let options = self.tool_options.entry(def.id.clone()).or_default();
            for (file, icon) in &def.option_icons {
                if let Some(p) = raster_cached(icon) {
                    options.insert(file.clone(), p);
                }
            }
        }
    }

    pub(crate) fn pixels(&self, id: IconId) -> &Pixels {
        let tools = match id {
            IconId::Ui(icon) => return &self.ui[&icon],
            IconId::Tool(tool) => self.tools.get(tool),
            IconId::ToolOption(tool, file) => {
                (self.tool_options.get(tool).and_then(|o| o.get(file)))
                    .or_else(|| self.tools.get(tool))
            }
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
        assert!(std::ptr::eq(
            icons.pixels(IconId::Tool(&unknown)),
            placeholder
        ));
        assert!(std::ptr::eq(
            icons.pixels(IconId::ToolOption(&unknown, "a.svg")),
            placeholder
        ));
    }

    #[test]
    fn a_tool_option_without_its_own_icon_draws_its_tools_icon() {
        let mut icons = Icons::with_the_built_in_ones();
        let mut def = crate::app_tests::test_tool("test.with_options", vec![]);
        def.icon = Icon::Svg(UiIcon::Folder.svg().into());
        icons.learn_the_icons_of([&def]);
        let tools_icon = icons.pixels(IconId::Tool(&def.id));
        assert!(
            !std::ptr::eq(tools_icon, icons.pixels(A_TOOL_WITHOUT_ITS_ICON.into())),
            "the tool's icon loaded"
        );
        assert!(std::ptr::eq(
            icons.pixels(IconId::ToolOption(&def.id, "missing.svg")),
            tools_icon
        ));
    }

    #[test]
    fn every_ui_icon_is_listed_once_so_each_is_rasterised_at_load() {
        let listed: std::collections::HashSet<UiIcon> = UiIcon::ALL.iter().copied().collect();
        assert_eq!(listed.len(), UiIcon::ALL.len());
        let icons = Icons::with_the_built_in_ones();
        assert_eq!(icons.ui.len(), UiIcon::ALL.len());
    }
}
