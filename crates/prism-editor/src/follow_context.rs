use std::collections::{HashMap, HashSet};
use std::ops::ControlFlow;
use std::sync::Arc;

use prism_core::edit::{
    EditRecord, Instance, InstanceId, Node, RecordEdit, Role, StackEntry, walk_entries,
};
use prism_core::error::{EngineError, ToolFailure};
use prism_core::tool::{Caller, Ctx, Hook, HookFailure, HookFault, HookOutcome, ToolId};
use prism_core::{Engine, Params};

#[derive(Clone, Debug, PartialEq)]
enum ContextWas {
    Known(Ctx),
    Unknown,
}

impl ContextWas {
    fn known(self) -> Option<Ctx> {
        match self {
            Self::Known(ctx) => Some(ctx),
            Self::Unknown => None,
        }
    }
}

#[derive(Clone, Debug, Default)]
pub(crate) struct ContextsAt(HashMap<InstanceId, (Params, ContextWas)>);

impl ContextsAt {
    pub(crate) fn computed_now(eng: &Engine, caller: Caller, rec: &EditRecord) -> Self {
        let at = following_tools(eng, rec)
            .into_iter()
            .filter_map(|id| {
                let ctx = match eng.tool_ctx(caller, rec, id) {
                    Ok(ctx) => ContextWas::Known(ctx),
                    Err(_) => ContextWas::Unknown,
                };
                Some((id, (rec.find(id)?.params().clone(), ctx)))
            })
            .collect();
        Self(at)
    }

    #[cfg(test)]
    pub(crate) fn is_unknown_for(&self, id: InstanceId) -> bool {
        matches!(self.0.get(&id), Some((_, ContextWas::Unknown)))
    }
}

fn context_not_worked_out(error: EngineError) -> WhyNotFollowed {
    let fault = match &error {
        EngineError::Tool {
            failure: ToolFailure::Hook(failure),
            ..
        }
        | EngineError::InstanceFailed {
            failure: ToolFailure::Hook(failure),
            ..
        } => failure.fault,
        _ => HookFault::Errored,
    };
    WhyNotFollowed::ContextNotWorkedOut {
        fault,
        error: error.to_string(),
    }
}

pub(crate) struct ParamsOfFollowingTools(HashMap<InstanceId, Params>);

impl ParamsOfFollowingTools {
    fn of(eng: &Engine, rec: &EditRecord) -> Self {
        Self(
            following_tools(eng, rec)
                .into_iter()
                .filter_map(|id| Some((id, rec.find(id)?.params().clone())))
                .collect(),
        )
    }

    fn edited_since(&self, id: InstanceId, params: &Params) -> bool {
        self.0.get(&id) != Some(params)
    }
}

#[derive(Clone, Default)]
pub(crate) struct GestureFollowing {
    followed: HashSet<InstanceId>,
    edited_by_the_user: HashSet<InstanceId>,
}

impl GestureFollowing {
    pub(crate) fn note(&mut self, step: &Followed) {
        self.followed.extend(&step.written);
        for id in &step.edited_by_the_user {
            self.followed.remove(id);
            self.edited_by_the_user.insert(*id);
        }
    }
}

pub(crate) struct GestureStartContexts {
    pub(crate) record: Arc<EditRecord>,
    pub(crate) contexts: ContextsAt,
}

pub(crate) enum ContextsSeen {
    Unknown,
    Computed(ContextsAt),
    BeforeTheRecordChanged(Arc<EditRecord>),
    DuringAGesture {
        start: Arc<GestureStartContexts>,
        this_step: ParamsOfFollowingTools,
        following: GestureFollowing,
    },
}

struct FollowFrom {
    params: Params,
    ctx_before: Option<Ctx>,
}

impl ContextsSeen {
    pub(crate) fn before_the_host_changes(eng: &Engine, caller: Caller, rec: &EditRecord) -> Self {
        Self::Computed(ContextsAt::computed_now(eng, caller, rec))
    }

    pub(crate) fn during_a_gesture_step(
        eng: &Engine,
        start: Arc<GestureStartContexts>,
        now: &EditRecord,
        following: GestureFollowing,
    ) -> Self {
        Self::DuringAGesture {
            start,
            this_step: ParamsOfFollowingTools::of(eng, now),
            following,
        }
    }

    pub(crate) fn before_the_record_changes(rec: &Arc<EditRecord>) -> Self {
        Self::BeforeTheRecordChanged(rec.clone())
    }

    fn edited_by_the_user_this_step(&self, id: InstanceId, params: &Params) -> bool {
        matches!(self, Self::DuringAGesture { this_step, .. } if this_step.edited_since(id, params))
    }

    fn follow_from(
        &self,
        eng: &Engine,
        caller: Caller,
        now: &EditRecord,
        id: InstanceId,
    ) -> Option<FollowFrom> {
        let params = now.find(id)?.params();
        let from = |params: &Params, ctx_before| {
            Some(FollowFrom {
                params: params.clone(),
                ctx_before,
            })
        };
        match self {
            Self::Unknown => from(params, None),
            Self::Computed(ContextsAt(seen)) => {
                let (was_params, was_ctx) = seen.get(&id)?;
                if was_params != params {
                    return None;
                }
                from(params, was_ctx.clone().known())
            }
            Self::BeforeTheRecordChanged(before) => {
                let was = before.find(id)?;
                if was.params() != params || !context_inputs_may_differ(eng, before, now, id) {
                    return None;
                }
                from(params, eng.tool_ctx(caller, before, id).ok())
            }
            Self::DuringAGesture {
                start,
                this_step,
                following,
            } => {
                let (at_start, ctx_at_start) = start.contexts.0.get(&id)?;
                let edited_earlier_in_the_gesture = following.edited_by_the_user.contains(&id)
                    || (!following.followed.contains(&id) && at_start != params);
                if this_step.edited_since(id, params) || edited_earlier_in_the_gesture {
                    return None;
                }
                if at_start == params && !context_inputs_may_differ(eng, &start.record, now, id) {
                    return None;
                }
                from(at_start, ctx_at_start.clone().known())
            }
        }
    }
}

pub(crate) fn context_inputs_may_differ(
    eng: &Engine,
    before: &EditRecord,
    after: &EditRecord,
    id: InstanceId,
) -> bool {
    fn frame_changers_before<'r>(
        eng: &Engine,
        rec: &'r EditRecord,
        id: InstanceId,
    ) -> Option<Vec<&'r Instance>> {
        let inst = rec.find(id)?;
        let tools = crate::stack::entries_rendered_before(rec, inst.id())
            .into_iter()
            .filter_map(|e| match e {
                StackEntry::Tool(i) => Some(i),
                StackEntry::Masked(_) => None,
            });
        Some(
            tools
                .filter(|i| {
                    eng.registry()
                        .tool(i.tool())
                        .is_some_and(|def| def.changes_frame())
                })
                .collect(),
        )
    }
    before.source() != after.source()
        || before.raw() != after.raw()
        || frame_changers_before(eng, before, id) != frame_changers_before(eng, after, id)
}

pub(crate) struct ContextNotFollowed {
    pub(crate) tool: ToolId,
    pub(crate) why: WhyNotFollowed,
}

pub(crate) enum WhyNotFollowed {
    HookFailed(HookFailure),
    ContextNotWorkedOut { fault: HookFault, error: String },
}

impl crate::state::State {
    pub(crate) fn report_contexts_not_followed(&mut self, not_followed: Vec<ContextNotFollowed>) {
        let Some(eng) = self.engine.cloned() else {
            return;
        };
        for ContextNotFollowed { tool, why } in not_followed
            .into_iter()
            .chain(self.session.doc.take_contexts_not_followed())
        {
            let Some(def) = eng.registry().tool(&tool) else {
                continue;
            };
            let mut failures = self.hook_failures.borrow_mut();
            match why {
                WhyNotFollowed::HookFailed(failure) => failures.note(def, &failure),
                WhyNotFollowed::ContextNotWorkedOut { fault, error } => {
                    failures.note_context_not_worked_out(def, fault, error)
                }
            }
        }
    }
}

fn following_tools(eng: &Engine, rec: &EditRecord) -> Vec<InstanceId> {
    let mut ids = Vec::new();
    walk_entries(rec.stack(), |n, _| {
        if let Node::Instance(i, Role::Tool) = n
            && i.enabled()
            && eng
                .registry()
                .tool(i.tool())
                .is_some_and(|def| def.callbacks.defines(Hook::OnCtxChange))
        {
            ids.push(i.id());
        }
        ControlFlow::<()>::Continue(())
    });
    ids
}

pub(crate) struct Followed {
    pub(crate) not_followed: Vec<ContextNotFollowed>,
    written: Vec<InstanceId>,
    edited_by_the_user: Vec<InstanceId>,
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
    let mut out = Followed {
        not_followed: Vec::new(),
        written: Vec::new(),
        edited_by_the_user: Vec::new(),
    };
    for id in following_tools(eng, rec) {
        if rec
            .find(id)
            .is_some_and(|i| seen.edited_by_the_user_this_step(id, i.params()))
        {
            out.edited_by_the_user.push(id);
        }
        let Some(FollowFrom { params, ctx_before }) = seen.follow_from(eng, caller, rec, id) else {
            continue;
        };
        let ctx = match eng.tool_ctx(caller, rec, id) {
            Ok(ctx) => ctx,
            Err(error) => {
                if let Some(i) = rec.find(id) {
                    out.not_followed.push(ContextNotFollowed {
                        tool: i.tool().clone(),
                        why: context_not_worked_out(error),
                    });
                }
                continue;
            }
        };
        let Some(i) = rec.find_mut(id) else {
            continue;
        };
        let Some(def) = eng.registry().tool(i.tool()) else {
            continue;
        };
        let followed = match ctx_before.as_ref() == Some(&ctx) {
            true => params,
            false => match def.on_ctx_change(caller, &params, &ctx) {
                HookOutcome::Value(followed) => followed,
                HookOutcome::Failed(failure) => {
                    out.not_followed.push(ContextNotFollowed {
                        tool: def.id.clone(),
                        why: WhyNotFollowed::HookFailed(failure),
                    });
                    continue;
                }
                HookOutcome::NotDefined => continue,
            },
        };
        if followed != *i.params() {
            match i.set_params(def, followed) {
                Ok(()) => out.written.push(id),
                Err(refused) => out.not_followed.push(ContextNotFollowed {
                    tool: def.id.clone(),
                    why: WhyNotFollowed::HookFailed(HookFailure::wrote(Hook::OnCtxChange, refused)),
                }),
            }
        }
    }
    out
}

#[cfg(test)]
mod tests;
