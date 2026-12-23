use super::{Choices, Press, keys, open_dialog};
use crate::{ButtonFeel, IntoButton};
use crate::{DANGER, Look, State, UiIcon, Unavailable, icon};
use rune::tok::{self, TextStyle};
use rune::{Color, El, Tx, col, el, row, text};
use std::rc::Rc;

#[derive(Clone, Copy)]
pub(crate) struct Metrics {
    pub(crate) row_min_h: f32,
    pub(crate) pad_x: f32,
    pub(crate) pad_y: f32,
    pub(crate) gap: f32,
    pub(crate) title: TextStyle,
    pub(crate) detail: TextStyle,
    pub(crate) section: TextStyle,
    pub(crate) section_top: f32,
    pub(crate) group_radius: f32,
    pub(crate) trailing_icon: f32,
    pub(crate) value_max_w: f32,
    pub(crate) badge: f32,
    pub(crate) badge_icon: f32,
}

const POINTER: Metrics = Metrics {
    row_min_h: 42.0,
    pad_x: 14.0,
    pad_y: 9.0,
    gap: 12.0,
    title: TextStyle::new(13.5, 500.0),
    detail: TextStyle::new(12.0, 400.0),
    section: TextStyle::new(11.0, 600.0),
    section_top: 22.0,
    group_radius: 10.0,
    trailing_icon: 14.0,
    value_max_w: 300.0,
    badge: 30.0,
    badge_icon: 18.0,
};

const TOUCH: Metrics = Metrics {
    row_min_h: 56.0,
    pad_x: 16.0,
    pad_y: 12.0,
    gap: 14.0,
    title: TextStyle::new(16.0, 500.0),
    detail: TextStyle::new(13.5, 400.0),
    section: TextStyle::new(12.5, 600.0),
    section_top: 26.0,
    group_radius: 14.0,
    trailing_icon: 18.0,
    value_max_w: 150.0,
    badge: 36.0,
    badge_icon: 22.0,
};

const DISCLOSURE_OPACITY: f32 = 0.45;
const SECTION_GAP_BELOW: f32 = 8.0;
const LEDE_GAP_ABOVE: f32 = 4.0;
const GROUP_BORDER_W: f32 = 1.0;
const HAIRLINE_H: f32 = 1.0;
const BADGE_RADIUS_SHARE: f32 = 0.27;

impl Metrics {
    pub(crate) fn of(s: &State) -> Self {
        match Look::of(s) {
            Look::Pointer => POINTER,
            Look::Touch => TOUCH,
        }
    }
}

pub(crate) fn badge_fill() -> Color {
    Color::WHITE.alpha(0.06)
}

pub(crate) fn hairline() -> El {
    el().w_full()
        .h(HAIRLINE_H)
        .fill(tok::theme(true).separator)
        .a11y_hidden()
}

pub(crate) fn disclosure(s: &State, owner: &str) -> El {
    disclosure_of(s, owner, UiIcon::ChevronRight)
}

fn drop_down_disclosure(s: &State, owner: &str) -> El {
    disclosure_of(s, owner, UiIcon::Chevron)
}

fn disclosure_of(s: &State, owner: &str, chevron: UiIcon) -> El {
    icon(s, chevron, Metrics::of(s).trailing_icon)
        .key(keys::chevron(owner))
        .opacity(DISCLOSURE_OPACITY)
        .a11y_hidden()
}

pub(crate) fn framed_icon<'i>(s: &State, id: impl Into<crate::IconId<'i>>) -> El {
    let m = Metrics::of(s);
    el().size(m.badge, m.badge)
        .radius(m.badge * BADGE_RADIUS_SHARE)
        .center()
        .fill(badge_fill())
        .child(icon(s, id, m.badge_icon))
        .a11y_hidden()
}

pub(crate) fn section(s: &State, title: &str) -> El {
    section_head(s, title).child(heading_text(s, title))
}

pub(crate) fn section_with(s: &State, title: &str, trailing: El) -> El {
    section_head(s, title)
        .child(heading_text(s, title).grow(1.0).min_w(0.0))
        .child(trailing)
}

fn section_head(s: &State, title: &str) -> El {
    let m = Metrics::of(s);
    row()
        .w_full()
        .pt(m.section_top)
        .pb(SECTION_GAP_BELOW)
        .px(m.pad_x)
        .gap(m.gap)
        .center_y()
        .role("heading")
        .label(title.to_string())
}

fn heading_text(s: &State, title: &str) -> El {
    text(title.to_uppercase())
        .font(Metrics::of(s).section)
        .color(tok::theme(true).text_secondary)
        .nowrap()
        .a11y_hidden()
}

pub(crate) fn group(s: &State, rows: Vec<El>) -> El {
    let t = tok::theme(true);
    let m = Metrics::of(s);
    let mut out = col()
        .w_full()
        .padding(GROUP_BORDER_W)
        .fill(t.card)
        .border(GROUP_BORDER_W, t.card_border)
        .radius(m.group_radius)
        .clip_rounded(m.group_radius);
    for (i, r) in rows.into_iter().enumerate() {
        if i > 0 {
            out = out.child(row().w_full().pl(m.pad_x).child(hairline()));
        }
        out = out.child(r);
    }
    out
}

pub(crate) fn note(s: &State, words: &str) -> El {
    let m = Metrics::of(s);
    text(words.to_string())
        .font(m.detail)
        .color(tok::theme(true).text_secondary)
        .wrap()
        .pt(SECTION_GAP_BELOW)
        .px(m.pad_x)
}

pub(crate) fn lede(s: &State, words: &str) -> El {
    let m = Metrics::of(s);
    text(words.to_string())
        .font(m.detail)
        .color(tok::theme(true).text_secondary)
        .wrap()
        .pt(LEDE_GAP_ABOVE)
        .px(m.pad_x)
}

pub(crate) fn base(s: &State, key: &str) -> El {
    let m = Metrics::of(s);
    row()
        .key(key.to_string())
        .w_full()
        .min_h(m.row_min_h)
        .px(m.pad_x)
        .py(m.pad_y)
        .gap(m.gap)
        .center_y()
}

pub(crate) fn interactive(r: El) -> El {
    let t = tok::theme(true);
    r.hover(t.hover).press(t.press)
}

pub(crate) fn title_text(s: &State, title: &str, color: Color) -> El {
    text(title.to_string())
        .font(Metrics::of(s).title)
        .color(color)
        .wrap()
        .a11y_hidden()
}

fn lines(s: &State, key: &str, title: &str, detail: Option<String>, color: Color) -> El {
    let t = tok::theme(true);
    col()
        .grow(1.0)
        .min_w(0.0)
        .gap(2.0)
        .child(title_text(s, title, color))
        .children(detail.map(|d| {
            text(d)
                .key(keys::detail(key))
                .font(Metrics::of(s).detail)
                .color(t.text_secondary)
                .wrap()
                .a11y_hidden()
        }))
}

fn trailing_value(s: &State, key: &str, value: String) -> El {
    let m = Metrics::of(s);
    text(value)
        .key(keys::detail(key))
        .font(m.detail)
        .color(tok::theme(true).text_secondary)
        .max_w(m.value_max_w)
        .wrap()
        .a11y_hidden()
}

fn leading_title(s: &State, title: &str) -> El {
    title_text(s, title, tok::theme(true).text)
        .grow(1.0)
        .min_w(0.0)
}

pub(crate) fn info_row(s: &State, key: &str, title: &str, value: impl Into<String>) -> El {
    let value = value.into();
    base(s, key)
        .label(title.to_string())
        .description(value.clone())
        .child(leading_title(s, title))
        .child(trailing_value(s, key, value))
}

pub(crate) fn choice_row(
    s: &State,
    key: &str,
    title: &str,
    value: impl Into<String>,
    build: fn(&State) -> Choices,
) -> El {
    let value = value.into();
    let drops_down = build(s).drops_down(s);
    interactive(base(s, key).into_button(key, title, ButtonFeel::Plain).el())
        .description(value.clone())
        .child(leading_title(s, title))
        .child(trailing_value(s, key, value))
        .child(if drops_down {
            drop_down_disclosure(s, key)
        } else {
            disclosure(s, key)
        })
        .on_press(move |s: &mut State| open_dialog(s, build))
}

pub(crate) fn value_row(
    s: &State,
    key: &str,
    title: &str,
    value: impl Into<String>,
    press: Press,
) -> El {
    let value = value.into();
    interactive(base(s, key).into_button(key, title, ButtonFeel::Plain).el())
        .description(value.clone())
        .child(leading_title(s, title))
        .child(trailing_value(s, key, value))
        .child(disclosure(s, key))
        .on_press(move |s: &mut State, tx: &mut Tx| press(s, tx))
}

pub(crate) fn unavailable_row(s: &State, key: &str, title: &str, why: impl Into<String>) -> El {
    let t = tok::theme(true);
    let why = why.into();
    base(s, key)
        .label(title.to_string())
        .description(why.clone())
        .unavailable()
        .child(
            col()
                .grow(1.0)
                .min_w(0.0)
                .gap(2.0)
                .child(title_text(s, title, t.text))
                .child(
                    text(why)
                        .key(keys::na(key))
                        .font(Metrics::of(s).detail)
                        .color(t.text_secondary)
                        .role("note")
                        .wrap(),
                ),
        )
}

pub(crate) fn switch_row(
    s: &State,
    key: &str,
    title: &str,
    detail: &str,
    on: bool,
    set: fn(&mut State, bool),
) -> El {
    switch_row_with(
        s,
        key,
        title,
        detail,
        on,
        Rc::new(move |s: &mut State| set(s, !on)),
    )
}

pub(crate) fn switch_row_with(
    s: &State,
    key: &str,
    title: &str,
    detail: &str,
    on: bool,
    flip: Rc<dyn Fn(&mut State)>,
) -> El {
    interactive(base(s, key))
        .role("switch")
        .label(title.to_string())
        .description(detail.to_string())
        .checked(on)
        .child(lines(
            s,
            key,
            title,
            Some(detail.to_string()),
            tok::theme(true).text,
        ))
        .child(crate::widgets::switch_track(key, on))
        .on_press(move |s: &mut State| flip(s))
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub(crate) enum Tone {
    Plain,
    Danger,
}

impl Tone {
    fn color(self) -> Color {
        match self {
            Tone::Plain => tok::accent(0, true),
            Tone::Danger => DANGER,
        }
    }
}

pub(crate) fn action_row(
    s: &State,
    key: &str,
    title: &str,
    detail: Option<String>,
    tone: Tone,
    on_press: Option<Press>,
) -> El {
    let mut r = base(s, key).into_button(key, title, ButtonFeel::Plain).el();
    if let Some(d) = &detail {
        r = r.description(d.clone());
    }
    let r = r.child(lines(s, key, title, detail, tone.color()));
    match on_press {
        Some(f) => interactive(r)
            .child(disclosure(s, key))
            .on_press(move |s: &mut State, tx: &mut Tx| f(s, tx)),
        None => r.unavailable(),
    }
}

pub(crate) fn row_button(s: &State, key: String, label: &str, tone: Option<Tone>) -> El {
    crate::Button::new(
        key,
        label,
        crate::ButtonStyle::Row {
            look: Look::of(s),
            tone,
        },
    )
    .el()
}
