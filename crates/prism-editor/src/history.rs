//! Undo and redo over the whole edit record: one history per open photo, shared by the editor
//! and Mask mode. [`State::edit`] takes the steps, one per gesture; this module steps
//! through them and puts the screen back in order around what came or went. Each step is
//! named by what it changed ([`labels`]), for a History list.

use crate::{Quality, State, eyedropper, header_button, masks, open_tool, value_entry};
use prism_core::edit::{EditRecord, InstanceId, MaskStack, RawBlock, StackEntry};
use prism_core::params::{ParamKind, ParamSpec, ParamValue};
use prism_core::{Engine, Instance};
use rune::{El, Tx};
use std::collections::BTreeMap;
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
    /// The name of the change from this state to the next one ([`label`]), given once when
    /// its gesture ends; `None` while that gesture runs.
    label: Option<String>,
}

impl Step {
    fn of(rec: &EditRecord) -> Self {
        Self {
            raw: rec.raw.clone(),
            stack: rec.stack.clone(),
            label: None,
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

    /// The next edit joins the newest undo step instead of taking its own: a follow-up the
    /// app makes on its own (Constrain crop switching off as the crop view is left), which
    /// an undo should take back with the edit that caused it. No step yet: it takes one.
    pub(crate) fn join_last(&mut self) {
        if !self.undo.is_empty() {
            self.in_gesture = true;
        }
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
    pub(crate) fn after_edit(&mut self, rec: &EditRecord, quality: Quality, eng: Option<&Engine>) {
        if quality != Quality::Interactive {
            self.end_gesture(rec, eng);
        }
    }

    /// Ends the gesture, dropping its step when it changed nothing (a cancelled drag), else
    /// naming it ([`label`]).
    fn end_gesture(&mut self, rec: &EditRecord, eng: Option<&Engine>) {
        if !std::mem::take(&mut self.in_gesture) {
            return;
        }
        let Some(step) = self.undo.last_mut() else {
            return;
        };
        if step.is(rec) {
            self.undo.pop();
            return;
        }
        step.label = Some(match eng {
            Some(eng) => name_step(eng, step, rec),
            None => "Edit".into(),
        });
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
        s.history.end_gesture(rec, s.engine.as_deref());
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
        // The same change, seen from the other side.
        to.push(Step {
            label: step.label.clone(),
            ..now
        });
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

/// There is a step to take in `dir` (as the header's undo and redo buttons enable).
pub(crate) fn can_step(s: &State, dir: Dir) -> bool {
    let pending = s.guides_pending.is_some();
    match dir {
        Dir::Undo => !s.history.steps(dir).is_empty() || pending,
        Dir::Redo => !s.history.steps(dir).is_empty() && !pending,
    }
}

/// The names of the history's steps: those done (oldest first), then those undone (the next
/// redo first). Each was named when its gesture ended, so this only copies names; a gesture
/// still running is left out. Guides drawn but not applied yet ([`crate::pending_guides`])
/// are the newest done step: Undo drops them.
pub(crate) fn labels(s: &State) -> (Vec<String>, Vec<String>) {
    let h = &s.history;
    let mut done: Vec<String> = h.undo.iter().filter_map(|st| st.label.clone()).collect();
    if s.guides_pending.is_some() {
        done.push("Guides".into());
    }
    let undone = h
        .redo
        .iter()
        .rev()
        .filter_map(|st| st.label.clone())
        .collect();
    (done, undone)
}

/// Names the change from `step` to `after` ([`label`]). The step's record is borrowed for it,
/// not copied: its stack moves into a record beside `after` and back.
fn name_step(eng: &Engine, step: &mut Step, after: &EditRecord) -> String {
    let before = EditRecord {
        format_version: after.format_version,
        source: after.source.clone(),
        working: after.working,
        raw: step.raw.take(),
        stack: std::mem::take(&mut step.stack),
        output: after.output.clone(),
        blobs: Default::default(),
        next_id: after.next_id,
    };
    let name = label(eng, &before, after);
    step.raw = before.raw;
    step.stack = before.stack;
    name
}

/// Where an entry sits: under the raw block, in the stack, or in a mask's adjustments.
#[derive(Clone, Copy, PartialEq)]
enum Parent {
    Raw,
    Stack,
    Mask(InstanceId),
}

/// An entry of a record, and where.
struct Item<'a> {
    parent: Parent,
    index: usize,
    tool: Option<&'a Instance>,
    mask: Option<&'a MaskStack>,
}

impl Item<'_> {
    fn enabled(&self) -> bool {
        self.tool
            .map(|i| i.enabled)
            .or(self.mask.map(|m| m.enabled))
            == Some(true)
    }
}

/// Every entry of `rec` by id: the raw block's tools, the stack's, and nested masks'.
fn items(rec: &EditRecord) -> Vec<(InstanceId, Item<'_>)> {
    fn walk<'a>(entries: &'a [StackEntry], parent: Parent, out: &mut Vec<(InstanceId, Item<'a>)>) {
        for (index, e) in entries.iter().enumerate() {
            match e {
                StackEntry::Tool(i) => out.push((
                    i.id,
                    Item {
                        parent,
                        index,
                        tool: Some(i),
                        mask: None,
                    },
                )),
                StackEntry::Masked(m) => {
                    out.push((
                        m.id,
                        Item {
                            parent,
                            index,
                            tool: None,
                            mask: Some(m),
                        },
                    ));
                    walk(&m.entries, Parent::Mask(m.id), out);
                }
            }
        }
    }
    let mut out = Vec::new();
    if let Some(raw) = &rec.raw {
        for (index, i) in std::iter::once(&raw.demosaic).chain(&raw.tools).enumerate() {
            out.push((
                i.id,
                Item {
                    parent: Parent::Raw,
                    index,
                    tool: Some(i),
                    mask: None,
                },
            ));
        }
    }
    walk(&rec.stack, Parent::Stack, &mut out);
    out
}

/// What changed from `before` to `after`, as a History list names it: "Add Tone", "Delete
/// Mask 1", "Move to Mask 1", "Hide Tone", "Exposure" (the one parameter changed, else the
/// tool's name), "Edit Mask 1" (its layers), or "Edit".
fn label(eng: &Engine, before: &EditRecord, after: &EditRecord) -> String {
    let (old, new) = (items(before), items(after));
    let find = |list: &[(InstanceId, Item<'_>)], id| list.iter().position(|(i, _)| *i == id);
    let name = |rec: &EditRecord, it: &Item<'_>| match (it.tool, it.mask) {
        (Some(i), _) => crate::instance_name(eng, rec, i),
        (_, Some(m)) => masks::mask_title(rec, m.id),
        _ => String::new(),
    };
    // A move first: moving an entry into a new mask also adds the mask.
    for (id, b) in &old {
        if let Some(i) = find(&new, *id)
            && new[i].1.parent != b.parent
        {
            return match new[i].1.parent {
                Parent::Mask(m) => format!("Move to {}", masks::mask_title(after, m)),
                _ => "Move to the stack".into(),
            };
        }
    }
    if let Some((_, it)) = new.iter().find(|(id, _)| find(&old, *id).is_none()) {
        return format!("Add {}", name(after, it));
    }
    if let Some((_, it)) = old.iter().find(|(id, _)| find(&new, *id).is_none()) {
        return format!("Delete {}", name(before, it));
    }
    for (id, b) in &old {
        let a = &new[find(&new, *id).expect("no entry was added or removed")].1;
        if a.enabled() != b.enabled() {
            let verb = if a.enabled() { "Show" } else { "Hide" };
            return format!("{verb} {}", name(after, a));
        }
        match (b.tool, a.tool, b.mask, a.mask) {
            (Some(x), Some(y), ..) if x != y => return instance_label(eng, after, x, y),
            (.., Some(x), Some(y)) if x.mask != y.mask || x.opacity != y.opacity => {
                return format!("Edit {}", masks::mask_title(after, y.id));
            }
            (.., Some(x), Some(y)) if x.name != y.name => {
                return format!("Rename {}", masks::mask_title(after, y.id));
            }
            _ => {}
        }
    }
    if old
        .iter()
        .any(|(id, b)| new[find(&new, *id).unwrap()].1.index != b.index)
    {
        return "Reorder".into();
    }
    "Edit".into()
}

/// What changed in one tool instance: its one changed parameter's label (the innermost
/// field's, in a group), else its name as the editor shows it (in `rec`).
fn instance_label(eng: &Engine, rec: &EditRecord, before: &Instance, after: &Instance) -> String {
    let name = || crate::instance_name(eng, rec, after);
    if before.name != after.name {
        return format!("Rename {}", name());
    }
    eng.registry()
        .tool(&after.tool)
        .and_then(|d| changed_label(&d.params, &before.params.0, &after.params.0))
        .unwrap_or_else(name)
}

/// The label of the one parameter of `specs` that differs between `before` and `after`,
/// descending into groups (struct parameters); `None` when several changed.
fn changed_label(
    specs: &[ParamSpec],
    before: &BTreeMap<String, ParamValue>,
    after: &BTreeMap<String, ParamValue>,
) -> Option<String> {
    let mut changed = specs
        .iter()
        .filter(|p| before.get(&p.key) != after.get(&p.key));
    let (spec, None) = (changed.next()?, changed.next()) else {
        return None;
    };
    match (&spec.kind, before.get(&spec.key), after.get(&spec.key)) {
        (
            ParamKind::Struct { fields, .. },
            Some(ParamValue::Struct(b)),
            Some(ParamValue::Struct(a)),
        ) => changed_label(fields, b, a).or_else(|| Some(spec.label.clone())),
        _ => Some(spec.label.clone()),
    }
}

/// The undo and redo buttons of a screen's header.
pub(crate) fn buttons(s: &State) -> [El; 2] {
    let button = |key, icon, label, dir| {
        let b = header_button(s, key, icon, label, false);
        if !can_step(s, dir) {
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
