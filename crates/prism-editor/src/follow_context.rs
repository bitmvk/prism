use std::collections::HashMap;
use std::ops::ControlFlow;

use prism_core::edit::{EditRecord, InstanceId, Node, RecordEdit, Role, walk_entries};
use prism_core::tool::{Caller, Ctx, Hook, HookFailure, HookOutcome, ToolId};
use prism_core::{Engine, Params};

pub(crate) enum ContextsSeen {
    Unknown,
    Before(HashMap<InstanceId, (Params, Ctx)>),
}

impl ContextsSeen {
    pub(crate) fn of(eng: &Engine, rec: &EditRecord) -> Self {
        let seen = following_tools(eng, rec)
            .into_iter()
            .filter_map(|id| {
                let ctx = eng.tool_ctx(rec, id).ok()?;
                Some((id, (rec.find(id)?.params.clone(), ctx)))
            })
            .collect();
        Self::Before(seen)
    }

    fn changed_for(&self, id: InstanceId, params: &Params, ctx: &Ctx) -> bool {
        match self {
            Self::Unknown => true,
            Self::Before(seen) => seen.get(&id).is_some_and(|(was_params, was_ctx)| was_params == params && was_ctx != ctx),
        }
    }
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

pub(crate) fn follow_a_changed_context(eng: &Engine, rec: &mut RecordEdit<'_>, seen: &ContextsSeen) -> Vec<ContextNotFollowed> {
    let mut not_followed = Vec::new();
    for id in following_tools(eng, rec) {
        let Ok(ctx) = eng.tool_ctx(rec, id) else {
            continue;
        };
        let Some(i) = rec.find_mut(id) else {
            continue;
        };
        let Some(def) = eng.registry().tool(&i.tool) else {
            continue;
        };
        if !seen.changed_for(id, &i.params, &ctx) {
            continue;
        }
        match def.on_ctx_change(Caller::Gesture, &i.params, &ctx) {
            HookOutcome::Value(followed) => i.params = followed,
            HookOutcome::Failed(failure) => not_followed.push(ContextNotFollowed { tool: def.id.clone(), failure }),
            HookOutcome::NotDefined => {}
        }
    }
    not_followed
}
