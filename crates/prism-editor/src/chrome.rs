use crate::frame_metrics::{Measured, WindowRect};
use crate::{Anim, chrome_target, close_open_panel, col, Color, crop_view, Drag, Easing, el, El, eyedropper, has_band_group, has_canvas_targets, has_curve_group, history, Instance, InstanceId, Kit, library_ui, masks, MotionCurve, panel_rows, pending_guides, Phase, Pixels, place, Place, raw_panel, row, ScrollSpec, Shadow, shown_kinds, stack_panel, StageAnim, StageTarget, State, tabbed, tap_tool, text, TextStyle, tok, ToolDef, tool_panel, tool_row, Transition, Tx, type_, visible_specs, wheel_group};

pub(crate) const PANEL_ANIM_SECS: f64 = 0.22;

pub(crate) const TOAST_DURATION_SECS: f64 = 3.0;

pub(crate) const ICON_PX: u32 = 96;

pub(crate) const ICON_COLOR: &str = "#E6E7EB";

pub(crate) const HEADER_H: f32 = 48.0;

pub(crate) const TOOL_ROW_H: f32 = 60.0;

pub(crate) const TOOL_CELL_W: f32 = 60.0;

pub(crate) const TOOL_CELL_H: f32 = 52.0;

pub(crate) const TOOL_ICON: f32 = 22.0;

pub(crate) const TOOL_LABEL: f32 = 11.0;

pub(crate) const PANEL_HEADER_H: f32 = 40.0;

pub(crate) const PANEL_ICON: f32 = 20.0;

pub(crate) const PANEL_PAD_X: f32 = 10.0;

pub(crate) const PANEL_PAD_B: f32 = 8.0;

pub(crate) const SECTION_H: f32 = 16.0;

pub(crate) const PANEL_H: f32 = 260.0;

pub(crate) const LAYER_PANEL_H: f32 = 320.0;

pub(crate) const RAW_PANEL_H: f32 = 250.0;

pub(crate) const WHEEL_PANEL_H: f32 = 412.0;

pub(crate) const CURVE_PANEL_H: f32 = 320.0;

pub(crate) const BAND_PANEL_H: f32 = 272.0;

pub(crate) const TABBED_PANEL_H: f32 = 300.0;

pub(crate) const SEGMENTED_H: f32 = 48.0;

pub(crate) const UI_ICONS: &[(&str, &str)] = &[
    ("open", include_str!("../assets/ui/folder-open.svg")),
    ("export", include_str!("../assets/ui/download.svg")),
    ("stack", include_str!("../assets/ui/layers.svg")),
    ("on", include_str!("../assets/ui/eye.svg")),
    ("off", include_str!("../assets/ui/eye-off.svg")),
    ("remove", include_str!("../assets/ui/trash-2.svg")),
    ("reset", include_str!("../assets/ui/rotate-ccw.svg")),
    ("edit", include_str!("../assets/ui/pencil.svg")),
    ("add", include_str!("../assets/ui/plus.svg")),
    ("close", include_str!("../assets/ui/x.svg")),
    ("raw", include_str!("../assets/ui/sliders-horizontal.svg")),
    ("chevron", include_str!("../assets/ui/chevron-down.svg")),
    ("chevron-up", include_str!("../assets/ui/chevron-up.svg")),
    ("mask", include_str!("../assets/ui/circle-dashed.svg")),
    ("back", include_str!("../assets/ui/arrow-left.svg")),
    ("undo", include_str!("../assets/ui/undo-2.svg")),
    ("redo", include_str!("../assets/ui/redo-2.svg")),
    ("pipette", include_str!("../assets/ui/pipette.svg")),
    ("invert", include_str!("../assets/ui/contrast.svg")),
    ("mask-background", include_str!("../assets/ui/mask-background.svg")),
    (
        "mask-overlay",
        include_str!("../assets/ui/mask-overlay.svg"),
    ),
    ("mask-layers", include_str!("../assets/ui/mask-layers.svg")),
    ("more", include_str!("../assets/ui/ellipsis-vertical.svg")),
    ("check", include_str!("../assets/ui/check.svg")),
    ("settings", include_str!("../assets/ui/settings.svg")),
    ("import", include_str!("../assets/ui/image-plus.svg")),
    ("filter", include_str!("../assets/ui/funnel.svg")),
    ("alert", include_str!("../assets/ui/circle-alert.svg")),
    ("select", include_str!("../assets/ui/list-checks.svg")),
    ("grid", include_str!("../assets/ui/layout-grid.svg")),
    ("pin", include_str!("../assets/ui/pin.svg")),
    ("pin-off", include_str!("../assets/ui/pin-off.svg")),
    ("info", include_str!("../assets/ui/info.svg")),
    (
        "chevron-right",
        include_str!("../assets/ui/chevron-right.svg"),
    ),
    ("adjust", include_str!("../assets/ui/sliders-horizontal.svg")),
    ("search", include_str!("../assets/ui/search.svg")),
    ("image", include_str!("../assets/ui/image.svg")),
    ("history", include_str!("../assets/ui/clock.svg")),
    ("folder", include_str!("../assets/ui/folder.svg")),
    ("panel-left", include_str!("../assets/ui/panel-left.svg")),
    ("panel-right", include_str!("../assets/ui/panel-right.svg")),
    (
        "compare",
        include_str!("../assets/ui/square-split-horizontal.svg"),
    ),
];

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum ToastKind {
    Info,
    Error,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum ToastReports {
    WorkGoingOn,
    WhatHappened,
}

#[derive(Clone, Debug)]
pub(crate) struct Toast {
    pub(crate) message: String,
    pub(crate) kind: ToastKind,
    reports: ToastReports,
    timer: ToastTimer,
}

impl Toast {
    fn work_going_on(message: String) -> Self {
        Self::new(message, ToastKind::Info, ToastReports::WorkGoingOn)
    }

    fn what_happened(message: String, kind: ToastKind) -> Self {
        Self::new(message, kind, ToastReports::WhatHappened)
    }

    fn new(message: String, kind: ToastKind, reports: ToastReports) -> Self {
        let timer = ToastTimer::PausedWith { secs_left: TOAST_DURATION_SECS };
        Self { message, kind, reports, timer }
    }

    fn says_the_same_as(&self, other: &Toast) -> bool {
        self.message == other.message && self.kind == other.kind
    }
}

#[derive(Clone, Copy, Debug, PartialEq)]
enum ToastTimer {
    PausedWith { secs_left: f64 },
    RunningUntil { clock: f64 },
}

#[derive(Default)]
pub(crate) struct Toasts {
    in_turn: std::collections::VecDeque<Toast>,
}

impl Toasts {
    pub(crate) fn shown(&self) -> Option<&Toast> {
        self.in_turn.front()
    }

    fn raise(&mut self, toast: Toast) {
        if let Some(shown) = self.in_turn.front_mut()
            && shown.says_the_same_as(&toast)
        {
            *shown = toast;
            return;
        }
        if self.in_turn.iter().any(|t| t.says_the_same_as(&toast)) {
            return;
        }
        let shown = self.in_turn.pop_front();
        self.in_turn.retain(|t| t.reports == ToastReports::WhatHappened);
        match shown {
            Some(progress) if progress.reports == ToastReports::WorkGoingOn => self.in_turn.push_front(toast),
            Some(shown) => {
                self.in_turn.push_front(shown);
                self.in_turn.push_back(toast);
            }
            None => self.in_turn.push_back(toast),
        }
    }

    fn raise_unless_shown(&mut self, toast: Toast) {
        if self.shown().is_some_and(|shown| shown.says_the_same_as(&toast)) {
            return;
        }
        self.raise(toast);
    }

    #[cfg(test)]
    pub(crate) fn dismiss_all(&mut self) {
        self.in_turn.clear();
    }

    #[cfg(test)]
    pub(crate) fn latest(&self) -> Option<&Toast> {
        self.in_turn.back()
    }

    #[cfg(test)]
    pub(crate) fn waiting(&self) -> Vec<&str> {
        self.in_turn.iter().skip(1).map(|t| t.message.as_str()).collect()
    }

    pub(crate) fn expire(&mut self, clock: f64, visible: bool, tx: &mut Tx) -> crate::needs::Needs {
        use crate::needs::Needs;
        let mut gone = false;
        while let Some(toast) = self.in_turn.front_mut() {
            toast.timer = match (toast.timer, visible) {
                (ToastTimer::PausedWith { secs_left }, true) => ToastTimer::RunningUntil { clock: clock + secs_left },
                (ToastTimer::RunningUntil { clock: until }, false) => {
                    ToastTimer::PausedWith { secs_left: (until - clock).max(0.0) }
                }
                (timer, _) => timer,
            };
            match toast.timer {
                ToastTimer::RunningUntil { clock: until } if clock >= until => {
                    self.in_turn.pop_front();
                    gone = true;
                }
                ToastTimer::RunningUntil { clock: until } => {
                    tx.wake_after(std::time::Duration::from_secs_f64(until - clock));
                    break;
                }
                ToastTimer::PausedWith { .. } => break,
            }
        }
        Needs::rebuild_if(gone)
    }

    #[cfg(test)]
    pub(crate) fn keep_shown(&mut self) {
        if let Some(toast) = self.in_turn.front_mut() {
            toast.timer = ToastTimer::RunningUntil { clock: f64::from(u32::MAX) };
        }
    }
}

#[derive(Clone, Copy, Debug, Default)]
pub(crate) struct PanelScroll {
    pub(crate) offset: f32,
    pub(crate) max: f32,
}

impl State {
    pub(crate) fn toast_what_happened(&mut self, msg: impl Into<String>, kind: ToastKind) {
        self.toasts.raise(Toast::what_happened(msg.into(), kind));
    }

    pub(crate) fn toast_what_happened_unless_shown(&mut self, msg: impl Into<String>, kind: ToastKind) {
        self.toasts.raise_unless_shown(Toast::what_happened(msg.into(), kind));
    }

    pub(crate) fn toast_work_going_on(&mut self, msg: impl Into<String>) {
        self.toasts.raise(Toast::work_going_on(msg.into()));
    }

    pub(crate) fn toasts_can_be_seen(&self) -> bool {
        !(self.lib.screen() == crate::library_ui::Screen::Editor && self.session.stage.chrome_hidden)
    }
}

pub(crate) fn svg_pixels(svg: &str) -> Option<Pixels> {
    let svg = svg.replace("currentColor", ICON_COLOR);
    let tree = resvg::usvg::Tree::from_str(&svg, &resvg::usvg::Options::default()).ok()?;
    let size = tree.size();
    let scale = ICON_PX as f32 / size.width().max(size.height());
    let mut pm = resvg::tiny_skia::Pixmap::new(ICON_PX, ICON_PX)?;
    resvg::render(
        &tree,
        resvg::tiny_skia::Transform::from_scale(scale, scale),
        &mut pm.as_mut(),
    );
    let rgba = pm
        .pixels()
        .iter()
        .flat_map(|p| {
            let c = p.demultiply();
            [c.red(), c.green(), c.blue(), c.alpha()]
        })
        .collect();
    let px = Pixels::new();
    px.set(ICON_PX, ICON_PX, rgba);
    Some(px)
}

pub(crate) fn png_pixels(png: &[u8]) -> Option<Pixels> {
    let img = image::load_from_memory(png).ok()?.to_rgba8();
    let px = Pixels::new();
    px.set(img.width(), img.height(), img.into_raw());
    Some(px)
}

pub(crate) fn option_icon_id(tool: &str, file: &str) -> String {
    format!("{tool}/{file}")
}

pub(crate) fn instance_icon_id(def: &ToolDef, inst: &Instance) -> String {
    match def.icon_file(inst.params()) {
        Some(file) => option_icon_id(&def.id.0, file),
        None => def.id.0.clone(),
    }
}

pub(crate) fn icon(s: &State, id: &str, size: f32) -> El {
    let e = el().size(size, size);
    match s.icons.get(id) {
        Some(px) => e.pixels(px),
        None => e,
    }
}

pub(crate) fn header_button(s: &State, key: &str, icon_id: &str, label: &str, active: bool) -> El {
    let t = tok::theme(true);
    el().key(key.to_string())
        .size(HEADER_H, HEADER_H)
        .radius(12.0)
        .center()
        .fill(if active {
            t.control_off
        } else {
            Color::TRANSPARENT
        })
        .hover(t.hover)
        .press(t.press)
        .press_scale(0.94)
        .role("button")
        .label(label.to_string())
        .child(icon(s, icon_id, 22.0))
}

pub(crate) fn tool_cell(s: &State, key: String, icon_id: &str, label: &str, name: &str, active: bool) -> El {
    tool_cell_w(s, key, icon_id, label, name, active, TOOL_CELL_W)
}

pub(crate) fn tool_cell_w(
    s: &State,
    key: String,
    icon_id: &str,
    label: &str,
    name: &str,
    active: bool,
    w: f32,
) -> El {
    let t = tok::theme(true);
    col()
        .key(key)
        .size(w, TOOL_CELL_H)
        .px(2.0)
        .gap(3.0)
        .radius(10.0)
        .items_center()
        .justify_center()
        .fill(if active {
            t.control_off
        } else {
            Color::TRANSPARENT
        })
        .hover(t.hover)
        .press(t.press)
        .press_scale(0.96)
        .role("button")
        .label(name.to_string())
        .child(icon(s, icon_id, TOOL_ICON))
        .child(
            text(label.to_string())
                .font(TextStyle::new(TOOL_LABEL, 500.0))
                .color(if active { t.text } else { t.text_secondary })
                .truncate()
                .max_w(w - 4.0)
                .a11y_hidden(),
        )
}

pub(crate) fn panel_button(s: &State, key: String, icon_id: &str, label: &str) -> El {
    let t = tok::theme(true);
    el().key(key)
        .size(PANEL_HEADER_H, PANEL_HEADER_H)
        .radius(12.0)
        .center()
        .hover(t.hover)
        .press(t.press)
        .press_scale(0.94)
        .role("button")
        .label(label.to_string())
        .child(icon(s, icon_id, PANEL_ICON))
}

pub(crate) fn segmented_control(buttons: Vec<El>) -> El {
    let t = tok::theme(true);
    let trough = el()
        .absolute(0.0, 6.0)
        .w_full()
        .h(36.0)
        .radius(11.0)
        .fill(t.bg)
        .border(1.0, t.card_border)
        .a11y_hidden();
    let mut r = row().w_full().h(SEGMENTED_H).px(3.0).gap(3.0);
    for b in buttons {
        r = r.child(b);
    }
    el().w_full().h(SEGMENTED_H).child(trough).child(r)
}

pub(crate) fn icon_segment_button(
    s: &State,
    key: String,
    icon_id: &str,
    label: &str,
    selected: bool,
) -> El {
    let t = tok::theme(true);
    let visual = el()
        .w_full()
        .h_full()
        .radius(8.0)
        .center()
        .fill(if selected {
            tok::accent(0, true)
        } else {
            Color::TRANSPARENT
        })
        .a11y_hidden()
        .child(icon(s, icon_id, 20.0).opacity(if selected { 1.0 } else { 0.7 }));
    el().key(key)
        .grow(1.0)
        .min_w(44.0)
        .h(48.0)
        .py(9.0)
        .center()
        .hover(if selected { Color::TRANSPARENT } else { t.hover })
        .press(t.press)
        .press_scale(0.97)
        .role("button")
        .label(label.to_string())
        .child(visual)
}

pub(crate) fn segment_button(key: String, label: &str, selected: bool) -> El {
    let t = tok::theme(true);
    let accent = tok::accent(0, true);
    let visual = el()
        .w_full()
        .h_full()
        .px(10.0)
        .radius(8.0)
        .center()
        .fill(if selected { accent } else { Color::TRANSPARENT })
        .a11y_hidden()
        .child(
            text(label.to_string())
                .font(if selected {
                    TextStyle::new(12.0, 600.0)
                } else {
                    type_::LABEL
                })
                .color(if selected {
                    Color::WHITE
                } else {
                    t.text_secondary
                })
                .nowrap(),
        );
    el().key(key)
        .grow(1.0)
        .min_w(44.0)
        .h(48.0)
        .py(9.0)
        .center()
        .hover(if selected {
            Color::TRANSPARENT
        } else {
            t.hover
        })
        .press(t.press)
        .press_scale(0.97)
        .role("button")
        .label(label.to_string())
        .child(visual)
}

pub(crate) fn pill_button(key: String, label: &str, selected: bool) -> El {
    let t = tok::theme(true);
    let accent = tok::accent(0, true);
    let visual = el()
        .h(34.0)
        .px(14.0)
        .radius(17.0)
        .center()
        .fill(if selected { accent } else { t.bg })
        .border(1.0, if selected { accent } else { t.card_border })
        .a11y_hidden()
        .child(
            text(label.to_string())
                .font(if selected {
                    TextStyle::new(12.0, 600.0)
                } else {
                    type_::LABEL
                })
                .color(if selected {
                    Color::WHITE
                } else {
                    t.text_secondary
                })
                .nowrap(),
        );
    el().key(key)
        .min_w(48.0)
        .h(48.0)
        .py(7.0)
        .center()
        .hover(if selected {
            Color::TRANSPARENT
        } else {
            t.hover
        })
        .press(t.press)
        .press_scale(0.96)
        .role("button")
        .label(label.to_string())
        .child(visual)
}

pub(crate) fn header(s: &State) -> El {
    let has_photo = s.session.doc.rec().is_some();
    let open =
        header_button(s, "library", "ui:back", "Library", false).on_press(library_ui::show_library);
    let export = header_button(s, "export", "ui:export", "Export", false)
        .shown_unavailable(!has_photo)
        .on_press(|s: &mut State| s.open_export_panel());
    takes_presses(row())
        .key("header")
        .w_full()
        .px(4.0)
        .h(HEADER_H)
        .center_y()
        .child(open)
        .child(el().grow(1.0))
        .children(history::buttons(s))
        .child(export)
}

pub(crate) fn stack_cell(s: &State) -> Option<El> {
    if !s.phone() {
        return None;
    }
    let name = match place(s) {
        Place::Stack => "Edit stack",
        Place::Mask(_) => "Adjustments",
    };
    let open = panel_view(s) == PanelView::Stack;
    Some(tool_cell(s, "stack".into(), "ui:stack", "Stack", name, open).on_press(tap_stack))
}

pub(crate) fn tap_stack(s: &mut State) {
    if s.session.doc.rec().is_none() {
        return;
    }
    if panel_view(s) == PanelView::Stack {
        s.close_panels();
        return;
    }
    s.open_panel(EditorPanel::Stack);
}

pub(crate) fn bottom_row(key: &str, content: El, bottom: f32) -> El {
    let t = tok::theme(true);
    takes_presses(col())
        .key(key.to_string())
        .w_full()
        .h(TOOL_ROW_H + bottom)
        .pb(bottom)
        .fill(t.card)
        .child(content)
        .child(
            el().absolute(0.0, 0.0)
                .w_full()
                .h(1.0)
                .fill(t.separator)
                .a11y_hidden(),
        )
}

pub(crate) fn tap_masks(s: &mut State) {
    if pending_guides::defer_until_settled(s, tap_masks) {
        return;
    }
    masks::enter(s, None);
}

pub(crate) fn panel_content_transition(e: El) -> El {
    e.transition(Transition::asymmetric(
        Transition::opacity(),
        Transition::none(),
    ))
    .transition_motion(MotionCurve::tween(0.14, Easing::EASE_OUT), Anim::INSTANT)
}

pub(crate) const DANGER: Color = Color {
    r: 0.90,
    g: 0.30,
    b: 0.28,
    a: 1.0,
};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Look {
    Touch,
    Pointer,
}

impl Look {
    pub(crate) fn of(s: &State) -> Self {
        if s.phone() { Self::Touch } else { Self::Pointer }
    }

    pub(crate) fn pointer(self) -> bool {
        self == Self::Pointer
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Scrim {
    Sheet,
    Dialog,
    Viewer,
}

impl Scrim {
    const POINTER_MOST: f32 = 0.3;

    fn alpha(self, look: Look) -> f32 {
        let touch = match self {
            Scrim::Sheet => 0.45,
            Scrim::Dialog => 0.55,
            Scrim::Viewer => 0.85,
        };
        match look {
            Look::Touch => touch,
            Look::Pointer => touch.min(Self::POINTER_MOST),
        }
    }
}

pub(crate) fn scrim(look: Look, key: &str, strength: Scrim) -> El {
    el().key(format!("{key}-scrim"))
        .absolute(0.0, 0.0)
        .w_full()
        .h_full()
        .fill(Color::BLACK.alpha(strength.alpha(look)))
        .a11y_hidden()
}

pub(crate) fn modal_layers(
    look: Look,
    key: &str,
    strength: Scrim,
    card: El,
    avoid: [f32; 2],
) -> [El; 2] {
    let scrim = scrim(look, key, strength);
    let layer = col()
        .key(format!("{key}-layer"))
        .absolute(0.0, 0.0)
        .w_full()
        .h_full()
        .px(16.0)
        .pt(8.0 + avoid[0])
        .pb(8.0 + avoid[1])
        .items_center()
        .child(el().grow(1.0).a11y_hidden())
        .child(card)
        .child(el().grow(1.0).a11y_hidden());
    [scrim, layer]
}


pub(crate) fn panel(s: &State, k: &Kit, width: f32, scale: f32) -> PanelParts {
    let (Some(eng), Some(rec)) = (s.engine.get(), s.session.doc.rec()) else {
        return PanelParts::body(col());
    };
    let view = panel_view(s);
    match view {
        PanelView::Stack => stack_panel(s, eng, rec),
        PanelView::Tool(id) => tool_panel(s, eng, id, k, width, scale),
        PanelView::Raw => raw_panel(s, eng, rec).unwrap_or_else(|| PanelParts::body(col())),
        PanelView::Layer(id) => masks::layer_panel(s, id, k, width, scale),
        PanelView::MaskFeather(id) => masks::feather_panel(s, id, k, width, scale),
        PanelView::MaskLayers(id) => masks::layers_panel(s, id),
        PanelView::Tools => tool_row::tools_panel(s, eng),
        PanelView::Hidden => PanelParts::body(col()),
    }
}

pub(crate) struct PanelParts {
    pub(crate) header: Option<El>,
    pub(crate) body: El,
    pub(crate) footer: Option<El>,
}

impl PanelParts {
    pub(crate) fn new(header: El, body: El) -> Self {
        Self {
            header: Some(panel_content_transition(header)),
            body: panel_content_transition(body),
            footer: None,
        }
    }

    pub(crate) fn with_footer(mut self, footer: Option<El>) -> Self {
        self.footer = footer;
        self
    }

    pub(crate) fn body(body: El) -> Self {
        Self {
            header: None,
            body,
            footer: None,
        }
    }

    #[cfg(test)]
    pub(crate) fn whole(self) -> El {
        col()
            .w_full()
            .children(self.header)
            .child(self.body)
            .children(self.footer)
    }
}

pub(crate) fn panel_height(s: &State, view: PanelView) -> f32 {
    let h = content_height(s, view);
    let covers = matches!(
        view,
        PanelView::MaskLayers(_) | PanelView::MaskFeather(_) | PanelView::Layer(_)
    );
    let h = match s.metrics.window_height() {
        Measured::Measured(wh) if wh > 0.0 && s.phone() => {
            h.min((wh / 3.0).floor() + if covers { TOOL_ROW_H } else { 0.0 })
        }
        _ => h,
    };
    match view {
        PanelView::Tool(id) => h + pending_guides::footer_height(s, id),
        _ => h,
    }
}

pub(crate) fn tool_row_shown(s: &State) -> bool {
    let pulling = s.panel_swipe.as_ref().is_some_and(|p| p.opening_from_tool_row);
    !(s.masks.open() && (s.masks.open_mask().is_none() || (masks::covers_tools(s) && !pulling)))
}

pub(crate) fn rows_below_panel(s: &State, safe: f32) -> f32 {
    if s.engine.get().is_none() || (s.session.doc.rec().is_none() && !s.open_in_flight()) {
        return safe;
    }
    let tools = if tool_row_shown(s) { TOOL_ROW_H } else { 0.0 };
    let rail = if s.masks.open() { masks::RAIL_H } else { 0.0 };
    tools + rail + safe
}

pub(crate) fn panel_room(s: &State) -> f32 {
    if !s.phone() {
        return f32::INFINITY;
    }
    panel_height(s, panel_view(s)) - PANEL_HEADER_H - PANEL_PAD_B
}

pub(crate) fn content_height(s: &State, view: PanelView) -> f32 {
    match view {
        PanelView::Hidden => return 0.0,
        PanelView::Raw => return RAW_PANEL_H,
        PanelView::MaskLayers(_) => return masks::layers_height(s),
        _ => {}
    }
    match (panel_rows(s, view), view) {
        (Some(rows), _) => return PANEL_HEADER_H + rows.height() + PANEL_PAD_B,
        (None, PanelView::Layer(_)) => return LAYER_PANEL_H,
        _ => {}
    }
    if let PanelView::Tool(id) | PanelView::MaskFeather(id) = view
        && let Some(inst) = s.find_instance(id)
        && let Some(def) = s
            .engine
            .get()
            .and_then(|e| e.registry().tool(inst.tool()))
    {
        let kinds = shown_kinds(def);
        if wheel_group(&kinds) {
            return WHEEL_PANEL_H;
        }
        if has_curve_group(&kinds) {
            return CURVE_PANEL_H;
        }
        if has_band_group(&kinds) {
            return BAND_PANEL_H;
        }
        if tabbed(def) {
            return TABBED_PANEL_H;
        }
    }
    PANEL_H
}

pub(crate) fn desired_panel_height(s: &State) -> f32 {
    if s.session.stage.chrome_hidden {
        0.0
    } else {
        panel_height(s, panel_view(s))
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum EditorPanel {
    Closed,
    Stack,
    Tools,
    Raw { lens_profiles: bool },
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum PanelView {
    Hidden,
    Tool(InstanceId),
    Stack,
    Raw,
    Layer(InstanceId),
    MaskFeather(InstanceId),
    MaskLayers(InstanceId),
    Tools,
}

pub(crate) fn panel_view(s: &State) -> PanelView {
    masks::panel_view(s, editor_panel_view(s))
}

fn editor_panel_view(s: &State) -> PanelView {
    let Some(rec) = s.session.doc.rec() else {
        return PanelView::Hidden;
    };
    let tool = match s.session.doc.open_tool() {
        crate::document::OpenTool::Pending(_) => s.open_tool_id(),
        crate::document::OpenTool::Committed(id) => s.session.doc.find_committed(*id).map(|_| *id),
        crate::document::OpenTool::Nothing => None,
    };
    match (s.panel(), tool) {
        (EditorPanel::Stack, _) => PanelView::Stack,
        (EditorPanel::Tools, _) => PanelView::Tools,
        (EditorPanel::Closed | EditorPanel::Raw { .. }, Some(id)) => PanelView::Tool(id),
        (EditorPanel::Raw { .. }, None) if rec.raw().is_some() => PanelView::Raw,
        (EditorPanel::Closed | EditorPanel::Raw { .. }, None) => PanelView::Hidden,
    }
}

pub(crate) fn can_toggle_chrome(s: &State) -> bool {
    if !s.phone() || s.session.doc.rec().is_none() || !s.has_preview {
        return false;
    }
    if s.masks.layer_selected() {
        return false;
    }
    if eyedropper::any_armed(s) {
        return false;
    }
    if crop_view(s).is_some() {
        return false;
    }
    if let PanelView::Tool(id) = panel_view(s)
        && let (Some(eng), Some(inst)) = (s.engine.get(), s.find_instance(id))
        && let Some(def) = eng.registry().tool(inst.tool())
        && inst.enabled()
        && (has_canvas_targets(visible_specs(s, id, def)) || s.session.guides.open_instance() == Some(id))
    {
        return false;
    }
    true
}

pub(crate) fn panel_width() -> f32 {
    rune::memo::layout_size("panel")
        .map(|s| s[0] - PANEL_PAD_X * 2.0)
        .unwrap_or(330.0)
        .max(200.0)
}

#[derive(Clone, Debug, Default)]
pub(crate) struct PanelSwipe {
    pub(crate) clock_and_travel: Vec<(f64, f32)>,
    pub(crate) panel_h_at_start: f32,
    pub(crate) opening_from_tool_row: bool,
}

impl PanelSwipe {
    fn travel(&self, dy: f32) -> f32 {
        let start = if self.opening_from_tool_row { self.panel_h_at_start } else { 0.0 };
        (start + dy).clamp(0.0, self.panel_h_at_start)
    }
}

pub(crate) const SWIPE_SPEED_WINDOW_SECS: f64 = 0.1;

pub(crate) const SWIPE_FLICK_PT_PER_SEC: f32 = 700.0;

pub(crate) fn swipe_panel(s: &mut State, d: &mut Drag, tx: &mut Tx) {
    if !s.phone() {
        return;
    }
    let now = tx.clock();
    match d.phase {
        Phase::Down => {
            s.panel_swipe = Some(PanelSwipe {
                clock_and_travel: vec![(now, 0.0)],
                panel_h_at_start: 0.0,
                opening_from_tool_row: false,
            });
        }
        Phase::Move => {
            if s.panel_swipe.is_none() {
                return;
            }
            if !s.session.stage.anim.is_some_and(|a| a.held) {
                hold_panel(s, now);
            }
            let Some(p) = &mut s.panel_swipe else { return };
            let dy = p.travel(d.dy);
            p.clock_and_travel.push((now, dy));
            while p.clock_and_travel.len() > 2 && p.clock_and_travel[1].0 < now - SWIPE_SPEED_WINDOW_SECS {
                p.clock_and_travel.remove(0);
            }
            let progress = if p.panel_h_at_start > 0.0 { dy / p.panel_h_at_start } else { 0.0 };
            if let Some(a) = &mut s.session.stage.anim {
                a.p0 = progress;
            }
        }
        Phase::Up => {
            tx.animated();
            let Some(mut p) = s.panel_swipe.take() else { return };
            let dy = p.travel(d.dy);
            if p.clock_and_travel.last().is_some_and(|(_, y)| (dy - y).abs() > 0.5) && !d.cancelled() {
                p.clock_and_travel.push((now, dy));
                if let Some(a) = s.session.stage.anim.as_mut().filter(|a| a.held && p.panel_h_at_start > 0.0) {
                    a.p0 = dy / p.panel_h_at_start;
                }
            }
            let (speed, from) = match p.clock_and_travel.last() {
                Some(&(t1, y1)) if now - t1 <= SWIPE_SPEED_WINDOW_SECS && !d.cancelled() => {
                    let speed = p
                        .clock_and_travel
                        .iter()
                        .find(|(t, _)| *t >= t1 - SWIPE_SPEED_WINDOW_SECS - 1e-9)
                        .filter(|(t, _)| t1 - t > 1e-4)
                        .map_or(0.0, |(t, y)| (y1 - y) / (t1 - t) as f32);
                    (speed, if speed != 0.0 { t1 } else { now })
                }
                _ => (0.0, now),
            };
            let progress = release_panel(s, from, speed, p.panel_h_at_start);
            let close = if d.cancelled() {
                p.opening_from_tool_row
            } else if speed.abs() >= SWIPE_FLICK_PT_PER_SEC {
                speed > 0.0
            } else {
                progress >= 0.5
            };
            if close {
                close_open_panel(s);
            }
        }
    }
}

pub(crate) fn pull_up_panel(s: &mut State, d: &mut Drag, tx: &mut Tx) {
    if !s.phone() {
        return;
    }
    if d.phase == Phase::Move && s.panel_swipe.is_none() {
        if d.dy >= 0.0 || panel_view(s) != PanelView::Hidden || !open_pulled_panel(s) {
            return;
        }
        let now = tx.clock();
        let span = hold_opened_panel(s, now);
        s.panel_swipe = Some(PanelSwipe {
            clock_and_travel: vec![(now, span)],
            panel_h_at_start: span,
            opening_from_tool_row: true,
        });
    }
    if d.phase != Phase::Down {
        swipe_panel(s, d, tx);
    }
}

pub(crate) fn pulls_up(e: El) -> El {
    e.on_drag(pull_up_panel).touch_drag_axis(false)
}

fn open_pulled_panel(s: &mut State) -> bool {
    if s.masks.open() {
        masks::tap_layers(s);
    } else if let Some(tool) = s.last_tool.clone() {
        tap_tool(s, &tool);
    }
    panel_view(s) != PanelView::Hidden
}

fn hold_opened_panel(s: &mut State, now: f64) -> f32 {
    let (chrome, fit, _) = s.stage_now(now);
    let open = crate::geometry::StageChrome::new(chrome.above, chrome_target(s, s.safe_bottom_pt()).below);
    let from = StageTarget {
        chrome: open,
        ..s.session.stage.target
    };
    let from_fit = from.fit(s.preview_aspect()).unwrap_or(fit);
    s.session.stage.target.chrome = chrome;
    s.sync_stage_target();
    s.session.stage.anim = Some(StageAnim {
        held: true,
        ..StageAnim::run(open, from_fit, 1.0, None, now)
    });
    (open.below - chrome.below).max(0.0)
}

fn hold_panel(s: &mut State, now: f64) {
    let (chrome, fit, _) = s.stage_now(now);
    let below = chrome_target(s, s.safe_bottom_pt()).below - desired_panel_height(s);
    let span = (chrome.below - below).max(0.0);
    if let Some(p) = &mut s.panel_swipe {
        p.panel_h_at_start = span;
    }
    s.session.stage.target.chrome = crate::geometry::StageChrome::new(chrome.above, chrome.below - span);
    s.sync_stage_target();
    s.session.stage.anim = Some(StageAnim {
        held: true,
        ..StageAnim::run(chrome, fit, 0.0, None, now)
    });
}

pub(crate) fn release_panel(s: &mut State, now: f64, speed: f32, span: f32) -> f32 {
    let Some(a) = s.session.stage.anim.filter(|a| a.held) else {
        return 0.0;
    };
    let v = if span > 0.0 { speed / span } else { 0.0 };
    s.session.stage.anim = Some(StageAnim::run(a.from_chrome, a.from_fit, a.p0, Some(v), now));
    a.p0
}

pub(crate) fn panel_shell(s: &State, content: Option<PanelParts>, shell_h: f32) -> El {
    let panel_h = desired_panel_height(s);
    let scroll = s.panel_scroll.clone();
    let mut shell = takes_presses(
        col()
            .key("panel-shell")
            .w_full()
            .h(shell_h)
            .clip_soft(0.0)
            .fill(tok::theme(true).card)
            .frame_motion(Anim::INSTANT),
    )
    .on_any_press(|s: &mut State, _, _: rune::PointerEvent, _: &mut Tx| s.panel_fling.stop());
    if let Some(PanelParts {
        header,
        body,
        footer,
    }) = content
    {
        let header = header.map(|h| {
            col()
                .key("panel-header")
                .w_full()
                .px(PANEL_PAD_X)
                .child(h)
                .on_drag(swipe_panel)
        });
        let footer = footer.map(|f| {
            col()
                .key("panel-footer")
                .w_full()
                .px(PANEL_PAD_X)
                .pb(PANEL_PAD_B)
                .child(f)
        });
        shell = shell.child(
            col()
                .key("panel-frame")
                .w_full()
                .h(panel_h)
                .transition(Transition::asymmetric(
                    Transition::opacity(),
                    Transition::identity().fade_last(0.01),
                ))
                .transition_motion(
                    MotionCurve::tween(PANEL_ANIM_SECS as f32, Easing::EASE_OUT),
                    MotionCurve::tween(PANEL_ANIM_SECS as f32, Easing::EASE_OUT),
                )
                .children(header)
                .child(
                    col()
                        .key("panel")
                        .w_full()
                        .grow(1.0)
                        .min_h(0.0)
                        .px(PANEL_PAD_X)
                        .pb(PANEL_PAD_B)
                        .child(body)
                        .scroll(ScrollSpec {
                            stick_bottom: s.snap_panel_bottom,
                        })
                        .on_scroll_offset(move |at: rune::ScrollPos| {
                            scroll.set(PanelScroll {
                                offset: at.offset[1],
                                max: at.max[1],
                            })
                        }),
                )
                .children(footer),
        );
    }
    shell
}

pub(crate) fn takes_presses(e: El) -> El {
    e.on_background_press(|_: &mut State| {})
}

fn top_bar_height(s: &State) -> f32 {
    match s.phone() {
        true => HEADER_H,
        false => crate::desktop::BAR_H,
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum ToastAreaPart {
    Stage,
    DeskLibraryCentre,
    LibraryAccessBanner,
}

#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub(crate) struct ToastAreas {
    stage: Measured<WindowRect>,
    desk_library_centre: Measured<WindowRect>,
    library_access_banner: Measured<WindowRect>,
}

impl ToastAreas {
    fn record(&mut self, part: ToastAreaPart, rect: WindowRect) -> bool {
        let slot = match part {
            ToastAreaPart::Stage => &mut self.stage,
            ToastAreaPart::DeskLibraryCentre => &mut self.desk_library_centre,
            ToastAreaPart::LibraryAccessBanner => &mut self.library_access_banner,
        };
        let changed = *slot != Measured::Measured(rect);
        *slot = Measured::Measured(rect);
        changed
    }

    #[cfg(test)]
    pub(crate) fn stage(&self) -> Measured<WindowRect> {
        self.stage
    }
}

pub(crate) fn measures_toast_area(e: El, part: ToastAreaPart) -> El {
    e.chain_on_layout_tx(move |s: &mut State, rect, tx| {
        if !s.lib.toast_areas.record(part, rect) {
            tx.live_only();
        }
    })
}

#[derive(Clone, Copy, Debug, PartialEq)]
enum ToastArea {
    UnderTheTopBar,
    Below { y: f32 },
    Within(WindowRect),
}

fn toast_area(s: &State) -> ToastArea {
    use crate::library_ui::Screen;
    let areas = &s.lib.toast_areas;
    let within = |rect: Measured<WindowRect>| match rect {
        Measured::Measured(rect) => ToastArea::Within(rect),
        Measured::Unmeasured => ToastArea::UnderTheTopBar,
    };
    match (s.lib.screen(), s.phone()) {
        (Screen::Editor, false) => within(areas.stage),
        (Screen::Library, false) => within(areas.desk_library_centre),
        (Screen::Library, true) if crate::library_ui::screen::access_banner_shown(s) => {
            match areas.library_access_banner {
                Measured::Measured([_, y, _, h]) => ToastArea::Below { y: y + h },
                Measured::Unmeasured => ToastArea::UnderTheTopBar,
            }
        }
        (Screen::Library | Screen::Editor, true) | (Screen::Picker | Screen::Settings, _) => {
            ToastArea::UnderTheTopBar
        }
    }
}

const TOAST_INSET_X: f32 = 12.0;
const TOAST_INSET_TOP: f32 = 10.0;

fn place_toast_host(s: &State, host: El, safe_top: f32) -> El {
    let under_the_top_bar = safe_top + top_bar_height(s);
    let inset = |room: f32| Some(room.max(0.0) + TOAST_INSET_X);
    match (toast_area(s), s.metrics.window) {
        (ToastArea::Within([x, y, w, _]), Measured::Measured([window_w, _])) => {
            host.pin(inset(x), Some(y.max(0.0) + TOAST_INSET_TOP), inset(window_w - (x + w)), None)
        }
        (ToastArea::Below { y }, _) => {
            host.pin(inset(0.0), Some(y.max(0.0) + TOAST_INSET_TOP), inset(0.0), None)
        }
        (ToastArea::UnderTheTopBar | ToastArea::Within(_), _) => {
            host.pin(inset(0.0), Some(under_the_top_bar + TOAST_INSET_TOP), inset(0.0), None)
        }
    }
}

pub(crate) fn toast_host(s: &State, safe_top: f32) -> Option<El> {
    let toast = s.toasts.shown().filter(|_| s.toasts_can_be_seen())?;
    let t = tok::theme(true);
    let accent = tok::accent(0, true);
    let dot_color = match toast.kind {
        ToastKind::Info => accent,
        ToastKind::Error => DANGER,
    };
    let border_color = match toast.kind {
        ToastKind::Info => t.card_border,
        ToastKind::Error => dot_color.alpha(0.55),
    };
    let role = match toast.kind {
        ToastKind::Info => "status",
        ToastKind::Error => "alert",
    };
    let pill = takes_presses(row())
        .key("toast")
        .role(role)
        .max_w(330.0)
        .px(14.0)
        .py(8.0)
        .gap(8.0)
        .radius(16.0)
        .center_y()
        .fill(t.card.alpha(0.94))
        .border(1.0, border_color)
        .box_shadow(Shadow {
            blur: 10.0,
            y: 3.0,
            color: Color::BLACK.alpha(0.42),
            ..Shadow::default()
        })
        .transition(Transition::opacity())
        .transition_motion(
            MotionCurve::tween(0.16, Easing::EASE_OUT),
            MotionCurve::tween(0.18, Easing::EASE_IN),
        )
        .child(
            el().size(7.0, 7.0)
                .radius(3.5)
                .fill(dot_color)
                .a11y_hidden(),
        )
        .child(
            text(toast.message.clone())
                .font(type_::LABEL)
                .color(t.text)
                .wrap(),
        );
    Some(
        place_toast_host(s, row().key("toast-host"), safe_top)
            .justify_center()
            .paint_order(25)
            .child(pill),
    )
}

pub(crate) const UNAVAILABLE_OPACITY: f32 = 0.38;

pub(crate) trait Unavailable {
    fn unavailable(self) -> Self;
    fn shown_unavailable(self, unavailable: bool) -> Self;
}

impl Unavailable for El {
    fn unavailable(self) -> El {
        self.disabled(true).opacity(UNAVAILABLE_OPACITY)
    }

    fn shown_unavailable(self, unavailable: bool) -> El {
        match unavailable {
            true => self.opacity(UNAVAILABLE_OPACITY),
            false => self,
        }
    }
}
