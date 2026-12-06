//! Writing parameters: [`Seg`] paths, `write_param` and its geometry follow-ups.

use super::*;

// ── schema-driven controls ──────────────────────────────────────────

/// Address of one number inside a (possibly nested) parameter value.
#[derive(Clone, Debug, PartialEq)]
pub(crate) enum Seg {
    Key(String),
    Index(usize),
    Comp(usize),
    /// The strength of the mask layer the instance is the source of: a number beside the
    /// instance's parameters, edited by the same controls.
    Density,
}

pub(crate) fn set_at(v: &mut ParamValue, path: &[Seg], x: f32) {
    use ParamValue as V;
    match (v, path) {
        (V::Float(f), []) => *f = x,
        (V::Int(i), []) => *i = x.round() as i32,
        (V::Bool(b), []) => *b = x > 0.5,
        (V::Enum(e), []) => *e = x.max(0.0) as usize,
        (V::Range(r), [Seg::Comp(c)]) => *[&mut r.lo, &mut r.hi, &mut r.feather][*c] = x,
        // A hue is an angle: 360° is stored as 0°, the default, not as a change.
        (V::Wheel(w), [Seg::Comp(0)]) => w.hue = x.rem_euclid(360.0),
        (V::Wheel(w), [Seg::Comp(c)]) => *[&mut w.hue, &mut w.sat, &mut w.lum][*c] = x,
        (V::Color(c), [Seg::Comp(i)]) => c[*i] = x,
        (V::Point(p), [Seg::Comp(c)]) => *[&mut p.x, &mut p.y][*c] = x,
        (V::Rect(r), [Seg::Comp(c)]) => {
            *[&mut r.min.x, &mut r.min.y, &mut r.max.x, &mut r.max.y][*c] = x
        }
        (V::Matrix3(m), [Seg::Comp(i)]) => m.0[*i / 3][*i % 3] = x as f64,
        (V::Struct(map), [Seg::Key(k), rest @ ..]) => {
            if let Some(v) = map.get_mut(k) {
                set_at(v, rest, x)
            }
        }
        (V::List(items), [Seg::Index(i), rest @ ..]) => {
            if let Some(v) = items.get_mut(*i) {
                set_at(v, rest, x)
            }
        }
        _ => {}
    }
}

/// Reads a scalar value addressed by `path` (mirroring [`set_at`]).
pub(crate) fn scalar_at(v: &ParamValue, path: &[Seg]) -> Option<f32> {
    use ParamValue as V;
    match (v, path) {
        (V::Float(f), []) => Some(*f),
        (V::Int(i), []) => Some(*i as f32),
        (V::Bool(b), []) => Some(if *b { 1.0 } else { 0.0 }),
        (V::Enum(e), []) => Some(*e as f32),
        (V::Range(r), [Seg::Comp(c)]) => [r.lo, r.hi, r.feather].get(*c).copied(),
        (V::Wheel(w), [Seg::Comp(c)]) => [w.hue, w.sat, w.lum].get(*c).copied(),
        (V::Color(c), [Seg::Comp(i)]) => c.get(*i).copied(),
        (V::Point(p), [Seg::Comp(c)]) => [p.x, p.y].get(*c).copied(),
        (V::Rect(r), [Seg::Comp(c)]) => [r.min.x, r.min.y, r.max.x, r.max.y].get(*c).copied(),
        (V::Matrix3(m), [Seg::Comp(i)]) => m.0.get(*i / 3)?.get(*i % 3).map(|&x| x as f32),
        (V::Struct(map), [Seg::Key(k), rest @ ..]) => scalar_at(map.get(k)?, rest),
        (V::List(items), [Seg::Index(i), rest @ ..]) => scalar_at(items.get(*i)?, rest),
        _ => None,
    }
}

pub(crate) fn current_scalar(s: &State, id: InstanceId, path: &[Seg]) -> Option<f32> {
    if let [Seg::Density] = path {
        return masks::layer(s.rec.as_ref()?, id).map(|(_, l)| l.density);
    }
    let [Seg::Key(key), rest @ ..] = path else {
        return None;
    };
    s.shown_params(id)?
        .0
        .get(key)
        .and_then(|v| scalar_at(v, rest))
}

/// The schema address of `path` (its key and index steps) and the component steps after it
/// (a wheel's hue, a rect's corner), which address a number inside that one value.
pub(crate) fn split_path(path: &[Seg]) -> (ParamPath, &[Seg]) {
    let n = path
        .iter()
        .position(|s| matches!(s, Seg::Comp(_)))
        .unwrap_or(path.len());
    let schema = path[..n]
        .iter()
        .filter_map(|s| match s {
            Seg::Key(k) => Some(PathSeg::Key(k.clone())),
            Seg::Index(i) | Seg::Comp(i) => Some(PathSeg::Index(*i)),
            Seg::Density => None,
        })
        .collect();
    (ParamPath(schema), &path[n..])
}

/// Geometry edits whose linked values the tool's `on_change` cannot write, applied to the
/// same params so they land in the same edit (one undo step):
/// - A Scale reset to 100 (double-tap; a drag through 100 is not a reset) must refit at
///   once under Constrain crop, but `on_change` cannot rewrite the changed value.
///   Re-running the Constrain switch (still on) lets it write the fit.
/// - The first guide (list empty → non-empty) zeroes manual Vertical, Horizontal and Rotate
///   (Straighten follows Rotate), Lightroom-style. `on_change` cannot see the previous list.
///   Clearing guides does not restore them; Undo does.
///
/// Constrain crop is never turned on here: it follows its switch alone.
pub(crate) fn geometry_follow_ups(
    def: &ToolDef,
    before: &Params,
    params: &mut Params,
    ctx: &Ctx,
    schema: &ParamPath,
    quality: Quality,
) {
    if def.id.0 != "builtin.geometry" {
        return;
    }
    let apply = |params: &mut Params, path: &str, v: ParamValue| {
        let _ = def.apply_param(params, ctx, &ParamPath::parse(path), v);
    };
    let has_guides = |p: &Params| matches!(p.get_at("geometry.guides"), Some(ParamValue::List(l)) if !l.is_empty());
    if quality != Quality::Interactive
        && schema.is("geometry.scale")
        && params.get_at_as::<f32>("geometry.scale") == Some(100.0)
        && prism_tools::geometry_constrain(params)
    {
        apply(params, "geometry.constrain", ParamValue::Bool(true));
    } else if schema.is("geometry.guides") && !has_guides(before) && has_guides(params) {
        for key in [
            "geometry.vertical",
            "geometry.horizontal",
            "geometry.rotate",
        ] {
            apply(params, key, ParamValue::Float(0.0));
        }
    }
}

/// The one way the app changes a tool value: `edit` gets a copy of the value at `path`'s
/// schema address, and the result is written through the core, which validates it and runs
/// the tool's `on_change` once (so linked values, like Straighten and Geometry › Rotate,
/// follow). A committed instance goes through [`Engine::set_param`]; the pending tool (not
/// in the stack yet) through [`ToolDef::apply_param`], and it is promoted into its place
/// ([`Place::insert`]) only when that really changes its params. A refused value
/// changes nothing.
pub(crate) fn write_param(
    s: &mut State,
    id: InstanceId,
    path: &[Seg],
    quality: Quality,
    edit: impl FnOnce(&mut ParamValue),
) {
    // Unapplied guides stay the newest change: another value change (in the Guided panel,
    // Constrain crop) applies them first, as their own undo step ([`pending_guides`]).
    // Applying takes them before it writes, so this does not recurse.
    if let Some(p) = s.guides_pending.take() {
        pending_guides::apply(s, p.instance, &p.guides);
    }
    let (schema, _) = split_path(path);
    let (Some(eng), Some(rec)) = (s.engine.clone(), s.rec.as_ref()) else {
        return;
    };
    let Some(mut value) = s
        .find_instance(id)
        .and_then(|i| i.params.get_at(&schema.to_string()))
        .cloned()
    else {
        return;
    };
    edit(&mut value);
    if let Some(pending) = s.pending.as_ref().filter(|p| p.id == id) {
        let Some(def) = eng.registry().tool(&pending.tool) else {
            return;
        };
        let place = place(s);
        let Some(ctx) = s.tool_ctx_cached(&eng, rec, pending, Some(place)) else {
            return;
        };
        let mut inst = pending.clone();
        if def
            .apply_param(&mut inst.params, &ctx, &schema, value)
            .is_err()
        {
            return;
        }
        geometry_follow_ups(
            def,
            &pending.params,
            &mut inst.params,
            &ctx,
            &schema,
            quality,
        );
        white_balance::settle(def, &ctx, &schema, &mut inst.params);
        if inst.params == pending.params {
            // Not a real change (double-tapping a default control): stay pending.
            return;
        }
        s.promote_pending(id);
        s.edit(quality, |rec| {
            rec.next_id = rec.next_id.max(inst.id.0 + 1);
            place.insert(rec, inst);
        });
        return;
    }
    // Validate and apply on a copy first: a refused value must not clear the warning, bump
    // the edit revision, or start a render. Reuse the cached input Ctx (which only depends on
    // stack entries before `id`) so continuous geometry drags avoid re-planning on the UI thread.
    let Some(inst) = rec.find(id) else {
        return;
    };
    let Some(def) = eng.registry().tool(&inst.tool) else {
        return;
    };
    let mut params = inst.params.clone();
    if def.callbacks.on_change.is_some() {
        let Some(ctx) = s.tool_ctx_cached(&eng, rec, inst, None) else {
            return;
        };
        if def.apply_param(&mut params, &ctx, &schema, value).is_err() {
            return;
        }
        geometry_follow_ups(def, &inst.params, &mut params, &ctx, &schema, quality);
        white_balance::settle(def, &ctx, &schema, &mut params);
    } else {
        let mut next = rec.clone();
        if eng.set_param(&mut next, id, &schema, value).is_err() {
            return;
        }
        params = match next.find(id) {
            Some(i) => i.params.clone(),
            None => return,
        };
    }
    if quality == Quality::Interactive && params == inst.params {
        // Clamped or snapped to the exact current value during a drag: skip redundant render.
        return;
    }
    // Even an unchanged Final value re-renders: a gesture's release asks for the Final frame.
    s.live_edit = (quality == Quality::Interactive).then_some(id);
    s.edit(quality, |rec| {
        if let Some(inst) = rec.find_mut(id) {
            inst.params = params;
        }
    });
}

/// Sets one number: a scalar parameter, or a component of a Range, Wheel, Point, Rect…
pub(crate) fn set_param(s: &mut State, id: InstanceId, path: &[Seg], x: f32, quality: Quality) {
    if let [Seg::Density] = path {
        return masks::set_density(s, id, x, quality);
    }
    let (_, comps) = split_path(path);
    let comps = comps.to_vec();
    write_param(s, id, path, quality, |v| set_at(v, &comps, x));
}

/// Replaces the value at `path` (a whole Wheel, Curve, Point…) in one edit, so a drag
/// re-renders once rather than once per component. `path` names a whole leaf; components
/// inside a leaf are written by [`set_param`].
pub(crate) fn set_param_value(s: &mut State, id: InstanceId, path: &[Seg], new: ParamValue, quality: Quality) {
    debug_assert!(
        split_path(path).1.is_empty(),
        "set_param_value replaces whole leaves"
    );
    write_param(s, id, path, quality, |v| *v = new);
}

/// Borrows the value at `path` (struct fields and list items; component segments keep the
/// containing value).
pub(crate) fn value_at<'a>(v: &'a ParamValue, path: &[Seg]) -> Option<&'a ParamValue> {
    match (v, path) {
        (_, []) => Some(v),
        (ParamValue::Struct(map), [Seg::Key(k), rest @ ..]) => value_at(map.get(k)?, rest),
        (ParamValue::List(items), [Seg::Index(i), rest @ ..]) => value_at(items.get(*i)?, rest),
        // A component is addressed inside a leaf value; the caller keeps the leaf.
        (_, [Seg::Comp(_), ..]) => Some(v),
        _ => None,
    }
}

/// The value at `path` of instance `id` as shown: a running crop gesture's draft box
/// ([`State::crop_draft`]) for its crop rect, the stored value otherwise.
pub(crate) fn current_value<'a>(s: &'a State, id: InstanceId, path: &[Seg]) -> Option<&'a ParamValue> {
    if let Some(v) = crate::crop_frame::draft_value(s, id, path) {
        return Some(v);
    }
    let [Seg::Key(key), rest @ ..] = path else {
        return None;
    };
    s.find_instance(id)?
        .params
        .0
        .get(key)
        .and_then(|v| value_at(v, rest))
}

/// The element key of one parameter path, unique per instance.
pub(crate) fn param_key(id: InstanceId, path: &[Seg]) -> String {
    let p: Vec<String> = path
        .iter()
        .map(|s| match s {
            Seg::Key(k) => k.clone(),
            Seg::Index(i) | Seg::Comp(i) => i.to_string(),
            Seg::Density => "#density".into(),
        })
        .collect();
    format!("p{}-{}", id.0, p.join("."))
}

/// A `[Seg]` path as the dotted string `Params::get_at` walks (`"bands.0.enabled"`).
pub(crate) fn seg_path(path: &[Seg]) -> String {
    path.iter()
        .map(|s| match s {
            Seg::Key(k) => k.clone(),
            Seg::Index(i) | Seg::Comp(i) => i.to_string(),
            Seg::Density => "#density".into(),
        })
        .collect::<Vec<_>>()
        .join(".")
}

pub(crate) fn current_bool(s: &State, id: InstanceId, path: &[Seg]) -> bool {
    s.find_instance(id)
        // Nested lookup: a Bool inside a Struct or List toggles both ways.
        .and_then(|i| i.params.get_at_as::<bool>(&seg_path(path)))
        .unwrap_or(false)
}

/// Re-runs the Constrain switch (still on) of every constrained Geometry instance (top level
/// or inside a masked group), so its `on_change` fits Scale to the current corrected frame
/// (see `geometry_follow_ups`). An automatic Scale follows the fit both ways; a Scale the user
/// set by hand (`scale_manual`) is only ever raised, since a Scale above the fit still
/// covers the crop.
pub(crate) fn refit_constrained_geometry(eng: &Engine, rec: &mut EditRecord) {
    fn walk(entries: &[StackEntry], out: &mut Vec<InstanceId>) {
        for e in entries {
            match e {
                StackEntry::Tool(i)
                    if i.enabled
                        && i.tool.0 == "builtin.geometry"
                        && prism_tools::geometry_constrain(&i.params) =>
                {
                    out.push(i.id);
                }
                StackEntry::Tool(_) => {}
                StackEntry::Masked(ms) => walk(&ms.entries, out),
            }
        }
    }
    let mut ids = Vec::new();
    walk(&rec.stack, &mut ids);
    for id in ids {
        let manual = rec.find(id).and_then(|i| {
            i.params
                .get_at_as::<bool>("geometry.scale_manual")
                .filter(|m| *m)
                .and_then(|_| i.params.get_at_as::<f32>("geometry.scale"))
        });
        let _ = eng.set_param(
            rec,
            id,
            &ParamPath::parse("geometry.constrain"),
            ParamValue::Bool(true),
        );
        // Even 400 % cannot cover the crop: Constrain goes off rather than lie (the switch
        // itself cannot write its own value).
        if let Ok(ctx) = eng.tool_ctx(rec, id)
            && let Some(i) = rec.find_mut(id)
            && !prism_tools::geometry_can_constrain(&i.params, &ctx)
            && let Some(ParamValue::Struct(g)) = i.params.0.get_mut("geometry")
        {
            g.insert("constrain".into(), ParamValue::Bool(false));
            continue;
        }
        let refit = rec
            .find(id)
            .and_then(|i| i.params.get_at_as::<f32>("geometry.scale"));
        if let (Some(scale), Some(refit)) = (manual, refit)
            && refit < scale
            && let Some(ParamValue::Struct(g)) = rec
                .find_mut(id)
                .and_then(|i| i.params.0.get_mut("geometry"))
        {
            g.insert("scale".into(), ParamValue::Float(scale));
            g.insert("scale_manual".into(), ParamValue::Bool(true));
        }
    }
}
