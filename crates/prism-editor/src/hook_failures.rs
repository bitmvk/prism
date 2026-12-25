use std::collections::HashMap;

use prism_core::Registry;
use prism_core::error::{EngineError, ToolFailure};
use prism_core::tool::{Hook, HookFailure, HookFault, HookOutcome, ToolDef, ToolId};

use crate::ToastKind;
use crate::needs::Needs;
use crate::state::State;
use crate::tool_row::tool_label;

#[derive(Clone, Debug, PartialEq, Eq, Hash)]
enum WhatFailed {
    Hook {
        tool: ToolId,
        hook: Hook,
        fault: HookFault,
    },
    ContextNotWorkedOut {
        tool: ToolId,
        fault: HookFault,
    },
}

impl WhatFailed {
    fn tool(&self) -> &ToolId {
        match self {
            WhatFailed::Hook { tool, .. } | WhatFailed::ContextNotWorkedOut { tool, .. } => tool,
        }
    }
}

#[derive(Default)]
pub(crate) struct HookFailures {
    unshown: Vec<String>,
    latest_reason: HashMap<WhatFailed, String>,
}

impl HookFailures {
    pub(crate) fn note(&mut self, def: &ToolDef, failure: &HookFailure) {
        let what = WhatFailed::Hook {
            tool: def.id.clone(),
            hook: failure.hook,
            fault: failure.fault,
        };
        self.noted(
            what,
            failure.reason.clone(),
            format!("{}: {failure}", tool_label(def)),
        );
    }

    pub(crate) fn note_context_not_worked_out(
        &mut self,
        def: &ToolDef,
        fault: HookFault,
        error: String,
    ) {
        let what = WhatFailed::ContextNotWorkedOut {
            tool: def.id.clone(),
            fault,
        };
        let shown = format!(
            "{}: its context could not be worked out: {error}",
            tool_label(def)
        );
        self.noted(what, error, shown);
    }

    fn noted(&mut self, what: WhatFailed, reason: String, shown: String) {
        if self.latest_reason.insert(what, reason).is_none() {
            self.unshown.push(shown);
        }
    }

    pub(crate) fn take_unshown(&mut self) -> Vec<String> {
        std::mem::take(&mut self.unshown)
    }

    pub(crate) fn forget_tools_redefined(&mut self, before: &Registry, after: &Registry) {
        self.latest_reason.retain(|what, _| {
            match (before.tool_arc(what.tool()), after.tool_arc(what.tool())) {
                (Some(was), Some(now)) => std::sync::Arc::ptr_eq(&was, &now),
                _ => false,
            }
        });
    }

    #[cfg(test)]
    pub(crate) fn latest_reason(
        &self,
        tool: &ToolId,
        hook: Hook,
        fault: HookFault,
    ) -> Option<&str> {
        let what = WhatFailed::Hook {
            tool: tool.clone(),
            hook,
            fault,
        };
        self.latest_reason.get(&what).map(String::as_str)
    }
}

pub(crate) fn failed_hook(error: &EngineError) -> Option<(&ToolId, &HookFailure)> {
    match error {
        EngineError::Tool {
            tool,
            failure: ToolFailure::Hook(failure),
        }
        | EngineError::InstanceFailed {
            tool,
            failure: ToolFailure::Hook(failure),
            ..
        } => Some((tool, failure)),
        _ => None,
    }
}

impl State {
    pub(crate) fn unless_a_hook_failed<T>(
        &self,
        registry: &Registry,
        answer: Result<T, EngineError>,
    ) -> Option<T> {
        if let Err(error) = &answer
            && let Some((tool, failure)) = failed_hook(error)
            && let Some(def) = registry.tool(tool)
        {
            self.hook_failures.borrow_mut().note(def, failure);
        }
        answer.ok()
    }

    pub(crate) fn hook_defined<T>(
        &self,
        def: &ToolDef,
        outcome: HookOutcome<T>,
    ) -> Option<Option<T>> {
        match outcome.defined() {
            Ok(value) => Some(value),
            Err(failure) => {
                self.hook_failures.borrow_mut().note(def, &failure);
                None
            }
        }
    }

    pub(crate) fn hook_value<T>(&self, def: &ToolDef, outcome: HookOutcome<T>) -> Option<T> {
        self.hook_defined(def, outcome).flatten()
    }
}

pub(crate) fn poll(s: &mut State) -> Needs {
    s.report_contexts_not_followed(Vec::new());
    let unshown = s.hook_failures.borrow_mut().take_unshown();
    if !unshown.is_empty() {
        s.toast_what_happened(unshown.join("\n"), ToastKind::Error);
    }
    Needs::rebuild_if(!unshown.is_empty())
}

#[cfg(test)]
mod tests {
    use super::*;
    use prism_core::DeviceLimits;

    fn failure(hook: Hook, fault: HookFault, reason: &str) -> HookFailure {
        HookFailure {
            hook,
            reason: reason.into(),
            fault,
        }
    }

    #[test]
    fn a_context_that_could_not_be_worked_out_does_not_hide_an_on_ctx_change_failure() {
        let def = crate::app_tests::test_tool("t.following", Vec::new());
        let mut failures = HookFailures::default();
        failures.note_context_not_worked_out(&def, HookFault::Errored, "no source".into());
        failures.note(
            &def,
            &failure(
                Hook::OnCtxChange,
                HookFault::Errored,
                "cannot follow this frame",
            ),
        );
        failures.note_context_not_worked_out(&def, HookFault::Errored, "no source".into());
        assert_eq!(
            failures.take_unshown().len(),
            2,
            "each is shown once, neither hides the other"
        );
    }

    #[test]
    fn a_failure_is_shown_once_per_tool_hook_and_fault_and_keeps_its_latest_reason() {
        let def = crate::app_tests::test_tool("t.dragged", Vec::new());
        let mut failures = HookFailures::default();
        failures.note(
            &def,
            &failure(Hook::Drag, HookFault::Errored, "`radius`: 2.3 is above 2"),
        );
        failures.note(
            &def,
            &failure(Hook::Drag, HookFault::Errored, "`radius`: 2.4 is above 2"),
        );
        assert_eq!(
            failures.take_unshown().len(),
            1,
            "a drag shows one toast, not one per pointer move"
        );
        assert_eq!(
            failures.latest_reason(&def.id, Hook::Drag, HookFault::Errored),
            Some("`radius`: 2.4 is above 2")
        );
        failures.note(
            &def,
            &failure(Hook::Drag, HookFault::OverBudget, "ran past its budget"),
        );
        failures.note(
            &def,
            &failure(Hook::Handles, HookFault::Errored, "bad handle"),
        );
        assert_eq!(
            failures.take_unshown().len(),
            2,
            "another fault or hook is news"
        );
    }

    #[test]
    fn a_redefined_tool_shows_its_failures_again() {
        let kept = crate::app_tests::test_tool("t.kept", Vec::new());
        let redefined = crate::app_tests::test_tool("t.redefined", Vec::new());
        let mut before = Registry::new(DeviceLimits::MOBILE);
        before.add_tool(kept.clone()).unwrap();
        before.add_tool(redefined.clone()).unwrap();
        let mut after = before.clone();
        after.replace_tool(redefined.clone()).unwrap();
        let mut failures = HookFailures::default();
        for def in [&kept, &redefined] {
            failures.note(def, &failure(Hook::Drag, HookFault::Errored, "broken"));
        }
        failures.take_unshown();
        failures.forget_tools_redefined(&before, &after);
        for def in [&kept, &redefined] {
            failures.note(def, &failure(Hook::Drag, HookFault::Errored, "broken"));
        }
        let shown_again = failures.take_unshown();
        assert_eq!(
            shown_again.len(),
            1,
            "only the redefined tool's failure is news again: {shown_again:?}"
        );
        assert_eq!(
            failures.latest_reason(&kept.id, Hook::Drag, HookFault::Errored),
            Some("broken")
        );
    }
}
