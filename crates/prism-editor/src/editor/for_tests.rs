use super::Histogram;
use crate::history::Dir;
use crate::{PanelParts, State, masks};
use prism_core::edit::{EditRecord, Instance, InstanceId};
use prism_core::tool::ToolId;
use rune::{El, FileHandle, Tx};
use rune_kit::Kit;
use std::sync::Arc;

pub use crate::{Layout, Shell, app};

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

pub fn stack_panel(s: &State) -> Option<Panel> {
    let (eng, rec) = (s.engine.get()?, s.session.doc.rec()?);
    Some(crate::stack_panel(s, eng, rec).into())
}

pub fn raw_panel(s: &State, width: f32, scale: f32) -> Option<Panel> {
    let (eng, rec) = (s.engine.get()?, s.session.doc.rec()?);
    crate::raw_panel(s, eng, rec, &Kit::neutral(true), width, scale).map(Panel::from)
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
    History {
        done: labels.done.clone(),
        undone: labels.undone.clone(),
    }
}

pub fn show_the_photo_histogram(s: &mut State, shown: bool) {
    s.shell_shows_the_histogram = shown;
}

pub fn photo_histogram(s: &State) -> Option<Arc<Histogram>> {
    let published = s
        .session
        .published
        .look
        .as_ref()
        .filter(|_| s.has_preview)?;
    Some(published.histogram.clone())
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
    let choice = crate::export_ui::choice_for(s, crate::dynamic_range::of_the_photo(s));
    s.export(choice, &stem);
}
