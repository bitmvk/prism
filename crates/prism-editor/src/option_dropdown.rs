use crate::dropdown::{self, Anchor};
use crate::{
    ButtonFeel, IconId, IntoButton, Progress, State, UiIcon, current_value, icon, param_key,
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
const PILL_H: f32 = 34.0;
pub(crate) const PILL_ROW_H: f32 = PILL_H + 4.0;
const GLYPH: f32 = 20.0;
const PILL_CHEVRON: f32 = 14.0;
const PILL_FONT: TextStyle = TextStyle::new(13.0, 500.0);

#[derive(Clone, Debug, PartialEq)]
pub(crate) enum OptionsOf {
    Param(InstanceId, ParamPath),
    TheDemosaic,
}

impl OptionsOf {
    fn key(&self) -> String {
        match self {
            Self::Param(id, path) => param_key(*id, path),
            Self::TheDemosaic => keys::DEMOSAIC.into(),
        }
    }
}

#[derive(Clone, Debug, PartialEq)]
pub(crate) struct OpenOptions {
    of: OptionsOf,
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
    let shown = options.iter().find(|o| o.key == *chosen);
    let shown = shown.map_or("", |o| o.label.as_str());
    labelled_row(s, OptionsOf::Param(id, path.clone()), label, shown)
}

pub(crate) fn demosaic_control(s: &State, label: &str) -> Option<El> {
    let choices = demosaic_choices(s)?;
    let shown = choices.iter().find(|c| c.is_chosen).map_or("", |c| c.label);
    Some(labelled_row(s, OptionsOf::TheDemosaic, label, shown))
}

fn labelled_row(s: &State, of: OptionsOf, label: &str, shown: &str) -> El {
    let t = tok::theme(true);
    let opened_label = label.to_string();
    let button = row()
        .min_w(BUTTON_MIN_W)
        .shrink()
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
                .min_w(0.0)
                .truncate()
                .a11y_hidden(),
        )
        .child(icon(s, UiIcon::Chevron, CHEVRON));
    row()
        .w_full()
        .h(ROW_H)
        .gap(12.0)
        .center_y()
        .justify_between()
        .into_button(of.key(), format!("{label}, {shown}"), ButtonFeel::Plain)
        .el()
        .child(
            text(label.to_string())
                .font(type_::BODY)
                .color(t.text)
                .nowrap()
                .a11y_hidden(),
        )
        .child(button.key(keys::button_of(&of)).a11y_hidden())
        .on_press(move |s: &mut State| open_options(s, of.clone(), &opened_label))
}

pub(crate) fn pill(s: &State, id: InstanceId, path: &ParamPath, label: &str) -> El {
    let t = tok::theme(true);
    let (opened_path, opened_label) = (path.clone(), label.to_string());
    let chosen = choices_at(s, id, path)
        .and_then(|choices| choices.into_iter().find(|choice| choice.is_chosen));
    let shown = chosen.as_ref().map_or("", |choice| choice.label);
    let glyph = chosen.as_ref().and_then(|choice| choice.glyph(s));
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

enum Pick {
    Value(InstanceId, ParamPath, ParamValue),
    Demosaic(ToolId),
}

struct Choice<'a> {
    key: &'a str,
    label: &'a str,
    is_chosen: bool,
    pick: Pick,
    drawn_as: DrawnAs<'a>,
}

enum DrawnAs<'a> {
    IconOfTheTool(&'a ToolId, &'a str),
    Option(InstanceId, &'a ParamPath, &'a EnumOption),
    Zones(HueZones),
    ItsLabel,
}

impl Choice<'_> {
    fn glyph(&self, s: &State) -> Option<El> {
        match self.drawn_as {
            DrawnAs::ItsLabel => None,
            DrawnAs::IconOfTheTool(tool, file) => {
                Some(icon(s, IconId::ToolOption(tool, file), GLYPH))
            }
            DrawnAs::Option(id, path, option) => crate::widgets::harmony_glyph(s, id, path, option),
            DrawnAs::Zones(zones) => Some(crate::widgets::zones_glyph(zones)),
        }
    }
}

fn choices_at<'a>(s: &'a State, id: InstanceId, path: &'a ParamPath) -> Option<Vec<Choice<'a>>> {
    let tool = s.find_instance(id)?.tool();
    let def = s.engine.get()?.registry().tool(tool)?;
    match (def.params.kind_at(path)?, current_value(s, id, path)?) {
        (ParamKind::Enum { options, icons, .. }, ParamValue::Enum(chosen)) => Some(
            (options.iter().enumerate())
                .map(|(n, o)| Choice {
                    key: o.key.as_str(),
                    label: &o.label,
                    is_chosen: o.key == *chosen,
                    pick: Pick::Value(id, path.clone(), ParamValue::Enum(o.key.clone())),
                    drawn_as: match icons.get(n) {
                        Some(file) => DrawnAs::IconOfTheTool(tool, file),
                        None => DrawnAs::Option(id, path, o),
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
                        pick: Pick::Value(id, path.clone(), ParamValue::HueZones(reshaped)),
                        drawn_as: DrawnAs::Zones(reshaped),
                    }
                })
                .collect(),
        ),
        _ => None,
    }
}

fn demosaic_choices(s: &State) -> Option<Vec<Choice<'_>>> {
    let (eng, rec) = (s.engine.get()?, s.session.doc.rec()?);
    let chosen = rec.raw()?.demosaic.tool();
    let cfa = eng.source_cfa(rec)?;
    Some(
        eng.demosaic_tools(&cfa)
            .into_iter()
            .map(|def| Choice {
                key: &def.id.0,
                label: &def.name,
                is_chosen: def.id == *chosen,
                pick: Pick::Demosaic(def.id.clone()),
                drawn_as: DrawnAs::ItsLabel,
            })
            .collect(),
    )
}

pub(crate) fn open(s: &mut State, id: InstanceId, path: &ParamPath, label: &str) {
    open_options(s, OptionsOf::Param(id, path.clone()), label);
}

fn open_options(s: &mut State, of: OptionsOf, label: &str) {
    s.open_options = Some(OpenOptions {
        of,
        label: label.to_string(),
    });
}

fn choose(s: &mut State, pick: &Pick) {
    match pick {
        Pick::Value(id, path, value) => {
            set_param_value(s, *id, path, value.clone(), Progress::Completed);
        }
        Pick::Demosaic(tool) => {
            crate::raw_panel::set_demosaic(s, tool);
        }
    }
}

pub(crate) fn close(s: &mut State) -> bool {
    s.open_options.take().is_some()
}

pub(crate) fn view(s: &State) -> Option<[El; 2]> {
    let OpenOptions { of, label } = s.open_options.as_ref()?;
    let choices = match of {
        OptionsOf::Param(id, path) => choices_at(s, *id, path)?,
        OptionsOf::TheDemosaic => demosaic_choices(s)?,
    };
    let rows = choices.into_iter().map(|choice| {
        dropdown::option(
            s,
            keys::option_of(of, choice.key),
            choice.label,
            choice.glyph(s),
            None,
            choice.is_chosen,
        )
        .on_press(move |s: &mut State| {
            close(s);
            choose(s, &choice.pick);
        })
    });
    let card = dropdown::card(
        keys::MENU,
        label.clone(),
        Anchor::field(keys::button_of(of)),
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

    pub(crate) const DEMOSAIC: &str = "raw-demosaic";

    pub(crate) fn button(id: InstanceId, path: &ParamPath) -> String {
        button_of(&OptionsOf::Param(id, path.clone()))
    }

    pub(crate) fn button_of(of: &OptionsOf) -> String {
        format!("{}-dropdown", of.key())
    }

    pub(crate) fn option_of(of: &OptionsOf, option: impl std::fmt::Display) -> String {
        format!("{}-option-{option}", of.key())
    }

    #[cfg(test)]
    pub(crate) fn option(
        id: InstanceId,
        path: &ParamPath,
        option: impl std::fmt::Display,
    ) -> String {
        option_of(&OptionsOf::Param(id, path.clone()), option)
    }
}
