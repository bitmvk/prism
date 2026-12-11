use super::*;

#[derive(Clone, Debug, PartialEq)]
pub(crate) enum Field {
    Param { path: ParamPath, comp: Option<usize> },
    Density,
}

impl Field {
    pub(crate) fn param(path: ParamPath) -> Self {
        Self::Param { path, comp: None }
    }

    pub(crate) fn comp(self, comp: usize) -> Self {
        match self {
            Self::Param { path, comp: None } => Self::Param { path, comp: Some(comp) },
            other => panic!("only a whole param value has components, not {other}"),
        }
    }

    pub(crate) fn path(&self) -> Option<&ParamPath> {
        match self {
            Self::Param { path, .. } => Some(path),
            Self::Density => None,
        }
    }

    pub(crate) fn component(&self) -> Option<usize> {
        match self {
            Self::Param { comp, .. } => *comp,
            Self::Density => None,
        }
    }
}

impl From<&Field> for Field {
    fn from(field: &Field) -> Self {
        field.clone()
    }
}

impl From<&ParamPath> for Field {
    fn from(path: &ParamPath) -> Self {
        Self::param(path.clone())
    }
}

impl std::fmt::Display for Field {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Param { path, comp: None } => write!(f, "{path}"),
            Self::Param { path, comp: Some(c) } => write!(f, "{path}.{c}"),
            Self::Density => f.write_str("#density"),
        }
    }
}

pub(crate) fn child(parent: Option<&ParamPath>, key: &str) -> ParamPath {
    match parent {
        Some(p) => p.clone().field(key),
        None => ParamPath::key(key),
    }
}

pub(crate) fn set_at(v: &mut ParamValue, comp: Option<usize>, x: f32) {
    use ParamValue as V;
    match (v, comp) {
        (V::Float(f), None) => *f = x,
        (V::Int(i), None) => *i = x.round() as i32,
        (V::Bool(b), None) => *b = x > 0.5,
        (V::Range(r), Some(c)) => *[&mut r.lo, &mut r.hi, &mut r.feather][c] = x,
        (V::Wheel(w), Some(0)) => w.hue = x.rem_euclid(360.0),
        (V::Wheel(w), Some(c)) => *[&mut w.hue, &mut w.sat, &mut w.lum][c] = x,
        (V::Color(c), Some(i)) => c[i] = x,
        (V::Point(p), Some(c)) => *[&mut p.x, &mut p.y][c] = x,
        (V::Rect(r), Some(c)) => *[&mut r.min.x, &mut r.min.y, &mut r.max.x, &mut r.max.y][c] = x,
        (V::Matrix3(m), Some(i)) => m.0[i / 3][i % 3] = x as f64,
        _ => {}
    }
}

pub(crate) fn scalar_at(v: &ParamValue, comp: Option<usize>) -> Option<f32> {
    use ParamValue as V;
    match (v, comp) {
        (V::Float(f), None) => Some(*f),
        (V::Int(i), None) => Some(*i as f32),
        (V::Bool(b), None) => Some(if *b { 1.0 } else { 0.0 }),
        (V::Range(r), Some(c)) => [r.lo, r.hi, r.feather].get(c).copied(),
        (V::Wheel(w), Some(c)) => [w.hue, w.sat, w.lum].get(c).copied(),
        (V::Color(c), Some(i)) => c.get(i).copied(),
        (V::Point(p), Some(c)) => [p.x, p.y].get(c).copied(),
        (V::Rect(r), Some(c)) => [r.min.x, r.min.y, r.max.x, r.max.y].get(c).copied(),
        (V::Matrix3(m), Some(i)) => m.0.get(i / 3)?.get(i % 3).map(|&x| x as f32),
        _ => None,
    }
}

pub(crate) fn current_scalar(s: &State, id: InstanceId, field: impl Into<Field>) -> Option<f32> {
    let Field::Param { path, comp } = &field.into() else {
        return masks::layer(s.rec.as_ref()?, id).map(|(_, l)| l.density);
    };
    s.shown_params(id)?.at(path).and_then(|v| scalar_at(v, *comp))
}

fn geometry_follow_ups(
    def: &ToolDef,
    had_guides: bool,
    params: &mut Params,
    ctx: &Ctx,
    schema: &ParamPath,
    quality: Quality,
) {
    let Some(geometry) = BuiltinGeometry::of(def) else {
        return;
    };
    let apply = |params: &mut Params, path: &ParamPath, v: ParamValue| {
        let _ = def.apply_param(params, ctx, path, v);
    };
    if quality != Quality::Interactive && is_scale_reset_under_constrain(geometry, params, schema) {
        apply(params, param_path!("geometry.constrain"), ParamValue::Bool(true));
    } else if schema == param_path!("geometry.guides") && !had_guides && has_guides(params) {
        for key in manual_corrections_first_guide_zeroes() {
            apply(params, key, ParamValue::Float(0.0));
        }
    }
}

fn manual_corrections_first_guide_zeroes() -> [&'static ParamPath; 3] {
    [
        param_path!("geometry.vertical"),
        param_path!("geometry.horizontal"),
        param_path!("geometry.rotate"),
    ]
}

fn is_scale_reset_under_constrain(geometry: BuiltinGeometry<'_>, params: &Params, schema: &ParamPath) -> bool {
    schema == param_path!("geometry.scale")
        && params.at_as::<f32>(param_path!("geometry.scale")) == Some(100.0)
        && geometry.constrain(params)
}

pub(crate) fn has_guides(p: &Params) -> bool {
    matches!(p.at(param_path!("geometry.guides")), Some(ParamValue::List(l)) if !l.is_empty())
}

pub(crate) fn write_param(
    s: &mut State,
    id: InstanceId,
    schema: &ParamPath,
    quality: Quality,
    edit: impl FnOnce(&mut ParamValue),
) {
    if let Some(p) = s.guides_pending.take() {
        pending_guides::apply(s, p.instance, &p.guides);
    }
    let schema = schema.clone();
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
    let is_pending = s.pending.as_ref().is_some_and(|p| p.id() == id);
    let unchanged = *current == value;
    if def.check_param(&schema, &value).is_err() || (unchanged && (is_pending || quality == Quality::Interactive)) {
        return;
    }
    let place = is_pending.then(|| place(s));
    let ctx = match def.callbacks.defines(Hook::OnChange) {
        true => s.tool_ctx_cached(&eng, rec, inst, place),
        false => None,
    };
    if let Some(place) = place {
        let Some(mut pending) = s.pending.take() else {
            return;
        };
        if let Err(refused) = apply_choice(def, &mut pending.params, &schema, value, quality, ctx.as_ref()) {
            s.pending = Some(pending);
            return report_refused_choice(s, def, &refused);
        }
        s.promote_pending(id);
        s.edit(quality, |rec| place.insert(rec, pending));
        return;
    }
    s.live_edit = (quality == Quality::Interactive).then_some(id);
    let mut chosen = Ok(());
    s.edit(quality, |rec| {
        if let Some(inst) = rec.find_mut(id) {
            chosen = apply_choice(def, &mut inst.params, &schema, value, quality, ctx.as_ref());
        }
    });
    if let Err(refused) = chosen {
        report_refused_choice(s, def, &refused);
    }
}

#[derive(Debug)]
pub(crate) enum ChoiceRefused {
    UnknownInstance(InstanceId),
    UnknownTool(ToolId),
    NoContext,
    Param(ParamError),
}

impl std::fmt::Display for ChoiceRefused {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::UnknownInstance(id) => write!(f, "no instance {}", id.number()),
            Self::UnknownTool(tool) => write!(f, "the tool `{tool}` is not installed"),
            Self::NoContext => f.write_str("the tool's on_change has no context to run in"),
            Self::Param(e) => e.fmt(f),
        }
    }
}

impl From<ParamError> for ChoiceRefused {
    fn from(e: ParamError) -> Self {
        Self::Param(e)
    }
}

pub(crate) fn apply_choice(
    def: &ToolDef,
    params: &mut Params,
    path: &ParamPath,
    value: ParamValue,
    quality: Quality,
    ctx_for_on_change: Option<&Ctx>,
) -> Result<(), ChoiceRefused> {
    if def.callbacks.defines(Hook::OnChange) && ctx_for_on_change.is_none() {
        return Err(ChoiceRefused::NoContext);
    }
    let had_guides = has_guides(params);
    def.apply_param_with(params, path, value, || {
        ctx_for_on_change.cloned().expect("checked above: a tool with on_change has its context")
    })?;
    if let Some(ctx) = ctx_for_on_change {
        geometry_follow_ups(def, had_guides, params, ctx, path, quality);
        white_balance::settle(def, ctx, path, params);
    }
    Ok(())
}

pub(crate) fn choose_in_record(
    eng: &Engine,
    rec: &mut EditRecord,
    id: InstanceId,
    path: &ParamPath,
    value: ParamValue,
    quality: Quality,
) -> Result<(), ChoiceRefused> {
    let inst = rec.find(id).ok_or(ChoiceRefused::UnknownInstance(id))?;
    let def = eng.registry().tool(&inst.tool).ok_or_else(|| ChoiceRefused::UnknownTool(inst.tool.clone()))?;
    let ctx = match def.callbacks.defines(Hook::OnChange) {
        true => Some(eng.tool_ctx(rec, id).map_err(|_| ChoiceRefused::NoContext)?),
        false => None,
    };
    let inst = rec.find_mut(id).expect("found above");
    apply_choice(def, &mut inst.params, path, value, quality, ctx.as_ref())
}

pub(crate) fn report_refusal_of(s: &mut State, id: InstanceId, chosen: Result<(), ChoiceRefused>) {
    let Err(refused) = chosen else { return };
    let tool = (s.engine.clone()).zip(s.find_instance(id)).and_then(|(eng, inst)| eng.registry().tool(&inst.tool).cloned());
    match tool {
        Some(def) => report_refused_choice(s, &def, &refused),
        None => s.show_toast(refused.to_string(), ToastKind::Error),
    }
}

pub(crate) fn report_refused_choice(s: &mut State, tool: &ToolDef, refused: &ChoiceRefused) {
    s.show_toast(format!("{}: {refused}", tool.name), ToastKind::Error);
}

pub(crate) fn set_param(s: &mut State, id: InstanceId, field: impl Into<Field>, x: f32, quality: Quality) {
    let Field::Param { path, comp } = field.into() else {
        return masks::set_density(s, id, x, quality);
    };
    write_param(s, id, &path, quality, |v| set_at(v, comp, x));
}

pub(crate) fn set_param_value(s: &mut State, id: InstanceId, path: &ParamPath, new: ParamValue, quality: Quality) {
    write_param(s, id, path, quality, |v| *v = new);
}

pub(crate) fn current_value<'a>(s: &'a State, id: InstanceId, path: &ParamPath) -> Option<&'a ParamValue> {
    if let Some(v) = crate::crop_frame::draft_value(s, id, path) {
        return Some(v);
    }
    s.find_instance(id)?.params.at(path)
}

pub(crate) fn param_key(id: InstanceId, path: &impl std::fmt::Display) -> String {
    format!("p{}-{path}", id.number())
}

pub(crate) fn current_bool(s: &State, id: InstanceId, path: &ParamPath) -> bool {
    s.find_instance(id)
        .and_then(|i| i.params.at_as::<bool>(path))
        .unwrap_or(false)
}

pub(crate) fn refit_constrained_geometry(eng: &Engine, rec: &mut EditRecord) {
    let Some(def) = eng.registry().tool(&ToolId::new(BuiltinGeometry::TOOL_ID)) else {
        return;
    };
    let Some(geometry) = BuiltinGeometry::of(def) else {
        return;
    };
    let mut ids = Vec::new();
    walk_entries(&rec.stack, |n, _| {
        if let Node::Instance(i, Role::Tool) = n
            && i.enabled
            && i.tool == def.id
            && geometry.constrain(&i.params)
        {
            ids.push(i.id());
        }
        ControlFlow::<()>::Continue(())
    });
    for id in ids {
        let manual = rec.find(id).and_then(|i| {
            i.params
                .at_as::<bool>(param_path!("geometry.scale_manual"))
                .filter(|m| *m)
                .and_then(|_| i.params.at_as::<f32>(param_path!("geometry.scale")))
        });
        let _ = eng.set_param(
            rec,
            id,
            param_path!("geometry.constrain"),
            ParamValue::Bool(true),
        );
        let write = |i: &mut Instance, path: &ParamPath, v: ParamValue| {
            let _ = def.params.write_computed_value(&mut i.params, path, v);
        };
        if let Ok(ctx) = eng.tool_ctx(rec, id)
            && let Some(i) = rec.find_mut(id)
            && !geometry.can_constrain(&i.params, &ctx)
        {
            write(i, param_path!("geometry.constrain"), ParamValue::Bool(false));
            continue;
        }
        let refit = rec
            .find(id)
            .and_then(|i| i.params.at_as::<f32>(param_path!("geometry.scale")));
        if let (Some(scale), Some(refit)) = (manual, refit)
            && refit < scale
            && let Some(i) = rec.find_mut(id)
        {
            write(i, param_path!("geometry.scale"), ParamValue::Float(scale));
            write(i, param_path!("geometry.scale_manual"), ParamValue::Bool(true));
        }
    }
}
