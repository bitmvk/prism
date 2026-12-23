use crate::State;
use crate::option_dropdown::{self, PILL_ROW_H};
use prism_core::edit::InstanceId;
use prism_core::params::{OptionKey, ParamKind, ParamPath, Params};
use prism_core::tool::{Ctx, ToolDef, ToolId};
use rune::tok::{self, type_};
use rune::{El, col, text};

const WHITE_BALANCE: &str = "bitmvk.white_balance";

pub(crate) fn is_white_balance(tool: &ToolId) -> bool {
    tool.0 == WHITE_BALANCE
}

fn values(p: &Params) -> (f32, f32) {
    (
        p.at_as::<f32>(param_path!("temperature"))
            .unwrap_or_default(),
        p.at_as::<f32>(param_path!("tint")).unwrap_or_default(),
    )
}

fn default_mode(def: &ToolDef) -> Option<&OptionKey> {
    match def.params.kind_at(param_path!("mode"))? {
        ParamKind::Enum { default, .. } => Some(default),
        _ => None,
    }
}

fn in_as_shot(def: &ToolDef, p: &Params) -> bool {
    p.at_as::<OptionKey>(param_path!("mode")).as_ref() == default_mode(def)
}

pub(crate) fn as_shot(def: &ToolDef, ctx: &Ctx) -> (f32, f32) {
    ctx.as_shot
        .map(|c| (c.kelvin as f32, c.tint as f32))
        .unwrap_or_else(|| values(&def.default_params()))
}

pub(crate) fn shown_as_shot(def: &ToolDef, p: &Params, ctx: &Ctx, path: &ParamPath) -> Option<f32> {
    if !in_as_shot(def, p) || path.segments().len() != 1 {
        return None;
    }
    slider_default(def, ctx, path.top_key())
}

pub(crate) fn rows(s: &State, def: &ToolDef, id: InstanceId, width: f32) -> El {
    let mode = option_dropdown::pill(s, id, param_path!("mode"), "White balance").w(width);
    let mut rows = col().w_full().child(mode);
    if !has_as_shot(s, id) {
        let (temperature, tint) = values(&def.default_params());
        rows = rows.child(
            text(format!(
                "This file has no as-shot white: {temperature:.0} K and tint {tint:.0} leave its colors as they are."
            ))
            .key(crate::white_balance::keys::wb_relative(id))
            .font(type_::LABEL)
            .color(tok::theme(true).text_secondary)
            .w_full()
            .h(NOTE_H)
            .wrap(),
        );
    }
    rows
}

const NOTE_H: f32 = 36.0;

pub(crate) fn rows_height(s: &State, id: InstanceId) -> f32 {
    PILL_ROW_H + if has_as_shot(s, id) { 0.0 } else { NOTE_H }
}

fn has_as_shot(s: &State, id: InstanceId) -> bool {
    s.instance_ctx(id).is_some_and(|c| c.as_shot.is_some())
}

pub(crate) fn slider_default(def: &ToolDef, ctx: &Ctx, key: &str) -> Option<f32> {
    let (temperature, tint) = as_shot(def, ctx);
    match key {
        "temperature" => Some(temperature),
        "tint" => Some(tint),
        _ => None,
    }
}

pub(crate) mod keys {
    use prism_core::edit::InstanceId;

    pub(crate) fn wb_relative(id: InstanceId) -> String {
        format!("wb-relative-{}", id.number())
    }
}
