use crate::{Quality, Seg, State, set_param_value};
use prism_core::edit::InstanceId;
use prism_core::params::{EnumOption, OptionKey, ParamKind, ParamPath, ParamValue, Params};
use prism_core::tool::{Ctx, ToolDef, ToolId};
use rune::tok::{self, type_};
use rune::{El, col, el, text};

const WHITE_BALANCE: &str = "builtin.white_balance";

pub(crate) fn is_white_balance(tool: &ToolId) -> bool {
    tool.0 == WHITE_BALANCE
}

fn values(p: &Params) -> (f32, f32) {
    (
        p.get::<f32>("temperature").unwrap_or_default(),
        p.get::<f32>("tint").unwrap_or_default(),
    )
}

fn modes(def: &ToolDef) -> (&[EnumOption], Option<&OptionKey>) {
    def.params
        .iter()
        .find_map(|p| match (&p.key[..], &p.kind) {
            ("mode", ParamKind::Enum { options, default, .. }) => Some((&options[..], Some(default))),
            _ => None,
        })
        .unwrap_or_default()
}

fn in_as_shot(def: &ToolDef, p: &Params) -> bool {
    p.get::<OptionKey>("mode").as_ref() == modes(def).1
}

pub(crate) fn as_shot(def: &ToolDef, ctx: &Ctx) -> (f32, f32) {
    ctx.as_shot
        .map(|c| (c.kelvin as f32, c.tint as f32))
        .unwrap_or_else(|| values(&def.default_params()))
}

pub(crate) fn shown(def: &ToolDef, p: &Params, ctx: &Ctx) -> Params {
    if !in_as_shot(def, p) {
        return p.clone();
    }
    let (temperature, tint) = as_shot(def, ctx);
    let mut shown = p.clone();
    for (key, v) in [("temperature", temperature), ("tint", tint)] {
        def.params
            .write_result(&mut shown, &ParamPath::key(key), ParamValue::Float(v))
            .expect("temperature and tint are float params");
    }
    shown
}

pub(crate) fn settle(def: &ToolDef, ctx: &Ctx, changed: &ParamPath, p: &mut Params) {
    if is_white_balance(&def.id)
        && (changed.is("temperature") || changed.is("tint"))
        && !in_as_shot(def, p)
        && values(p) == as_shot(def, ctx)
    {
        let defaults = def.default_params();
        for key in ["mode", "temperature", "tint"] {
            if let Some(v) = defaults.value(key) {
                def.params
                    .write_result(p, &ParamPath::key(key), v.clone())
                    .expect("a default is a valid value of its param");
            }
        }
    }
}

pub(crate) fn rows(s: &State, def: &ToolDef, id: InstanceId, width: f32) -> El {
    let (options, _) = modes(def);
    let mode = s.find_instance(id).and_then(|i| i.params.get::<OptionKey>("mode"));
    let buttons = options.iter().enumerate().map(|(n, o)| {
        let chosen = mode.as_ref() == Some(&o.key);
        let mut b = crate::segment_button(format!("wb-mode-{}-{n}", id.number()), &o.label, chosen);
        if !chosen {
            let key = o.key.clone();
            b = b.on_press(move |s: &mut State| {
                let mode = ParamValue::Enum(key.clone());
                set_param_value(s, id, &[Seg::Key("mode".into())], mode, Quality::Final)
            });
        }
        b
    });
    let mut rows = col().w_full().child(
        el().key(format!("wb-mode-{}", id.number()))
            .w(width)
            .h(MODE_ROW_H)
            .child(crate::segmented_control(buttons.collect())),
    );
    if !has_as_shot(s, id) {
        let (temperature, tint) = values(&def.default_params());
        rows = rows.child(
            text(format!(
                "This file has no as-shot white: {temperature:.0} K and tint {tint:.0} leave its colors as they are."
            ))
            .key(format!("wb-relative-{}", id.number()))
            .font(type_::LABEL)
            .color(tok::theme(true).text_secondary)
            .w_full()
            .h(NOTE_H)
            .wrap(),
        );
    }
    rows
}

const MODE_ROW_H: f32 = 48.0;
const NOTE_H: f32 = 36.0;

pub(crate) fn rows_height(s: &State, id: InstanceId) -> f32 {
    MODE_ROW_H + if has_as_shot(s, id) { 0.0 } else { NOTE_H }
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
