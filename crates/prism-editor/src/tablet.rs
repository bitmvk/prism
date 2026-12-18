use super::*;
use crate::desktop::tabs::Tab;
use crate::desktop::{SIDE_PAD, SectionId, histogram, history_list, mask_panel, stack_list};
use crate::frame_metrics::Measured;
use crate::geometry::StageInsets;
use crate::history::Dir;
use crate::{ButtonFeel, IntoButton, UiIcon, Unavailable};

mod tool_groups;

pub(crate) use tool_groups::ToolGroup;

pub(crate) const EDGE: f32 = 12.0;
const RAIL_BUTTON: f32 = 48.0;
const RAIL_BUTTON_RADIUS: f32 = 16.0;
const RAIL_ICON: f32 = 22.0;
const RAIL_PAD: f32 = 6.0;
const RAIL_GAP: f32 = 2.0;
pub(crate) const RAIL_THICKNESS: f32 = RAIL_BUTTON + 2.0 * RAIL_PAD;
const DRAWER_GAP: f32 = 12.0;
const SIDE_DRAWER_W: f32 = 320.0;
const BOTTOM_DRAWER_MAX_W: f32 = 640.0;
const BOTTOM_DRAWER_MAX_H: f32 = 340.0;
const BOTTOM_DRAWER_SHARE_OF_THE_HEIGHT_AT_MOST: f32 = 0.4;
const DRAWER_PAD: f32 = 16.0;
const TOOL_CHIP_H: f32 = 36.0;
const GLASS_RADIUS: f32 = 22.0;
const GLASS_BLUR: f32 = 24.0;
const USED_DOT: f32 = 6.0;
const USED_DOT_INSET: f32 = 7.0;
const CHROME_FADE_SECS: f32 = 0.18;

fn canvas() -> Color {
    rune::color::oklch(0.15, 0.003, 286.0)
}

fn glass_fill() -> Color {
    rune::color::oklcha(0.24, 0.005, 286.0, 0.82)
}

pub(crate) fn glass(e: El) -> El {
    takes_presses(e)
        .fill(glass_fill())
        .backdrop_blur(GLASS_BLUR)
        .border(1.0, Color::WHITE.alpha(0.09))
        .radius(GLASS_RADIUS)
        .transition(Transition::opacity())
        .transition_motion(
            MotionCurve::tween(CHROME_FADE_SECS, Easing::EASE_OUT),
            MotionCurve::tween(CHROME_FADE_SECS, Easing::EASE_IN),
        )
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum ToolsAt {
    Side,
    Bottom,
}

impl ToolsAt {
    pub(crate) fn of(s: &State) -> Self {
        match s.metrics.window {
            Measured::Measured([w, h]) if h > w => ToolsAt::Bottom,
            Measured::Measured(_) | Measured::Unmeasured => ToolsAt::Side,
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Drawer {
    Tool(Option<ToolGroup>),
    AllTools,
    Masks,
    Layers,
    Raw,
    Export,
}

impl Drawer {
    pub(crate) fn of(s: &State) -> Option<Self> {
        let eng = s.engine.get()?;
        s.session.doc.rec()?;
        if s.export_form.is_open() {
            return Some(Drawer::Export);
        }
        if s.masks.open() {
            return Some(Drawer::Masks);
        }
        match panel_view(s) {
            PanelView::Hidden => None,
            PanelView::Stack => Some(Drawer::Layers),
            PanelView::Tools => Some(Drawer::AllTools),
            PanelView::Raw => Some(Drawer::Raw),
            PanelView::Tool(id) => Some(Drawer::Tool(
                s.find_instance(id)
                    .and_then(|inst| eng.registry().tool(inst.tool()))
                    .and_then(ToolGroup::of),
            )),
            PanelView::Layer(_) | PanelView::MaskFeather(_) | PanelView::MaskLayers(_) => {
                Some(Drawer::Masks)
            }
        }
    }

    pub(crate) fn toggle(self, s: &mut State) {
        pending_guides::after_settled(s, move |s| {
            let was = Drawer::of(s);
            close_the_drawer(s);
            if was != Some(self) {
                self.open(s);
            }
        });
    }

    fn open(self, s: &mut State) {
        match self {
            Drawer::Tool(group) => {
                let tool = group
                    .and_then(|group| group.tool_to_open(s, s.engine.get()?, s.session.doc.rec()?));
                if let Some(tool) = tool {
                    tap_tool(s, &tool);
                }
            }
            Drawer::AllTools => s.open_panel(EditorPanel::Tools),
            Drawer::Masks => masks::enter(s, None),
            Drawer::Layers => s.open_panel(EditorPanel::Stack),
            Drawer::Raw => raw_panel::tap_raw(s),
            Drawer::Export => Tab::Export.go(s),
        }
    }
}

fn close_the_drawer(s: &mut State) {
    export_ui::close(s);
    masks::leave(s);
    s.close_panels();
}

pub(crate) fn covers(s: &State) -> StageInsets {
    let [top, right, bottom, left] = s.metrics.safe_area();
    let safe = StageInsets {
        top,
        right,
        bottom,
        left,
    };
    if s.session.stage.chrome_hidden {
        return safe;
    }
    let rail = EDGE + RAIL_THICKNESS;
    let drawer_open = Drawer::of(s).is_some();
    match ToolsAt::of(s) {
        ToolsAt::Side => {
            let drawer = if drawer_open {
                DRAWER_GAP + SIDE_DRAWER_W
            } else {
                0.0
            };
            StageInsets {
                left: left + rail,
                right: right + rail + drawer,
                ..safe
            }
        }
        ToolsAt::Bottom => {
            let drawer = if drawer_open {
                DRAWER_GAP + bottom_drawer_h(s)
            } else {
                0.0
            };
            StageInsets {
                top: top + rail,
                bottom: bottom + rail + drawer,
                ..safe
            }
        }
    }
}

fn bottom_drawer_h(s: &State) -> f32 {
    match s.metrics.window {
        Measured::Measured([_, h]) => {
            BOTTOM_DRAWER_MAX_H.min(h * BOTTOM_DRAWER_SHARE_OF_THE_HEIGHT_AT_MOST)
        }
        Measured::Unmeasured => BOTTOM_DRAWER_MAX_H,
    }
}

pub(crate) fn toasts_start_below(safe_top: f32) -> f32 {
    safe_top + EDGE + RAIL_THICKNESS
}

pub(crate) fn toggle_the_chrome(s: &mut State) {
    s.session.stage.chrome_hidden = !s.session.stage.chrome_hidden;
}

pub(crate) fn view(s: &State, cx: &mut Cx<State>) -> El {
    let k = Kit::neutral(true);
    let scale = cx.env().scale.max(0.5);
    let lay = stage_layout(s);
    let chrome = !s.session.stage.chrome_hidden;
    let photo = photo_stage(s, &k, &lay, |showing_original| {
        let canvas = match s.masks.open() {
            _ if !chrome => None,
            true => masks::canvas(s, &lay, showing_original),
            false => tool_canvas(s, &lay, showing_original),
        };
        desktop::with_clipping(s, &lay, canvas, showing_original)
    });
    let avoid = layers::avoiding_the_keyboard(cx);
    let safe_area = cx.safe_area();
    let mut body = col()
        .key("app")
        .w_full()
        .h_full()
        .fill(canvas())
        .child(photo);
    if chrome {
        let room = Room {
            safe_area,
            covered_below: avoid[1],
        };
        body = match ToolsAt::of(s) {
            ToolsAt::Side => body.children(beside_the_photo(s, &k, scale, room)),
            ToolsAt::Bottom => body.children(above_and_below_the_photo(s, &k, scale, room)),
        };
    }
    body.children(layers::editor_layers(s, avoid))
}

#[derive(Clone, Copy)]
struct Room {
    safe_area: [f32; 4],
    covered_below: f32,
}

fn beside_the_photo(s: &State, k: &Kit, scale: f32, room: Room) -> Vec<El> {
    let [top, right, bottom, left] = room.safe_area;
    let at_left = || {
        col()
            .pin(
                Some(left + EDGE),
                Some(top + EDGE),
                None,
                Some(bottom + EDGE),
            )
            .w(RAIL_THICKNESS)
    };
    let mut out = vec![
        at_left().child(rail(keys::BACK_RAIL, Along::Column, vec![back(s)])),
        at_left().justify_center().child(rail(
            keys::HISTORY_RAIL,
            Along::Column,
            history_buttons(s),
        )),
        at_left()
            .justify_end()
            .child(rail(keys::EXPORT_RAIL, Along::Column, vec![export(s)])),
        col()
            .pin(
                None,
                Some(top + EDGE),
                Some(right + EDGE),
                Some(bottom + EDGE),
            )
            .w(RAIL_THICKNESS)
            .justify_center()
            .child(tool_rail(s, Along::Column)),
    ];
    if let Some(drawer) = Drawer::of(s) {
        let most_h = match s.metrics.window {
            Measured::Measured([_, h]) => h - top - room.covered_below - 2.0 * EDGE,
            Measured::Unmeasured => f32::INFINITY,
        };
        out.push(
            col()
                .pin(
                    None,
                    Some(top + EDGE),
                    Some(right + EDGE + RAIL_THICKNESS + DRAWER_GAP),
                    Some(room.covered_below + EDGE),
                )
                .w(SIDE_DRAWER_W)
                .justify_center()
                .child(drawer_card(s, k, scale, drawer, SIDE_DRAWER_W, most_h)),
        );
    }
    out
}

fn above_and_below_the_photo(s: &State, k: &Kit, scale: f32, room: Room) -> Vec<El> {
    let [top, right, _, left] = room.safe_area;
    let mut actions = history_buttons(s);
    actions.push(export(s));
    let above = row()
        .pin(
            Some(left + EDGE),
            Some(top + EDGE),
            Some(right + EDGE),
            None,
        )
        .h(RAIL_THICKNESS)
        .justify_between()
        .child(rail(keys::BACK_RAIL, Along::Row, vec![back(s)]))
        .child(rail(keys::HISTORY_RAIL, Along::Row, actions));
    let most_w = match s.metrics.window {
        Measured::Measured([w, _]) => w - left - right - 2.0 * EDGE,
        Measured::Unmeasured => BOTTOM_DRAWER_MAX_W,
    };
    let drawer_w = most_w.min(BOTTOM_DRAWER_MAX_W);
    let below = col()
        .pin(
            Some(left + EDGE),
            None,
            Some(right + EDGE),
            Some(room.covered_below + EDGE),
        )
        .items_center()
        .gap(DRAWER_GAP)
        .children(Drawer::of(s).map(|drawer| {
            drawer_card(s, k, scale, drawer, drawer_w, bottom_drawer_h(s)).w(drawer_w)
        }))
        .child(tool_rail(s, Along::Row).max_w(most_w));
    vec![above, below]
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Along {
    Row,
    Column,
}

fn rail(key: &str, along: Along, buttons: Vec<El>) -> El {
    let line = match along {
        Along::Row => row().h(RAIL_THICKNESS).center_y(),
        Along::Column => col().w(RAIL_THICKNESS).items_center(),
    };
    glass(line)
        .key(key.to_string())
        .padding(RAIL_PAD)
        .gap(RAIL_GAP)
        .children(buttons)
}

fn rail_button(s: &State, key: &str, icon_id: UiIcon, label: &str, on: bool) -> El {
    let glyph = icon(s, icon_id, RAIL_ICON);
    el().size(RAIL_BUTTON, RAIL_BUTTON)
        .radius(RAIL_BUTTON_RADIUS)
        .center()
        .fill(if on {
            tok::theme(true).text
        } else {
            Color::TRANSPARENT
        })
        .into_button(
            key.to_string(),
            label,
            if on {
                ButtonFeel::Plain
            } else {
                ButtonFeel::Action
            },
        )
        .selected(on)
        .el()
        .child(
            if on {
                glyph.pixels_tint(tok::theme(true).bg)
            } else {
                glyph
            }
            .a11y_hidden(),
        )
}

fn back(s: &State) -> El {
    rail_button(s, "library", UiIcon::Back, "Library", false).on_press(library_ui::show_library)
}

fn history_buttons(s: &State) -> Vec<El> {
    let step = |key: &str, icon_id: UiIcon, label: &str, dir: Dir| {
        let b = rail_button(s, key, icon_id, label, false);
        match history::can_step(s, dir) {
            true => b.on_press(move |s: &mut State, tx: &mut Tx| history::step(s, dir, tx)),
            false => b.unavailable(),
        }
    };
    vec![
        step("undo", UiIcon::Undo, "Undo", Dir::Undo),
        step("redo", UiIcon::Redo, "Redo", Dir::Redo),
        drawer_button(
            s,
            keys::LAYERS,
            UiIcon::Stack,
            "Layers and history",
            Drawer::Layers,
        ),
    ]
}

fn export(s: &State) -> El {
    drawer_button(s, "export", UiIcon::Export, "Export", Drawer::Export)
}

fn drawer_button(s: &State, key: &str, icon_id: UiIcon, label: &str, drawer: Drawer) -> El {
    let b = rail_button(s, key, icon_id, label, Drawer::of(s) == Some(drawer));
    match s.session.doc.rec().is_some() && s.engine.get().is_some() {
        true => b.on_press(move |s: &mut State| drawer.toggle(s)),
        false => b.unavailable(),
    }
}

fn tool_rail(s: &State, along: Along) -> El {
    let open = s.engine.get().zip(s.session.doc.rec());
    let groups = ToolGroup::ALL.into_iter().map(|group| {
        let used = open.is_some_and(|(eng, rec)| group.is_used(s, eng, rec));
        drawer_button(
            s,
            &keys::group(group),
            group.icon(),
            group.title(),
            Drawer::Tool(Some(group)),
        )
        .children(used.then(used_dot))
    });
    let masked = open.is_some_and(|(_, rec)| masks::top_masks(rec).next().is_some());
    let mut buttons: Vec<El> = groups.collect();
    buttons.push(
        drawer_button(s, keys::MASKS, UiIcon::Mask, "Masks", Drawer::Masks)
            .children(masked.then(used_dot)),
    );
    buttons.push(drawer_button(
        s,
        keys::ALL_TOOLS,
        UiIcon::Grid,
        "All tools",
        Drawer::AllTools,
    ));
    let rail = rail(keys::TOOL_RAIL, along, buttons);
    match along {
        Along::Row => rail.scroll_x(),
        Along::Column => rail,
    }
}

fn used_dot() -> El {
    el().pin(None, Some(USED_DOT_INSET), Some(USED_DOT_INSET), None)
        .size(USED_DOT, USED_DOT)
        .radius(USED_DOT * 0.5)
        .fill(tok::accent(0, true))
        .a11y_hidden()
}

fn drawer_card(s: &State, k: &Kit, scale: f32, drawer: Drawer, w: f32, most_h: f32) -> El {
    let Contents { head, body } = contents(s, k, scale, drawer, w);
    glass(col())
        .key(keys::DRAWER)
        .w(w)
        .max_h(most_h)
        .min_h(0.0)
        .clip_rounded(GLASS_RADIUS)
        .children(head)
        .child(
            body.key(crate::chrome::keys::PANEL)
                .w_full()
                .min_h(0.0)
                .shrink()
                .scroll(ScrollSpec::default())
                .on_scroll_offset(crate::chrome::keeps_the_panel_scroll(s)),
        )
        .on_any_press(|s: &mut State, _, _: rune::PointerEvent, _: &mut Tx| s.panel_fling.stop())
}

struct Contents {
    head: Option<El>,
    body: El,
}

impl Contents {
    fn titled(title: &str, body: El) -> Self {
        Self {
            head: Some(
                row()
                    .w_full()
                    .h(RAIL_BUTTON)
                    .px(DRAWER_PAD)
                    .center_y()
                    .child(
                        text(title.to_string())
                            .font(type_::TITLE)
                            .color(tok::theme(true).text)
                            .role("heading"),
                    ),
            ),
            body,
        }
    }
}

fn contents(s: &State, k: &Kit, scale: f32, drawer: Drawer, w: f32) -> Contents {
    let padded_w = w - 2.0 * DRAWER_PAD;
    let padded_by_its_sections_w = w - 2.0 * SIDE_PAD;
    let (eng, rec) = s
        .engine
        .get()
        .zip(s.session.doc.rec())
        .expect("a drawer opens only over a photo with an engine");
    match drawer {
        Drawer::Tool(group) => Contents {
            head: group.and_then(|group| tool_chips(s, eng, group)),
            body: tool_body(s, k, scale, group, padded_w),
        },
        Drawer::Raw => Contents {
            head: None,
            body: tool_body(s, k, scale, None, padded_w),
        },
        Drawer::AllTools => Contents::titled(
            "All tools",
            col()
                .px(DRAWER_PAD)
                .pb(DRAWER_PAD)
                .child(tool_row::browser(s, eng)),
        ),
        Drawer::Masks => Contents {
            head: None,
            body: col()
                .pt(SIDE_PAD)
                .child(mask_panel::view(s, k, padded_by_its_sections_w, scale)),
        },
        Drawer::Layers => Contents {
            head: None,
            body: col()
                .child(histogram::view(s, padded_by_its_sections_w))
                .child(desktop::section(s, SectionId::Stack, "Stack", || {
                    stack_list::list(s, eng, rec)
                }))
                .child(desktop::section(s, SectionId::History, "History", || {
                    history_list::list(s)
                })),
        },
        Drawer::Export => Contents::titled(
            "Export",
            col()
                .px(DRAWER_PAD)
                .pb(DRAWER_PAD)
                .children(export_ui::sidebar(s)),
        ),
    }
}

fn tool_body(s: &State, k: &Kit, scale: f32, group: Option<ToolGroup>, w: f32) -> El {
    let PanelParts {
        header,
        body,
        footer,
    } = panel(s, k, w, scale);
    let curves = group
        .filter(|group| group.needs_a_histogram_beside_it())
        .and_then(|_| histogram::curves_only(s, w));
    col()
        .px(DRAWER_PAD)
        .py(SIDE_PAD)
        .children(header)
        .children(curves)
        .child(body)
        .children(footer)
}

fn tool_chips(s: &State, eng: &Engine, group: ToolGroup) -> Option<El> {
    let tools = group.tools(s, eng);
    if tools.len() < 2 {
        return None;
    }
    let open = match panel_view(s) {
        PanelView::Tool(id) => s.find_instance(id).map(|inst| inst.tool().clone()),
        _ => None,
    };
    let chips = tools.into_iter().map(|def| {
        let on = open.as_ref() == Some(&def.id);
        let id = def.id.clone();
        tool_chip(&def.id, tool_label(def), on).on_press(move |s: &mut State| {
            if !on {
                tap_tool(s, &id);
            }
        })
    });
    Some(
        row()
            .key(keys::TOOL_CHIPS)
            .w_full()
            .px(DRAWER_PAD)
            .pt(SIDE_PAD)
            .gap(6.0)
            .children(chips)
            .scroll_x(),
    )
}

fn tool_chip(tool: &ToolId, label: &str, on: bool) -> El {
    let t = tok::theme(true);
    el().h(TOOL_CHIP_H)
        .px(14.0)
        .center()
        .radius(TOOL_CHIP_H / 2.0)
        .fill(if on { t.text } else { Color::WHITE.alpha(0.07) })
        .into_button(keys::tool_chip(tool), label, ButtonFeel::Plain)
        .selected(on)
        .el()
        .child(
            text(label.to_string())
                .font(type_::LABEL)
                .color(if on { t.bg } else { t.text })
                .nowrap()
                .a11y_hidden(),
        )
}

#[cfg(test)]
mod tests;

pub(crate) mod keys {
    use super::ToolGroup;

    pub(crate) const BACK_RAIL: &str = "tablet-back-rail";
    pub(crate) const HISTORY_RAIL: &str = "tablet-history-rail";
    pub(crate) const EXPORT_RAIL: &str = "tablet-export-rail";
    pub(crate) const TOOL_RAIL: &str = "tablet-tool-rail";
    pub(crate) const TOOL_CHIPS: &str = "tablet-tool-chips";
    pub(crate) const LAYERS: &str = "tablet-layers";
    pub(crate) const MASKS: &str = "tablet-masks";
    pub(crate) const ALL_TOOLS: &str = "tablet-all-tools";
    pub(crate) const DRAWER: &str = "tablet-drawer";

    pub(crate) fn group(group: ToolGroup) -> String {
        format!("tablet-group-{}", group.title().to_lowercase())
    }

    pub(crate) fn tool_chip(tool: &impl std::fmt::Display) -> String {
        format!("tablet-tool-{tool}")
    }
}
