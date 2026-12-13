use crate::history::Dir;
use crate::{PanelParts, State, masks};
use prism_core::edit::{EditRecord, Instance, InstanceId};
use prism_core::tool::ToolId;
use rune::{El, FileHandle, Tx};
use rune_kit::Kit;
use std::sync::Arc;

pub use crate::{Layout, Shell, app};

pub mod platform {
    pub use crate::export::{ExportLocation, i420, unique_name};
    pub use crate::media::host as host_media;
    pub use crate::media::{
        Access, Exists, Media, MediaItem, MediaKind, MemoryWarnings, PLATFORM_FIELD_END, PLATFORM_RECORD_END, Thumb,
        media_store_id, parse_media_store, sort_newest_first,
    };
    pub use prism_core::ExportImage;
}

pub fn set_layout(s: &mut State, layout: Layout) {
    if s.layout == layout {
        return;
    }
    s.layout = layout;
    s.session.stage.chrome_hidden = false;
    s.session.taps.cancel_the_chrome_toggle();
    s.panel_swipe = None;
    s.axis_lock.clear();
    s.panel_fling.stop();
    crate::photo_adjust::clear(s);
}

pub fn layout(s: &State) -> Layout {
    s.layout
}

pub struct Panel {
    pub header: Option<El>,
    pub body: El,
    pub footer: Option<El>,
}

impl From<PanelParts> for Panel {
    fn from(p: PanelParts) -> Self {
        Self {
            header: p.header,
            body: p.body,
            footer: p.footer,
        }
    }
}

pub fn tool_panel(s: &State, id: InstanceId, width: f32, scale: f32) -> Option<Panel> {
    let eng = s.engine.get()?;
    s.session.doc.rec()?;
    crate::tool_panel(s, eng, id, &Kit::neutral(true), width, scale).map(Panel::from)
}

pub fn geometry_panel(s: &State, width: f32, scale: f32) -> Option<Panel> {
    let id = open_instance(s)?;
    s.cropping_tool(id)?;
    tool_panel(s, id, width, scale)
}

const THE_BUILT_IN_CROPPING_TOOL: &str = "builtin.geometry";

pub fn cropping_tool_id(s: &State) -> Option<ToolId> {
    let registry = s.engine.get()?.registry();
    let crops = |t: &&prism_core::tool::ToolDef| t.crop_controls().is_some();
    let built_in = registry.tool(&ToolId::new(THE_BUILT_IN_CROPPING_TOOL)).filter(crops);
    built_in.or_else(|| registry.tools().find(crops)).map(|t| t.id.clone())
}

pub(crate) fn the_cropping_tool_is_open(s: &State) -> bool {
    crate::stage::the_open_crop_tool(s).is_some_and(|(_, def)| Some(&def.id) == cropping_tool_id(s).as_ref())
}

pub fn stack_panel(s: &State) -> Option<Panel> {
    let (eng, rec) = (s.engine.get()?, s.session.doc.rec()?);
    Some(crate::stack_panel(s, eng, rec).into())
}

pub fn raw_panel(s: &State) -> Option<Panel> {
    let (eng, rec) = (s.engine.get()?, s.session.doc.rec()?);
    crate::raw_panel(s, eng, rec).map(Panel::from)
}

pub fn mask_layers_panel(s: &State, mask: InstanceId) -> Option<Panel> {
    masks::layers_panel(s, mask).map(Panel::from)
}

pub fn mask_layer_panel(s: &State, layer: InstanceId, width: f32, scale: f32) -> Option<Panel> {
    masks::layer_panel(s, layer, &Kit::neutral(true), width, scale).map(Panel::from)
}

pub fn mask_feather_panel(s: &State, mask: InstanceId, width: f32, scale: f32) -> Option<Panel> {
    masks::feather_panel(s, mask, &Kit::neutral(true), width, scale).map(Panel::from)
}

pub fn export_panel(s: &State, avoid: [f32; 2]) -> Option<[El; 2]> {
    crate::export_ui::panel(s, avoid)
}

pub fn record(s: &State) -> Option<&EditRecord> {
    s.session.doc.rec()
}

pub fn open_instance(s: &State) -> Option<InstanceId> {
    s.open_tool_id()
}

pub fn instance(s: &State, id: InstanceId) -> Option<&Instance> {
    s.find_instance(id)
}

pub fn instance_name(s: &State, id: InstanceId) -> Option<String> {
    let (eng, rec) = (s.engine.get()?, s.session.doc.rec()?);
    Some(crate::instance_name(eng, rec, s.find_instance(id)?))
}

pub fn in_mask_mode(s: &State) -> bool {
    s.masks.open()
}

pub fn selected_mask(s: &State) -> Option<InstanceId> {
    s.masks.open_mask()
}

pub fn can_undo(s: &State) -> bool {
    crate::history::can_step(s, Dir::Undo)
}

pub fn can_redo(s: &State) -> bool {
    crate::history::can_step(s, Dir::Redo)
}

pub struct History {
    pub done: Vec<String>,
    pub undone: Vec<String>,
}

pub fn history(s: &State) -> History {
    let labels = crate::history::labels(s);
    History { done: labels.done.clone(), undone: labels.undone.clone() }
}

#[derive(Clone, Debug, PartialEq)]
pub struct Histogram {
    pub red: [u32; 256],
    pub green: [u32; 256],
    pub blue: [u32; 256],
    pub luma: [u32; 256],
}

pub fn show_the_photo_histogram(s: &mut State, shown: bool) {
    s.shell_shows_the_histogram = shown;
}

pub fn photo_histogram(s: &State) -> Option<Arc<Histogram>> {
    let published = s.session.published.look.as_ref().filter(|_| s.has_preview)?;
    Some(published.histogram.clone())
}

pub(crate) fn histogram_of(w: u32, h: u32, rgba: &[u8]) -> Histogram {
    let mut hist = Histogram {
        red: [0; 256],
        green: [0; 256],
        blue: [0; 256],
        luma: [0; 256],
    };
    for &[r, g, b, _] in rgba.as_chunks::<4>().0.iter().take(w as usize * h as usize) {
        hist.red[r as usize] += 1;
        hist.green[g as usize] += 1;
        hist.blue[b as usize] += 1;
        let y = crate::export::bt709_luma(f32::from(r), f32::from(g), f32::from(b));
        hist.luma[(y.round() as usize).min(255)] += 1;
    }
    hist
}

pub fn open_photo(s: &mut State, handle: FileHandle) {
    s.open_photo(handle, crate::Persistence::unsaved());
}

pub fn undo(s: &mut State, tx: &mut Tx) {
    crate::history::step(s, Dir::Undo, tx);
}

pub fn redo(s: &mut State, tx: &mut Tx) {
    crate::history::step(s, Dir::Redo, tx);
}

pub fn select_tool(s: &mut State, tool: &ToolId) {
    crate::open_tool(s, tool);
}

pub fn select_instance(s: &mut State, id: InstanceId) {
    crate::switch_instance(s, id);
}

pub fn close_panel(s: &mut State) {
    crate::close_open_panel(s);
}

pub fn enter_masks(s: &mut State, mask: Option<InstanceId>) {
    masks::enter(s, mask);
}

pub fn leave_masks(s: &mut State) -> bool {
    masks::leave(s)
}

pub fn open_export_panel(s: &mut State) {
    s.open_export_panel();
}

pub fn export(s: &mut State) {
    if s.session.doc.rec().is_none() || s.export_running() {
        return;
    }
    let stem = crate::export::stem(&s.session.photo.name).to_string();
    s.export(s.settings.export_choice(), &stem);
}

pub fn expanded(s: &State, key: &str) -> bool {
    s.expanded.contains(key)
}

pub fn set_expanded(s: &mut State, key: &str, open: bool) {
    if open {
        s.expanded.insert(key.to_string());
    } else {
        s.expanded.remove(key);
    }
}

pub fn toggle_expanded(s: &mut State, key: &str) -> bool {
    let open = !expanded(s, key);
    set_expanded(s, key, open);
    open
}
