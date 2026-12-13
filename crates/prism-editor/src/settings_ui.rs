use crate::DANGER;
use crate::UiIcon;
use crate::Unavailable;
use crate::export::{
    Amount, BitDepthChoice, ColorSpaceChoice, ExportChoice, ExportLocation, SharpenChoice,
    SizeChoice,
};
use crate::export_ui::{self, EdgeEntry, amount_key, medium_key, quality_key, space_key};
use crate::library_ui::{self, Screen};
use crate::settings::{PhotoDrag, Settings, UnappliedGuides};
use crate::value_entry::{dialog_button, dialog_card};
use crate::{Button, ButtonStyle};
use crate::{ButtonFeel, IntoButton};
use crate::{State, ToastKind, header_button, icon, modal_layers};
use rune::tok::{self, TextStyle, type_};
use rune::{Color, El, FileDialogOptions, ScrollSpec, Tx, col, el, row, text};
use std::rc::Rc;
use std::time::Duration;

struct Category {
    id: &'static str,
    title: &'static str,
    icon: UiIcon,
    hue: usize,
    summary: fn(&State) -> String,
    page: fn(&State) -> Vec<El>,
}

const CATEGORIES: &[Category] = &[
    Category {
        id: "general",
        title: "General",
        icon: UiIcon::Settings,
        hue: 5,
        summary: general_summary,
        page: general_page,
    },
    Category {
        id: "editing",
        title: "Editing",
        icon: UiIcon::Edit,
        hue: 0,
        summary: editing_summary,
        page: editing_page,
    },
    Category {
        id: "export",
        title: "Export",
        icon: UiIcon::Export,
        hue: 4,
        summary: export_summary,
        page: export_page,
    },
    Category {
        id: "raw",
        title: "RAW",
        icon: UiIcon::Raw,
        hue: 3,
        summary: raw_summary,
        page: raw_page,
    },
    Category {
        id: "ai",
        title: "AI masks",
        icon: UiIcon::Mask,
        hue: 1,
        summary: crate::ai_masks::settings_summary,
        page: crate::ai_masks::settings_page,
    },
    Category {
        id: "tools",
        title: "Tool sources",
        icon: UiIcon::Import,
        hue: 2,
        summary: crate::tool_sources_ui::settings_summary,
        page: crate::tool_sources_ui::settings_page,
    },
    Category {
        id: "about",
        title: "About",
        icon: UiIcon::Info,
        hue: 5,
        summary: about_summary,
        page: about_page,
    },
];

#[derive(Default)]
pub(crate) struct Nav {
    pub(crate) page: Option<&'static str>,
    pub(crate) dialog: Option<fn(&State) -> Choices>,
    pub(crate) size_edge: Option<rune::TextEdit>,
    pub(crate) source: Option<String>,
}

pub(crate) struct Choices {
    pub(crate) title: &'static str,
    pub(crate) message: Option<String>,
    pub(crate) key: &'static str,
    pub(crate) options: Vec<Choice>,
    pub(crate) extra: Vec<El>,
    pub(crate) ok: Option<El>,
}

pub(crate) type Press = Rc<dyn Fn(&mut State, &mut Tx)>;

pub(crate) struct Choice {
    pub(crate) key: String,
    pub(crate) label: String,
    pub(crate) detail: Option<String>,
    pub(crate) on: bool,
    pub(crate) pick: Press,
    pub(crate) stays: bool,
}

impl Choice {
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

pub(crate) fn open(s: &mut State) {
    s.lib.show(Screen::Settings);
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

fn open_page(s: &mut State, id: &'static str) {
    s.lib.settings.page = Some(id);
    s.lib.settings.source = None;
}

fn open_dialog(s: &mut State, build: fn(&State) -> Choices) {
    s.lib.settings.dialog = Some(build);
}

fn close_dialog(s: &mut State) {
    s.lib.settings.dialog = None;
    s.lib.settings.size_edge = None;
    s.sources.adding = None;
}

pub(crate) fn view(s: &State, area: [f32; 4]) -> El {
    let t = tok::theme(true);
    let nav = &s.lib.settings;
    let open = nav
        .page
        .and_then(|id| CATEGORIES.iter().find(|c| c.id == id));
    let back = header_button(s, "settings-back", UiIcon::Back, "Back", false).on_press(back);
    let [top, right, bottom, left] = area;
    let (heading, body) = if s.phone() {
        match open {
            Some(c) => (
                crate::tool_sources_ui::page_title(s).unwrap_or_else(|| c.title.to_string()),
                page_body(s, c, bottom, false),
            ),
            None => (
                "Settings".to_string(),
                scroller(crate::settings_ui::keys::SETTINGS_BODY, bottom).child(list(s, None)),
            ),
        }
    } else {
        let c = open.unwrap_or(&CATEGORIES[0]);
        let list = (scroller(keys::SETTINGS_LIST, bottom)
            .w(LIST_W)
            .min_w(LIST_W)
            .grow(0.0))
        .child(list(s, Some(c.id)));
        let detail = page_body(s, c, bottom, true).w(0.0).min_w(0.0).grow(1.0);
        (
            "Settings".to_string(),
            row()
                .w_full()
                .grow(1.0)
                .min_h(0.0)
                .gap(8.0)
                .child(list)
                .child(detail),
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
                .key(crate::settings_ui::keys::SETTINGS_TITLE)
                .font(TextStyle::new(18.0, 600.0))
                .color(t.text)
                .role("heading")
                .nowrap(),
        );
    let stack = el().w_full().grow(1.0).min_h(0.0).child(body);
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

const LIST_W: f32 = 360.0;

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

fn list(s: &State, selected: Option<&str>) -> El {
    let rows = CATEGORIES
        .iter()
        .map(|c| category_row(s, c, selected == Some(c.id)));
    col().w_full().pt(8.0).child(group(rows.collect()))
}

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
        .w_full()
        .min_h(72.0)
        .px(16.0)
        .py(12.0)
        .gap(16.0)
        .center_y()
        .into_button(keys::settings_cat(id), c.title, ButtonFeel::Plain)
        .el()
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
                        .key(keys::settings_cat_summary(id))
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
    scroller(crate::settings_ui::keys::SETTINGS_BODY, bottom).child(content)
}

fn dialog(c: Choices, avoid: [f32; 2]) -> [El; 2] {
    let t = tok::theme(true);
    let rows = c.options.into_iter().map(|o| {
        let (pick, stays) = (o.pick, o.stays);
        radio_row(o.key, &o.label, o.detail.as_deref(), o.on).on_press(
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
        body.push(text(m).font(type_::LABEL).color(t.text_secondary).wrap());
    }
    body.push(
        col()
            .key(keys::list(c.key))
            .w_full()
            .role("radiogroup")
            .label(c.title)
            .children(rows),
    );
    body.extend(c.extra);
    let cancel = dialog_button(
        crate::Look::Touch,
        "settings-dialog-cancel",
        "Cancel",
        false,
    )
    .on_press(close_dialog);
    let card = dialog_card(
        crate::Look::Touch,
        "settings-dialog",
        c.title.to_string(),
        c.title,
        body,
        std::iter::once(cancel).chain(c.ok).collect(),
    )
    .modal(true, close_dialog);
    modal_layers(
        crate::Look::Touch,
        "settings-dialog",
        crate::Scrim::Dialog,
        card,
        avoid,
    )
}

const ROW_TITLE: TextStyle = TextStyle::new(16.0, 500.0);
const ROW_DETAIL: TextStyle = TextStyle::new(13.5, 400.0);
const ROW_MIN_H: f32 = 56.0;

pub(crate) fn section(title: &str) -> El {
    text(title.to_string())
        .font(TextStyle::new(14.0, 600.0))
        .color(tok::accent(0, true))
        .role("heading")
        .pt(24.0)
        .pb(8.0)
        .px(16.0)
}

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

pub(crate) fn note(s: &str) -> El {
    text(s.to_string())
        .font(ROW_DETAIL)
        .color(tok::theme(true).text_secondary)
        .wrap()
        .pt(10.0)
        .px(16.0)
}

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
                .key(keys::detail(key))
                .font(ROW_DETAIL)
                .color(t.text_secondary)
                .wrap()
                .a11y_hidden()
        }))
}

pub(crate) fn info_row(key: &str, title: &str, detail: impl Into<String>) -> El {
    let detail = detail.into();
    base(key)
        .label(title.to_string())
        .description(detail.clone())
        .child(lines(key, title, Some(detail), tok::theme(true).text))
}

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

pub(crate) fn choice_row(
    key: &str,
    title: &str,
    value: impl Into<String>,
    build: fn(&State) -> Choices,
) -> El {
    let t = tok::theme(true);
    let value = value.into();
    base(key)
        .into_button(key, title, ButtonFeel::Plain)
        .el()
        .description(value.clone())
        .hover(t.hover)
        .press(t.press)
        .child(lines(key, title, Some(value), t.text))
        .on_press(move |s: &mut State| open_dialog(s, build))
}

pub(crate) fn unavailable_row(key: &str, title: &str, why: impl Into<String>) -> El {
    let t = tok::theme(true);
    let why = why.into();
    base(key)
        .label(title.to_string())
        .description(why.clone())
        .unavailable()
        .child(
            col()
                .grow(1.0)
                .min_w(0.0)
                .gap(2.0)
                .child(
                    text(title.to_string())
                        .font(ROW_TITLE)
                        .color(t.text)
                        .a11y_hidden(),
                )
                .child(
                    text(why)
                        .key(keys::na(key))
                        .font(ROW_DETAIL)
                        .color(t.text_secondary)
                        .role("note")
                        .wrap(),
                ),
        )
}

pub(crate) fn switch_row(
    key: &str,
    title: &str,
    detail: &str,
    on: bool,
    set: fn(&mut State, bool),
) -> El {
    switch_row_with(
        key,
        title,
        detail,
        on,
        Rc::new(move |s: &mut State| set(s, !on)),
    )
}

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

#[derive(Clone, Copy, PartialEq, Eq)]
pub(crate) enum Tone {
    Plain,
    Danger,
}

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
    let mut r = base(key).into_button(key, title, ButtonFeel::Plain).el();
    if let Some(d) = &detail {
        r = r.description(d.clone());
    }
    let r = r.child(lines(key, title, detail, color));
    match on_press {
        Some(f) => r
            .hover(t.hover)
            .press(t.press)
            .on_press(move |s: &mut State, tx: &mut Tx| f(s, tx)),
        None => r.unavailable(),
    }
}

pub(crate) fn row_button(key: String, label: &str, tone: Option<Tone>) -> El {
    Button::new(key, label, ButtonStyle::Row(tone)).el()
}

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

fn set(s: &mut State, f: impl FnOnce(&mut Settings)) {
    f(&mut s.settings);
    crate::settings::save(s);
}

fn general_summary(s: &State) -> String {
    format!("Drag on photo: {}", s.settings.photo_drag.label())
}

fn general_page(s: &State) -> Vec<El> {
    vec![
        section("Touch"),
        group(vec![choice_row(
            crate::settings_ui::keys::SETTING_GESTURE,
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
        key: crate::settings_ui::keys::SETTING_GESTURE,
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

fn editing_summary(s: &State) -> String {
    format!("Unapplied guides: {}", s.settings.unapplied_guides.label())
}

fn editing_page(s: &State) -> Vec<El> {
    vec![
        section("Guided Upright"),
        group(vec![choice_row(
            crate::settings_ui::keys::SETTING_GUIDES,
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
        key: keys::SETTING_GUIDES,
        options: (UnappliedGuides::ALL.iter().enumerate())
            .map(|(i, &g)| {
                Choice::new(
                    keys::setting_guides(i),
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

fn raw_summary(s: &State) -> String {
    let on = if s.settings.raw_vignette_correction {
        "on"
    } else {
        "off"
    };
    format!("Vignette correction {on}")
}

fn raw_page(s: &State) -> Vec<El> {
    vec![
        section("New RAW photos"),
        group(vec![switch_row(
            crate::settings_ui::keys::SETTING_VIGNETTE,
            "Vignette correction",
            "Turns on lens vignette correction when a RAW photo is opened for the first time.",
            s.settings.raw_vignette_correction,
            |s, on| set(s, |st| st.raw_vignette_correction = on),
        )]),
    ]
}

fn export_summary(s: &State) -> String {
    let c = s.settings.export_choice();
    let mut parts = vec![c.format.label().to_string()];
    if let Ok(q) = export_rules(s).quality {
        parts.push(q.shown.label().to_string());
    }
    parts.push(size_label(c.size));
    parts.join(" · ")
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
    let rules = export_rules(s);
    let quality = match rules.quality {
        Ok(q) => choice_row(
            crate::settings_ui::keys::SETTING_EXPORT_QUALITY,
            "Quality",
            q.shown.label(),
            quality_choices,
        ),
        Err(why) => unavailable_row(
            crate::settings_ui::keys::SETTING_EXPORT_QUALITY,
            "Quality",
            why,
        ),
    };
    let depth = match rules.high_depth {
        Ok(high) => {
            let v = if c.depth == BitDepthChoice::High {
                high
            } else {
                "8-bit"
            };
            choice_row(
                crate::settings_ui::keys::SETTING_EXPORT_DEPTH,
                "Bit depth",
                v,
                depth_choices,
            )
        }
        Err(why) => unavailable_row(
            crate::settings_ui::keys::SETTING_EXPORT_DEPTH,
            "Bit depth",
            why,
        ),
    };
    let space = match rules.space {
        Ok(()) => choice_row(
            crate::settings_ui::keys::SETTING_EXPORT_SPACE,
            "Colour space",
            c.space.label(),
            space_choices,
        ),
        Err(why) => unavailable_row(
            crate::settings_ui::keys::SETTING_EXPORT_SPACE,
            "Colour space",
            why,
        ),
    };
    let amount = match rules.sharpening {
        Some((_, a)) => choice_row(
            crate::settings_ui::keys::SETTING_EXPORT_AMOUNT,
            "Sharpening amount",
            a.label(),
            amount_choices,
        ),
        None => unavailable_row(
            crate::settings_ui::keys::SETTING_EXPORT_AMOUNT,
            "Sharpening amount",
            export_ui::SHARPENING_IS_OFF,
        ),
    };
    vec![
        note(
            "Every export starts from these; the export panel changes only its own export. Library exports use them as they are.",
        ),
        section("Saving"),
        group(vec![choice_row(
            crate::settings_ui::keys::SETTING_EXPORT_WHERE,
            "Export location",
            location,
            location_choices,
        )]),
        section("File"),
        group(vec![
            choice_row(
                crate::settings_ui::keys::SETTING_EXPORT_FORMAT,
                "Format",
                fmt.label(),
                format_choices,
            ),
            quality,
            depth,
            space,
        ]),
        section("Size and sharpening"),
        group(vec![
            choice_row(
                crate::settings_ui::keys::SETTING_EXPORT_SIZE,
                "Size",
                size_label(c.size),
                size_choices,
            ),
            choice_row(
                crate::settings_ui::keys::SETTING_EXPORT_SHARPEN,
                "Output sharpening",
                sharpen_label(c.sharpen),
                sharpen_choices,
            ),
            amount,
        ]),
        section("Metadata"),
        group(vec![switch_row(
            crate::settings_ui::keys::SETTING_EXPORT_LOCATION,
            "Keep location",
            "Keep the original's GPS position in the file.",
            c.keep_location,
            |s, on| apply_export(s, &|c| c.keep_location = on),
        )]),
    ]
}

fn apply_export(s: &mut State, f: &dyn Fn(&mut ExportChoice)) {
    let mut c = s.settings.export_choice();
    f(&mut c);
    set(s, |st| st.set_export_choice(c));
}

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

fn export_rules(s: &State) -> export_ui::ExportRules {
    export_ui::ExportRules::of(&s.settings.export_choice(), s.lib.media.heic_supported())
}

fn format_choices(s: &State) -> Choices {
    let formats = export_rules(s).formats;
    let mut c = export_choices(
        "Format",
        crate::settings_ui::keys::SETTING_EXPORT_FORMAT,
        formats
            .iter()
            .map(|&f| (f, f.extension().to_string(), f.label())),
        s.settings.export_format,
        |c, f| c.format = f,
    );
    for (o, f) in c.options.iter_mut().zip(formats) {
        o.detail = f.note().map(str::to_string);
    }
    c
}

fn quality_choices(s: &State) -> Choices {
    let qualities = export_rules(s)
        .quality
        .unwrap_or_else(|_| export_ui::Qualities {
            offered: Vec::new(),
            shown: s.settings.export_choice().quality,
        });
    export_choices(
        "Quality",
        crate::settings_ui::keys::SETTING_EXPORT_QUALITY,
        qualities
            .offered
            .into_iter()
            .map(|q| (q, quality_key(q).to_string(), q.label())),
        qualities.shown,
        |c, q| c.quality = q,
    )
}

fn depth_choices(s: &State) -> Choices {
    let high = export_rules(s).high_depth.unwrap_or("16-bit");
    export_choices(
        "Bit depth",
        crate::settings_ui::keys::SETTING_EXPORT_DEPTH,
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
        crate::settings_ui::keys::SETTING_EXPORT_SPACE,
        (ColorSpaceChoice::ALL.into_iter()).map(|sp| (sp, space_key(sp).to_string(), sp.label())),
        s.settings.export_color_space,
        |c, sp| c.space = sp,
    )
}

fn sharpen_choices(s: &State) -> Choices {
    let medium = match s.settings.export_sharpening {
        SharpenChoice::Off => None,
        SharpenChoice::On(m, _) => Some(m),
    };
    let mut c = export_choices(
        "Output sharpening",
        crate::settings_ui::keys::SETTING_EXPORT_SHARPEN,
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
        crate::settings_ui::keys::SETTING_EXPORT_AMOUNT,
        (Amount::ALL.into_iter()).map(|a| (a, amount_key(a).to_string(), a.label())),
        amount,
        |c, a| {
            if let SharpenChoice::On(m, _) = c.sharpen {
                c.sharpen = SharpenChoice::On(m, a);
            }
        },
    )
}

fn size_choices(s: &State) -> Choices {
    let typing = EdgeEntry::SettingsSizeDialog.of(s).is_some();
    let size = s.settings.export_size;
    let mut options = vec![
        Choice::new(
            "setting-export-size-original".into(),
            "Original",
            !typing && size == SizeChoice::Original,
            |s| apply_export(s, &|c| c.size = SizeChoice::Original),
        )
        .detail("Photos are never enlarged."),
    ];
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
            let size = s.settings.export_size;
            s.lib.settings.size_edge.get_or_insert_with(|| {
                rune::TextEdit::new(match size {
                    SizeChoice::LongEdge(px) => px.to_string(),
                    SizeChoice::Original => String::new(),
                })
            });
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
        let valid = EdgeEntry::SettingsSizeDialog
            .of(s)
            .is_some_and(|e| export_ui::edge_error(&e.text).is_none());
        let ok = dialog_button(crate::Look::of(s), "setting-export-size-ok", "OK", true);
        if valid {
            ok.on_press(take_edge)
        } else {
            ok.unavailable()
        }
    });
    Choices {
        title: "Size",
        message: Some("Long edge in pixels.".into()),
        key: crate::settings_ui::keys::SETTING_EXPORT_SIZE,
        options,
        extra: export_ui::edge_field(
            s,
            "setting-export",
            EdgeEntry::SettingsSizeDialog,
            |s, f| {
                apply_export(s, f);
                close_dialog(s);
            },
        ),
        ok,
    }
}

fn take_edge(s: &mut State) {
    export_ui::commit_edge(s, EdgeEntry::SettingsSizeDialog, apply_export);
    close_dialog(s);
}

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
            if other {
                "Choose another folder…"
            } else {
                "Choose a folder…"
            },
            false,
            |_| {},
        )
    });
    Choices {
        title: "Export location",
        message: Some("A name already there gets a number added.".into()),
        key: crate::settings_ui::keys::SETTING_EXPORT_WHERE,
        options,
        extra: Vec::new(),
        ok: None,
    }
}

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
        Err(e) => s.toast_what_happened(format!("Couldn't choose a folder: {e}"), ToastKind::Error),
    });
}

const FOLDER_POLL: Duration = Duration::from_millis(250);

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

fn set_location(s: &mut State, loc: ExportLocation) {
    let old = std::mem::replace(&mut s.settings.export_location, loc);
    if matches!(old, ExportLocation::Folder { .. }) && old != s.settings.export_location {
        s.lib.media.release_export_folder(&old);
    }
    crate::settings::save(s);
}

const REPO: &str = "https://github.com/bitmvk/prism";
const NOTICES: &str = "https://github.com/bitmvk/prism/blob/main/THIRD_PARTY_NOTICES.md";

fn about_summary(_: &State) -> String {
    format!("Prism {}", env!("CARGO_PKG_VERSION"))
}

fn about_page(_: &State) -> Vec<El> {
    let link = |url: &'static str| -> Option<Press> {
        Some(Rc::new(move |s: &mut State, tx: &mut Tx| {
            if let Err(e) = tx.open_url(url) {
                s.toast_what_happened(format!("Couldn't open the link: {e}"), ToastKind::Error);
            }
        }))
    };
    vec![
        section("Prism"),
        group(vec![
            info_row(
                "settings-about-version",
                "Version",
                env!("CARGO_PKG_VERSION"),
            ),
            info_row(
                "settings-about-license",
                "Licence",
                env!("CARGO_PKG_LICENSE"),
            ),
        ]),
        section("Links"),
        group(vec![
            action_row(
                crate::settings_ui::keys::SETTINGS_ABOUT_SOURCE,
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

pub(crate) mod keys {
    pub(crate) const SETTING_EXPORT_AMOUNT: &str = "setting-export-amount";
    pub(crate) const SETTING_EXPORT_DEPTH: &str = "setting-export-depth";
    pub(crate) const SETTING_EXPORT_FORMAT: &str = "setting-export-format";
    pub(crate) const SETTING_EXPORT_LOCATION: &str = "setting-export-location";
    pub(crate) const SETTING_EXPORT_QUALITY: &str = "setting-export-quality";
    pub(crate) const SETTING_EXPORT_SHARPEN: &str = "setting-export-sharpen";
    pub(crate) const SETTING_EXPORT_SIZE: &str = "setting-export-size";
    pub(crate) const SETTING_EXPORT_SPACE: &str = "setting-export-space";
    pub(crate) const SETTING_EXPORT_WHERE: &str = "setting-export-where";
    pub(crate) const SETTING_GESTURE: &str = "setting-gesture";
    pub(crate) const SETTING_VIGNETTE: &str = "setting-vignette";
    pub(crate) const SETTINGS_ABOUT_SOURCE: &str = "settings-about-source";
    pub(crate) const SETTINGS_BODY: &str = "settings-body";
    pub(crate) const SETTINGS_TITLE: &str = "settings-title";

    pub(crate) const SETTINGS_LIST: &str = "settings-list";
    pub(crate) const SETTING_GUIDES: &str = "setting-guides";

    pub(crate) fn settings_cat(id: &str) -> String {
        format!("settings-cat-{id}")
    }

    pub(crate) fn settings_cat_summary(id: &str) -> String {
        format!("settings-cat-{id}-summary")
    }

    pub(crate) fn setting_guides(index: usize) -> String {
        format!("{SETTING_GUIDES}-{index}")
    }

    pub(crate) fn list(key: &str) -> String {
        format!("{key}-list")
    }

    pub(crate) fn detail(key: &str) -> String {
        format!("{key}-detail")
    }

    pub(crate) fn na(key: &str) -> String {
        format!("{key}-na")
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn closing_the_size_dialog_ends_only_its_own_entry() {
        let mut s = State::new::<crate::app_tests::PhoneTest>();
        EdgeEntry::ExportPanel.type_into(&mut s, "2400");
        EdgeEntry::SettingsSizeDialog.type_into(&mut s, "3000");
        close_dialog(&mut s);
        assert!(EdgeEntry::SettingsSizeDialog.of(&s).is_none());
        assert_eq!(
            EdgeEntry::ExportPanel.of(&s).map(|e| e.text.as_str()),
            Some("2400"),
            "a size half typed in the export panel stays"
        );
    }
}
