use std::collections::HashSet;

use prism_core::tool::{HookFailure, HookOutcome, ToolDef};

use crate::state::State;
use crate::tool_row::tool_label;

#[derive(Default)]
pub(crate) struct HookFailures {
    unshown: Vec<String>,
    shown: HashSet<String>,
}

impl HookFailures {
    pub(crate) fn note(&mut self, def: &ToolDef, failure: &HookFailure) {
        let message = format!("{}: {failure}", tool_label(def));
        if self.shown.insert(message.clone()) {
            self.unshown.push(message);
        }
    }

    pub(crate) fn take_unshown(&mut self) -> Vec<String> {
        std::mem::take(&mut self.unshown)
    }
}

impl State {
    pub(crate) fn hook_defined<T>(&self, def: &ToolDef, outcome: HookOutcome<T>) -> Option<Option<T>> {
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
