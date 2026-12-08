//! The Settings screen, in the shape of Android's system settings. The top level lists the
//! categories ([`CATEGORIES`]): a row each with its badge, its title and a line summing up its
//! current values. A tap opens the category's page, where its settings sit in groups under
//! small section headers. Each setting is a row: its title, a line with its value or what it
//! does, and a switch at the end for an on/off one. A setting with several choices opens a
//! radio dialog ([`Choices`]); actions that remove things or take long sit in groups of their
//! own.
//!
//! On a phone the list and a page are stacked screens: Back (the top bar's or the system's)
//! closes an open dialog, then goes from a page to the list, then to the Library. A desktop
//! layout shows the list and the open page side by side, so Back leaves from either.
//!
//! The values themselves are [`crate::settings::Settings`]; changing one here saves it.

use crate::export::{
    Amount, BitDepthChoice, ColorSpaceChoice, ExportChoice, ExportLocation, ExportQuality,
    FileFormat, SharpenChoice, SizeChoice,
};
use crate::export_ui::{self, amount_key, medium_key, quality_key, space_key};
use crate::library_ui::{self, Screen};
use crate::settings::{PhotoDrag, Settings, UnappliedGuides};
use crate::value_entry::{DANGER, dialog_button, dialog_card};
use crate::{State, ToastKind, header_button, icon, modal_layers};
use rune::tok::{self, TextStyle, type_};
use rune::{
    Color, El, FileDialogOptions, ScrollSpec, TextEdit, Tx, col, el, row, text,
};
use std::rc::Rc;
use std::time::Duration;

/// One category of the top-level list.
struct Category {
    /// Names it: its list row is `settings-cat-{id}`, and [`Nav::page`] holds it while open.
    id: &'static str,
    title: &'static str,
    /// Its badge: a UI icon ([`crate::UI_ICONS`]) on an accent ([`tok::accent`]).
    icon: &'static str,
    hue: usize,
    /// The one line under its title: its current values.
    summary: fn(&State) -> String,
    /// Its page's content: section headers, groups of rows and notes.
    page: fn(&State) -> Vec<El>,
}

/// The categories, in the order listed. A new category is one entry here.
const CATEGORIES: &[Category] = &[
    Category {
        id: "general",
        title: "General",
        icon: "ui:settings",
        hue: 5,
        summary: general_summary,
        page: general_page,
    },
    Category {
        id: "editing",
        title: "Editing",
        icon: "ui:edit",
        hue: 0,
        summary: editing_summary,
        page: editing_page,
    },
    Category {
        id: "export",
        title: "Export",
        icon: "ui:export",
        hue: 4,
        summary: export_summary,
        page: export_page,
    },
    Category {
        id: "raw",
        title: "RAW",
        icon: "ui:raw",
        hue: 3,
        summary: raw_summary,
        page: raw_page,
    },
    Category {
        id: "ai",
        title: "AI masks",
        icon: "ui:mask",
        hue: 1,
        summary: crate::ai_masks::settings_summary,
        page: crate::ai_masks::settings_page,
    },
    Category {
        id: "tools",
        title: "Tool sources",
        icon: "ui:import",
        hue: 2,
        summary: crate::tool_sources_ui::settings_summary,
        page: crate::tool_sources_ui::settings_page,
    },
    Category {
        id: "about",
        title: "About",
        icon: "ui:info",
        hue: 5,
        summary: about_summary,
        page: about_page,
    },
];

/// Where the Settings screen is.
#[derive(Default)]
pub(crate) struct Nav {
    /// The open category's id ([`Category::id`]). `None`: the list (a desktop layout shows the
    /// first category's page beside it).
    pub(crate) page: Option<&'static str>,
    /// The open choice dialog: what builds it.
    pub(crate) dialog: Option<fn(&State) -> Choices>,
    /// On the Tool sources page, the source whose own page is open, by address.
    pub(crate) source: Option<String>,
}

/// A radio dialog: a setting's choices, one row each; a tap picks one and closes it.
pub(crate) struct Choices {
    /// The setting's title, the dialog's heading.
    pub(crate) title: &'static str,
    /// What the setting does, above the list.
    pub(crate) message: Option<String>,
    /// The list's key, `{key}-list`, and the prefix of its rows' keys.
    pub(crate) key: &'static str,
    pub(crate) options: Vec<Choice>,
    /// Under the list (the custom size's field).
    pub(crate) extra: Vec<El>,
    /// Beside Cancel (the custom size's OK).
    pub(crate) ok: Option<El>,
}

/// What a press on a settings row or choice does.
pub(crate) type Press = Rc<dyn Fn(&mut State, &mut Tx)>;

/// One choice of a [`Choices`] dialog.
pub(crate) struct Choice {
    pub(crate) key: String,
    pub(crate) label: String,
    /// A second line under the label.
    pub(crate) detail: Option<String>,
    /// The current value.
    pub(crate) on: bool,
    /// What picking it does.
    pub(crate) pick: Press,
    /// Picking it leaves the dialog open (Custom size opens its field).
    pub(crate) stays: bool,
}

impl Choice {
    /// A choice that runs `pick` and closes the dialog.
    pub(crate) fn new(
        key: String,
        label: impl Into<String>,
        on: bool,
        pick: impl Fn(&mut State) + 'static,
    ) -> Self {
        Self {
            key,
            label: label.into(),
            detail: None,
            on,
            pick: Rc::new(move |s, _| pick(s)),
            stays: false,
        }
    }

    pub(crate) fn detail(mut self, d: impl Into<String>) -> Self {
        self.detail = Some(d.into());
        self
    }
}

// ── navigation ──────────────────────────────────────────────────────

/// Shows Settings at its list, loading the list of downloadable AI models when it isn't yet
/// (and models can be kept).
pub(crate) fn open(s: &mut State) {
    s.lib.screen = Screen::Settings;
    s.lib.settings = Nav::default();
    if s.ai.store.is_some()
        && matches!(
            s.ai.catalog,
            crate::ai_masks::CatalogState::NotLoaded | crate::ai_masks::CatalogState::Failed(_)
        )
    {
        crate::ai_masks::load_catalog(s);
    }
}

/// Back on Settings: closes the open dialog, else goes from a tool source's page to the
/// sources, else (on a phone) from a page to the list, else leaves for the Library.
pub(crate) fn back(s: &mut State) {
    if s.lib.settings.dialog.is_some() {
        close_dialog(s);
    } else if s.lib.settings.source.is_some() {
        s.lib.settings.source = None;
    } else if s.phone() && s.lib.settings.page.is_some() {
        s.lib.settings.page = None;
    } else {
        s.lib.settings = Nav::default();
        library_ui::show_library(s);
    }
}

/// Opens category `id`'s page.
fn open_page(s: &mut State, id: &'static str) {
    s.lib.settings.page = Some(id);
    s.lib.settings.source = None;
}

/// Opens the choice dialog `build` makes.
fn open_dialog(s: &mut State, build: fn(&State) -> Choices) {
    s.lib.settings.dialog = Some(build);
}

/// Closes the choice dialog, dropping a custom size typed but not taken with OK, or a tool
/// source being added.
fn close_dialog(s: &mut State) {
    s.lib.settings.dialog = None;
    s.export_edge = None;
    s.sources.adding = None;
}

// ── the screen ──────────────────────────────────────────────────────

/// Settings: on a phone the list or the open page; on a desktop both side by side. The
/// open dialog and toasts go over it.
pub(crate) fn view(s: &State, area: [f32; 4]) -> El {
    let t = tok::theme(true);
    let nav = &s.lib.settings;
    let open = nav
        .page
        .and_then(|id| CATEGORIES.iter().find(|c| c.id == id));
    let back = header_button(s, "settings-back", "ui:back", "Back", false).on_press(back);
    let [top, right, bottom, left] = area;
    let (heading, body) = if s.phone() {
        match open {
            // A tool source's own page is headed by its name.
            Some(c) => (
                crate::tool_sources_ui::page_title(s).unwrap_or_else(|| c.title.to_string()),
                page_body(s, c, bottom, false),
            ),
            None => (
                "Settings".to_string(),
                scroller("settings-body", bottom).child(list(s, None)),
            ),
        }
    } else {
        let c = open.unwrap_or(&CATEGORIES[0]);
        let list = (scroller("settings-list", bottom).w(LIST_W).min_w(LIST_W).grow(0.0))
            .child(list(s, Some(c.id)));
        let detail = page_body(s, c, bottom, true).w(0.0).min_w(0.0).grow(1.0);
        (
            "Settings".to_string(),
            row().w_full().grow(1.0).min_h(0.0).gap(8.0).child(list).child(detail),
        )
    };
    let bar = row()
        .w_full()
        .px(4.0)
        .h(crate::HEADER_H)
        .center_y()
        .gap(2.0)
        .child(back)
        .child(
            text(heading)
                .key("settings-title")
                .font(TextStyle::new(18.0, 600.0))
                .color(t.text)
                .role("heading")
                .nowrap(),
        );
    let mut stack = el().w_full().grow(1.0).min_h(0.0).child(body);
    if let Some(toast) = crate::toast_host(s) {
        stack = stack.child(toast);
    }
    let mut out = col()
        .w_full()
        .h_full()
        .pt(top)
        .pr(right)
        .pl(left)
        .fill(t.bg)
        .child(bar)
        .child(stack);
    if let Some(build) = nav.dialog {
        out = out.children(dialog(build(s), [top, bottom]));
    }
    out
}

/// The list's width beside a page (a desktop layout).
const LIST_W: f32 = 360.0;

/// A scrolling column keyed `key`, its content clear of the system bar at the bottom.
fn scroller(key: &str, bottom: f32) -> El {
    col()
        .key(key.to_string())
        .w_full()
        .grow(1.0)
        .min_h(0.0)
        .px(16.0)
        .pb(bottom + 24.0)
        .scroll(ScrollSpec {
            stick_bottom: false,
        })
}

/// The categories as one group of rows; `selected` (beside its page) is lit.
fn list(s: &State, selected: Option<&str>) -> El {
    let rows = CATEGORIES.iter().map(|c| category_row(s, c, selected == Some(c.id)));
    col().w_full().pt(8.0).child(group(rows.collect()))
}

/// A category's row: its badge, title and summary.
fn category_row(s: &State, c: &'static Category, selected: bool) -> El {
    let t = tok::theme(true);
    let accent = tok::accent(c.hue, true);
    let badge = el()
        .size(40.0, 40.0)
        .radius(20.0)
        .center()
        .fill(accent)
        .child(icon(s, c.icon, 22.0))
        .a11y_hidden();
    let summary = (c.summary)(s);
    let id = c.id;
    let mut r = row()
        .key(format!("settings-cat-{id}"))
        .w_full()
        .min_h(72.0)
        .px(16.0)
        .py(12.0)
        .gap(16.0)
        .center_y()
        .role("button")
        .label(c.title)
        .description(summary.clone())
        .hover(t.hover)
        .press(t.press)
        .child(badge)
        .child(
            col()
                .grow(1.0)
                .min_w(0.0)
                .gap(2.0)
                .child(
                    text(c.title.to_string())
                        .font(ROW_TITLE)
                        .color(t.text)
                        .truncate()
                        .a11y_hidden(),
                )
                .child(
                    text(summary)
                        .key(format!("settings-cat-{id}-summary"))
                        .font(ROW_DETAIL)
                        .color(t.text_secondary)
                        .truncate()
                        .a11y_hidden(),
                ),
        )
        .on_press(move |s: &mut State| open_page(s, id));
    if selected {
        r = r.fill(accent.alpha(0.16)).checked(true);
    }
    r
}

/// Category `c`'s page in a scrolling column keyed `settings-body` (`settings-page-{id}`
/// inside); `heading` puts its title on top (beside the list, where the top bar says
/// Settings).
fn page_body(s: &State, c: &Category, bottom: f32, heading: bool) -> El {
    let t = tok::theme(true);
    let content = col()
        .key(format!("settings-page-{}", c.id))
        .w_full()
        .max_w(720.0)
        .children(heading.then(|| {
            text(c.title.to_string())
                .font(TextStyle::new(24.0, 600.0))
                .color(t.text)
                .role("heading")
                .pt(12.0)
                .pb(4.0)
                .px(4.0)
        }))
        .children((c.page)(s));
    scroller("settings-body", bottom).child(content)
}

/// The open choice dialog's layers.
fn dialog(c: Choices, avoid: [f32; 2]) -> [El; 2] {
    let t = tok::theme(true);
    let rows = c.options.into_iter().map(|o| {
        let (pick, stays) = (o.pick, o.stays);
        radio_row(o.key, &o.label, o.detail.as_deref(), o.on).on_press_tx(
            move |s: &mut State, tx: &mut Tx| {
                if !stays {
                    close_dialog(s);
                }
                pick(s, tx);
            },
        )
    });
    let mut body: Vec<El> = Vec::new();
    if let Some(m) = c.message {
        body.push(
            text(m)
                .font(type_::LABEL)
                .color(t.text_secondary)
                .wrap(),
        );
    }
    body.push(
        col()
            .key(format!("{}-list", c.key))
            .w_full()
            .role("radiogroup")
            .label(c.title)
            .children(rows),
    );
    body.extend(c.extra);
    let cancel = dialog_button("settings-dialog-cancel", "Cancel", false).on_press(close_dialog);
    let card = dialog_card(
        "settings-dialog",
        c.title.to_string(),
        c.title,
        body,
        std::iter::once(cancel).chain(c.ok).collect(),
    )
    .modal(true, close_dialog);
    modal_layers("settings-dialog", 0.55, card, avoid)
}

// ── rows ────────────────────────────────────────────────────────────

/// A settings row's title and second line.
const ROW_TITLE: TextStyle = TextStyle::new(16.0, 500.0);
const ROW_DETAIL: TextStyle = TextStyle::new(13.5, 400.0);
/// A row's least height: a touch target with room for two lines.
const ROW_MIN_H: f32 = 56.0;

/// A small header over a group of rows.
pub(crate) fn section(title: &str) -> El {
    text(title.to_string())
        .font(TextStyle::new(14.0, 600.0))
        .color(tok::accent(0, true))
        .role("heading")
        .pt(24.0)
        .pb(8.0)
        .px(16.0)
}

/// Rows as one group: each on the card colour, 2 pt apart, the group's outer corners round
/// and the inner ones nearly square (Android's grouped lists).
pub(crate) fn group(rows: Vec<El>) -> El {
    let t = tok::theme(true);
    let (outer, inner) = (20.0, 4.0);
    let n = rows.len();
    let rows = rows.into_iter().enumerate().map(|(i, r)| {
        let top = if i == 0 { outer } else { inner };
        let bottom = if i + 1 == n { outer } else { inner };
        r.fill(t.card).corners([top, top, bottom, bottom])
    });
    col().w_full().gap(2.0).children(rows)
}

/// A paragraph under (or over) a group: what the settings around it do.
pub(crate) fn note(s: &str) -> El {
    text(s.to_string())
        .font(ROW_DETAIL)
        .color(tok::theme(true).text_secondary)
        .wrap()
        .pt(10.0)
        .px(16.0)
}

/// A row's title and, under it, `detail` (keyed `{key}-detail`), growing to fill the row.
fn lines(key: &str, title: &str, detail: Option<String>, color: Color) -> El {
    let t = tok::theme(true);
    col()
        .grow(1.0)
        .min_w(0.0)
        .gap(2.0)
        .child(
            text(title.to_string())
                .font(ROW_TITLE)
                .color(color)
                .wrap()
                .a11y_hidden(),
        )
        .children(detail.map(|d| {
            text(d)
                .key(format!("{key}-detail"))
                .font(ROW_DETAIL)
                .color(t.text_secondary)
                .wrap()
                .a11y_hidden()
        }))
}

/// A row that shows a fact: `title` and `detail`, not pressable.
pub(crate) fn info_row(key: &str, title: &str, detail: impl Into<String>) -> El {
    let detail = detail.into();
    base(key)
        .label(title.to_string())
        .description(detail.clone())
        .child(lines(key, title, Some(detail), tok::theme(true).text))
}

/// The bare row: keyed, its padding and least height, contents in a line.
fn base(key: &str) -> El {
    row()
        .key(key.to_string())
        .w_full()
        .min_h(ROW_MIN_H)
        .px(16.0)
        .py(12.0)
        .gap(16.0)
        .center_y()
}

/// A setting with several choices: its title and current `value`; a tap opens the dialog
/// `build` makes.
pub(crate) fn choice_row(
    key: &str,
    title: &str,
    value: impl Into<String>,
    build: fn(&State) -> Choices,
) -> El {
    let t = tok::theme(true);
    let value = value.into();
    base(key)
        .role("button")
        .label(title.to_string())
        .description(value.clone())
        .hover(t.hover)
        .press(t.press)
        .child(lines(key, title, Some(value), t.text))
        .on_press(move |s: &mut State| open_dialog(s, build))
}

/// A setting that doesn't apply now: greyed, `why` under its title (keyed `{key}-na`).
pub(crate) fn unavailable_row(key: &str, title: &str, why: impl Into<String>) -> El {
    let t = tok::theme(true);
    let why = why.into();
    base(key)
        .label(title.to_string())
        .description(why.clone())
        .disabled(true)
        .opacity(0.5)
        .child(
            col()
                .grow(1.0)
                .min_w(0.0)
                .gap(2.0)
                .child(text(title.to_string()).font(ROW_TITLE).color(t.text).a11y_hidden())
                .child(
                    text(why)
                        .key(format!("{key}-na"))
                        .font(ROW_DETAIL)
                        .color(t.text_secondary)
                        .role("note")
                        .wrap(),
                ),
        )
}

/// An on/off setting: its title, what it does, and a switch at the end; a tap anywhere on
/// the row flips it through `set`.
pub(crate) fn switch_row(
    key: &str,
    title: &str,
    detail: &str,
    on: bool,
    set: fn(&mut State, bool),
) -> El {
    switch_row_with(key, title, detail, on, Rc::new(move |s: &mut State| set(s, !on)))
}

/// [`switch_row`] whose tap runs `flip`.
pub(crate) fn switch_row_with(
    key: &str,
    title: &str,
    detail: &str,
    on: bool,
    flip: Rc<dyn Fn(&mut State)>,
) -> El {
    let t = tok::theme(true);
    base(key)
        .role("switch")
        .label(title.to_string())
        .description(detail.to_string())
        .checked(on)
        .hover(t.hover)
        .press(t.press)
        .child(lines(key, title, Some(detail.to_string()), t.text))
        .child(crate::widgets::switch_track(key, on))
        .on_press(move |s: &mut State| flip(s))
}

/// How an action row reads.
#[derive(Clone, Copy, PartialEq, Eq)]
pub(crate) enum Tone {
    /// An ordinary action, in the accent.
    Plain,
    /// One that removes something, in red.
    Danger,
}

/// An action: its title in the accent (red when it removes something) and what it does;
/// `None` for `on_press` greys it out.
pub(crate) fn action_row(
    key: &str,
    title: &str,
    detail: Option<String>,
    tone: Tone,
    on_press: Option<Press>,
) -> El {
    let t = tok::theme(true);
    let color = match tone {
        Tone::Plain => tok::accent(0, true),
        Tone::Danger => DANGER,
    };
    let mut r = base(key).role("button").label(title.to_string());
    if let Some(d) = &detail {
        r = r.description(d.clone());
    }
    let r = r.child(lines(key, title, detail, color));
    match on_press {
        Some(f) => r
            .hover(t.hover)
            .press(t.press)
            .on_press_tx(move |s: &mut State, tx: &mut Tx| f(s, tx)),
        None => r.disabled(true).opacity(0.5),
    }
}

/// A small button at a row's end (a model's Download, Update, Cancel or Remove).
pub(crate) fn row_button(key: String, label: &str, tone: Option<Tone>) -> El {
    let t = tok::theme(true);
    let (fill, color) = match tone {
        Some(Tone::Plain) => (tok::accent(0, true), Color::WHITE),
        Some(Tone::Danger) => (t.control_off, DANGER),
        None => (t.control_off, t.text),
    };
    el().key(key)
        .h(36.0)
        .min_w(72.0)
        .px(14.0)
        .radius(18.0)
        .center()
        .fill(fill)
        .hover(t.hover)
        .press(t.press)
        .press_scale(0.96)
        .role("button")
        .label(label.to_string())
        .child(
            text(label.to_string())
                .font(TextStyle::new(14.0, 600.0))
                .color(color)
                .nowrap()
                .a11y_hidden(),
        )
}

/// A radio row of a settings list: a radio mark, `label` and an optional second line, keyed
/// `key`, `on` when chosen. A touch target high, as wide as its list.
pub(crate) fn radio_row(key: String, label: &str, detail: Option<&str>, on: bool) -> El {
    let t = tok::theme(true);
    let accent = tok::accent(0, true);
    let mark = el()
        .size(20.0, 20.0)
        .radius(10.0)
        .center()
        .border(2.0, if on { accent } else { t.text_secondary })
        .children(on.then(|| el().size(10.0, 10.0).radius(5.0).fill(accent)))
        .a11y_hidden();
    let mut r = row()
        .key(key)
        .w_full()
        .min_h(48.0)
        .px(8.0)
        .py(6.0)
        .gap(14.0)
        .center_y()
        .radius(10.0)
        .hover(t.hover)
        .press(t.press)
        .role("radio")
        .checked(on)
        .label(label)
        .child(mark)
        .child(
            col()
                .grow(1.0)
                .min_w(0.0)
                .gap(1.0)
                .child(
                    text(label.to_string())
                        .font(TextStyle::new(15.0, 500.0))
                        .color(t.text)
                        .wrap()
                        .a11y_hidden(),
                )
                .children(detail.map(|d| {
                    text(d.to_string())
                        .font(type_::LABEL)
                        .color(t.text_secondary)
                        .wrap()
                        .a11y_hidden()
                })),
        );
    if let Some(d) = detail {
        r = r.description(d.to_string());
    }
    r
}

/// Changes a setting and keeps it.
fn set(s: &mut State, f: impl FnOnce(&mut Settings)) {
    f(&mut s.settings);
    crate::settings::save(s);
}

// ── General ─────────────────────────────────────────────────────────

fn general_summary(s: &State) -> String {
    format!("Drag on photo: {}", s.settings.photo_drag.label())
}

fn general_page(s: &State) -> Vec<El> {
    vec![
        section("Touch"),
        group(vec![choice_row(
            "setting-gesture",
            "Drag on the photo",
            s.settings.photo_drag.label(),
            photo_drag_choices,
        )]),
    ]
}

fn photo_drag_choices(s: &State) -> Choices {
    Choices {
        title: "Drag on the photo",
        message: Some("With a tool open, one finger on the photo adjusts its sliders and two fingers pan. Choose whether one finger still adjusts once zoomed in, or pans.".into()),
        key: "setting-gesture",
        options: (PhotoDrag::ALL.iter().enumerate())
            .map(|(i, &g)| {
                Choice::new(
                    format!("setting-gesture-{i}"),
                    g.label(),
                    s.settings.photo_drag == g,
                    move |s| set(s, |st| st.photo_drag = g),
                )
            })
            .collect(),
        extra: Vec::new(),
        ok: None,
    }
}

// ── Editing ─────────────────────────────────────────────────────────

fn editing_summary(s: &State) -> String {
    format!("Unapplied guides: {}", s.settings.unapplied_guides.label())
}

fn editing_page(s: &State) -> Vec<El> {
    vec![
        section("Guided Upright"),
        group(vec![choice_row(
            "setting-guides",
            "Unapplied guides when leaving",
            s.settings.unapplied_guides.label(),
            guides_choices,
        )]),
    ]
}

fn guides_choices(s: &State) -> Choices {
    Choices {
        title: "Unapplied guides",
        message: Some("Guided Upright aligns the photo when you tap Done. Leaving its panel before that can ask, or always apply or discard the new guides.".into()),
        key: "setting-guides",
        options: (UnappliedGuides::ALL.iter().enumerate())
            .map(|(i, &g)| {
                Choice::new(
                    format!("setting-guides-{i}"),
                    g.label(),
                    s.settings.unapplied_guides == g,
                    move |s| set(s, |st| st.unapplied_guides = g),
                )
            })
            .collect(),
        extra: Vec::new(),
        ok: None,
    }
}

// ── RAW ─────────────────────────────────────────────────────────────

fn raw_summary(s: &State) -> String {
    let on = if s.settings.raw_vignette_correction { "on" } else { "off" };
    format!("Vignette correction {on}")
}

fn raw_page(s: &State) -> Vec<El> {
    vec![
        section("New RAW photos"),
        group(vec![switch_row(
            "setting-vignette",
            "Vignette correction",
            "Turns on lens vignette correction when a RAW photo is opened for the first time.",
            s.settings.raw_vignette_correction,
            |s, on| set(s, |st| st.raw_vignette_correction = on),
        )]),
    ]
}

// ── Export ──────────────────────────────────────────────────────────

/// The export defaults' summary: format, quality where it applies, and size.
fn export_summary(s: &State) -> String {
    let c = s.settings.export_choice();
    let mut parts = vec![c.format.label().to_string()];
    if c.format.lossy() {
        parts.push(shown_quality(&c).label().to_string());
    }
    parts.push(size_label(c.size));
    parts.join(" · ")
}

/// The quality an export of `c` uses: Lossless chosen for a format without it is Maximum.
fn shown_quality(c: &ExportChoice) -> ExportQuality {
    match c.quality {
        ExportQuality::Lossless if !c.format.has_lossless() => ExportQuality::Maximum,
        q => q,
    }
}

fn size_label(size: SizeChoice) -> String {
    match size {
        SizeChoice::Original => "Original size".into(),
        SizeChoice::LongEdge(px) => format!("{px} px"),
    }
}

fn sharpen_label(c: SharpenChoice) -> &'static str {
    match c {
        SharpenChoice::Off => "Off",
        SharpenChoice::On(m, _) => m.label(),
    }
}

fn export_page(s: &State) -> Vec<El> {
    let c = s.settings.export_choice();
    let fmt = c.format;
    let location = match &s.settings.export_location {
        ExportLocation::PrismAlbum => "Prism album (Pictures/Prism)".to_string(),
        ExportLocation::Folder { name, .. } => name.clone(),
    };
    let quality = if fmt.lossy() {
        choice_row("setting-export-quality", "Quality", shown_quality(&c).label(), quality_choices)
    } else {
        let why = format!("{} is lossless: quality doesn't apply.", fmt.label());
        unavailable_row("setting-export-quality", "Quality", why)
    };
    let depth = match fmt.high_depth() {
        Some(high) => {
            let v = if c.depth == BitDepthChoice::High { high } else { "8-bit" };
            choice_row("setting-export-depth", "Bit depth", v, depth_choices)
        }
        None => unavailable_row("setting-export-depth", "Bit depth", format!("{} is 8-bit only.", fmt.label())),
    };
    let space = if fmt == FileFormat::Heic {
        unavailable_row("setting-export-space", "Colour space", "HEIC is exported in sRGB.")
    } else {
        choice_row("setting-export-space", "Colour space", c.space.label(), space_choices)
    };
    let amount = match c.sharpen {
        SharpenChoice::On(_, a) => {
            choice_row("setting-export-amount", "Sharpening amount", a.label(), amount_choices)
        }
        SharpenChoice::Off => {
            unavailable_row("setting-export-amount", "Sharpening amount", "Output sharpening is off.")
        }
    };
    let reeditable = if fmt.reeditable() {
        switch_row(
            "setting-export-reeditable",
            "Re-editable",
            "The JPEG keeps your edits and the original, so Prism can open it again to keep editing. Files get about twice as large; a RAW original is linked, not copied.",
            c.reeditable,
            |s, on| apply_export(s, &|c| c.reeditable = on),
        )
    } else {
        unavailable_row("setting-export-reeditable", "Re-editable", "Only JPEGs can be re-editable.")
    };
    vec![
        note("Every export starts from these; the export panel changes only its own export. Library exports use them as they are."),
        section("Saving"),
        group(vec![choice_row("setting-export-where", "Export location", location, location_choices)]),
        section("File"),
        group(vec![
            choice_row("setting-export-format", "Format", fmt.label(), format_choices),
            quality,
            depth,
            space,
        ]),
        section("Size and sharpening"),
        group(vec![
            choice_row("setting-export-size", "Size", size_label(c.size), size_choices),
            choice_row(
                "setting-export-sharpen",
                "Output sharpening",
                sharpen_label(c.sharpen),
                sharpen_choices,
            ),
            amount,
        ]),
        section("Metadata"),
        group(vec![
            switch_row(
                "setting-export-location",
                "Keep location",
                "Keep the original's GPS position in the file. A re-editable export always carries its original unchanged, location included.",
                c.keep_location,
                |s, on| apply_export(s, &|c| c.keep_location = on),
            ),
            reeditable,
        ]),
    ]
}

/// Changes the export defaults and keeps them.
fn apply_export(s: &mut State, f: &dyn Fn(&mut ExportChoice)) {
    let mut c = s.settings.export_choice();
    f(&mut c);
    set(s, |st| st.set_export_choice(c));
}

/// Export choices keyed `setting-export-{name}`, each picking with `f`.
fn export_choices<T: Copy + PartialEq + 'static>(
    title: &'static str,
    key: &'static str,
    items: impl IntoIterator<Item = (T, String, &'static str)>,
    current: T,
    f: fn(&mut ExportChoice, T),
) -> Choices {
    Choices {
        title,
        message: None,
        key,
        options: items
            .into_iter()
            .map(|(v, k, label)| {
                Choice::new(format!("{key}-{k}"), label, v == current, move |s| {
                    apply_export(s, &|c| f(c, v))
                })
            })
            .collect(),
        extra: Vec::new(),
        ok: None,
    }
}

fn format_choices(s: &State) -> Choices {
    let heic = s.lib.media.heic_supported();
    let formats: Vec<FileFormat> = (FileFormat::ALL.into_iter())
        .filter(|&f| f != FileFormat::Heic || heic)
        .collect();
    let mut c = export_choices(
        "Format",
        "setting-export-format",
        formats.iter().map(|&f| (f, f.extension().to_string(), f.label())),
        s.settings.export_format,
        |c, f| c.format = f,
    );
    for (o, f) in c.options.iter_mut().zip(formats) {
        o.detail = f.note().map(str::to_string);
    }
    c
}

fn quality_choices(s: &State) -> Choices {
    let c = s.settings.export_choice();
    export_choices(
        "Quality",
        "setting-export-quality",
        (ExportQuality::ALL.into_iter())
            .filter(|&q| q != ExportQuality::Lossless || c.format.has_lossless())
            .map(|q| (q, quality_key(q).to_string(), q.label())),
        shown_quality(&c),
        |c, q| c.quality = q,
    )
}

fn depth_choices(s: &State) -> Choices {
    let high = s.settings.export_format.high_depth().unwrap_or("16-bit");
    export_choices(
        "Bit depth",
        "setting-export-depth",
        [
            (BitDepthChoice::Eight, "8".to_string(), "8-bit"),
            (BitDepthChoice::High, "high".to_string(), high),
        ],
        s.settings.export_bit_depth,
        |c, d| c.depth = d,
    )
}

fn space_choices(s: &State) -> Choices {
    export_choices(
        "Colour space",
        "setting-export-space",
        (ColorSpaceChoice::ALL.into_iter()).map(|sp| (sp, space_key(sp).to_string(), sp.label())),
        s.settings.export_color_space,
        |c, sp| c.space = sp,
    )
}

/// Output sharpening: Off or a medium; a medium keeps the amount set before (Standard from
/// Off).
fn sharpen_choices(s: &State) -> Choices {
    let medium = match s.settings.export_sharpening {
        SharpenChoice::Off => None,
        SharpenChoice::On(m, _) => Some(m),
    };
    let mut c = export_choices(
        "Output sharpening",
        "setting-export-sharpen",
        std::iter::once((None, "off".to_string(), "Off")).chain(
            (crate::export::Medium::ALL.into_iter())
                .map(|m| (Some(m), medium_key(m).to_string(), m.label())),
        ),
        medium,
        |c, m| {
            c.sharpen = match m {
                None => SharpenChoice::Off,
                Some(m) => match c.sharpen {
                    SharpenChoice::On(_, a) => SharpenChoice::On(m, a),
                    SharpenChoice::Off => SharpenChoice::On(m, Amount::Standard),
                },
            }
        },
    );
    c.message = Some("Sharpens for where the photo will be seen, after resizing.".into());
    c
}

fn amount_choices(s: &State) -> Choices {
    let amount = match s.settings.export_sharpening {
        SharpenChoice::On(_, a) => a,
        SharpenChoice::Off => Amount::Standard,
    };
    export_choices(
        "Sharpening amount",
        "setting-export-amount",
        (Amount::ALL.into_iter()).map(|a| (a, amount_key(a).to_string(), a.label())),
        amount,
        |c, a| {
            if let SharpenChoice::On(m, _) = c.sharpen {
                c.sharpen = SharpenChoice::On(m, a);
            }
        },
    )
}

/// Original, the preset long edges and Custom. Custom stays open with a field for the long
/// edge, taken with OK (or Return).
fn size_choices(s: &State) -> Choices {
    let typing = s.export_edge.is_some();
    let size = s.settings.export_size;
    let mut options = vec![Choice::new(
        "setting-export-size-original".into(),
        "Original",
        !typing && size == SizeChoice::Original,
        |s| apply_export(s, &|c| c.size = SizeChoice::Original),
    )
    .detail("Photos are never enlarged.")];
    options.extend(SizeChoice::PRESETS.into_iter().map(|px| {
        Choice::new(
            format!("setting-export-size-{px}"),
            format!("{px} px"),
            !typing && size == SizeChoice::LongEdge(px),
            move |s| apply_export(s, &|c| c.size = SizeChoice::LongEdge(px)),
        )
    }));
    let custom = Choice {
        detail: size.custom().then(|| size_label(size)),
        stays: true,
        pick: Rc::new(move |s, _| {
            if s.export_edge.is_none() {
                let start = match s.settings.export_size {
                    SizeChoice::LongEdge(px) => px.to_string(),
                    SizeChoice::Original => String::new(),
                };
                s.export_edge = Some(TextEdit::new(start));
            }
        }),
        ..Choice::new(
            "setting-export-size-custom".into(),
            "Custom",
            typing || size.custom(),
            |_| {},
        )
    };
    options.push(custom);
    let ok = typing.then(|| {
        let valid = (s.export_edge.as_ref())
            .is_some_and(|e| export_ui::edge_error(&e.text).is_none());
        let ok = dialog_button("setting-export-size-ok", "OK", true);
        if valid {
            ok.on_press(take_edge)
        } else {
            ok.disabled(true).opacity(0.38)
        }
    });
    Choices {
        title: "Size",
        message: Some("Long edge in pixels.".into()),
        key: "setting-export-size",
        options,
        extra: export_ui::edge_field(s, "setting-export", |s, f| {
            apply_export(s, f);
            // Return in the field takes the size and closes, as OK does.
            s.lib.settings.dialog = None;
            s.export_edge = None;
        }),
        ok,
    }
}

/// The size dialog's OK: takes the typed long edge and closes.
fn take_edge(s: &mut State) {
    export_ui::commit_edge(s, apply_export);
    close_dialog(s);
}

/// Where exports go: the Prism album, the folder chosen (while it is one), or another folder.
fn location_choices(s: &State) -> Choices {
    let loc = &s.settings.export_location;
    let mut options = vec![
        Choice::new(
            "setting-export-where-album".into(),
            "Prism album",
            *loc == ExportLocation::PrismAlbum,
            |s| set_location(s, ExportLocation::PrismAlbum),
        )
        .detail("Pictures/Prism"),
    ];
    if let ExportLocation::Folder { name, .. } = loc {
        options.push(Choice::new(
            "setting-export-where-current".into(),
            name.clone(),
            true,
            |_| {},
        ));
    }
    let other = matches!(loc, ExportLocation::Folder { .. });
    options.push(Choice {
        pick: Rc::new(choose_export_folder),
        ..Choice::new(
            "setting-export-where-folder".into(),
            if other { "Choose another folder…" } else { "Choose a folder…" },
            false,
            |_| {},
        )
    });
    Choices {
        title: "Export location",
        message: Some("A name already there gets a number added.".into()),
        key: "setting-export-where",
        options,
        extra: Vec::new(),
        ok: None,
    }
}

/// Asks for the export folder: the platform's picker, or Rune's folder dialog where it has
/// none.
fn choose_export_folder(s: &mut State, tx: &mut Tx) {
    if s.lib.media.pick_export_folder() {
        s.lib.picking_folder = true;
        tx.wake_after(FOLDER_POLL);
        return;
    }
    let options = FileDialogOptions {
        title: "Export location".into(),
        ..Default::default()
    };
    tx.open_folder(options, |s: &mut State, res, _tx: &mut Tx| match res {
        Ok(Some(dir)) => {
            let name = dir
                .file_name()
                .map_or_else(|| dir.display().to_string(), |n| n.to_string_lossy().into());
            let uri = dir.to_string_lossy().into_owned();
            set_location(s, ExportLocation::Folder { uri, name });
        }
        Ok(None) => {}
        Err(e) => s.show_toast(format!("Couldn't choose a folder: {e}"), ToastKind::Error),
    });
}

/// How often `poll` looks for the platform folder picker's answer.
const FOLDER_POLL: Duration = Duration::from_millis(250);

/// Lands the platform folder picker's answer: the new export location (a cancel keeps the old
/// one). True when it landed.
pub(crate) fn land_folder_pick(s: &mut State, tx: &mut Tx) -> bool {
    if !s.lib.picking_folder {
        return false;
    }
    let Some(answer) = s.lib.media.picked_export_folder() else {
        tx.wake_after(FOLDER_POLL);
        return false;
    };
    s.lib.picking_folder = false;
    if let Some(loc) = answer {
        set_location(s, loc);
    }
    true
}

/// Makes `loc` the export location, giving up the kept permission on the folder it replaces.
fn set_location(s: &mut State, loc: ExportLocation) {
    let old = std::mem::replace(&mut s.settings.export_location, loc);
    if matches!(old, ExportLocation::Folder { .. }) && old != s.settings.export_location {
        s.lib.media.release_export_folder(&old);
    }
    crate::settings::save(s);
}

// ── About ───────────────────────────────────────────────────────────

/// Prism's source code.
const REPO: &str = "https://github.com/bitmvk/prism";
/// The licences of the code Prism is built from.
const NOTICES: &str = "https://github.com/bitmvk/prism/blob/main/THIRD_PARTY_NOTICES.md";

fn about_summary(_: &State) -> String {
    format!("Prism {}", env!("CARGO_PKG_VERSION"))
}

fn about_page(_: &State) -> Vec<El> {
    let link = |url: &'static str| -> Option<Press> {
        Some(Rc::new(move |s: &mut State, tx: &mut Tx| {
            if let Err(e) = tx.open_url(url) {
                s.show_toast(format!("Couldn't open the link: {e}"), ToastKind::Error);
            }
        }))
    };
    vec![
        section("Prism"),
        group(vec![
            info_row("settings-about-version", "Version", env!("CARGO_PKG_VERSION")),
            info_row("settings-about-license", "Licence", env!("CARGO_PKG_LICENSE")),
        ]),
        section("Links"),
        group(vec![
            action_row(
                "settings-about-source",
                "Source code",
                Some("github.com/bitmvk/prism".into()),
                Tone::Plain,
                link(REPO),
            ),
            action_row(
                "settings-about-notices",
                "Open-source licences",
                Some("The licences of the libraries and icons Prism uses".into()),
                Tone::Plain,
                link(NOTICES),
            ),
        ]),
        note("Each AI model's licence is listed with it in AI masks."),
    ]
}
