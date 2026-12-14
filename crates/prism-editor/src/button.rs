use crate::IconId;
use crate::desktop::{hover_fill, press_fill};
use crate::settings_ui::Tone;
use crate::{
    DANGER, HEADER_H, Look, PANEL_HEADER_H, PANEL_ICON, State, TOOL_CELL_H, TOOL_ICON, TOOL_LABEL,
    icon,
};
use rune::tok::{self, TextStyle, type_};
use rune::{Color, El, col, el, row, text};

pub(crate) enum ButtonStyle {
    Header,
    ToolCell { caption: String, width: f32 },
    Panel,
    Entry,
    Segment,
    IconSegment,
    Pill,
    Dialog { look: Look, tone: DialogTone },
    Row { look: Look, tone: Option<Tone> },
    MenuItem,
    Text,
    DeskIcon { size: f32, radius: f32, icon: f32 },
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum DialogTone {
    Secondary,
    Primary,
    Danger,
    QuietDanger,
}

const QUIET_DANGER_FILL_ALPHA: f32 = 0.14;
const POINTER_SECONDARY_FILL_ALPHA: f32 = 0.08;

impl DialogTone {
    fn fill_and_text(self, look: Look) -> (Color, Color) {
        let t = tok::theme(true);
        match (self, look) {
            (Self::Primary, _) => (tok::accent(0, true), Color::WHITE),
            (Self::Danger, _) => (DANGER, Color::WHITE),
            (Self::Secondary, Look::Pointer) => {
                (Color::WHITE.alpha(POINTER_SECONDARY_FILL_ALPHA), t.text)
            }
            (Self::Secondary, Look::Touch) => (Color::TRANSPARENT, t.text),
            (Self::QuietDanger, Look::Pointer) => (DANGER.alpha(QUIET_DANGER_FILL_ALPHA), DANGER),
            (Self::QuietDanger, Look::Touch) => (Color::TRANSPARENT, DANGER),
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum ButtonFeel {
    Row,
    Action,
    Plain,
    Chip,
    OpenFile,
}

enum Drawn {
    Style(ButtonStyle),
    Around(ButtonFeel, El),
}

pub(crate) struct Button {
    key: String,
    label: String,
    drawn: Drawn,
    icon: Option<El>,
    selected: Option<bool>,
    help: Option<String>,
}

struct Feel {
    hover: Option<Color>,
    press: Option<Color>,
    press_scale: Option<f32>,
}

const SELECTED_TEXT: TextStyle = TextStyle::new(12.0, 600.0);
const ROW_TEXT: TextStyle = TextStyle::new(14.0, 600.0);
const POINTER_ROW_TEXT: TextStyle = TextStyle::new(12.5, 600.0);
const UNSELECTED_ICON_SEGMENT_OPACITY: f32 = 0.7;

impl Button {
    pub(crate) fn new(
        key: impl Into<String>,
        label: impl Into<String>,
        style: ButtonStyle,
    ) -> Self {
        Self::of(key.into(), label.into(), Drawn::Style(style))
    }

    pub(crate) fn around(
        key: impl Into<String>,
        label: impl Into<String>,
        feel: ButtonFeel,
        body: El,
    ) -> Self {
        Self::of(key.into(), label.into(), Drawn::Around(feel, body))
    }

    fn of(key: String, label: String, drawn: Drawn) -> Self {
        Self {
            key,
            label,
            drawn,
            icon: None,
            selected: None,
            help: None,
        }
    }

    pub(crate) fn icon<'i>(mut self, s: &State, icon_id: impl Into<IconId<'i>>) -> Self {
        let Drawn::Style(style) = &self.drawn else {
            panic!("a button drawn around a body draws its own icon");
        };
        self.icon = Some(icon(s, icon_id, style.icon_size()));
        self
    }

    pub(crate) fn selected(mut self, selected: bool) -> Self {
        self.selected = Some(selected);
        self
    }

    pub(crate) fn help(mut self, help: impl Into<String>) -> Self {
        self.help = Some(help.into());
        self
    }

    pub(crate) fn el(self) -> El {
        let Self {
            key,
            label,
            drawn,
            icon,
            selected,
            help,
        } = self;
        let shown_selected = selected.unwrap_or(false);
        let (body, feel, announced) = match drawn {
            Drawn::Style(style) => {
                let feel = style_feel(&style, shown_selected);
                (draw(style, &label, icon, shown_selected), feel, None)
            }
            Drawn::Around(feel, body) => (body, around_feel(feel, shown_selected), selected),
        };
        let mut b = body.key(key).role("button").label(label);
        if let Some(c) = feel.hover {
            b = b.hover(c);
        }
        if let Some(c) = feel.press {
            b = b.press(c);
        }
        if let Some(k) = feel.press_scale {
            b = b.press_scale(k);
        }
        if let Some(on) = announced {
            b = b.checked(on);
        }
        if let Some(h) = help {
            b = b.help(h);
        }
        b
    }
}

fn style_feel(style: &ButtonStyle, selected: bool) -> Feel {
    let t = tok::theme(true);
    let feel = |press_scale| Feel {
        hover: Some(t.hover),
        press: Some(t.press),
        press_scale,
    };
    let unless_selected = |press_scale| Feel {
        hover: Some(if selected {
            Color::TRANSPARENT
        } else {
            t.hover
        }),
        press: Some(t.press),
        press_scale: Some(press_scale),
    };
    match style {
        ButtonStyle::Header | ButtonStyle::Panel | ButtonStyle::Entry => feel(Some(0.94)),
        ButtonStyle::ToolCell { .. } => feel(Some(0.96)),
        ButtonStyle::Row { look, .. } => feel(Some(if look.pointer() { 1.0 } else { 0.96 })),
        ButtonStyle::Segment | ButtonStyle::IconSegment => unless_selected(0.97),
        ButtonStyle::Pill => unless_selected(0.96),
        ButtonStyle::Dialog { look, .. } => feel(Some(if look.pointer() { 1.0 } else { 0.96 })),
        ButtonStyle::MenuItem => feel(None),
        ButtonStyle::Text => Feel {
            hover: None,
            press: Some(t.press),
            press_scale: None,
        },
        ButtonStyle::DeskIcon { .. } => Feel {
            hover: Some(hover_fill()),
            press: Some(press_fill()),
            press_scale: None,
        },
    }
}

fn around_feel(feel: ButtonFeel, selected: bool) -> Feel {
    let hover_only = |c| Feel {
        hover: Some(c),
        press: None,
        press_scale: None,
    };
    match feel {
        ButtonFeel::Row => hover_only(hover_fill()),
        ButtonFeel::Action => Feel {
            hover: Some(hover_fill()),
            press: Some(press_fill()),
            press_scale: None,
        },
        ButtonFeel::Plain => Feel {
            hover: None,
            press: None,
            press_scale: None,
        },
        ButtonFeel::Chip => hover_only(if selected {
            tok::accent(0, true)
        } else {
            hover_fill()
        }),
        ButtonFeel::OpenFile => hover_only(Color::WHITE.alpha(0.1)),
    }
}

impl ButtonStyle {
    fn icon_size(&self) -> f32 {
        match self {
            Self::Header | Self::MenuItem => 22.0,
            Self::ToolCell { .. } => TOOL_ICON,
            Self::Panel => PANEL_ICON,
            Self::Entry => 19.0,
            Self::IconSegment => 20.0,
            Self::DeskIcon { icon, .. } => *icon,
            Self::Segment | Self::Pill | Self::Dialog { .. } | Self::Row { .. } | Self::Text => {
                panic!("a text button has no icon")
            }
        }
    }
}

fn draw(style: ButtonStyle, label: &str, icon: Option<El>, selected: bool) -> El {
    let t = tok::theme(true);
    let accent = tok::accent(0, true);
    let selected_text = |label: &str| {
        text(label.to_string())
            .font(if selected {
                SELECTED_TEXT
            } else {
                type_::LABEL
            })
            .color(if selected {
                Color::WHITE
            } else {
                t.text_secondary
            })
            .nowrap()
    };
    let active_fill = if selected {
        t.control_off
    } else {
        Color::TRANSPARENT
    };
    match style {
        ButtonStyle::Header => el()
            .size(HEADER_H, HEADER_H)
            .radius(12.0)
            .center()
            .fill(active_fill)
            .children(icon),
        ButtonStyle::ToolCell { caption, width } => col()
            .size(width, TOOL_CELL_H)
            .px(2.0)
            .gap(3.0)
            .radius(10.0)
            .items_center()
            .justify_center()
            .fill(active_fill)
            .children(icon)
            .child(
                text(caption)
                    .font(TextStyle::new(TOOL_LABEL, 500.0))
                    .color(if selected { t.text } else { t.text_secondary })
                    .truncate()
                    .max_w(width - 4.0)
                    .a11y_hidden(),
            ),
        ButtonStyle::Panel => el()
            .size(PANEL_HEADER_H, PANEL_HEADER_H)
            .radius(12.0)
            .center()
            .children(icon),
        ButtonStyle::Entry => el().size(48.0, 48.0).radius(12.0).center().children(icon),
        ButtonStyle::IconSegment => {
            let shown = if selected {
                1.0
            } else {
                UNSELECTED_ICON_SEGMENT_OPACITY
            };
            let visual = el()
                .w_full()
                .h_full()
                .radius(8.0)
                .center()
                .fill(if selected { accent } else { Color::TRANSPARENT })
                .a11y_hidden()
                .children(icon.map(|i| i.opacity(shown)));
            el().grow(1.0)
                .min_w(44.0)
                .h(48.0)
                .py(9.0)
                .center()
                .child(visual)
        }
        ButtonStyle::Segment => {
            let visual = el()
                .w_full()
                .h_full()
                .px(10.0)
                .radius(8.0)
                .center()
                .fill(if selected { accent } else { Color::TRANSPARENT })
                .a11y_hidden()
                .child(selected_text(label));
            el().grow(1.0)
                .min_w(44.0)
                .h(48.0)
                .py(9.0)
                .center()
                .child(visual)
        }
        ButtonStyle::Pill => {
            let visual = el()
                .h(34.0)
                .px(14.0)
                .radius(17.0)
                .center()
                .fill(if selected { accent } else { t.bg })
                .border(1.0, if selected { accent } else { t.card_border })
                .a11y_hidden()
                .child(selected_text(label));
            el().min_w(48.0).h(48.0).py(7.0).center().child(visual)
        }
        ButtonStyle::Dialog { look, tone } => {
            let (h, radius, min_w, font) = if look.pointer() {
                (30.0, 6.0, 80.0, TextStyle::new(13.0, 600.0))
            } else {
                (48.0, 24.0, 88.0, TextStyle::new(15.0, 600.0))
            };
            let (fill, color) = tone.fill_and_text(look);
            el().min_w(min_w)
                .h(h)
                .px(if look.pointer() { 14.0 } else { 16.0 })
                .radius(radius)
                .center()
                .fill(fill)
                .child(
                    text(label.to_string())
                        .font(font)
                        .color(color)
                        .a11y_hidden(),
                )
        }
        ButtonStyle::Row { look, tone } => {
            let (fill, color) = match tone {
                Some(Tone::Plain) => (accent, Color::WHITE),
                Some(Tone::Danger) => (t.control_off, DANGER),
                None => (t.control_off, t.text),
            };
            let (h, min_w, pad_x, radius, font) = if look.pointer() {
                (28.0, 64.0, 12.0, 6.0, POINTER_ROW_TEXT)
            } else {
                (36.0, 72.0, 14.0, 18.0, ROW_TEXT)
            };
            el().h(h)
                .min_w(min_w)
                .px(pad_x)
                .radius(radius)
                .center()
                .fill(fill)
                .child(
                    text(label.to_string())
                        .font(font)
                        .color(color)
                        .nowrap()
                        .a11y_hidden(),
                )
        }
        ButtonStyle::MenuItem => row()
            .w_full()
            .h(48.0)
            .px(8.0)
            .gap(12.0)
            .center_y()
            .radius(12.0)
            .children(icon.map(El::a11y_hidden))
            .child(
                text(label.to_string())
                    .font(type_::BODY)
                    .color(t.text)
                    .a11y_hidden(),
            ),
        ButtonStyle::Text => el().h(HEADER_H).px(12.0).center().child(
            text(label.to_string())
                .font(ROW_TEXT)
                .color(accent)
                .a11y_hidden()
                .nowrap(),
        ),
        ButtonStyle::DeskIcon { size, radius, .. } => {
            el().size(size, size).radius(radius).center().children(icon)
        }
    }
}

pub(crate) trait IntoButton {
    fn into_button(
        self,
        key: impl Into<String>,
        label: impl Into<String>,
        feel: ButtonFeel,
    ) -> Button;
}

impl IntoButton for El {
    fn into_button(
        self,
        key: impl Into<String>,
        label: impl Into<String>,
        feel: ButtonFeel,
    ) -> Button {
        Button::around(key, label, feel, self)
    }
}
