//! Undo and redo over the whole edit record: one history per open photo, shared by the editor
//! and Mask mode. [`State::edit`] takes the steps, one per gesture; this module steps
//! through them and puts the screen back in order around what came or went.

use crate::{Quality, State, eyedropper, header_button, masks, open_tool, value_entry};
use prism_core::Instance;
use prism_core::edit::{EditRecord, RawBlock, StackEntry};
use prism_core::params::ParamValue;
use rune::{El, Tx};
use std::time::Duration;

/// Undo steps kept per photo.
const STEP_LIMIT: usize = 100;
/// What the strokes in the undo steps may take; older steps are dropped.
const STEP_BYTES: usize = 32 << 20;

/// A gesture whose control reports no end (the color picker) ends after this pause.
const QUIET_SECS: f64 = 0.3;

/// How many polls a cancelled gesture gets to put back what it changed.
const CANCEL_POLLS: u8 = 3;

/// Everything the app edits in the record. `next_id` is left out: ids are never given twice,
/// whatever is undone.
#[derive(Clone, Debug, PartialEq)]
struct Step {
    raw: Option<RawBlock>,
    stack: Vec<StackEntry>,
}

impl Step {
    fn of(rec: &EditRecord) -> Self {
        Self {
            raw: rec.raw.clone(),
            stack: rec.stack.clone(),
        }
    }

    fn is(&self, rec: &EditRecord) -> bool {
        self.raw == rec.raw && self.stack == rec.stack
    }

    fn restore(self, rec: &mut EditRecord) {
        rec.raw = self.raw;
        rec.stack = self.stack;
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Dir {
    Undo,
    Redo,
}

/// The steps around the current record, oldest first.
#[derive(Default)]
pub(crate) struct History {
    undo: Vec<Step>,
    redo: Vec<Step>,
    /// An edit gesture is running: its edits share the undo step already taken.
    in_gesture: bool,
    /// Since when that gesture has seen no edit and no finger on a control.
    quiet_since: Option<f64>,
    /// A step asked for while a finger was mid-gesture: taken by `poll`, once that gesture's
    /// widget has heard that it is cancelled (or after this many more polls).
    waiting: Option<(Dir, u8)>,
}

impl History {
    pub(crate) fn in_gesture(&self) -> bool {
        self.in_gesture
    }

    fn steps(&self, dir: Dir) -> &Vec<Step> {
        match dir {
            Dir::Undo => &self.undo,
            Dir::Redo => &self.redo,
        }
    }

    #[cfg(test)]
    pub(crate) fn len(&self, dir: Dir) -> usize {
        self.steps(dir).len()
    }

    /// Before an edit: takes an undo step unless a gesture has already taken one.
    pub(crate) fn before_edit(&mut self, rec: &EditRecord) {
        self.quiet_since = None;
        if !self.in_gesture {
            self.undo.push(Step::of(rec));
            self.in_gesture = true;
        }
    }

    /// After an edit: any but an Interactive one ends its gesture.
    pub(crate) fn after_edit(&mut self, rec: &EditRecord, quality: Quality) {
        if quality != Quality::Interactive {
            self.end_gesture(rec);
        }
    }

    /// Ends the gesture, dropping its step when it changed nothing (a cancelled drag).
    fn end_gesture(&mut self, rec: &EditRecord) {
        if !std::mem::take(&mut self.in_gesture) {
            return;
        }
        if self.undo.last().is_some_and(|step| step.is(rec)) {
            self.undo.pop();
            return;
        }
        self.redo.clear();
        let mut bytes: usize = self.undo.iter().map(|s| stroke_bytes(&s.stack)).sum();
        while self.undo.len() > STEP_LIMIT || (bytes > STEP_BYTES && self.undo.len() > 1) {
            bytes -= stroke_bytes(&self.undo.remove(0).stack);
        }
    }
}

/// Memory the strokes of `entries` take.
fn stroke_bytes(entries: &[StackEntry]) -> usize {
    let of = |i: &Instance| -> usize {
        i.params
            .0
            .values()
            .map(|v| match v {
                ParamValue::Strokes(s) => s
                    .iter()
                    .map(|s| size_of_val(s) + size_of_val(&*s.points))
                    .sum(),
                _ => 0,
            })
            .sum()
    };
    entries
        .iter()
        .map(|e| match e {
            StackEntry::Tool(i) => of(i),
            StackEntry::Masked(m) => {
                let layers: usize = m.mask.layers.iter().map(|l| of(&l.source)).sum();
                layers + stroke_bytes(&m.entries)
            }
        })
        .sum()
}

/// A finger is mid-gesture on a control or on the photo.
pub(crate) fn gesture_live(s: &State) -> bool {
    !s.drag_moved.is_empty()
        || s.wheel_drag.is_some()
        || s.curve_drag.is_some()
        || s.canvas_drag.is_some()
        || s.stack_drag.is_some()
        || s.photo_adjust.active()
        || masks::gesture_live(s)
}

/// A control without a gesture end went quiet: its edits were one undo step.
pub(crate) fn gesture_settled(s: &mut State) {
    if !gesture_live(s)
        && let Some(rec) = &s.rec
    {
        s.history.end_gesture(rec);
    }
}

/// Undoes or redoes one step. A gesture under way is cancelled first. Unapplied guides
/// ([`crate::pending_guides`]) are always the newest change (any other value change
/// applies them first): Undo drops them, and Redo waits. A guide drag under way ends first, so its
/// release cannot stage the dropped guides again.
pub(crate) fn step(s: &mut State, dir: Dir, tx: &mut Tx) {
    if s.guide_drag.take().is_some() {
        tx.cancel_pointer();
    }
    if s.guides_pending.is_some() {
        if dir == Dir::Undo {
            crate::pending_guides::discard(s);
        }
        return;
    }
    if gesture_live(s) {
        masks::cancel_gesture(s);
        s.stack_drag = None;
        // Dropped before the pointer's cancel, which would otherwise keep its value.
        s.photo_adjust.clear();
        tx.cancel_pointer();
        s.history.waiting = Some((dir, CANCEL_POLLS));
        tx.wake_after(Duration::ZERO);
        return;
    }
    gesture_settled(s);
    take_step(s, dir);
}

/// Takes the step that waited for a cancelled gesture, and ends a gesture that went quiet; true
/// when the view must be rebuilt.
pub(crate) fn poll(s: &mut State, tx: &mut Tx) -> bool {
    let Some((dir, polls)) = s.history.waiting.take() else {
        return poll_quiet(s, tx);
    };
    if gesture_live(s) && polls > 0 {
        s.history.waiting = Some((dir, polls - 1));
        tx.wake_after(Duration::ZERO);
        return false;
    }
    s.clear_drags();
    // Whatever the gesture's widget did not put back itself.
    if std::mem::take(&mut s.history.in_gesture)
        && let Some(step) = s.history.undo.pop()
    {
        restore(s, step);
    }
    take_step(s, dir);
    true
}

/// Ends a gesture whose control never says so, whatever renders are doing meanwhile.
fn poll_quiet(s: &mut State, tx: &mut Tx) -> bool {
    if !s.history.in_gesture || gesture_live(s) {
        s.history.quiet_since = None;
        return false;
    }
    let since = *s.history.quiet_since.get_or_insert(s.clock);
    if s.clock - since < QUIET_SECS {
        tx.wake_after(Duration::from_secs_f64(QUIET_SECS + 0.02));
        return false;
    }
    gesture_settled(s);
    true
}

fn take_step(s: &mut State, dir: Dir) {
    let Some(rec) = &s.rec else { return };
    let now = Step::of(rec);
    let (from, to) = match dir {
        Dir::Undo => (&mut s.history.undo, &mut s.history.redo),
        Dir::Redo => (&mut s.history.redo, &mut s.history.undo),
    };
    if let Some(step) = from.pop() {
        to.push(now);
        restore(s, step);
    }
}

/// Makes `step` the record's state, closes or reopens what its controls were showing, and
/// renders everything again.
fn restore(s: &mut State, step: Step) {
    let open = s.pending.as_ref().map(|p| p.id).or(s.selected);
    let tool = open.and_then(|id| Some(s.find_instance(id)?.tool.clone()));
    let guided = (s.guided_open, s.guide_selected);
    let Some(rec) = &mut s.rec else { return };
    step.restore(rec);
    value_entry::close(s);
    s.instance_menu = false;
    s.stack_drag = None;
    s.clear_drags();
    s.end_original_hold();
    eyedropper::drop_answers(s);
    masks::restored(s);
    // An open tool panel stays open: on its instance, else on the tool's topmost one, else
    // (the tool is no longer in the stack) as it was before its first change.
    if let Some(tool) = tool
        && (s.pending.is_some() || s.selected.is_some_and(|id| s.find_instance(id).is_none()))
    {
        open_tool(s, &tool);
    }
    // The Guided panel stays open with its tool panel. Its selection stays too, unless the
    // step changed the guide list (`poll` clears it then).
    if let (Some(id), selected) = guided
        && s.pending.as_ref().map(|p| p.id).or(s.selected) == Some(id)
        && s.find_instance(id).is_some()
    {
        s.guided_open = Some(id);
        s.guide_selected = selected;
    }
    s.edit_rev += 1;
    s.render(Quality::Final);
}

/// The undo and redo buttons of a screen's header.
pub(crate) fn buttons(s: &State) -> [El; 2] {
    let button = |key, icon, label, dir| {
        let b = header_button(s, key, icon, label, false);
        let pending = s.guides_pending.is_some();
        let none = match dir {
            Dir::Undo => s.history.steps(dir).is_empty() && !pending,
            Dir::Redo => s.history.steps(dir).is_empty() || pending,
        };
        if none {
            b.disabled(true).opacity(0.4)
        } else {
            b.on_press_tx(move |s: &mut State, tx| step(s, dir, tx))
        }
    };
    [
        button("undo", "ui:undo", "Undo", Dir::Undo),
        button("redo", "ui:redo", "Redo", Dir::Redo),
    ]
}

#[cfg(test)]
#[path = "history_tests.rs"]
mod tests;
