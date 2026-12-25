use super::*;
use crate::haptics::{Feel, drag_passes_a_landmark, share_passes_a_landmark};
use prism_core::tool::Caller;

#[derive(Clone, Debug, PartialEq)]
pub(crate) enum Field {
    Param {
        path: ParamPath,
        comp: Option<usize>,
    },
    Density,
    Amount,
    SaturationOfEveryTone(Vec<ParamPath>),
}

impl Field {
    pub(crate) fn param(path: ParamPath) -> Self {
        Self::Param { path, comp: None }
    }

    pub(crate) fn comp(self, comp: usize) -> Self {
        match self {
            Self::Param { path, comp: None } => Self::Param {
                path,
                comp: Some(comp),
            },
            other => panic!("only a whole param value has components, not {other}"),
        }
    }

    pub(crate) fn path(&self) -> Option<&ParamPath> {
        match self {
            Self::Param { path, .. } => Some(path),
            Self::Density | Self::Amount | Self::SaturationOfEveryTone(_) => None,
        }
    }

    pub(crate) fn component(&self) -> Option<usize> {
        match self {
            Self::Param { comp, .. } => *comp,
            Self::Density | Self::Amount | Self::SaturationOfEveryTone(_) => None,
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
            Self::Param {
                path,
                comp: Some(c),
            } => write!(f, "{path}.{c}"),
            Self::Density => f.write_str("#density"),
            Self::Amount => f.write_str("#amount"),
            Self::SaturationOfEveryTone(_) => f.write_str("#saturation"),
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
        (V::HueZones(z), Some(0)) => z.angle = x.rem_euclid(360.0),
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
        (V::HueZones(z), Some(0)) => Some(z.angle),
        (V::Wheel(w), Some(c)) => [w.hue, w.sat, w.lum].get(c).copied(),
        (V::Color(c), Some(i)) => c.get(i).copied(),
        (V::Point(p), Some(c)) => [p.x, p.y].get(c).copied(),
        (V::Rect(r), Some(c)) => [r.min.x, r.min.y, r.max.x, r.max.y].get(c).copied(),
        (V::Matrix3(m), Some(i)) => m.0.get(i / 3)?.get(i % 3).map(|&x| x as f32),
        _ => None,
    }
}

pub(crate) fn current_scalar(s: &State, id: InstanceId, field: impl Into<Field>) -> Option<f32> {
    match &field.into() {
        Field::Param { path, comp } => s.shown_value(id, path).and_then(|v| scalar_at(&v, *comp)),
        Field::Density => masks::layer(s.session.doc.rec()?, id).map(|(_, l)| l.density),
        Field::Amount => crate::presets::amount(s, id),
        Field::SaturationOfEveryTone(tones) => widgets::saturation_of_every_tone(s, id, tones),
    }
}

pub(crate) fn write_param(
    s: &mut State,
    id: InstanceId,
    schema: &ParamPath,
    progress: Progress,
    edit: impl FnOnce(&mut ParamValue),
) {
    commit_pending_guides(s);
    let (Some(eng), Some(inst)) = (s.engine.cloned(), s.find_instance(id)) else {
        return;
    };
    let Some(def) = eng.registry().tool(inst.tool()) else {
        return;
    };
    let Some(current) = inst.params().at(schema) else {
        return;
    };
    let mut value = current.clone();
    edit(&mut value);
    let is_pending = s.session.doc.is_pending(id);
    let unchanged = *current == value;
    if def.check_param(schema, &value).is_err()
        || (unchanged && (is_pending || progress == Progress::GestureStep))
    {
        return;
    }
    choose(s, id, vec![(schema.clone(), value)], progress);
}

pub(crate) fn writes_that_change(
    s: &State,
    id: InstanceId,
    writes: prism_core::params::ParamWrites,
) -> Vec<(ParamPath, ParamValue)> {
    (writes.into_iter())
        .filter(|(path, value)| current_value(s, id, path) != Some(value))
        .collect()
}

pub(crate) fn choose(
    s: &mut State,
    id: InstanceId,
    choices: Vec<(ParamPath, ParamValue)>,
    progress: Progress,
) {
    choose_with_blobs(s, id, choices, Vec::new(), progress);
}

pub(crate) fn choose_with_blobs(
    s: &mut State,
    id: InstanceId,
    choices: Vec<(ParamPath, ParamValue)>,
    blobs: Vec<prism_core::tool::Blob>,
    progress: Progress,
) {
    commit_pending_guides(s);
    let (Some(eng), Some(_)) = (s.engine.cloned(), s.session.doc.rec()) else {
        return;
    };
    let Some(inst) = s.find_instance(id) else {
        return;
    };
    let Some(def) = eng.registry().tool(inst.tool()) else {
        return;
    };
    let ctx = match def.callbacks.defines(Hook::OnChange) {
        true => s.tool_ctx_cached(inst),
        false => None,
    };
    let passes_a_landmark = progress != Progress::Completed
        && choices.iter().any(|(path, after)| {
            (def.params.kind_at(path).zip(inst.params().at(path)))
                .is_some_and(|(kind, before)| drag_passes_a_landmark(kind, before, after))
        });
    if passes_a_landmark {
        s.feel(Feel::Landmark);
    }
    crate::desktop::tool_list::follow_an_edit_of(s, id);
    if s.session.doc.is_pending(id) {
        let committed = s.commit_pending(id, Change::recorded(progress), blobs, |pending| {
            pending.change_params(def, |params| {
                apply_choices(def, params, &choices, ctx.as_ref())
            })
        });
        if let Some(Err(refused)) = committed {
            report_refused_choice(s, def, &refused, progress);
        }
        return;
    }
    let mut chosen = Ok(());
    s.apply_to_instance(id, progress, |rec| {
        for blob in blobs {
            rec.put_blob(blob);
        }
        if let Some(inst) = rec.find_mut(id) {
            chosen = inst.change_params(def, |params| {
                apply_choices(def, params, &choices, ctx.as_ref())
            });
        }
    });
    if let Err(refused) = chosen {
        report_refused_choice(s, def, &refused, progress);
    }
}

fn commit_pending_guides(s: &mut State) {
    if let Some(p) = s.session.guides.edits.take_pending() {
        pending_guides::apply(s, p.instance, &p.guides);
    }
}

#[derive(Debug)]
pub(crate) enum ChoiceRefused {
    UnknownInstance(InstanceId),
    UnknownTool(ToolId),
    NoContext,
    Param(ParamError),
    PutBack(prism_core::edit::PutBackRefused),
}

impl std::fmt::Display for ChoiceRefused {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::UnknownInstance(id) => write!(f, "no instance {}", id.number()),
            Self::UnknownTool(tool) => write!(f, "the tool `{tool}` is not installed"),
            Self::NoContext => f.write_str("the tool's on_change has no context to run in"),
            Self::Param(e) => e.fmt(f),
            Self::PutBack(e) => e.fmt(f),
        }
    }
}

impl From<ParamError> for ChoiceRefused {
    fn from(e: ParamError) -> Self {
        Self::Param(e)
    }
}

pub(crate) fn apply_choices(
    def: &ToolDef,
    params: &mut Params,
    choices: &[(ParamPath, ParamValue)],
    ctx_for_on_change: Option<&Ctx>,
) -> Result<(), ChoiceRefused> {
    if def.callbacks.defines(Hook::OnChange) && ctx_for_on_change.is_none() {
        return Err(ChoiceRefused::NoContext);
    }
    let mut chosen = params.clone();
    for (path, value) in choices {
        def.apply_param_with(Caller::Gesture, &mut chosen, path, value.clone(), || {
            ctx_for_on_change
                .cloned()
                .expect("checked above: a tool with on_change has its context")
        })?;
    }
    *params = chosen;
    Ok(())
}

pub(crate) fn choose_in_record(
    eng: &Engine,
    rec: &mut RecordEdit<'_>,
    id: InstanceId,
    path: &ParamPath,
    value: ParamValue,
) -> Result<(), ChoiceRefused> {
    let inst = rec.find(id).ok_or(ChoiceRefused::UnknownInstance(id))?;
    let def = eng
        .registry()
        .tool(inst.tool())
        .ok_or_else(|| ChoiceRefused::UnknownTool(inst.tool().clone()))?;
    let ctx = match def.callbacks.defines(Hook::OnChange) {
        true => Some(
            eng.tool_ctx(Caller::Gesture, rec, id)
                .map_err(|_| ChoiceRefused::NoContext)?,
        ),
        false => None,
    };
    let inst = rec.find_mut(id).expect("found above");
    inst.change_params(def, |params| {
        apply_choices(def, params, &[(path.clone(), value)], ctx.as_ref())
    })
}

pub(crate) fn report_refusal_of(
    s: &mut State,
    id: InstanceId,
    chosen: Result<(), ChoiceRefused>,
    progress: Progress,
) {
    let Err(refused) = chosen else { return };
    let tool = (s.engine.cloned())
        .zip(s.find_instance(id))
        .and_then(|(eng, inst)| eng.registry().tool(inst.tool()).cloned());
    let message = match tool {
        Some(def) => refused_choice_message(&def, &refused),
        None => refused.to_string(),
    };
    report_refused(s, message, progress);
}

pub(crate) fn report_refused_choice(
    s: &mut State,
    tool: &ToolDef,
    refused: &ChoiceRefused,
    progress: Progress,
) {
    report_refused(s, refused_choice_message(tool, refused), progress);
}

fn refused_choice_message(tool: &ToolDef, refused: &ChoiceRefused) -> String {
    format!("{}: {refused}", tool.name)
}

fn report_refused(s: &mut State, message: String, progress: Progress) {
    match progress {
        Progress::Completed => s.toast_what_happened(message, ToastKind::Error),
        Progress::GestureStep | Progress::GestureStepDrawnByAnOverlay => {
            s.toast_what_happened_unless_shown(message, ToastKind::Error)
        }
    }
}

pub(crate) fn set_param(
    s: &mut State,
    id: InstanceId,
    field: impl Into<Field>,
    x: f32,
    progress: Progress,
) {
    let field = field.into();
    if matches!(field, Field::Density | Field::Amount)
        && progress != Progress::Completed
        && current_scalar(s, id, field.clone()).is_some_and(|now| share_passes_a_landmark(now, x))
    {
        s.feel(Feel::Landmark);
    }
    match field {
        Field::Param { path, comp } => write_param(s, id, &path, progress, |v| set_at(v, comp, x)),
        Field::Density => masks::set_density(s, id, x, progress),
        Field::Amount => crate::presets::set_amount(s, id, x, progress),
        Field::SaturationOfEveryTone(tones) => {
            widgets::set_saturation_of_every_tone(s, id, &tones, x, progress)
        }
    }
}

pub(crate) fn set_param_value(
    s: &mut State,
    id: InstanceId,
    path: &ParamPath,
    new: ParamValue,
    progress: Progress,
) {
    write_param(s, id, path, progress, |v| *v = new);
}

pub(crate) fn current_value<'a>(
    s: &'a State,
    id: InstanceId,
    path: &ParamPath,
) -> Option<&'a ParamValue> {
    if let Some(v) = crate::crop_frame::draft_value(s, id, path) {
        return Some(v);
    }
    s.find_instance(id)?.params().at(path)
}

pub(crate) fn param_key(id: InstanceId, path: &impl std::fmt::Display) -> String {
    format!("p{}-{path}", id.number())
}

pub(crate) fn current_bool(s: &State, id: InstanceId, path: &ParamPath) -> bool {
    s.find_instance(id)
        .and_then(|i| i.params().at_as::<bool>(path))
        .unwrap_or(false)
}
