use crate::{Quality, State, eyedropper, header_button, masks, open_tool, value_entry};
use prism_core::edit::{EditRecord, InstanceId, MaskStack, Node, RawBlock, StackEntry, walk_entries};
use std::ops::ControlFlow;
use prism_core::edit::Blobs;
use prism_core::params::{BlobRef, ParamKind, ParamSpec, ParamValue};
use prism_core::Registry;
use prism_core::{Engine, Instance};
use rune::{El, Tx};
use std::time::Duration;

const UNDO_STEPS_PER_PHOTO: usize = 100;
const UNDO_STROKE_BYTES_MAX: usize = 32 << 20;

const UNENDED_GESTURE_QUIET_SECS: f64 = 0.3;

const CANCELLED_GESTURE_POLLS: u8 = 3;

#[derive(Clone, Debug, PartialEq)]
struct Step {
    raw: Option<RawBlock>,
    stack: Vec<StackEntry>,
    blobs: Blobs,
    label: Option<String>,
}

impl Step {
    fn of(rec: &EditRecord) -> Self {
        Self {
            raw: rec.raw.clone(),
            stack: rec.stack.clone(),
            blobs: rec.blobs().clone(),
            label: None,
        }
    }

    fn is(&self, rec: &EditRecord) -> bool {
        self.raw == rec.raw && self.stack == rec.stack
    }

    fn restore(self, rec: &mut EditRecord, registry: &Registry) {
        rec.raw = self.raw;
        rec.stack = self.stack;
        rec.restore_blobs(self.blobs);
        registry.upgrade(rec);
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Dir {
    Undo,
    Redo,
}

#[derive(Default)]
pub(crate) struct History {
    undo: Vec<Step>,
    redo: Vec<Step>,
    in_gesture: bool,
    quiet_since: Option<f64>,
    waiting: Option<(Dir, u8)>,
    pending_stand_in: Option<(InstanceId, InstanceId)>,
}

impl History {
    pub(crate) fn in_gesture(&self) -> bool {
        self.in_gesture
    }

    pub(crate) fn remember_pending_stand_in(&mut self, pending: InstanceId, selected: InstanceId) {
        self.pending_stand_in = Some((pending, selected));
    }

    fn restored_selection(&mut self, pending: Option<InstanceId>) -> Option<InstanceId> {
        let (stand_in, selected) = self.pending_stand_in.take()?;
        (pending == Some(stand_in)).then_some(selected)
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

    pub(crate) fn holds_blob(&self, r: &BlobRef) -> bool {
        self.undo.iter().chain(&self.redo).any(|step| step.blobs.contains(r))
    }

    pub(crate) fn join_last(&mut self) {
        if !self.undo.is_empty() {
            self.in_gesture = true;
        }
    }

    pub(crate) fn before_edit(&mut self, rec: &EditRecord) {
        self.quiet_since = None;
        if !self.in_gesture {
            self.undo.push(Step::of(rec));
            self.in_gesture = true;
        }
    }

    pub(crate) fn after_edit(&mut self, rec: &EditRecord, quality: Quality, eng: Option<&Engine>) {
        if quality != Quality::Interactive {
            self.end_gesture(rec, eng);
        }
    }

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
        while self.undo.len() > UNDO_STEPS_PER_PHOTO || (bytes > UNDO_STROKE_BYTES_MAX && self.undo.len() > 1) {
            bytes -= stroke_bytes(&self.undo.remove(0).stack);
        }
    }
}

fn stroke_bytes(entries: &[StackEntry]) -> usize {
    let of = |i: &Instance| -> usize {
        i.params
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
    let mut bytes = 0;
    walk_entries(entries, |n, _| {
        bytes += n.instance().map_or(0, of);
        ControlFlow::<()>::Continue(())
    });
    bytes
}

pub(crate) fn gesture_live(s: &State) -> bool {
    !s.drag_moved.is_empty()
        || s.wheel_drag.is_some()
        || s.curve_drag.is_some()
        || s.canvas_drag.is_some()
        || s.stack_drag.is_some()
        || s.photo_adjust.active()
        || masks::gesture_live(s)
}

pub(crate) fn gesture_settled(s: &mut State) {
    if !gesture_live(s)
        && let Some(rec) = &s.rec
    {
        s.history.end_gesture(rec, s.engine.as_deref());
    }
}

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
        s.photo_adjust.clear();
        tx.cancel_pointer();
        s.history.waiting = Some((dir, CANCELLED_GESTURE_POLLS));
        tx.wake_after(Duration::ZERO);
        return;
    }
    gesture_settled(s);
    take_step(s, dir);
}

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
    if std::mem::take(&mut s.history.in_gesture)
        && s.engine.is_some()
        && let Some(step) = s.history.undo.pop()
    {
        restore(s, step);
    }
    take_step(s, dir);
    true
}

fn poll_quiet(s: &mut State, tx: &mut Tx) -> bool {
    if !s.history.in_gesture || gesture_live(s) {
        s.history.quiet_since = None;
        return false;
    }
    let since = *s.history.quiet_since.get_or_insert(s.clock);
    if s.clock - since < UNENDED_GESTURE_QUIET_SECS {
        tx.wake_after(Duration::from_secs_f64(UNENDED_GESTURE_QUIET_SECS + 0.02));
        return false;
    }
    gesture_settled(s);
    true
}

fn take_step(s: &mut State, dir: Dir) {
    let Some(rec) = s.rec.as_ref().filter(|_| s.engine.is_some()) else {
        return;
    };
    let now = Step::of(rec);
    let (from, to) = match dir {
        Dir::Undo => (&mut s.history.undo, &mut s.history.redo),
        Dir::Redo => (&mut s.history.redo, &mut s.history.undo),
    };
    if let Some(step) = from.pop() {
        to.push(Step {
            label: step.label.clone(),
            ..now
        });
        restore(s, step);
    }
}

fn restore(s: &mut State, step: Step) {
    let open = s.pending.as_ref().map(|p| p.id()).or(s.selected);
    let tool = open.and_then(|id| Some(s.find_instance(id)?.tool.clone()));
    let pending = s.pending.as_ref().map(|p| p.id());
    let selected = s.selected;
    let guided = (s.guided_open, s.guide_selected);
    let eng = s.engine.clone().expect("history steps are taken only once the engine that upgrades them exists");
    let Some(rec) = &mut s.rec else { return };
    step.restore(rec, eng.registry());
    value_entry::close(s);
    s.instance_menu = false;
    s.stack_drag = None;
    s.clear_drags();
    s.end_original_hold();
    eyedropper::drop_answers(s);
    masks::restored(s);
    let restored = s
        .history
        .restored_selection(pending)
        .filter(|id| s.find_instance(*id).is_some());
    if let Some(id) = restored {
        s.promote_pending(id);
    } else if s.pending.is_none()
        && let Some(tool) = tool
        && selected.is_some_and(|id| s.find_instance(id).is_none())
    {
        let replaced = selected.expect("a selected id that is now missing");
        open_tool(s, &tool);
        if let Some(pending) = s.pending.as_ref().map(|p| p.id()) {
            s.history.remember_pending_stand_in(pending, replaced);
        }
    }
    if let (Some(id), selected) = guided
        && s.pending.as_ref().map(|p| p.id()).or(s.selected) == Some(id)
        && s.find_instance(id).is_some()
    {
        s.guided_open = Some(id);
        s.guide_selected = selected;
    }
    s.edit_rev += 1;
    s.render(Quality::Final);
}

pub(crate) fn can_step(s: &State, dir: Dir) -> bool {
    let pending = s.guides_pending.is_some();
    match dir {
        Dir::Undo => !s.history.steps(dir).is_empty() || pending,
        Dir::Redo => !s.history.steps(dir).is_empty() && !pending,
    }
}

pub(crate) fn jump(s: &mut State, dir: Dir, steps: usize, tx: &mut Tx) {
    if gesture_live(s) || s.history.in_gesture || s.guides_pending.is_some() {
        return;
    }
    for _ in 0..steps.min(s.history.steps(dir).len()) {
        take_step(s, dir);
    }
    tx.instant();
}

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

fn name_step(eng: &Engine, step: &mut Step, after: &EditRecord) -> String {
    let mut before = after.with_stack(std::mem::take(&mut step.stack));
    before.raw = step.raw.take();
    let name = label(eng, &before, after);
    step.raw = before.raw;
    step.stack = before.stack;
    name
}

#[derive(Clone, Copy, PartialEq)]
enum Parent {
    Raw,
    Stack,
    Mask(InstanceId),
}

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

fn items(rec: &EditRecord) -> Vec<(InstanceId, Item<'_>)> {
    let mut out = Vec::new();
    let mut raw_index = 0..;
    rec.walk(|n, slot| {
        let (parent, index) = match slot {
            None => (Parent::Raw, raw_index.next().expect("an unbounded range")),
            Some(slot) => (
                slot.group().map_or(Parent::Stack, |g| Parent::Mask(g.id())),
                slot.index(),
            ),
        };
        let (tool, mask) = match n {
            Node::Instance(_, role) if role.is_part_of_a_mask() => {
                return ControlFlow::<()>::Continue(());
            }
            Node::Instance(i, _) => (Some(i), None),
            Node::Mask(m) => (None, Some(m)),
        };
        out.push((n.id(), Item { parent, index, tool, mask }));
        ControlFlow::Continue(())
    });
    out
}

fn label(eng: &Engine, before: &EditRecord, after: &EditRecord) -> String {
    let (old, new) = (items(before), items(after));
    let find = |list: &[(InstanceId, Item<'_>)], id| list.iter().position(|(i, _)| *i == id);
    let name = |rec: &EditRecord, it: &Item<'_>| match (it.tool, it.mask) {
        (Some(i), _) => crate::instance_name(eng, rec, i),
        (_, Some(m)) => masks::mask_title(rec, m.id()),
        _ => String::new(),
    };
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
                return format!("Edit {}", masks::mask_title(after, y.id()));
            }
            (.., Some(x), Some(y)) if x.name != y.name => {
                return format!("Rename {}", masks::mask_title(after, y.id()));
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

fn instance_label(eng: &Engine, rec: &EditRecord, before: &Instance, after: &Instance) -> String {
    let name = || crate::instance_name(eng, rec, after);
    if before.name != after.name {
        return format!("Rename {}", name());
    }
    eng.registry()
        .tool(&after.tool)
        .and_then(|d| changed_label(&d.params, &|k| before.params.at(&prism_core::ParamPath::key(k)), &|k| after.params.at(&prism_core::ParamPath::key(k))))
        .unwrap_or_else(name)
}

type ValueOf<'a> = &'a dyn Fn(&str) -> Option<&'a ParamValue>;

fn changed_label(specs: &[ParamSpec], before: ValueOf, after: ValueOf) -> Option<String> {
    let mut changed = specs
        .iter()
        .filter(|p| before(&p.key) != after(&p.key));
    let (spec, None) = (changed.next()?, changed.next()) else {
        return None;
    };
    match (&spec.kind, before(&spec.key), after(&spec.key)) {
        (
            ParamKind::Struct { fields, .. },
            Some(ParamValue::Struct(b)),
            Some(ParamValue::Struct(a)),
        ) => changed_label(fields, &|k| b.get(k), &|k| a.get(k)).or_else(|| Some(spec.label.clone())),
        _ => Some(spec.label.clone()),
    }
}

pub(crate) fn buttons(s: &State) -> [El; 2] {
    let button = |key, icon, label, dir| {
        let b = header_button(s, key, icon, label, false);
        if !can_step(s, dir) {
            b.disabled(true).opacity(0.4)
        } else {
            b.on_press(move |s: &mut State, tx: &mut Tx| step(s, dir, tx))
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
