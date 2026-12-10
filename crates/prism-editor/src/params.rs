use super::*;

#[derive(Clone, Debug, PartialEq)]
pub(crate) enum Seg {
    Key(String),
    Index(usize),
    Comp(usize),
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
    if quality != Quality::Interactive && is_scale_reset_under_constrain(params, schema) {
        apply(params, "geometry.constrain", ParamValue::Bool(true));
    } else if is_first_guide_added(before, params, schema) {
        for key in MANUAL_CORRECTIONS_FIRST_GUIDE_ZEROES {
            apply(params, key, ParamValue::Float(0.0));
        }
    }
}

const MANUAL_CORRECTIONS_FIRST_GUIDE_ZEROES: [&str; 3] = [
    "geometry.vertical",
    "geometry.horizontal",
    "geometry.rotate",
];

fn is_scale_reset_under_constrain(params: &Params, schema: &ParamPath) -> bool {
    schema.is("geometry.scale")
        && params.get_at_as::<f32>("geometry.scale") == Some(100.0)
        && prism_tools::geometry_constrain(params)
}

fn is_first_guide_added(before: &Params, params: &Params, schema: &ParamPath) -> bool {
    let has_guides = |p: &Params| matches!(p.get_at("geometry.guides"), Some(ParamValue::List(l)) if !l.is_empty());
    schema.is("geometry.guides") && !has_guides(before) && has_guides(params)
}

pub(crate) fn write_param(
    s: &mut State,
    id: InstanceId,
    path: &[Seg],
    quality: Quality,
    edit: impl FnOnce(&mut ParamValue),
) {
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
            return;
        }
        s.promote_pending(id);
        s.edit(quality, |rec| {
            rec.next_id = rec.next_id.max(inst.id.0 + 1);
            place.insert(rec, inst);
        });
        return;
    }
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
        return;
    }
    s.live_edit = (quality == Quality::Interactive).then_some(id);
    s.edit(quality, |rec| {
        if let Some(inst) = rec.find_mut(id) {
            inst.params = params;
        }
    });
}

pub(crate) fn set_param(s: &mut State, id: InstanceId, path: &[Seg], x: f32, quality: Quality) {
    if let [Seg::Density] = path {
        return masks::set_density(s, id, x, quality);
    }
    let (_, comps) = split_path(path);
    let comps = comps.to_vec();
    write_param(s, id, path, quality, |v| set_at(v, &comps, x));
}

pub(crate) fn set_param_value(s: &mut State, id: InstanceId, path: &[Seg], new: ParamValue, quality: Quality) {
    debug_assert!(
        split_path(path).1.is_empty(),
        "set_param_value replaces whole leaves"
    );
    write_param(s, id, path, quality, |v| *v = new);
}

pub(crate) fn value_at<'a>(v: &'a ParamValue, path: &[Seg]) -> Option<&'a ParamValue> {
    match (v, path) {
        (_, []) => Some(v),
        (ParamValue::Struct(map), [Seg::Key(k), rest @ ..]) => value_at(map.get(k)?, rest),
        (ParamValue::List(items), [Seg::Index(i), rest @ ..]) => value_at(items.get(*i)?, rest),
        (_, [Seg::Comp(_), ..]) => Some(v),
        _ => None,
    }
}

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
        .and_then(|i| i.params.get_at_as::<bool>(&seg_path(path)))
        .unwrap_or(false)
}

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
