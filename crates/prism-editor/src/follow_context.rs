use std::collections::{HashMap, HashSet};
use std::ops::ControlFlow;
use std::sync::Arc;

use prism_core::edit::{EditRecord, InstanceId, Node, RecordEdit, Role, StackEntry, walk_entries};
use prism_core::tool::{Caller, Ctx, Hook, HookFailure, HookOutcome, ToolId};
use prism_core::{Engine, Params};

pub(crate) enum ContextsSeen {
    Unknown,
    BeforeTheHostChanged(HashMap<InstanceId, (Params, Ctx)>),
    BeforeTheRecordChanged(Arc<EditRecord>),
    DuringAGesture {
        start: Arc<EditRecord>,
        this_step: ParamsOfFollowingTools,
        followed: HashSet<InstanceId>,
    },
}

pub(crate) struct ParamsOfFollowingTools(HashMap<InstanceId, Params>);

impl ParamsOfFollowingTools {
    fn of(eng: &Engine, rec: &EditRecord) -> Self {
        Self(following_tools(eng, rec).into_iter().filter_map(|id| Some((id, rec.find(id)?.params.clone()))).collect())
    }
}

struct FollowFrom {
    params: Params,
    ctx_before: Option<Ctx>,
}

impl ContextsSeen {
    pub(crate) fn before_the_host_changes(eng: &Engine, caller: Caller, rec: &EditRecord) -> Self {
        let seen = following_tools(eng, rec)
            .into_iter()
            .filter_map(|id| {
                let ctx = eng.tool_ctx(caller, rec, id).ok()?;
                Some((id, (rec.find(id)?.params.clone(), ctx)))
            })
            .collect();
        Self::BeforeTheHostChanged(seen)
    }

    pub(crate) fn during_a_gesture_step(eng: &Engine, start: Arc<EditRecord>, now: &EditRecord, followed: HashSet<InstanceId>) -> Self {
        Self::DuringAGesture { start, this_step: ParamsOfFollowingTools::of(eng, now), followed }
    }

    pub(crate) fn before_the_record_changes(rec: &Arc<EditRecord>) -> Self {
        Self::BeforeTheRecordChanged(rec.clone())
    }

    fn follow_from(&self, eng: &Engine, caller: Caller, now: &EditRecord, id: InstanceId) -> Option<FollowFrom> {
        let params = &now.find(id)?.params;
        let from = |params: &Params, ctx_before| Some(FollowFrom { params: params.clone(), ctx_before });
        match self {
            Self::Unknown => from(params, None),
            Self::BeforeTheHostChanged(seen) => {
                let (was_params, was_ctx) = seen.get(&id)?;
                if was_params != params {
                    return None;
                }
                from(params, Some(was_ctx.clone()))
            }
            Self::BeforeTheRecordChanged(before) => {
                let was = before.find(id)?;
                if was.params != *params || !context_inputs_may_differ(before, now, id) {
                    return None;
                }
                from(params, Some(eng.tool_ctx(caller, before, id).ok()?))
            }
            Self::DuringAGesture { start, this_step, followed } => {
                let at_start = &start.find(id)?.params;
                let edited_this_step = this_step.0.get(&id) != Some(params);
                let edited_earlier_in_the_gesture = !followed.contains(&id) && at_start != params;
                if edited_this_step || edited_earlier_in_the_gesture {
                    return None;
                }
                let ctx_at_start = match (context_inputs_may_differ(start, now, id), at_start == params) {
                    (true, _) => eng.tool_ctx(caller, start, id).ok()?,
                    (false, true) => return None,
                    (false, false) => eng.tool_ctx(caller, now, id).ok()?,
                };
                from(at_start, Some(ctx_at_start))
            }
        }
    }
}

pub(crate) fn context_inputs_may_differ(before: &EditRecord, after: &EditRecord, id: InstanceId) -> bool {
    fn rendered_before(rec: &EditRecord, id: InstanceId) -> Option<Vec<&StackEntry>> {
        rec.find(id).map(|inst| crate::stack::entries_rendered_before(rec, inst))
    }
    before.source() != after.source() || before.raw() != after.raw() || rendered_before(before, id) != rendered_before(after, id)
}

pub(crate) struct ContextNotFollowed {
    pub(crate) tool: ToolId,
    pub(crate) failure: HookFailure,
}

impl crate::state::State {
    pub(crate) fn report_contexts_not_followed(&mut self, not_followed: Vec<ContextNotFollowed>) {
        let Some(eng) = self.engine.clone() else {
            return;
        };
        for ContextNotFollowed { tool, failure } in not_followed.into_iter().chain(self.doc.take_contexts_not_followed()) {
            if let Some(def) = eng.registry().tool(&tool) {
                self.hook_failures.borrow_mut().note(def, &failure);
            }
        }
    }
}

fn following_tools(eng: &Engine, rec: &EditRecord) -> Vec<InstanceId> {
    let mut ids = Vec::new();
    walk_entries(rec.stack(), |n, _| {
        if let Node::Instance(i, Role::Tool) = n
            && i.enabled
            && eng.registry().tool(&i.tool).is_some_and(|def| def.callbacks.defines(Hook::OnCtxChange))
        {
            ids.push(i.id());
        }
        ControlFlow::<()>::Continue(())
    });
    ids
}

pub(crate) struct Followed {
    pub(crate) not_followed: Vec<ContextNotFollowed>,
    pub(crate) written: Vec<InstanceId>,
}

pub(crate) fn follow_a_changed_context(
    eng: &Engine,
    caller: Caller,
    rec: &mut RecordEdit<'_>,
    seen: &ContextsSeen,
) -> Vec<ContextNotFollowed> {
    follow_and_say_what_was_written(eng, caller, rec, seen).not_followed
}

pub(crate) fn follow_and_say_what_was_written(
    eng: &Engine,
    caller: Caller,
    rec: &mut RecordEdit<'_>,
    seen: &ContextsSeen,
) -> Followed {
    let mut out = Followed { not_followed: Vec::new(), written: Vec::new() };
    for id in following_tools(eng, rec) {
        let Some(FollowFrom { params, ctx_before }) = seen.follow_from(eng, caller, rec, id) else {
            continue;
        };
        let Ok(ctx) = eng.tool_ctx(caller, rec, id) else {
            continue;
        };
        let Some(i) = rec.find_mut(id) else {
            continue;
        };
        let Some(def) = eng.registry().tool(&i.tool) else {
            continue;
        };
        let followed = match ctx_before.as_ref() == Some(&ctx) {
            true => params,
            false => match def.on_ctx_change(caller, &params, &ctx) {
                HookOutcome::Value(followed) => followed,
                HookOutcome::Failed(failure) => {
                    out.not_followed.push(ContextNotFollowed { tool: def.id.clone(), failure });
                    continue;
                }
                HookOutcome::NotDefined => continue,
            },
        };
        if followed != i.params {
            i.params = followed;
            out.written.push(id);
        }
    }
    out
}

#[cfg(test)]
#[path = "follow_context_tests.rs"]
mod tests;
