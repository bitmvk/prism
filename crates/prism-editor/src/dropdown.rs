use crate::{Button, ButtonStyle, IconId, Look, State, UiIcon, icon, takes_presses};
use rune::tok::{self, TextStyle};
use rune::{
    Align, Curve as MotionCurve, Easing, El, ScrollSpec, Side, Transition, col, el, row, text,
};

pub(crate) const GAP: f32 = 4.0;
pub(crate) const ROW_H: f32 = 30.0;
const TOUCH_ROW_H: f32 = 44.0;
const MIN_W: f32 = 220.0;
const MAX_W: f32 = 340.0;
const ENTER_SECS: f32 = 0.10;
const EXIT_SECS: f32 = 0.07;
const RISE: f32 = -4.0;
const RADIUS: f32 = 8.0;
const PADDING: f32 = 4.0;
const ROW_RADIUS: f32 = 5.0;
const ROW_PAD_X: f32 = 8.0;
const ROW_GAP: f32 = 8.0;
const MARK: f32 = 14.0;
const LABEL_ROOM: f32 = MIN_W - 2.0 * (PADDING + ROW_PAD_X) - MARK - ROW_GAP;
const GLYPH_ROOM: f32 = 20.0 + ROW_GAP;
const BUTTON: f32 = 22.0;
const BUTTON_ICON: f32 = 14.0;
const HEADER_H: f32 = 28.0;
const LABEL: TextStyle = TextStyle::new(13.0, 500.0);
const DETAIL: TextStyle = TextStyle::new(11.5, 400.0);
const HEADING: TextStyle = TextStyle::new(11.0, 600.0);
const TITLE: TextStyle = TextStyle::new(12.5, 600.0);

#[derive(Clone, Copy)]
enum Width {
    OfItsRows,
    AtLeastItsField,
}

pub(crate) struct Anchor {
    key: String,
    align: Align,
    width: Width,
}

impl Anchor {
    pub(crate) fn field(key: impl Into<String>) -> Self {
        Self {
            width: Width::AtLeastItsField,
            ..Self::below_end(key)
        }
    }

    pub(crate) fn below_start(key: impl Into<String>) -> Self {
        Self {
            key: key.into(),
            align: Align::Start,
            width: Width::OfItsRows,
        }
    }

    pub(crate) fn below_end(key: impl Into<String>) -> Self {
        Self {
            key: key.into(),
            align: Align::End,
            width: Width::OfItsRows,
        }
    }

    fn min_w(&self) -> f32 {
        match self.width {
            Width::OfItsRows => MIN_W,
            Width::AtLeastItsField => laid_out_width(&self.key).map_or(MIN_W, |w| w.max(MIN_W)),
        }
    }
}

fn laid_out_width(key: &str) -> Option<f32> {
    rune::memo::layout_size(key).map(|[w, _]| w)
}

pub(crate) fn opens_anchored(s: &State) -> bool {
    Look::of(s).pointer()
}

pub(crate) fn card(
    key: &str,
    label: String,
    anchor: Anchor,
    on_close: fn(&mut State),
    body: El,
) -> El {
    let t = tok::theme(true);
    let min_w = anchor.min_w();
    takes_presses(col())
        .key(key.to_string())
        .role("dialog")
        .label(label)
        .min_w(min_w)
        .max_w(min_w.max(MAX_W))
        .min_h(0.0)
        .padding(PADDING)
        .radius(RADIUS)
        .fill(t.card)
        .border(1.0, t.card_border)
        .box_shadow(crate::value_entry::dialog_shadow(Look::Pointer))
        .transition(Transition::offset(0.0, RISE).combined(Transition::opacity()))
        .transition_motion(
            MotionCurve::tween(ENTER_SECS, Easing::EASE_OUT),
            MotionCurve::tween(EXIT_SECS, Easing::EASE_IN),
        )
        .anchored_fit(anchor.key, Side::Bottom, anchor.align, GAP)
        .modal(true, on_close)
        .child(
            col()
                .w_full()
                .shrink()
                .min_h(0.0)
                .child(body)
                .scroll(ScrollSpec {
                    stick_bottom: false,
                }),
        )
}

pub(crate) fn layer(card: El) -> [El; 2] {
    [card, el().a11y_hidden()]
}

pub(crate) fn option(
    s: &State,
    key: String,
    label: &str,
    glyph: Option<El>,
    detail: Option<&str>,
    on: bool,
) -> El {
    let t = tok::theme(true);
    let room_for_the_label = match glyph {
        Some(_) => LABEL_ROOM - GLYPH_ROOM,
        None => LABEL_ROOM,
    };
    let row_h = match Look::of(s) {
        Look::Touch => TOUCH_ROW_H,
        Look::Pointer => ROW_H,
    };
    let mut out = row()
        .key(key)
        .w_full()
        .min_h(row_h)
        .px(ROW_PAD_X)
        .py(3.0)
        .gap(ROW_GAP)
        .center_y()
        .radius(ROW_RADIUS)
        .fill(row_fill(on))
        .hover(t.hover)
        .press(t.press)
        .role("radio")
        .checked(on)
        .label(label)
        .children(glyph)
        .child(
            col()
                .grow(1.0)
                .min_w(room_for_the_label)
                .child(
                    text(label.to_string())
                        .font(LABEL)
                        .color(t.text)
                        .wrap()
                        .a11y_hidden(),
                )
                .children(detail.map(|d| {
                    text(d.to_string())
                        .font(DETAIL)
                        .color(t.text_secondary)
                        .wrap()
                        .a11y_hidden()
                })),
        )
        .child(mark(s, on));
    if let Some(d) = detail {
        out = out.description(d.to_string());
    }
    out
}

pub(crate) fn mark(s: &State, on: bool) -> El {
    el().size(MARK, MARK)
        .center()
        .children(on.then(|| icon(s, UiIcon::Check, MARK)))
        .a11y_hidden()
}

fn row_fill(current: bool) -> rune::Color {
    match current {
        true => tok::theme(true).control_off,
        false => rune::Color::TRANSPARENT,
    }
}

pub(crate) fn row_shell(key: String, current: bool) -> El {
    row()
        .key(key)
        .w_full()
        .h(ROW_H)
        .pr(4.0)
        .gap(2.0)
        .center_y()
        .radius(ROW_RADIUS)
        .fill(row_fill(current))
}

pub(crate) fn row_body(key: String) -> El {
    let t = tok::theme(true);
    row()
        .key(key)
        .grow(1.0)
        .min_w(0.0)
        .h(ROW_H)
        .px(ROW_PAD_X)
        .gap(ROW_GAP)
        .center_y()
        .radius(ROW_RADIUS)
        .hover(t.hover)
        .press(t.press)
}

pub(crate) fn row_name(name: String, enabled: bool) -> El {
    let t = tok::theme(true);
    text(name)
        .font(LABEL)
        .color(if enabled { t.text } else { t.text_secondary })
        .grow(1.0)
        .min_w(0.0)
        .truncate()
        .a11y_hidden()
}

pub(crate) fn badge(words: &str) -> El {
    text(words.to_string())
        .font(DETAIL)
        .color(tok::theme(true).text_secondary)
        .nowrap()
        .a11y_hidden()
}

pub(crate) fn icon_button<'i>(
    s: &State,
    key: String,
    icon_id: impl Into<IconId<'i>>,
    label: &str,
) -> El {
    Button::new(
        key,
        label,
        ButtonStyle::DeskIcon {
            size: BUTTON,
            radius: ROW_RADIUS,
            icon: BUTTON_ICON,
        },
    )
    .icon(s, icon_id)
    .help(label)
    .el()
}

pub(crate) fn heading(words: &str) -> El {
    text(words.to_uppercase())
        .font(HEADING)
        .color(tok::theme(true).text_secondary)
        .px(ROW_PAD_X)
        .pt(6.0)
        .pb(2.0)
        .role("heading")
        .label(words.to_string())
}

pub(crate) fn message(words: &str) -> El {
    text(words.to_string())
        .font(DETAIL)
        .color(tok::theme(true).text_secondary)
        .px(ROW_PAD_X)
        .py(4.0)
        .wrap()
}

pub(crate) fn title_bar(key: &str, title: &str, back: Option<El>) -> El {
    let t = tok::theme(true);
    row()
        .key(format!("{key}-header"))
        .w_full()
        .h(HEADER_H)
        .pl(if back.is_some() { 0.0 } else { ROW_PAD_X })
        .pr(ROW_PAD_X)
        .gap(4.0)
        .center_y()
        .children(back)
        .child(
            text(title.to_string())
                .key(format!("{key}-title"))
                .font(TITLE)
                .color(t.text)
                .role("heading")
                .grow(1.0)
                .min_w(0.0)
                .truncate(),
        )
}

pub(crate) fn back_button(s: &State, key: &str, to: &str) -> El {
    icon_button(
        s,
        format!("{key}-back"),
        UiIcon::Back,
        &format!("Back to {to}"),
    )
}

pub(crate) fn separator() -> El {
    el().w_full()
        .h(1.0)
        .my(PADDING)
        .fill(tok::theme(true).separator)
        .a11y_hidden()
}
