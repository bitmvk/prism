//! The editor's chrome: header, icons, `panel_shell`, panel heights, swipe-to-close,
//! toasts and the tool row's Stack cell.

use super::*;

/// Duration of smooth photo stage / panel height ease-out animation (seconds).
pub(crate) const PANEL_ANIM_SECS: f64 = 0.22;

/// Auto-dismiss duration for transient toast notifications over the photo (seconds).
pub(crate) const TOAST_DURATION_SECS: f64 = 3.0;

/// Icons are rasterized once, at this many pixels per side (crisp at 3× density).
pub(crate) const ICON_PX: u32 = 96;

pub(crate) const ICON_COLOR: &str = "#E6E7EB";

// Editor layout sizes in points, shared by every editing view. Slider rows have theirs in
// `widgets` ([`widgets::SLIDER_ROW_H`]).
/// The top bar, and its plain icon buttons.
pub(crate) const HEADER_H: f32 = 48.0;

/// The tool row at the bottom, its cells, and what they hold.
pub(crate) const TOOL_ROW_H: f32 = 60.0;

pub(crate) const TOOL_CELL_W: f32 = 60.0;

pub(crate) const TOOL_CELL_H: f32 = 52.0;

pub(crate) const TOOL_ICON: f32 = 22.0;

pub(crate) const TOOL_LABEL: f32 = 11.0;

/// A panel's header row and its square icon buttons.
pub(crate) const PANEL_HEADER_H: f32 = 40.0;

pub(crate) const PANEL_ICON: f32 = 20.0;

/// A panel's side and bottom padding.
pub(crate) const PANEL_PAD_X: f32 = 10.0;

pub(crate) const PANEL_PAD_B: f32 = 8.0;

/// A section heading line inside a panel.
pub(crate) const SECTION_H: f32 = 16.0;

/// Panel heights. Panels of plain rows of controls (tool and mask layer panels) are as tall as
/// their rows ([`Rows`]); else [`PANEL_H`] (Tone, Presence: their sections aren't modelled, and
/// they have too many rows to fit anyway, so they show four sliders and scroll), or [`LAYER_PANEL_H`] for a
/// layer whose rows aren't modelled. Every panel is capped at a third of the window
/// ([`panel_height`]).
/// Under the cap wheel and curve groups shrink to fit whole and plain rows pack their sliders
/// to fit ([`panel_room`], [`slider_track_h`]); what still doesn't fit scrolls.
pub(crate) const PANEL_H: f32 = 260.0;

pub(crate) const LAYER_PANEL_H: f32 = 320.0;

pub(crate) const RAW_PANEL_H: f32 = 250.0;

pub(crate) const WHEEL_PANEL_H: f32 = 412.0;

pub(crate) const CURVE_PANEL_H: f32 = 320.0;

pub(crate) const BAND_PANEL_H: f32 = 272.0;

pub(crate) const TABBED_PANEL_H: f32 = 300.0;

/// A [`segmented_control`]'s height (its touch targets).
pub(crate) const SEGMENTED_H: f32 = 48.0;

/// UI icons (Lucide, ISC license, and Prism's own; see assets/ui/LICENSE.md).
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
];

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum ToastKind {
    Info,
    Error,
}

#[derive(Clone, Debug, PartialEq)]
pub(crate) struct Toast {
    pub(crate) message: String,
    pub(crate) kind: ToastKind,
    pub(crate) expires_at: Option<f64>,
    pub(crate) seq: u64,
}

/// The bottom panel's vertical scroll offset and how far it can scroll, from its last layout.
#[derive(Clone, Copy, Debug, Default)]
pub(crate) struct PanelScroll {
    pub(crate) offset: f32,
    pub(crate) max: f32,
}

impl State {
    pub(crate) fn show_toast(&mut self, msg: impl Into<String>, kind: ToastKind) {
        self.toast_seq += 1;
        self.toast = Some(Toast {
            message: msg.into(),
            kind,
            expires_at: None,
            seq: self.toast_seq,
        });
    }
}

// ── icons ───────────────────────────────────────────────────────────

/// Rasterizes an SVG icon synchronously (so icons never appear late or blank).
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

// ── view ────────────────────────────────────────────────────────────

/// The [`State::icons`] key of tool `tool`'s option icon `file` (`ToolDef::option_icons`).
pub(crate) fn option_icon_id(tool: &str, file: &str) -> String {
    format!("{tool}/{file}")
}

/// The icon that stands for instance `inst` of `def`: the selected option's icon of the
/// tool's `icon_from` enum (Brush shows the eraser while erasing), else the tool's own.
pub(crate) fn instance_icon_id(def: &ToolDef, inst: &Instance) -> String {
    match def.icon_file(&inst.params) {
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

/// Plain 48 dp icon button of the top header; `active` gets a quiet rounded highlight.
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

/// One tool-row cell: an icon over a short label; the open tool has a quiet rounded highlight.
/// `name` is the accessibility label.
pub(crate) fn tool_cell(s: &State, key: String, icon_id: &str, label: &str, name: &str, active: bool) -> El {
    tool_cell_w(s, key, icon_id, label, name, active, TOOL_CELL_W)
}

/// [`tool_cell`] `w` points wide, its label too.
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

/// A square icon button in a panel's header row.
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

/// Compact 2–4 option segmented control: ~36 dp visual dark trough with ≥ 48 dp touch targets
/// achieved via transparent vertical hit padding.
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

/// One icon-only segment inside [`segmented_control`] (an enum with option icons): like
/// [`segment_button`], with the icon `icon_id` in place of the text, which stays its label.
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

/// One segment inside [`segmented_control`]: 48 dp touch target wrapping a 30 dp visual pill.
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

/// A standalone pill button for wrapping/scrolling option groups (Aspect presets, RAW demosaic):
/// 34 dp visual pill inside a 48 dp vertical touch target.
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
    let has_photo = s.rec.is_some();
    let open =
        header_button(s, "library", "ui:back", "Library", false).on_press(library_ui::show_library);
    let export = header_button(s, "export", "ui:export", "Export", false)
        .opacity(if has_photo { 1.0 } else { 0.4 })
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

/// The tool row's Stack cell ([`crate::tool_row::tool_bar`] puts it first), in the phone
/// layout: it opens the panel listing the tools of the place being edited (the photo's stack,
/// or in Mask mode the selected mask's adjustments), and is lit while that panel is open.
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

/// The Stack cell: opens the panel listing the tools of the place being edited in place of
/// whatever panel was open, or closes it when it is open, like a tool's cell.
pub(crate) fn tap_stack(s: &mut State) {
    if s.rec.is_none() {
        return;
    }
    if panel_view(s) == PanelView::Stack {
        close_panels(s);
        return;
    }
    close_panels(s);
    s.show_stack = true;
}

/// The row at the bottom of an editing view, above the `bottom` safe-area inset. It takes every
/// press inside it.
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

/// Enters Mask mode ([`masks::enter`]).
pub(crate) fn tap_masks(s: &mut State) {
    if pending_guides::hold(s, tap_masks) {
        return;
    }
    masks::enter(s, None);
}

/// Closes whatever panel is open.
pub(crate) fn close_panels(s: &mut State) {
    s.set_selected(None);
    s.clear_pending();
    s.close_other_panels();
    s.instance_menu = false;
    s.stack_drag = None;
}

pub(crate) fn panel_content_transition(e: El) -> El {
    e.transition(Transition::asymmetric(
        Transition::opacity(),
        Transition::none(),
    ))
    .transition_motion(MotionCurve::tween(0.14, Easing::EASE_OUT), Anim::INSTANT)
}

/// The stack panel's "can't drop here" colour.
pub(crate) const ERROR_RED: Color = Color {
    r: 0.82,
    g: 0.10,
    b: 0.10,
    a: 1.0,
};

/// A modal's scrim and the layer centring `card` over the window. `avoid` is how far the
/// window's top and bottom are covered (`[top, bottom]`: system bars, the on-screen keyboard,
/// [`Cx::keyboard_inset`]); the card centres in the space between. A card that shrinks
/// ([`value_entry::dialog_card`]) is held to that space; one that still doesn't fit starts at
/// its top.
pub(crate) fn modal_layers(key: &str, scrim_alpha: f32, card: El, avoid: [f32; 2]) -> [El; 2] {
    let scrim = el()
        .key(format!("{key}-scrim"))
        .absolute(0.0, 0.0)
        .w_full()
        .h_full()
        .fill(Color::BLACK.alpha(scrim_alpha))
        .a11y_hidden();
    let layer = col()
        .key(format!("{key}-layer"))
        .absolute(0.0, 0.0)
        .w_full()
        .h_full()
        .px(16.0)
        .pt(8.0 + avoid[0])
        .pb(8.0 + avoid[1])
        .items_center()
        // Growing spacers centre the card, and give way first when it doesn't fit.
        .child(el().grow(1.0).a11y_hidden())
        .child(card)
        .child(el().grow(1.0).a11y_hidden());
    [scrim, layer]
}

/// The open panel's content. Which panel is open is decided by [`panel_view`]; nothing but the
/// photo and bottom row is drawn when none is.
pub(crate) fn panel(s: &State, k: &Kit, width: f32, scale: f32) -> PanelParts {
    let (Some(eng), Some(rec)) = (&s.engine, &s.rec) else {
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

/// A panel's content: its header (title and header buttons), pinned at the panel's top, and
/// the rows under it, which scroll beneath the header when they don't fit ([`panel_shell`]).
/// A panel without a header scrolls whole.
pub(crate) struct PanelParts {
    pub(crate) header: Option<El>,
    pub(crate) body: El,
    /// Pinned under the scrolling body, just above the bottom row.
    pub(crate) footer: Option<El>,
}

impl PanelParts {
    /// A panel with a pinned `header` over `body`; both fade in as the panel's content changes.
    pub(crate) fn new(header: El, body: El) -> Self {
        Self {
            header: Some(panel_content_transition(header)),
            body: panel_content_transition(body),
            footer: None,
        }
    }

    /// Pins `footer` under the scrolling body.
    pub(crate) fn with_footer(mut self, footer: Option<El>) -> Self {
        self.footer = footer;
        self
    }

    /// A panel that scrolls whole: `body` already carries its header and transition.
    pub(crate) fn body(body: El) -> Self {
        Self {
            header: None,
            body,
            footer: None,
        }
    }

    /// The header over the body in one column, scrolling together.
    #[cfg(test)]
    pub(crate) fn whole(self) -> El {
        col()
            .w_full()
            .children(self.header)
            .child(self.body)
            .children(self.footer)
    }
}

/// Height of the panel between the photo and the tool row in points: [`content_height`], at
/// most a third of the window on a phone so the photo stays large (wheel and curve groups
/// shrink, plain rows pack, [`slider_track_h`]; what still doesn't fit scrolls). A panel
/// covering the tool row ([`masks::covers_tools`]) may also take the row's height.
pub(crate) fn panel_height(s: &State, view: PanelView) -> f32 {
    let h = content_height(s, view);
    let covers = matches!(
        view,
        PanelView::MaskLayers(_) | PanelView::MaskFeather(_) | PanelView::Layer(_)
    );
    let h = match s.window_h.get() {
        wh if wh > 0.0 && s.phone() => {
            h.min((wh / 3.0).floor() + if covers { TOOL_ROW_H } else { 0.0 })
        }
        _ => h,
    };
    // The Guided panel's Done footer comes on top of the cap, so its rows keep their room
    // (in landscape the cap alone would leave almost none).
    match view {
        PanelView::Tool(id) => h + pending_guides::footer_height(s, id),
        _ => h,
    }
}

/// The editor shows its tool row under every panel, except in Mask mode without a mask (only
/// the rail shows) and under the panels of the Layers level, which cover it
/// ([`masks::covers_tools`]).
pub(crate) fn tool_row_shown(s: &State) -> bool {
    // A pull up from the row holds it until the finger lets go, Layers opening over it.
    let pulling = s.panel_swipe.as_ref().is_some_and(|p| p.opening);
    !(s.masks.open() && (s.masks.open_mask().is_none() || (masks::covers_tools(s) && !pulling)))
}

/// The height of the rows under the panel, the bottom safe-area inset included: the tool row
/// while it shows ([`tool_row_shown`]) or holds its place while a photo opens and in Mask mode the rail under it ([`masks::rail`]).
pub(crate) fn rows_below_panel(s: &State) -> f32 {
    let safe = s.safe_bottom.get();
    if s.engine.is_none() || (s.rec.is_none() && !s.open_in_flight) {
        return safe;
    }
    let tools = if tool_row_shown(s) { TOOL_ROW_H } else { 0.0 };
    let rail = if s.masks.open() { masks::RAIL_H } else { 0.0 };
    tools + rail + safe
}

/// The height the open panel leaves under its header for its content: what a wheel or curve
/// group sizes itself to, so it shows whole without scrolling, and what plain rows pack their
/// sliders into ([`slider_track_h`]).
pub(crate) fn panel_room(s: &State) -> f32 {
    panel_height(s, panel_view(s)) - PANEL_HEADER_H - PANEL_PAD_B
}

/// The height a panel's content asks for in points: sized to fit wheel groups, curve groups,
/// band groups and tabs; plain rows of controls at their natural height ([`panel_rows`]); else
/// [`PANEL_H`].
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
            .as_ref()
            .and_then(|e| e.registry().tool(&inst.tool))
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

/// The bottom panel's height: 0 while the controls are hidden.
pub(crate) fn desired_panel_height(s: &State) -> f32 {
    if s.chrome_hidden {
        0.0
    } else {
        panel_height(s, panel_view(s))
    }
}

/// Which panel the bottom area shows. Precedence: Mask mode's own panel first
/// ([`masks::panel_view`]), then the stack, then the tools browser, then the open
/// tool (committed or pending), then RAW. The stack and a tool are independent (closing the
/// stack returns to the tool); selecting a tool or RAW clears the others. Mask mode shows its
/// own while a layer is selected or the Layers or feather's panel is open, and none without a
/// mask ([`masks::panel_view`]); opening any other panel closes those.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum PanelView {
    Hidden,
    Tool(InstanceId),
    Stack,
    Raw,
    /// Mask mode's selected layer.
    Layer(InstanceId),
    /// The selected mask's whole feather (its instance).
    MaskFeather(InstanceId),
    /// The selected mask's Layers panel (the mask), from the selected mask on the rail.
    MaskLayers(InstanceId),
    /// The tools browser (the tool row's All).
    Tools,
}

pub(crate) fn panel_view(s: &State) -> PanelView {
    if let Some(v) = masks::panel_view(s) {
        return v;
    }
    let rec = s.rec.as_ref();
    if s.show_stack && rec.is_some() {
        return PanelView::Stack;
    }
    if s.tools_open && rec.is_some() {
        return PanelView::Tools;
    }
    if let Some(p) = &s.pending
        && rec.is_some()
    {
        return PanelView::Tool(p.id);
    }
    if let Some(id) = s.selected
        && rec.is_some_and(|r| r.find(id).is_some())
    {
        return PanelView::Tool(id);
    }
    if s.raw_open && rec.is_some_and(|r| r.raw.is_some()) {
        return PanelView::Raw;
    }
    PanelView::Hidden
}

/// Whether a clean single tap on the photo hides or shows the controls: in the phone layout,
/// there is a photo, and
/// no interactive canvas mode owns taps on it (a selected mask layer, an armed eyedropper, the
/// crop view, or an open tool with on-canvas handles or armed guide drawing).
pub(crate) fn can_toggle_chrome(s: &State) -> bool {
    if !s.phone() || s.rec.is_none() || !s.has_preview {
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
        && let (Some(eng), Some(inst)) = (s.engine.as_ref(), s.find_instance(id))
        && let Some(def) = eng.registry().tool(&inst.tool)
        && inst.enabled
    {
        // Armed Guided Upright owns one-finger drags and taps. Unarmed, a tap off the guides
        // goes to the photo, so the tap still toggles the controls there.
        if has_canvas_targets(visible_specs(s, id, def)) || s.guided_open == Some(id) {
            return false;
        }
    }
    true
}

/// Width of a panel's controls: sliders fill the panel (its content width from the last layout;
/// 330 before the first).
pub(crate) fn panel_width() -> f32 {
    rune::memo::layout_size("panel")
        .map(|s| s[0] - PANEL_PAD_X * 2.0)
        .unwrap_or(330.0)
        .max(200.0)
}

/// A finger on the bottom panel's header pulling the panel down, or on the tool row pulling it
/// up: where it was over the last [`SWIPE_WINDOW`] (clock, travel down from the panel open),
/// for its speed, and the panel's height it pulls across.
#[derive(Clone, Debug, Default)]
pub(crate) struct PanelSwipe {
    pub(crate) samples: Vec<(f64, f32)>,
    /// The panel's height on screen when the pull began (set on its first move).
    pub(crate) span: f32,
    /// A pull up from the tool row opening the panel ([`pull_up_panel`]): it starts the whole
    /// `span` down, at the panel closed.
    pub(crate) opening: bool,
}

impl PanelSwipe {
    /// The travel down from the panel open for a finger `dy` from where it pressed.
    fn travel(&self, dy: f32) -> f32 {
        let start = if self.opening { self.span } else { 0.0 };
        (start + dy).clamp(0.0, self.span)
    }
}

/// How far back from the lift a panel swipe measures the finger's speed, in seconds.
pub(crate) const SWIPE_WINDOW: f64 = 0.1;

/// A panel swipe lifting at least this fast (points per second) closes or opens the panel the
/// way it flicks, wherever it is.
pub(crate) const SWIPE_FLICK_SPEED: f32 = 700.0;

/// A drag on the bottom panel's header: the whole panel follows the finger down and back up,
/// the photo above it growing and shrinking with it ([`StageAnim`] held at the finger's
/// progress toward the panel closed). The lift carries on from there at the finger's speed
/// to the panel closed or open: the way a flick goes, else whichever is nearer. A press on a
/// header button that doesn't move stays that button's tap. A cancelled pull goes back to
/// where it started. Only in the phone layout. A pull up from the tool row runs here once it
/// opened the panel ([`pull_up_panel`]).
pub(crate) fn swipe_panel(s: &mut State, d: &mut Drag, tx: &mut Tx) {
    if !s.phone() {
        return;
    }
    let now = tx.clock();
    match d.phase {
        Phase::Down => {
            s.panel_swipe = Some(PanelSwipe {
                samples: vec![(now, 0.0)],
                span: 0.0,
                opening: false,
            });
        }
        Phase::Move => {
            if s.panel_swipe.is_none() {
                return;
            }
            if !s.stage_anim.is_some_and(|a| a.held) {
                hold_panel(s, now);
            }
            let Some(p) = &mut s.panel_swipe else { return };
            let dy = p.travel(d.dy);
            p.samples.push((now, dy));
            while p.samples.len() > 2 && p.samples[1].0 < now - SWIPE_WINDOW {
                p.samples.remove(0);
            }
            let progress = if p.span > 0.0 { dy / p.span } else { 0.0 };
            if let Some(a) = &mut s.stage_anim {
                a.p0 = progress;
            }
        }
        Phase::Up => {
            tx.animated();
            let Some(mut p) = s.panel_swipe.take() else { return };
            // A lift away from the last move is one more.
            let dy = p.travel(d.dy);
            if p.samples.last().is_some_and(|(_, y)| (dy - y).abs() > 0.5) && !d.cancelled() {
                p.samples.push((now, dy));
                if let Some(a) = s.stage_anim.as_mut().filter(|a| a.held && p.span > 0.0) {
                    a.p0 = dy / p.span;
                }
            }
            // The speed over the window up to the last move: the lift may come a frame
            // later, and a finger that rested longer than the window flicks nothing. A
            // moving finger's motion carries on from that move, so the lift doesn't stall it.
            let (speed, from) = match p.samples.last() {
                Some(&(t1, y1)) if now - t1 <= SWIPE_WINDOW && !d.cancelled() => {
                    let speed = p
                        .samples
                        .iter()
                        .find(|(t, _)| *t >= t1 - SWIPE_WINDOW - 1e-9)
                        .filter(|(t, _)| t1 - t > 1e-4)
                        .map_or(0.0, |(t, y)| (y1 - y) / (t1 - t) as f32);
                    (speed, if speed != 0.0 { t1 } else { now })
                }
                _ => (0.0, now),
            };
            let progress = release_panel(s, from, speed, p.span);
            let close = if d.cancelled() {
                p.opening
            } else if speed.abs() >= SWIPE_FLICK_SPEED {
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

/// A drag on the tool row with no panel open: pulled up, it opens what the row's pull opens
/// ([`open_pulled_panel`]) and the panel follows the finger, as a pull down on its header
/// ([`swipe_panel`]) does in reverse: let go past halfway, or flicked up, it stays open; else
/// it drops back closed. With nothing to open, nothing moves. Only in the phone layout.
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
            samples: vec![(now, span)],
            span,
            opening: true,
        });
    }
    if d.phase != Phase::Down {
        swipe_panel(s, d, tx);
    }
}

/// Makes `e`, a cell of the tool row, take vertical drags as a pull up ([`pull_up_panel`]),
/// leaving sideways ones to the row's scroll.
pub(crate) fn pulls_up(e: El) -> El {
    e.on_drag(pull_up_panel).touch_drag_axis(false)
}

/// Opens what a pull up on the tool row opens: in Mask mode the selected mask's Layers panel,
/// else the last tool used ([`State::last_tool`]). Whether a panel shows now.
fn open_pulled_panel(s: &mut State) -> bool {
    if s.masks.open() {
        masks::tap_layers(s);
    } else if let Some(tool) = s.last_tool.clone() {
        tap_tool(s, &tool);
    }
    panel_view(s) != PanelView::Hidden
}

/// Starts a pull up at `now` of the panel the state just opened: the controls and the photo
/// held where they are (the panel closed), on their way back from the panel open, so the
/// pull runs as a pull down from its far end. Returns the panel's height it pulls across.
fn hold_opened_panel(s: &mut State, now: f64) -> f32 {
    let (chrome, fit, _) = s.stage_now(now);
    let open = [chrome[0], chrome_target(s)[1]];
    let from = StageTarget {
        chrome: open,
        ..s.stage_target
    };
    let from_fit = from.fit(s.preview_aspect()).unwrap_or(fit);
    s.stage_target.chrome = chrome;
    s.sync_stage_target();
    s.stage_anim = Some(StageAnim {
        held: true,
        ..StageAnim::run(open, from_fit, 1.0, None, now)
    });
    (open[1] - chrome[1]).max(0.0)
}

/// Starts a pull of the panel at `now`: the controls and the photo, from where they are, held
/// on their way to the panel closed (the panel's height now gone from below the stage).
fn hold_panel(s: &mut State, now: f64) {
    let (chrome, fit, _) = s.stage_now(now);
    let below = chrome_target(s)[1] - desired_panel_height(s);
    let span = (chrome[1] - below).max(0.0);
    if let Some(p) = &mut s.panel_swipe {
        p.span = span;
    }
    s.stage_target.chrome = [chrome[0], chrome[1] - span];
    s.sync_stage_target();
    s.stage_anim = Some(StageAnim {
        held: true,
        ..StageAnim::run(chrome, fit, 0.0, None, now)
    });
}

/// Lets a held pull go, the finger moving down at `speed` (points per second) over a panel
/// `span` high: the motion carries on from clock `now` at that speed to the panel closed, and
/// `poll` turns it back to the panel open when the panel stays. Returns where the pull was
/// (0 open, 1 closed).
pub(crate) fn release_panel(s: &mut State, now: f64, speed: f32, span: f32) -> f32 {
    let Some(a) = s.stage_anim.filter(|a| a.held) else {
        return 0.0;
    };
    let v = if span > 0.0 { speed / span } else { 0.0 };
    s.stage_anim = Some(StageAnim::run(a.from_chrome, a.from_fit, a.p0, Some(v), now));
    a.p0
}

/// Always-mounted panel shell between the photo and the bottom row, `shell_h` high: the
/// height the panel has on screen now, as the controls around the photo move
/// ([`State::chrome_now`]), while the bottom row stays put. Its content keeps the panel's
/// full height under its top edge, so it slides in and out with that edge. The panel's
/// header stays pinned at its top; its rows scroll (`panel`) under the header, clipped below
/// it. Dragging the header pulls the panel down and up ([`swipe_panel`]). The shell takes
/// every press inside it ([`takes_presses`]), and any press in it stops a fling of its rows
/// ([`widgets::PanelFling`]).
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
        // The content rides the shell's top edge: when the panel closes (a swipe's included),
        // it carries on down with that edge out of the shrinking shell rather than fading
        // where it is.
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

/// Makes `e` take every press inside its bounds that no control in it takes, so a tap on a
/// panel's, a bar's or a dialog's background never reaches what lies under it.
pub(crate) fn takes_presses(e: El) -> El {
    e.on_background_press(|_: &mut State| {})
}

/// The transient toast (errors and results, ~3 s), pinned to the top of its parent.
pub(crate) fn toast_host(s: &State) -> Option<El> {
    let t = tok::theme(true);
    let toast = s.toast.as_ref()?;
    let accent = tok::accent(0, true);
    let dot_color = match toast.kind {
        ToastKind::Info => accent,
        ToastKind::Error => Color {
            r: 0.90,
            g: 0.30,
            b: 0.28,
            a: 1.0,
        },
    };
    let border_color = match toast.kind {
        ToastKind::Info => t.card_border,
        ToastKind::Error => dot_color.alpha(0.55),
    };
    // Errors interrupt a screen reader (assertive); info waits its turn (polite).
    let role = match toast.kind {
        ToastKind::Info => "status",
        ToastKind::Error => "alert",
    };
    // A tap on the toast stays on it rather than reaching the photo under it.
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
        row()
            .key("toast-host")
            .pin(Some(12.0), Some(10.0), Some(12.0), None)
            .justify_center()
            .paint_order(25)
            .child(pill),
    )
}
