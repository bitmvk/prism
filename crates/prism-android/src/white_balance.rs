//! White Balance's panel: the As Shot / Custom row and the values it shows. As Shot keeps the
//! photo's own white balance and shows its as-shot Temp and Tint (`Ctx::as_shot`, already
//! inside the sliders' ranges) without storing them; Custom shows the stored scene light.
//! The `mode` options, defaults and ranges come from the tool's definition: As Shot is the
//! `mode` default, with the neutral Temp and Tint a file without an as-shot white uses.

use crate::eyedropper::{self, Pick};
use crate::{Quality, Seg, State, set_param};
use prism_core::edit::InstanceId;
use prism_core::params::{ParamKind, ParamPath, Params};
use prism_core::tool::{Ctx, ToolDef, ToolId};
use rune::tok::{self, type_};
use rune::{El, col, el, row, text};

const WHITE_BALANCE: &str = "builtin.white_balance";

/// Whether the tool is White Balance.
pub(crate) fn is_white_balance(tool: &ToolId) -> bool {
    tool.0 == WHITE_BALANCE
}

/// `(Temp, Tint)` of `p`.
fn values(p: &Params) -> (f32, f32) {
    (
        p.get::<f32>("temperature").unwrap_or_default(),
        p.get::<f32>("tint").unwrap_or_default(),
    )
}

/// The `mode` options and which one is the default (As Shot).
fn modes(def: &ToolDef) -> (Vec<String>, usize) {
    def.params
        .iter()
        .find_map(|p| match (&p.key[..], &p.kind) {
            ("mode", ParamKind::Enum { options, default }) => Some((options.clone(), *default)),
            _ => None,
        })
        .unwrap_or_default()
}

fn in_as_shot(def: &ToolDef, p: &Params) -> bool {
    p.get::<usize>("mode") == Some(modes(def).1)
}

/// The as-shot `(Temp, Tint)`: the photo's, else the default (neutral) values.
pub(crate) fn as_shot(def: &ToolDef, ctx: &Ctx) -> (f32, f32) {
    ctx.as_shot
        .map(|c| (c.kelvin as f32, c.tint as f32))
        .unwrap_or_else(|| values(&def.default_params()))
}

/// `p` as the panel shows it: in As Shot, with the as-shot Temp and Tint.
pub(crate) fn shown(def: &ToolDef, p: &Params, ctx: &Ctx) -> Params {
    if !in_as_shot(def, p) {
        return p.clone();
    }
    let (temperature, tint) = as_shot(def, ctx);
    p.clone()
        .with("temperature", temperature)
        .with("tint", tint)
}

/// After a write to Temp or Tint: Custom that ends exactly at the as-shot pair is As Shot
/// again, at its defaults. So a slider double-tapped back to its (as-shot) default, or
/// dragged back to it, leaves nothing photo-specific stored, and in As Shot changes nothing.
pub(crate) fn settle(def: &ToolDef, ctx: &Ctx, changed: &ParamPath, p: &mut Params) {
    if is_white_balance(&def.id)
        && (changed.is("temperature") || changed.is("tint"))
        && !in_as_shot(def, p)
        && values(p) == as_shot(def, ctx)
    {
        let defaults = def.default_params();
        for key in ["mode", "temperature", "tint"] {
            if let Some(v) = defaults.value(key) {
                p.set(key, v.clone());
            }
        }
    }
}

/// White Balance's own rows, above its sliders: the neutral eyedropper beside the mode
/// choice, and for a file without an as-shot white a note on what its values mean.
pub(crate) fn rows(s: &State, def: &ToolDef, id: InstanceId, width: f32) -> El {
    let (options, _) = modes(def);
    let mode = s
        .find_instance(id)
        .and_then(|i| i.params.get::<usize>("mode"))
        .unwrap_or_default();
    let buttons = options.iter().enumerate().map(|(n, o)| {
        let mut b = crate::segment_button(format!("wb-mode-{}-{n}", id.0), o, n == mode);
        // Choosing Custom again would restart it from the as-shot values (the tool's
        // `on_change`), so only the other option acts.
        if n != mode {
            b = b.on_press(move |s: &mut State| {
                set_param(s, id, &[Seg::Key("mode".into())], n as f32, Quality::Final)
            });
        }
        b
    });
    let pick = eyedropper::button(
        s,
        id,
        "neutral",
        "Pick a neutral from the photo",
        Pick::Neutral,
    );
    let mut rows = col().w_full().child(
        row()
            .key(format!("neutral-{}", id.0))
            .w_full()
            .h(MODE_ROW_H)
            .gap(4.0)
            .center_y()
            .child(pick)
            .child(
                el().w((width - 52.0).max(0.0))
                    .child(crate::segmented_control(buttons.collect())),
            ),
    );
    if !has_as_shot(s, id) {
        let (temperature, tint) = values(&def.default_params());
        rows = rows.child(
            text(format!(
                "This file has no as-shot white: {temperature:.0} K and tint {tint:.0} leave its colors as they are."
            ))
            .key(format!("wb-relative-{}", id.0))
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
/// Two lines of the note.
const NOTE_H: f32 = 36.0;

/// Height of [`rows`].
pub(crate) fn rows_height(s: &State, id: InstanceId) -> f32 {
    MODE_ROW_H + if has_as_shot(s, id) { 0.0 } else { NOTE_H }
}

/// Whether White Balance `id`'s source has an as-shot white (camera raw files).
fn has_as_shot(s: &State, id: InstanceId) -> bool {
    s.instance_ctx(id).is_some_and(|c| c.as_shot.is_some())
}

/// The slider default White Balance shows for `key`: the as-shot value, so the default
/// mark, the "modified" fill and the double-tap reset are relative to the photo.
pub(crate) fn slider_default(def: &ToolDef, ctx: &Ctx, key: &str) -> Option<f32> {
    let (temperature, tint) = as_shot(def, ctx);
    match key {
        "temperature" => Some(temperature),
        "tint" => Some(tint),
        _ => None,
    }
}
