use std::collections::HashMap;
use std::ops::ControlFlow;
use std::sync::Arc;

use prism_core::edit::{EditRecord, InstanceId, Node, RecordEdit, Role, StackEntry, walk_entries};
use prism_core::tool::{Caller, Ctx, Hook, HookFailure, HookOutcome, ToolId};
use prism_core::{Engine, Params};

pub(crate) enum ContextsSeen {
    Unknown,
    BeforeTheHostChanged(HashMap<InstanceId, (Params, Ctx)>),
    BeforeTheRecordChanged(Arc<EditRecord>),
}

impl ContextsSeen {
    pub(crate) fn before_the_host_changes(eng: &Engine, rec: &EditRecord) -> Self {
        let seen = following_tools(eng, rec)
            .into_iter()
            .filter_map(|id| {
                let ctx = eng.tool_ctx(rec, id).ok()?;
                Some((id, (rec.find(id)?.params.clone(), ctx)))
            })
            .collect();
        Self::BeforeTheHostChanged(seen)
    }

    pub(crate) fn before_the_record_changes(rec: &Arc<EditRecord>) -> Self {
        Self::BeforeTheRecordChanged(rec.clone())
    }

    fn ctx_before(&self, eng: &Engine, now: &EditRecord, id: InstanceId) -> Option<Option<Ctx>> {
        let params = &now.find(id)?.params;
        match self {
            Self::Unknown => Some(None),
            Self::BeforeTheHostChanged(seen) => {
                let (was_params, was_ctx) = seen.get(&id)?;
                (was_params == params).then(|| Some(was_ctx.clone()))
            }
            Self::BeforeTheRecordChanged(before) => {
                let was = before.find(id)?;
                if was.params != *params || !context_inputs_may_differ(before, now, id) {
                    return None;
                }
                Some(Some(eng.tool_ctx(before, id).ok()?))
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

pub(crate) fn follow_a_changed_context(
    eng: &Engine,
    caller: Caller,
    rec: &mut RecordEdit<'_>,
    seen: &ContextsSeen,
) -> Vec<ContextNotFollowed> {
    let mut not_followed = Vec::new();
    for id in following_tools(eng, rec) {
        let Some(ctx_before) = seen.ctx_before(eng, rec, id) else {
            continue;
        };
        let Ok(ctx) = eng.tool_ctx(rec, id) else {
            continue;
        };
        if ctx_before.as_ref() == Some(&ctx) {
            continue;
        }
        let Some(i) = rec.find_mut(id) else {
            continue;
        };
        let Some(def) = eng.registry().tool(&i.tool) else {
            continue;
        };
        match def.on_ctx_change(caller, &i.params, &ctx) {
            HookOutcome::Value(followed) => i.params = followed,
            HookOutcome::Failed(failure) => not_followed.push(ContextNotFollowed { tool: def.id.clone(), failure }),
            HookOutcome::NotDefined => {}
        }
    }
    not_followed
}

#[cfg(test)]
#[path = "follow_context_tests.rs"]
mod tests;
