use crate::dropdown::{self, Anchor};
use crate::{
    ButtonFeel, IconId, IntoButton, Look, Progress, State, UiIcon, current_value, icon, param_key,
    set_param_value, type_,
};
use prism_core::edit::InstanceId;
use prism_core::params::{
    EnumOption, HueZones, HueZonesShape, OptionKey, ParamKind, ParamPath, ParamValue,
};
use prism_core::tool::ToolId;
use rune::{El, TextStyle, col, row, text, tok};

const ROW_H: f32 = 48.0;
const BUTTON_H: f32 = 36.0;
const BUTTON_MIN_W: f32 = 120.0;
const CHEVRON: f32 = 15.0;
const TOUCH_OPTION_H: f32 = 44.0;
const PILL_H: f32 = 34.0;
pub(crate) const PILL_ROW_H: f32 = PILL_H + 4.0;
const GLYPH: f32 = 20.0;
const PILL_CHEVRON: f32 = 14.0;
const PILL_FONT: TextStyle = TextStyle::new(13.0, 500.0);

#[derive(Clone, Debug, PartialEq)]
pub(crate) struct OpenOptions {
    id: InstanceId,
    path: ParamPath,
    label: String,
}

pub(crate) fn control(
    s: &State,
    id: InstanceId,
    path: &ParamPath,
    label: &str,
    options: &[EnumOption],
    chosen: &OptionKey,
) -> El {
    let t = tok::theme(true);
    let shown = options.iter().find(|o| o.key == *chosen);
    let shown = shown.map_or("", |o| o.label.as_str());
    let (opened_path, opened_label) = (path.clone(), label.to_string());
    let button = row()
        .min_w(BUTTON_MIN_W)
        .h(BUTTON_H)
        .px(12.0)
        .gap(8.0)
        .center_y()
        .justify_between()
        .radius(10.0)
        .fill(t.control_off)
        .border(1.0, t.card_border)
        .hover(t.hover)
        .press(t.press)
        .child(
            text(shown.to_string())
                .font(type_::BODY)
                .color(t.text)
                .nowrap()
                .a11y_hidden(),
        )
        .child(icon(s, UiIcon::Chevron, CHEVRON));
    row()
        .w_full()
        .h(ROW_H)
        .gap(12.0)
        .center_y()
        .justify_between()
        .into_button(
            param_key(id, path),
            format!("{label}, {shown}"),
            ButtonFeel::Plain,
        )
        .el()
        .child(
            text(label.to_string())
                .font(type_::BODY)
                .color(t.text)
                .nowrap()
                .a11y_hidden(),
        )
        .child(button.key(keys::button(id, path)).a11y_hidden())
        .on_press(move |s: &mut State| open(s, id, &opened_path, &opened_label))
}

pub(crate) fn pill(s: &State, id: InstanceId, path: &ParamPath, label: &str) -> El {
    let t = tok::theme(true);
    let (opened_path, opened_label) = (path.clone(), label.to_string());
    let chosen = choices_at(s, id, path)
        .and_then(|choices| choices.into_iter().find(|choice| choice.is_chosen));
    let shown = chosen.as_ref().map_or("", |choice| choice.label);
    let glyph = chosen.as_ref().and_then(|choice| choice.glyph(s, id, path));
    let name_without_a_glyph = || {
        text(label.to_string())
            .font(type_::LABEL)
            .color(t.text_secondary)
            .nowrap()
    };
    let button = row()
        .key(keys::button(id, path))
        .w_full()
        .h(PILL_H)
        .px(9.0)
        .gap(7.0)
        .center_y()
        .radius(10.0)
        .fill(t.control_off)
        .border(1.0, t.card_border)
        .hover(t.hover)
        .press(t.press)
        .a11y_hidden()
        .child(glyph.unwrap_or_else(name_without_a_glyph))
        .child(
            text(shown.to_string())
                .font(PILL_FONT)
                .color(t.text)
                .grow(1.0)
                .min_w(0.0)
                .truncate(),
        )
        .child(icon(s, UiIcon::Chevron, PILL_CHEVRON));
    row()
        .into_button(
            param_key(id, path),
            format!("{label}, {shown}"),
            ButtonFeel::Plain,
        )
        .el()
        .h(PILL_ROW_H)
        .child(button)
        .on_press(move |s: &mut State| open(s, id, &opened_path, &opened_label))
}

struct Choice<'a> {
    key: &'a str,
    label: &'a str,
    is_chosen: bool,
    value: ParamValue,
    drawn_as: DrawnAs<'a>,
}

enum DrawnAs<'a> {
    IconOfTheTool(&'a ToolId, &'a str),
    Option(&'a EnumOption),
    Zones(HueZones),
}

impl Choice<'_> {
    fn glyph(&self, s: &State, id: InstanceId, path: &ParamPath) -> Option<El> {
        match self.drawn_as {
            DrawnAs::IconOfTheTool(tool, file) => {
                Some(icon(s, IconId::ToolOption(tool, file), GLYPH))
            }
            DrawnAs::Option(option) => crate::widgets::harmony_glyph(s, id, path, option),
            DrawnAs::Zones(zones) => Some(crate::widgets::zones_glyph(zones)),
        }
    }
}

fn choices_at<'a>(s: &'a State, id: InstanceId, path: &ParamPath) -> Option<Vec<Choice<'a>>> {
    let tool = s.find_instance(id)?.tool();
    let def = s.engine.get()?.registry().tool(tool)?;
    match (def.params.kind_at(path)?, current_value(s, id, path)?) {
        (ParamKind::Enum { options, icons, .. }, ParamValue::Enum(chosen)) => Some(
            (options.iter().enumerate())
                .map(|(n, o)| Choice {
                    key: o.key.as_str(),
                    label: &o.label,
                    is_chosen: o.key == *chosen,
                    value: ParamValue::Enum(o.key.clone()),
                    drawn_as: match icons.get(n) {
                        Some(file) => DrawnAs::IconOfTheTool(tool, file),
                        None => DrawnAs::Option(o),
                    },
                })
                .collect(),
        ),
        (ParamKind::HueZones { .. }, ParamValue::HueZones(zones)) => Some(
            (HueZonesShape::ALL.into_iter())
                .map(|shape| {
                    let reshaped = HueZones { shape, ..*zones };
                    Choice {
                        key: shape.key(),
                        label: crate::widgets::shape_name(shape),
                        is_chosen: shape == zones.shape,
                        value: ParamValue::HueZones(reshaped),
                        drawn_as: DrawnAs::Zones(reshaped),
                    }
                })
                .collect(),
        ),
        _ => None,
    }
}

pub(crate) fn open(s: &mut State, id: InstanceId, path: &ParamPath, label: &str) {
    s.open_options = Some(OpenOptions {
        id,
        path: path.clone(),
        label: label.to_string(),
    });
}

pub(crate) fn close(s: &mut State) -> bool {
    s.open_options.take().is_some()
}

pub(crate) fn view(s: &State) -> Option<[El; 2]> {
    let OpenOptions { id, path, label } = s.open_options.as_ref()?;
    let id = *id;
    let choices = choices_at(s, id, path)?;
    let row_h = match Look::of(s) {
        Look::Touch => TOUCH_OPTION_H,
        Look::Pointer => dropdown::ROW_H,
    };
    let rows = choices.into_iter().map(|choice| {
        let path = path.clone();
        dropdown::option(
            s,
            keys::option(id, &path, choice.key),
            choice.label,
            choice.glyph(s, id, &path),
            None,
            choice.is_chosen,
        )
        .min_h(row_h)
        .on_press(move |s: &mut State| {
            close(s);
            set_param_value(s, id, &path, choice.value.clone(), Progress::Completed);
        })
    });
    let card = dropdown::card(
        keys::MENU,
        label.clone(),
        Anchor::below_end(keys::button(id, path)),
        |s| {
            close(s);
        },
        col().w_full().children(rows),
    );
    Some(dropdown::layer(card))
}

pub(crate) mod keys {
    use super::*;

    pub(crate) const MENU: &str = "option-dropdown";

    pub(crate) fn button(id: InstanceId, path: &ParamPath) -> String {
        format!("{}-dropdown", param_key(id, path))
    }

    pub(crate) fn option(
        id: InstanceId,
        path: &ParamPath,
        option: impl std::fmt::Display,
    ) -> String {
        format!("{}-option-{option}", param_key(id, path))
    }
}
