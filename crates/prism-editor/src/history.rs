use crate::UiIcon;
use crate::Unavailable;
use crate::document::Change;
use crate::follow_context::{ContextsAt, ContextsSeen};
use crate::kept::{Kept, Versioned};
use crate::needs::Needs;
use crate::{State, eyedropper, header_button, masks, open_tool, value_entry};
use prism_core::edit::{
    EditRecord, InstanceId, MaskStack, Node, RecordEdit, SnapshotId, StackEntry, walk_entries,
};
use prism_core::params::{ParamKind, ParamSpec, ParamValue};
use prism_core::tool::Caller;
use prism_core::{Engine, Instance};
use rune::{El, Tx};
use std::ops::ControlFlow;
use std::sync::Arc;
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::Duration;

const UNDO_STEPS_PER_PHOTO: usize = 100;
const UNDO_STROKE_BYTES_MAX: usize = 32 << 20;

const UNENDED_GESTURE_QUIET_SECS: f64 = 0.3;

const CANCELLED_GESTURE_POLLS: u8 = 3;

#[derive(Clone, Debug)]
struct Step {
    before: Arc<EditRecord>,
    its_contexts: ContextsAt,
    label: Option<String>,
}

impl Step {
    fn of(rec: &Arc<EditRecord>, its_contexts: ContextsAt) -> Self {
        Self {
            before: rec.clone(),
            its_contexts,
            label: None,
        }
    }

    fn is(&self, rec: &EditRecord) -> bool {
        self.before.raw() == rec.raw() && self.before.stack() == rec.stack()
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Dir {
    Undo,
    Redo,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct StepsVersion(u64);

impl StepsVersion {
    fn next() -> Self {
        static NEXT: AtomicU64 = AtomicU64::new(1);
        Self(NEXT.fetch_add(1, Ordering::Relaxed))
    }
}

#[derive(Debug, Default, PartialEq)]
pub(crate) struct Labels {
    pub(crate) done: Vec<String>,
    pub(crate) undone: Vec<String>,
}

pub(crate) struct History {
    undo: Vec<Step>,
    redo: Vec<Step>,
    steps_version: StepsVersion,
    labels: Kept<(StepsVersion, bool), Labels>,
    in_gesture: bool,
    quiet_since: Option<f64>,
    waiting: Option<(Dir, u8)>,
    pending_stand_in: Option<(InstanceId, InstanceId)>,
}

impl Default for History {
    fn default() -> Self {
        Self {
            undo: Vec::new(),
            redo: Vec::new(),
            steps_version: StepsVersion::next(),
            labels: Kept::new(crate::test_seam::Seen::HistoryLabelsListed),
            in_gesture: false,
            quiet_since: None,
            waiting: None,
            pending_stand_in: None,
        }
    }
}

impl History {
    pub(crate) fn steps_version(&self) -> StepsVersion {
        self.steps_version
    }

    pub(crate) fn in_gesture(&self) -> bool {
        self.in_gesture
    }

    pub(crate) fn before_the_gesture(&self) -> Option<&EditRecord> {
        let step = self.undo.last().filter(|_| self.in_gesture)?;
        Some(&step.before)
    }

    pub(crate) fn waits_for_a_cancelled_gesture(&self) -> bool {
        self.waiting.is_some()
    }

    pub(crate) fn remember_pending_stand_in(&mut self, pending: InstanceId, selected: InstanceId) {
        self.pending_stand_in = Some((pending, selected));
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

    pub(crate) fn join_last(&mut self) {
        if !self.undo.is_empty() {
            self.in_gesture = true;
        }
    }

    pub(crate) fn before_edit(
        &mut self,
        rec: &Arc<EditRecord>,
        its_contexts: impl FnOnce() -> ContextsAt,
    ) {
        self.quiet_since = None;
        if !self.in_gesture {
            self.undo.push(Step::of(rec, its_contexts()));
            self.steps_version = StepsVersion::next();
            self.in_gesture = true;
        }
    }

    pub(crate) fn end_gesture(&mut self, rec: &EditRecord, eng: Option<&Engine>) {
        if let Some(eng) = eng {
            eng.end_gesture();
        }
        if !std::mem::take(&mut self.in_gesture) {
            return;
        }
        self.steps_version = StepsVersion::next();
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
        let mut bytes: usize = self
            .undo
            .iter()
            .map(|s| stroke_bytes(s.before.stack()))
            .sum();
        while self.undo.len() > UNDO_STEPS_PER_PHOTO
            || (bytes > UNDO_STROKE_BYTES_MAX && self.undo.len() > 1)
        {
            bytes -= stroke_bytes(self.undo.remove(0).before.stack());
        }
    }

    pub(crate) fn take(
        &mut self,
        dir: Dir,
        steps: usize,
        now: &Arc<EditRecord>,
        now_contexts: impl FnOnce() -> ContextsAt,
    ) -> Option<(Arc<EditRecord>, ContextsAt)> {
        let (from, to) = match dir {
            Dir::Undo => (&mut self.undo, &mut self.redo),
            Dir::Redo => (&mut self.redo, &mut self.undo),
        };
        let steps = steps.min(from.len());
        if steps == 0 {
            return None;
        }
        self.steps_version = StepsVersion::next();
        let mut at = (now.clone(), now_contexts());
        for step in from.drain(from.len() - steps..).rev() {
            let (before, its_contexts) =
                std::mem::replace(&mut at, (step.before, step.its_contexts));
            to.push(Step {
                before,
                its_contexts,
                label: step.label,
            });
        }
        Some(at)
    }

    pub(crate) fn abandon_gesture(&mut self) -> Option<(Arc<EditRecord>, ContextsAt)> {
        if !std::mem::take(&mut self.in_gesture) {
            return None;
        }
        self.steps_version = StepsVersion::next();
        let step = self.undo.pop()?;
        Some((step.before, step.its_contexts))
    }
}

fn stroke_bytes(entries: &[StackEntry]) -> usize {
    let of = |i: &Instance| -> usize {
        i.params()
            .values()
            .map(|v| match v {
                ParamValue::Strokes(s) => s
                    .iter()
                    .map(|s| size_of::<prism_core::params::Stroke>() + size_of_val(&*s.points))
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
        || s.session.drags.stack.is_some()
        || s.session
            .drags
            .photo
            .as_ref()
            .is_some_and(crate::photo_gesture::PhotoGesture::edits_the_photo)
        || masks::gesture_live(s)
}

pub(crate) fn gesture_settled(s: &mut State) {
    if !gesture_live(s) {
        s.session.doc.end_gesture(s.engine.get().map(|e| &**e));
    }
}

pub(crate) fn step(s: &mut State, dir: Dir, tx: &mut Tx) {
    if s.session.guides.cancel_drag().is_some() {
        tx.cancel_pointer();
    }
    if s.session.guides.edits.pending().is_some() {
        if dir == Dir::Undo {
            crate::pending_guides::discard(s);
        }
        return;
    }
    if gesture_live(s) {
        masks::cancel_gesture(s);
        s.session.drags.stack = None;
        crate::photo_adjust::clear(s);
        tx.cancel_pointer();
        s.session.doc.history_mut().waiting = Some((dir, CANCELLED_GESTURE_POLLS));
        tx.wake_after(Duration::ZERO);
        return;
    }
    gesture_settled(s);
    take_steps(s, dir, 1);
}

pub(crate) fn poll(s: &mut State, tx: &mut Tx) -> Needs {
    let Some((dir, polls)) = s.session.doc.history_mut().waiting.take() else {
        return poll_quiet(s, tx);
    };
    if gesture_live(s) && polls > 0 {
        s.session.doc.history_mut().waiting = Some((dir, polls - 1));
        return Needs::REDRAW;
    }
    if let Some(eng) = s.engine.get() {
        eng.end_gesture();
    }
    restore(s, |session, applier, eng| {
        session.abandon_gesture(applier, eng)
    });
    s.end_drags();
    take_steps(s, dir, 1);
    Needs::REBUILD
}

fn poll_quiet(s: &mut State, tx: &mut Tx) -> Needs {
    if !s.session.doc.history().in_gesture || gesture_live(s) {
        s.session.doc.history_mut().quiet_since = None;
        return Needs::NOTHING;
    }
    let clock = s.clock;
    let since = *s.session.doc.history_mut().quiet_since.get_or_insert(clock);
    if s.clock - since < UNENDED_GESTURE_QUIET_SECS {
        tx.wake_after(Duration::from_secs_f64(UNENDED_GESTURE_QUIET_SECS + 0.02));
        return Needs::NOTHING;
    }
    gesture_settled(s);
    Needs::REBUILD
}

pub(crate) fn go_back_to_snapshot(s: &mut State, id: SnapshotId) {
    gesture_settled(s);
    let Some(rec) = s.session.doc.rec() else {
        return;
    };
    let Some(snapshot) = rec.snapshot(id) else {
        return;
    };
    if snapshot.is_what_the_photo_shows(rec) {
        return;
    }
    let label = format!("Restore {}", snapshot.name());
    replace_the_edit(s, label, |rec| {
        rec.go_back_to_snapshot(id);
    });
}

pub(crate) fn reset_the_stack(s: &mut State) {
    gesture_settled(s);
    replace_the_edit(s, crate::save_menu::RESET_STACK.into(), |rec| {
        rec.set_stack(Vec::new())
    });
}

fn replace_the_edit(s: &mut State, label: String, change: impl Fn(&mut RecordEdit)) {
    let (Some(eng), Some(rec)) = (s.engine.cloned(), s.session.doc.rec()) else {
        return;
    };
    let mut then = rec.clone();
    then.edit(eng.registry(), &change);
    let its_contexts = ContextsAt::computed_now(&eng, Caller::Gesture, &then);
    let seen = ContextsSeen::Computed(its_contexts);
    restore(s, |session, applier, eng| {
        let replaced = session.apply_since(applier, eng, Change::COMPLETED, &seen, &change);
        replaced.is_some()
    });
    let history = s.session.doc.history_mut();
    if let Some(step) = history.undo.last_mut() {
        step.label = Some(label);
        history.steps_version = StepsVersion::next();
    }
}

fn take_steps(s: &mut State, dir: Dir, steps: usize) {
    restore(s, |session, applier, eng| {
        session.take_history_steps(applier, dir, steps, eng)
    });
}

fn restore(
    s: &mut State,
    change: impl FnOnce(&mut crate::session::Session, crate::state::ByAStateApplier, &Engine) -> bool,
) {
    let open = s.open_tool_id();
    let tool = open.and_then(|id| Some(s.find_instance(id)?.tool().clone()));
    let pending = s.session.doc.pending().map(|p| p.id());
    let selected = s.open_committed_tool();
    let guided = (
        s.session.guides.open_instance(),
        s.session.guides.selected(),
    );
    s.restore_from_the_history(change, |s| {
        follow_what_the_history_restored(s, tool, pending, selected, guided)
    });
}

fn follow_what_the_history_restored(
    s: &mut State,
    tool: Option<prism_core::tool::ToolId>,
    pending: Option<InstanceId>,
    selected: Option<InstanceId>,
    guided: (Option<InstanceId>, Option<usize>),
) {
    value_entry::close(s);
    s.instance_menu = false;
    s.framing_menu = None;
    s.session.drags.stack = None;
    s.end_drags();
    s.end_original_hold();
    eyedropper::drop_answers(s);
    masks::restored(s);
    if let Some(id) = take_the_tool_a_stand_in_was_standing_for(s, pending) {
        s.open_the_tool_a_stand_in_stood_for(id);
    } else if s.session.doc.pending().is_none()
        && let Some(tool) = tool
        && selected.is_some_and(|id| s.find_instance(id).is_none())
    {
        let replaced = selected.expect("a selected id that is now missing");
        open_tool(s, &tool);
        if let Some(pending) = s.session.doc.pending().map(|p| p.id()) {
            s.session
                .doc
                .history_mut()
                .remember_pending_stand_in(pending, replaced);
        }
    }
    if let (Some(id), selected) = guided
        && s.open_tool_id() == Some(id)
        && s.find_instance(id).is_some()
    {
        s.session.guides.reopen(id, selected);
    }
}

fn take_the_tool_a_stand_in_was_standing_for(
    s: &mut State,
    pending: Option<InstanceId>,
) -> Option<InstanceId> {
    let (stand_in, selected) = s.session.doc.history().pending_stand_in?;
    let still_standing_in =
        pending == Some(stand_in) && s.session.doc.pending().map(|p| p.id()) == Some(stand_in);
    let resolved = still_standing_in && s.find_instance(selected).is_some();
    if resolved || !still_standing_in {
        s.session.doc.history_mut().pending_stand_in = None;
    }
    resolved.then_some(selected)
}

pub(crate) fn can_step(s: &State, dir: Dir) -> bool {
    let pending = s.session.guides.edits.pending().is_some();
    match dir {
        Dir::Undo => !s.session.doc.history().steps(dir).is_empty() || pending,
        Dir::Redo => !s.session.doc.history().steps(dir).is_empty() && !pending,
    }
}

pub(crate) fn jump(s: &mut State, dir: Dir, steps: usize, tx: &mut Tx) {
    if gesture_live(s)
        || s.session.doc.history().in_gesture
        || s.session.guides.edits.pending().is_some()
    {
        return;
    }
    take_steps(s, dir, steps);
    tx.instant();
}

pub(crate) fn labels(s: &State) -> Versioned<Labels> {
    let h = s.session.doc.history();
    let guides_pending = s.session.guides.edits.pending().is_some();
    h.labels.get((h.steps_version, guides_pending), || {
        let mut done: Vec<String> = h.undo.iter().filter_map(|st| st.label.clone()).collect();
        if guides_pending {
            done.push("Guides".into());
        }
        let undone = h
            .redo
            .iter()
            .rev()
            .filter_map(|st| st.label.clone())
            .collect();
        Labels { done, undone }
    })
}

fn name_step(eng: &Engine, step: &Step, after: &EditRecord) -> String {
    label(eng, &step.before, after)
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
            .map(|i| i.enabled())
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
        out.push((
            n.id(),
            Item {
                parent,
                index,
                tool,
                mask,
            },
        ));
        ControlFlow::Continue(())
    });
    out
}

fn label(eng: &Engine, before: &EditRecord, after: &EditRecord) -> String {
    let (old, new) = (items(before), items(after));
    let find = |list: &[(InstanceId, Item<'_>)], id| list.iter().position(|(i, _)| *i == id);
    let name = |rec: &EditRecord, it: &Item<'_>| match (it.tool, it.mask) {
        (Some(i), _) => crate::instance_name(eng, rec, i),
        (_, Some(m)) => masks::MaskNames::of(rec).title(m.id()).to_string(),
        _ => String::new(),
    };
    if let Some(preset) = crate::presets::in_the_stack(after.stack())
        && find(&old, preset.id()).is_none()
    {
        return format!("Preset {}", crate::presets_ui::preset_name(preset));
    }
    for (id, b) in &old {
        if let Some(i) = find(&new, *id)
            && new[i].1.parent != b.parent
        {
            return match new[i].1.parent {
                Parent::Mask(m) => format!("Move to {}", masks::MaskNames::of(after).title(m)),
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
                return format!("Edit {}", masks::MaskNames::of(after).title(y.id()));
            }
            (.., Some(x), Some(y)) if x.name != y.name => {
                return format!("Rename {}", masks::MaskNames::of(after).title(y.id()));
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
    if before.name() != after.name() {
        return format!("Rename {}", name());
    }
    eng.registry()
        .tool(after.tool())
        .and_then(|d| {
            changed_label(
                &d.params,
                &|k| before.params().at(&prism_core::ParamPath::key(k)),
                &|k| after.params().at(&prism_core::ParamPath::key(k)),
            )
        })
        .unwrap_or_else(name)
}

type ValueOf<'a> = &'a dyn Fn(&str) -> Option<&'a ParamValue>;

fn changed_label(specs: &[ParamSpec], before: ValueOf, after: ValueOf) -> Option<String> {
    let mut changed = specs.iter().filter(|p| before(&p.key) != after(&p.key));
    let (spec, None) = (changed.next()?, changed.next()) else {
        return None;
    };
    match (&spec.kind, before(&spec.key), after(&spec.key)) {
        (
            ParamKind::Struct { fields, .. },
            Some(ParamValue::Struct(b)),
            Some(ParamValue::Struct(a)),
        ) => {
            changed_label(fields, &|k| b.get(k), &|k| a.get(k)).or_else(|| Some(spec.label.clone()))
        }
        _ => Some(spec.label.clone()),
    }
}

pub(crate) fn buttons(s: &State) -> [El; 2] {
    let button = |key, icon, label, dir| {
        let b = header_button(s, key, icon, label, false);
        if !can_step(s, dir) {
            b.unavailable()
        } else {
            b.on_press(move |s: &mut State, tx: &mut Tx| step(s, dir, tx))
        }
    };
    [
        button("undo", UiIcon::Undo, "Undo", Dir::Undo),
        button("redo", UiIcon::Redo, "Redo", Dir::Redo),
    ]
}

#[cfg(test)]
mod tests;
