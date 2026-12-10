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
        .value(key)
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
    had_guides: bool,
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
    } else if schema.is("geometry.guides") && !had_guides && has_guides(params) {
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

pub(crate) fn has_guides(p: &Params) -> bool {
    matches!(p.get_at("geometry.guides"), Some(ParamValue::List(l)) if !l.is_empty())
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
    let Some(inst) = s.find_instance(id) else {
        return;
    };
    let Some(def) = eng.registry().tool(&inst.tool) else {
        return;
    };
    let Some(current) = inst.params.at(&schema) else {
        return;
    };
    let mut value = current.clone();
    edit(&mut value);
    let is_pending = s.pending.as_ref().is_some_and(|p| p.id == id);
    let unchanged = *current == value;
    if def.check_param(&schema, &value).is_err() || (unchanged && (is_pending || quality == Quality::Interactive)) {
        return;
    }
    let had_guides = has_guides(&inst.params);
    let place = is_pending.then(|| place(s));
    let ctx = if is_pending || def.callbacks.on_change.is_some() {
        let Some(ctx) = s.tool_ctx_cached(&eng, rec, inst, place) else {
            return;
        };
        Some(ctx)
    } else {
        None
    };
    let write_with_hooks = |params: &mut Params, ctx: &Ctx, value: ParamValue| {
        if def.apply_param(params, ctx, &schema, value).is_ok() {
            geometry_follow_ups(def, had_guides, params, ctx, &schema, quality);
            white_balance::settle(def, ctx, &schema, params);
        }
    };
    if let Some(place) = place {
        let Some(mut pending) = s.pending.take() else {
            return;
        };
        write_with_hooks(&mut pending.params, ctx.as_ref().expect("a pending instance always has a context"), value);
        s.promote_pending(id);
        s.edit(quality, |rec| place.insert(rec, pending));
        return;
    }
    s.live_edit = (quality == Quality::Interactive).then_some(id);
    s.edit(quality, |rec| match &ctx {
        Some(ctx) => {
            if let Some(inst) = rec.find_mut(id) {
                write_with_hooks(&mut inst.params, ctx, value);
            }
        }
        None => {
            let _ = eng.set_param(rec, id, &schema, value);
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
        .value(key)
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
    format!("p{}-{}", id.number(), p.join("."))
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
    let mut ids = Vec::new();
    walk_entries(&rec.stack, |n, _| {
        if let Node::Instance(i, Role::Tool) = n
            && i.enabled
            && i.tool.0 == "builtin.geometry"
            && prism_tools::geometry_constrain(&i.params)
        {
            ids.push(i.id);
        }
        ControlFlow::<()>::Continue(())
    });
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
        let Some(def) = rec.find(id).and_then(|i| eng.registry().tool(&i.tool)) else {
            continue;
        };
        let write = |i: &mut Instance, path: &str, v: ParamValue| {
            let _ = def.params.write_result(&mut i.params, &ParamPath::parse(path), v);
        };
        if let Ok(ctx) = eng.tool_ctx(rec, id)
            && let Some(i) = rec.find_mut(id)
            && !prism_tools::geometry_can_constrain(&i.params, &ctx)
        {
            write(i, "geometry.constrain", ParamValue::Bool(false));
            continue;
        }
        let refit = rec
            .find(id)
            .and_then(|i| i.params.get_at_as::<f32>("geometry.scale"));
        if let (Some(scale), Some(refit)) = (manual, refit)
            && refit < scale
            && let Some(i) = rec.find_mut(id)
        {
            write(i, "geometry.scale", ParamValue::Float(scale));
            write(i, "geometry.scale_manual", ParamValue::Bool(true));
        }
    }
}
