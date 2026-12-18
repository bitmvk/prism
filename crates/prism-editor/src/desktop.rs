use super::*;
use crate::IconId;
use crate::UiIcon;
use crate::Unavailable;
use crate::history::Dir;
use crate::{Button, ButtonStyle};
use crate::{ButtonFeel, IntoButton};
use prism_core::edit::StackEntry;
use rune::{Cursor, PopupItem, PopupMenu, PopupMenuRequest, Shape};

mod fold;
pub(crate) mod histogram;
mod history_list;
mod mask_panel;
mod navigator;
pub(crate) mod scopes;
mod sizes;
mod stack_list;
mod tabs;
mod tool_list;

pub(crate) use sizes::Sizes;

const RESIZER_LINE_W: f32 = 1.0;
pub(crate) const SIDE_PAD: f32 = 10.0;
const SIDE_MIN_W: f32 = 220.0;
const SIDE_MAX_W: f32 = 560.0;
const LEFT_W: f32 = 260.0;
const RIGHT_W: f32 = 330.0;
pub(crate) const SECTION_FONT: TextStyle = TextStyle::new(11.5, 600.0);
pub(crate) const ROW_FONT: TextStyle = TextStyle::new(12.5, 400.0);
const NAME_FONT: TextStyle = TextStyle::new(13.0, 500.0);

pub(crate) fn hover_fill() -> Color {
    Color::WHITE.alpha(0.06)
}

pub(crate) fn press_fill() -> Color {
    Color::WHITE.alpha(0.10)
}

pub(crate) fn selected_fill() -> Color {
    tok::accent(0, true).alpha(0.22)
}

fn side_fill() -> Color {
    tok::theme(true).card
}

fn canvas_fill() -> Color {
    Color {
        r: 0.075,
        g: 0.078,
        b: 0.086,
        a: 1.0,
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Side {
    Left,
    Right,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum SidesShown {
    Open { left: bool, right: bool },
    AllHidden { left: bool, right: bool },
}

pub(crate) struct DesktopShell {
    pub(crate) sides: Sides,
    pub(crate) scope: scopes::ScopeView,
    pub(crate) histogram: histogram::ShownByLook,
    pub(crate) sections_open: std::collections::HashMap<SectionId, bool>,
    pub(crate) pointer_nudge: Option<crate::widgets::pointer_slider::Nudge>,
    pub(crate) popup_request: Option<rune::PopupMenuRequest>,
}

impl Default for DesktopShell {
    fn default() -> Self {
        Self {
            sides: Sides::default(),
            scope: scopes::ScopeView::default(),
            histogram: histogram::shown_by_look(),
            sections_open: std::collections::HashMap::new(),
            pointer_nudge: None,
            popup_request: None,
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub(crate) struct Sides {
    left_w: f32,
    right_w: f32,
    shown: SidesShown,
}

impl Default for Sides {
    fn default() -> Self {
        Self {
            left_w: LEFT_W,
            right_w: RIGHT_W,
            shown: SidesShown::Open {
                left: true,
                right: true,
            },
        }
    }
}

impl Sides {
    pub(crate) fn width(&self, side: Side) -> f32 {
        match side {
            Side::Left => self.left_w,
            Side::Right => self.right_w,
        }
    }

    pub(crate) fn shown(&self, side: Side) -> bool {
        match (self.shown, side) {
            (SidesShown::Open { left, .. }, Side::Left) => left,
            (SidesShown::Open { right, .. }, Side::Right) => right,
            (SidesShown::AllHidden { .. }, _) => false,
        }
    }

    pub(crate) fn resize(&mut self, side: Side, w: f32) {
        let w = w.clamp(SIDE_MIN_W, SIDE_MAX_W);
        match side {
            Side::Left => self.left_w = w,
            Side::Right => self.right_w = w,
        }
    }

    pub(crate) fn toggle(&mut self, side: Side) {
        self.shown = match self.shown {
            SidesShown::AllHidden { .. } => SidesShown::Open {
                left: side == Side::Left,
                right: side == Side::Right,
            },
            SidesShown::Open { left, right } => SidesShown::Open {
                left: left != (side == Side::Left),
                right: right != (side == Side::Right),
            },
        };
    }

    fn show_only(&mut self, side: Side) {
        self.shown = SidesShown::Open {
            left: side == Side::Left,
            right: side == Side::Right,
        };
    }

    pub(crate) fn toggle_all(&mut self) {
        self.shown = match self.shown {
            SidesShown::Open { left, right } => SidesShown::AllHidden { left, right },
            SidesShown::AllHidden { left, right } => SidesShown::Open { left, right },
        };
    }

    fn content_w(&self, side: Side) -> f32 {
        self.width(side) - 2.0 * SIDE_PAD
    }
}

const ROOM_FOR_BOTH_SIDES_ON_A_TABLET_PT: f32 = 1000.0;

impl State {
    pub(crate) fn one_side_at_a_time(&self) -> bool {
        self.tablet()
            && self
                .metrics
                .window_width()
                .is_some_and(|w| w < ROOM_FOR_BOTH_SIDES_ON_A_TABLET_PT)
    }

    pub(crate) fn side_shown(&self, side: Side) -> bool {
        let sides = &self.desk.sides;
        let gives_way = side == Side::Left && self.one_side_at_a_time() && sides.shown(Side::Right);
        sides.shown(side) && !gives_way
    }

    pub(crate) fn toggle_side(&mut self, side: Side) {
        if self.one_side_at_a_time() && !self.side_shown(side) {
            self.desk.sides.show_only(side);
        } else {
            self.desk.sides.toggle(side);
        }
    }
}

pub(crate) fn view(s: &State, cx: &mut Cx<State>) -> El {
    let t = tok::theme(true);
    let k = Kit::neutral(true);
    let scale = cx.env().scale.max(0.5);
    cx.press_cursor(Cursor::Pointer);
    let lay = stage_layout(s);
    let mask_mode = s.masks.open();
    let photo = photo_stage(s, &k, &lay, |showing_original| {
        let canvas = match mask_mode {
            true => masks::canvas(s, &lay, showing_original),
            false => tool_canvas(s, &lay, showing_original),
        };
        with_clipping(s, &lay, canvas, showing_original)
    });
    let center = col()
        .key(crate::desktop::keys::DESK_CENTER)
        .grow(1.0)
        .min_w(0.0)
        .h_full()
        .fill(canvas_fill())
        .child(photo);
    let mut main = row().key("desk-main").w_full().grow(1.0).min_h(0.0);
    let avoid = layers::avoiding_the_keyboard(cx);
    let [safe_top, ..] = cx.safe_area();
    let covered_below = avoid[1];
    if s.side_shown(Side::Left) {
        main = main
            .child(left_panel(s, covered_below))
            .child(resizer(s, Side::Left));
    }
    main = main.child(center);
    if s.side_shown(Side::Right) {
        main = main
            .child(resizer(s, Side::Right))
            .child(right_panel(s, &k, scale, covered_below));
    }
    let bar = top_bar(s);
    let body = col()
        .key("app")
        .w_full()
        .h_full()
        .pt(safe_top)
        .fill(t.bg)
        .child(bar)
        .child(main);
    body.children(layers::editor_layers(s, avoid))
}

pub(crate) fn on_popup_menu(s: &mut State, req: PopupMenuRequest, _: &mut Tx) {
    s.desk.popup_request = Some(req);
}

pub(crate) fn popup_menu(s: &State) -> Vec<El> {
    let mut menu_layer = Vec::new();
    if let Some(req) = &s.desk.popup_request {
        rune_kit::Menu::from_popup_menu("desk-popup", req, |s: &mut State, picked, tx: &mut Tx| {
            s.desk.popup_request = None;
            tx.resolve_popup_menu(picked);
        })
        .build(&Kit::neutral(true), &mut menu_layer);
    }
    menu_layer
}

pub(crate) fn dismiss_popup_menu(s: &mut State, tx: &mut Tx) -> bool {
    if s.desk.popup_request.take().is_none() {
        return false;
    }
    tx.resolve_popup_menu(None);
    true
}

fn with_clipping(
    s: &State,
    lay: &StageLayout,
    canvas: Option<(El, El)>,
    showing_original: bool,
) -> Option<(El, El)> {
    let Some(marks) = scopes::clip_marks_shown(s).filter(|_| !showing_original) else {
        return canvas;
    };
    let [x, y, w, h] = lay.baked.image_rect(lay.size, lay.aspect).to_xywh();
    let overlay = s.preview.paint_clip_marks(
        el().key(crate::desktop::keys::DESK_CLIP_OVERLAY)
            .absolute(x, y)
            .size(w, h)
            .transition(Transition::none())
            .a11y_hidden(),
        marks,
    );
    Some(match canvas {
        Some((visuals, input)) => (
            el().absolute(0.0, 0.0)
                .w_full()
                .h_full()
                .a11y_hidden()
                .child(overlay)
                .child(visuals),
            input,
        ),
        None => (overlay, el().a11y_hidden()),
    })
}

pub(crate) fn bar_button<'i>(
    s: &State,
    key: &str,
    icon_id: impl Into<IconId<'i>>,
    help: &str,
) -> El {
    Button::new(
        key,
        help,
        ButtonStyle::DeskIcon {
            size: Sizes::of(s).bar_button,
            radius: 6.0,
            icon: Sizes::of(s).bar_icon,
        },
    )
    .icon(s, icon_id)
    .help(help)
    .el()
}

fn top_bar(s: &State) -> El {
    let t = tok::theme(true);
    let bar_h = Sizes::of(s).bar_h;
    let has_photo = s.session.doc.rec().is_some();
    let dimmed = |e: El, on: bool| {
        if on { e } else { e.unavailable() }
    };
    let history_button = |key: &str, icon_id: UiIcon, help: &str, dir: Dir| {
        let b = bar_button(s, key, icon_id, help);
        if history::can_step(s, dir) {
            b.on_press(move |s: &mut State, tx: &mut Tx| history::step(s, dir, tx))
        } else {
            dimmed(b, false)
        }
    };
    let side_button = |side: Side, key: &str, icon_id: UiIcon, help: &str| {
        let on = s.side_shown(side);
        bar_button(s, key, icon_id, help)
            .fill(if on {
                Color::WHITE.alpha(0.07)
            } else {
                Color::TRANSPARENT
            })
            .role("switch")
            .checked(on)
            .on_press(move |s: &mut State| s.toggle_side(side))
    };
    let before_after = bar_button(
        s,
        "desk-before-after",
        UiIcon::Compare,
        "Show the original (\\)",
    )
    .fill(if s.session.original.holding() {
        Color::WHITE.alpha(0.07)
    } else {
        Color::TRANSPARENT
    })
    .on_press(toggle_original);
    let export = dimmed(
        bar_button(s, "export", UiIcon::Export, "Export (Ctrl+E)")
            .on_press(|s: &mut State| s.open_export_panel()),
        has_photo,
    );
    row()
        .key("desk-bar")
        .w_full()
        .h(bar_h)
        .px(6.0)
        .gap(2.0)
        .center_y()
        .fill(t.bg)
        .child(bar_button(s, "library", UiIcon::Back, "Library").on_press(library_ui::show_library))
        .child(side_button(
            Side::Left,
            "desk-toggle-left",
            UiIcon::PanelLeft,
            "Show the stack panel (F7)",
        ))
        .child(
            text(s.session.photo.name.clone())
                .key("desk-title")
                .font(NAME_FONT)
                .color(t.text)
                .pl(8.0)
                .grow(1.0)
                .min_w(0.0)
                .truncate(),
        )
        .child(history_button(
            "undo",
            UiIcon::Undo,
            "Undo (Ctrl+Z)",
            Dir::Undo,
        ))
        .child(history_button(
            "redo",
            UiIcon::Redo,
            "Redo (Ctrl+Shift+Z)",
            Dir::Redo,
        ))
        .child(el().w(8.0))
        .child(dimmed(before_after, has_photo))
        .child(export)
        .child(
            bar_button(
                s,
                keys::DESK_SETTINGS,
                UiIcon::Settings,
                "Settings (Ctrl+,)",
            )
            .on_press(crate::settings_ui::open),
        )
        .child(side_button(
            Side::Right,
            "desk-toggle-right",
            UiIcon::PanelRight,
            "Show the adjustments panel (F8)",
        ))
        .child(
            el().absolute(0.0, bar_h - 1.0)
                .w_full()
                .h(1.0)
                .fill(t.separator)
                .a11y_hidden(),
        )
}

pub(crate) fn toggle_original(s: &mut State) {
    if s.session.original.holding() {
        s.end_original_hold();
    } else {
        s.start_original_hold();
    }
}

fn resizer(s: &State, side: Side) -> El {
    let t = tok::theme(true);
    let w = Sizes::of(s).resizer_w;
    let wider_than_a_line_to_be_held_by_a_finger = s.fingers_press_it();
    let grip = el()
        .key(match side {
            Side::Left => "desk-resize-left",
            Side::Right => "desk-resize-right",
        })
        .w(w)
        .h_full()
        .fill(match wider_than_a_line_to_be_held_by_a_finger {
            true => side_fill(),
            false => t.separator,
        })
        .hover(tok::accent(0, true).alpha(0.5))
        .cursor(Cursor::ResizeEw)
        .role("separator")
        .label("Resize the panel")
        .on_drag(move |s: &mut State, d: &mut Drag, tx| {
            let grow = match side {
                Side::Left => d.dx,
                Side::Right => -d.dx,
            };
            if d.phase == Phase::Down {
                d.data = s.desk.sides.width(side);
            }
            if d.phase == Phase::Up && d.cancelled() {
                s.desk.sides.resize(side, d.data);
                return;
            }
            tx.instant();
            s.desk.sides.resize(side, d.data + grow);
        });
    let line_x = match side {
        Side::Left => w - RESIZER_LINE_W,
        Side::Right => 0.0,
    };
    grip.children(wider_than_a_line_to_be_held_by_a_finger.then(|| {
        el().absolute(line_x, 0.0)
            .w(RESIZER_LINE_W)
            .h_full()
            .fill(t.separator)
            .a11y_hidden()
    }))
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub(crate) enum SectionId {
    Navigator,
    Stack,
    History,
}

impl SectionId {
    fn key(self) -> &'static str {
        match self {
            SectionId::Navigator => "desk-section-navigator",
            SectionId::Stack => "desk-section-stack",
            SectionId::History => "desk-section-history",
        }
    }

    fn open_by_default(self) -> bool {
        match self {
            SectionId::Navigator | SectionId::Stack | SectionId::History => true,
        }
    }

    fn is_open(self, s: &State) -> bool {
        s.desk
            .sections_open
            .get(&self)
            .copied()
            .unwrap_or(self.open_by_default())
    }
}

pub(crate) fn section(s: &State, id: SectionId, title: &str, body: impl FnOnce() -> El) -> El {
    let t = tok::theme(true);
    let key = id.key();
    let open = id.is_open(s);
    let head = row()
        .w_full()
        .h(Sizes::of(s).section_h)
        .px(SIDE_PAD)
        .gap(6.0)
        .center_y()
        .expanded(open)
        .into_button(format!("{key}-head"), title.to_string(), ButtonFeel::Row)
        .el()
        .child(
            icon(
                s,
                if open {
                    UiIcon::Chevron
                } else {
                    UiIcon::ChevronRight
                },
                12.0,
            )
            .opacity(0.7)
            .a11y_hidden(),
        )
        .child(
            text(title.to_uppercase())
                .font(SECTION_FONT)
                .color(t.text_secondary)
                .a11y_hidden(),
        )
        .on_press(move |s: &mut State| {
            let open = !id.is_open(s);
            s.desk.sections_open.insert(id, open);
        });
    col()
        .key(key.to_string())
        .w_full()
        .child(head)
        .children(open.then(|| {
            fold::body(col())
                .w_full()
                .px(SIDE_PAD)
                .pb(10.0)
                .child(body())
        }))
        .child(el().w_full().h(1.0).fill(t.separator).a11y_hidden())
}

fn side_column(key: &str, side: Side, w: f32) -> El {
    col()
        .key(key.to_string())
        .w(w)
        .h_full()
        .min_h(0.0)
        .fill(side_fill())
        .label(match side {
            Side::Left => "Stack and history",
            Side::Right => "Adjustments",
        })
}

fn scroll_body(key: &str, covered_below: f32) -> El {
    col()
        .key(key.to_string())
        .w_full()
        .grow(1.0)
        .min_h(0.0)
        .pb(covered_below)
}

fn left_panel(s: &State, covered_below: f32) -> El {
    let w = s.desk.sides.width(Side::Left);
    let (Some(eng), Some(rec)) = (s.engine.get(), s.session.doc.rec()) else {
        return side_column("desk-left", Side::Left, w);
    };
    let stack_title = match place(s) {
        Place::Stack => "Stack",
        Place::Mask(_) => "Mask adjustments",
    };
    let body = scroll_body("desk-left-scroll", covered_below)
        .child(section(s, SectionId::Stack, stack_title, || {
            stack_list::list(s, eng, rec)
        }))
        .child(section(s, SectionId::History, "History", || {
            history_list::list(s)
        }))
        .scroll(ScrollSpec::default());
    side_column("desk-left", Side::Left, w)
        .child(navigator::view(s, s.desk.sides.content_w(Side::Left)))
        .child(body)
}

fn right_panel(s: &State, k: &Kit, scale: f32, covered_below: f32) -> El {
    let w = s.desk.sides.width(Side::Right);
    let content_w = s.desk.sides.content_w(Side::Right);
    let tab = tabs::Tab::of(s);
    let mut body = scroll_body(crate::chrome::keys::PANEL, covered_below);
    if s.engine.get().is_some() && s.session.doc.rec().is_some() {
        body = match tab {
            tabs::Tab::Export => {
                body.children(export_ui::sidebar(s).map(|f| f.px(SIDE_PAD).py(8.0)))
            }
            tabs::Tab::Geometry => body.child(open_panel(s, k, content_w, scale)),
            tabs::Tab::Masks => body.child(mask_panel::view(s, k, content_w, scale)),
            tabs::Tab::Edit => {
                let on_top = shown_above_the_tool_list(s, panel_view(s));
                body.children(on_top.then(|| open_panel(s, k, content_w, scale)))
                    .child(tool_list::list(s, k, content_w, scale))
            }
        };
    }
    side_column("desk-right", Side::Right, w)
        .child(histogram::view(s, content_w))
        .child(tabs::bar(s))
        .child(
            el().w_full()
                .h(1.0)
                .fill(tok::theme(true).separator)
                .a11y_hidden(),
        )
        .child(
            body.scroll(ScrollSpec::default())
                .on_scroll_offset(crate::chrome::keeps_the_panel_scroll(s)),
        )
        .on_any_press(|s: &mut State, _, _: rune::PointerEvent, _: &mut Tx| s.panel_fling.stop())
}

fn shown_above_the_tool_list(s: &State, view: PanelView) -> bool {
    match view {
        PanelView::Hidden | PanelView::Stack | PanelView::Tools => false,
        PanelView::Tool(id) => !tool_list::opens_in_place(s, id),
        PanelView::Raw
        | PanelView::Layer(_)
        | PanelView::MaskFeather(_)
        | PanelView::MaskLayers(_) => true,
    }
}

fn open_panel(s: &State, k: &Kit, width: f32, scale: f32) -> El {
    let t = tok::theme(true);
    let PanelParts {
        header,
        body,
        footer,
    } = panel(s, k, width, scale);
    col()
        .key(crate::desktop::keys::DESK_OPEN_PANEL)
        .w_full()
        .px(SIDE_PAD)
        .pb(12.0)
        .children(header)
        .child(body)
        .children(footer)
        .child(
            el().key("desk-open-panel-end")
                .w_full()
                .h(1.0)
                .mt(8.0)
                .fill(t.separator)
                .a11y_hidden(),
        )
}

pub(crate) fn context_menu(
    items: impl IntoIterator<Item = (&'static str, String, bool)>,
) -> PopupMenu {
    items
        .into_iter()
        .fold(PopupMenu::new(), |menu, (id, title, enabled)| match id {
            "-" => menu.separator(),
            _ => menu.item(PopupItem::new(id, title).enabled(enabled)),
        })
}

pub(crate) fn on_key(s: &mut State, ev: &KeyEvent, tx: &mut Tx) -> bool {
    let Some(shortcut) = Shortcut::of(ev) else {
        return false;
    };
    let editing = s.session.doc.rec().is_some();
    match shortcut {
        Shortcut::Undo if editing => history::step(s, Dir::Undo, tx),
        Shortcut::Redo if editing => history::step(s, Dir::Redo, tx),
        Shortcut::Original if editing => toggle_original(s),
        Shortcut::Zoom if s.has_preview => zoom_toggle(s, tx),
        Shortcut::Export if editing => tabs::Tab::Export.go(s),
        Shortcut::Tab(tab) if editing && s.engine.get().is_some() => tab.go(s),
        Shortcut::Clipping => {
            let on = !(s.desk.scope.show_shadows || s.desk.scope.show_highlights);
            scopes::show_clipping(s, on, on);
        }
        Shortcut::Rename if editing => {
            let Some(id) = s.open_committed_tool().or(s.masks.open_mask()) else {
                return false;
            };
            match mask_panel::rename_at(s, id).or_else(|| stack_list::rename_at(s, id)) {
                Some(at) => rename::open_inline(s, id, at, tx),
                None => rename::open(s, id, tx.clock().max(s.clock)),
            }
        }
        Shortcut::Panels => s.desk.sides.toggle_all(),
        Shortcut::Panel(side) => s.toggle_side(side),
        Shortcut::DeleteSelected if editing => {
            let Some(id) = s.open_committed_tool() else {
                return false;
            };
            remove_entry(s, id);
        }
        _ => return false,
    }
    true
}

pub(crate) fn end_the_original_its_shortcut_shows(s: &mut State) -> bool {
    if !s.session.original.holding() {
        return false;
    }
    s.end_original_hold();
    true
}

fn zoom_toggle(s: &mut State, tx: &mut Tx) {
    let stage = s.zoom().stage_size();
    let aspect = s.preview_aspect();
    s.start_double_tap_zoom(stage.centre(), aspect, tx);
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Shortcut {
    Undo,
    Redo,
    Original,
    Zoom,
    Export,
    Panels,
    Panel(Side),
    DeleteSelected,
    Tab(tabs::Tab),
    Clipping,
    Rename,
}

impl Shortcut {
    pub(crate) fn of(ev: &KeyEvent) -> Option<Self> {
        let m = ev.mods;
        let plain = !m.cmd && !m.alt && !m.ctrl;
        if let Key::Command(c) = ev.key {
            return match c.to_ascii_lowercase() {
                'z' if m.shift => Some(Self::Redo),
                'z' => Some(Self::Undo),
                'y' => Some(Self::Redo),
                'e' => Some(Self::Export),
                _ => None,
            };
        }
        Some(match &ev.key {
            Key::Text(t) if plain && t == "\\" => Self::Original,
            Key::Text(t) if plain && t.eq_ignore_ascii_case("z") => Self::Zoom,
            Key::Text(t) if plain && t.eq_ignore_ascii_case("r") => Self::Tab(tabs::Tab::Geometry),
            Key::Text(t) if plain && t.eq_ignore_ascii_case("d") => Self::Tab(tabs::Tab::Edit),
            Key::Text(t) if plain && t.eq_ignore_ascii_case("m") => Self::Tab(tabs::Tab::Masks),
            Key::Text(t) if plain && t.eq_ignore_ascii_case("j") => Self::Clipping,
            Key::Tab if plain && !m.shift => Self::Panels,
            Key::Function(2) => Self::Rename,
            Key::Function(7) => Self::Panel(Side::Left),
            Key::Function(8) => Self::Panel(Side::Right),
            Key::Delete if plain => Self::DeleteSelected,
            _ => return None,
        })
    }
}

#[cfg(test)]
mod tests;

pub(crate) mod keys {
    use prism_core::edit::InstanceId;

    pub(crate) const DESK_CENTER: &str = "desk-center";
    pub(crate) const DESK_CLIP_OVERLAY: &str = "desk-clip-overlay";
    pub(crate) const DESK_HISTOGRAM: &str = "desk-histogram";
    pub(crate) const DESK_NAV_VIEWPORT: &str = "desk-nav-viewport";
    pub(crate) const DESK_NAVIGATOR_FRAME: &str = "desk-navigator-frame";
    pub(crate) const DESK_NAVIGATOR_PHOTO: &str = "desk-navigator-photo";
    pub(crate) const DESK_OPEN_PANEL: &str = "desk-open-panel";
    pub(crate) const DESK_SETTINGS: &str = "desk-settings";
    pub(crate) const DESK_STACK_LIST: &str = "desk-stack-list";
    pub(crate) const DESK_TOOL_LIST: &str = "desk-tool-list";

    pub(crate) const DESK_HISTORY_LIST: &str = "desk-history-list";

    pub(crate) fn desk_history(at: usize) -> String {
        format!("desk-history-{at}")
    }

    pub(crate) fn desk_mask_add(id: InstanceId) -> String {
        format!("desk-mask-add-{}", id.number())
    }

    pub(crate) fn desk_mask(id: InstanceId) -> String {
        format!("desk-mask-{}", id.number())
    }

    pub(crate) fn desk_mask_eye(id: InstanceId) -> String {
        format!("desk-mask-eye-{}", id.number())
    }

    pub(crate) fn desk_mask_part(id: InstanceId) -> String {
        format!("desk-mask-part-{}", id.number())
    }

    pub(crate) fn desk_mask_part_delete(id: InstanceId) -> String {
        format!("desk-mask-part-delete-{}", id.number())
    }

    pub(crate) fn desk_mask_part_block(id: InstanceId) -> String {
        format!("desk-mask-part-block-{}", id.number())
    }

    pub(crate) fn desk_entry(id: InstanceId) -> String {
        format!("desk-entry-{}", id.number())
    }

    pub(crate) fn desk_entry_name(id: InstanceId) -> String {
        format!("desk-entry-name-{}", id.number())
    }
}
