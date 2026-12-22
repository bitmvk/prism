use crate::follow_context::{
    ContextNotFollowed, ContextsAt, ContextsSeen, GestureFollowing, GestureStartContexts,
    follow_a_changed_context, follow_and_say_what_was_written,
};
use crate::history::{Dir, History};
use crate::stack::add_in_the_usual_order;
use prism_core::edit::{EditRecord, InstanceId, Place, RecordEdit};
use prism_core::tool::Caller;
use prism_core::{Engine, Instance, Registry};
use std::cell::OnceCell;
use std::collections::HashMap;
use std::ops::ControlFlow;
use std::sync::Arc;
use std::sync::atomic::{AtomicU64, Ordering};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Progress {
    GestureStep,
    GestureStepDrawnByAnOverlay,
    Completed,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Undo {
    Recorded,
    NotRecorded,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct Change {
    pub(crate) progress: Progress,
    pub(crate) undo: Undo,
    dragged: Option<InstanceId>,
}

impl Change {
    pub(crate) const COMPLETED: Self = Self::recorded(Progress::Completed);
    pub(crate) const OUTSIDE_UNDO: Self = Self {
        progress: Progress::Completed,
        undo: Undo::NotRecorded,
        dragged: None,
    };

    pub(crate) const fn recorded(progress: Progress) -> Self {
        Self {
            progress,
            undo: Undo::Recorded,
            dragged: None,
        }
    }

    pub(crate) const fn dragging(self, instance: InstanceId) -> Self {
        Self {
            dragged: Some(instance),
            ..self
        }
    }
}

fn next_version() -> u64 {
    static NEXT: AtomicU64 = AtomicU64::new(ContentVersion::BEFORE_ANY.0 + 1);
    NEXT.fetch_add(1, Ordering::Relaxed)
}

#[must_use]
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum PendingAfterChange {
    Kept,
    ItsPlaceIsGone,
    ItsToolIsGone,
}

#[must_use]
pub(crate) struct Applied<T> {
    pub(crate) out: Option<T>,
    pub(crate) pending: PendingAfterChange,
}

impl<T> Applied<T> {
    fn nothing_applied() -> Self {
        Self {
            out: None,
            pending: PendingAfterChange::Kept,
        }
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub(crate) struct ContentVersion(u64);

impl ContentVersion {
    pub(crate) const BEFORE_ANY: Self = Self(0);

    pub(crate) fn next() -> Self {
        Self(next_version())
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub(crate) struct DrawnVersion(u64);

impl DrawnVersion {
    #[cfg(test)]
    pub(crate) fn next() -> Self {
        Self(next_version())
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
pub(crate) struct OverlayDrawnVersion(u64);

#[derive(Clone, Default)]
pub(crate) struct DrawnVersionWatch(Arc<AtomicU64>);

impl DrawnVersionWatch {
    pub(crate) fn moved_past(&self, version: DrawnVersion) -> bool {
        self.0.load(Ordering::SeqCst) != version.0
    }

    fn now(&self) -> DrawnVersion {
        DrawnVersion(self.0.load(Ordering::SeqCst))
    }

    fn advance(&self) {
        self.0.store(next_version(), Ordering::SeqCst);
    }

    fn fresh() -> Self {
        let watch = Self::default();
        watch.advance();
        watch
    }
}

struct GestureStart {
    at: Arc<GestureStartContexts>,
    version: ContentVersion,
    drawn_by_an_overlay: bool,
    following: GestureFollowing,
    committed_the_pending_tool: Option<PendingTool>,
}

impl GestureStart {
    fn of(rec: &Arc<EditRecord>, contexts: ContextsAt, version: ContentVersion) -> Self {
        Self {
            at: Arc::new(GestureStartContexts {
                record: rec.clone(),
                contexts,
            }),
            version,
            drawn_by_an_overlay: false,
            following: GestureFollowing::default(),
            committed_the_pending_tool: None,
        }
    }

    fn content(&self) -> &EditRecord {
        &self.at.record
    }
}

#[derive(Clone, Debug)]
pub(crate) struct PendingTool {
    instance: Instance,
    place: Place,
}

impl PendingTool {
    pub(crate) fn instance(&self) -> &Instance {
        &self.instance
    }

    pub(crate) fn place(&self) -> Place {
        self.place
    }
}

#[derive(Clone, Debug, Default)]
pub(crate) enum OpenTool {
    #[default]
    Nothing,
    Committed(InstanceId),
    Pending(PendingTool),
}

impl OpenTool {
    pub(crate) fn id(&self) -> Option<InstanceId> {
        match self {
            OpenTool::Nothing => None,
            OpenTool::Committed(id) => Some(*id),
            OpenTool::Pending(p) => Some(p.instance.id()),
        }
    }

    pub(crate) fn committed(&self) -> Option<InstanceId> {
        match self {
            OpenTool::Committed(id) => Some(*id),
            OpenTool::Nothing | OpenTool::Pending(_) => None,
        }
    }

    fn pending(&self) -> Option<&PendingTool> {
        match self {
            OpenTool::Pending(p) => Some(p),
            OpenTool::Nothing | OpenTool::Committed(_) => None,
        }
    }
}

struct RunningGesture {
    dragged: Option<InstanceId>,
}

#[derive(Default)]
pub(crate) struct Document {
    rec: Option<Arc<EditRecord>>,
    open: OpenTool,
    history: History,
    content: ContentVersion,
    drawn: DrawnVersionWatch,
    overlay_drawn: OverlayDrawnVersion,
    running_gesture: Option<RunningGesture>,
    gesture_start: Option<GestureStart>,
    with_pending: OnceCell<Arc<EditRecord>>,
    contexts_not_followed: Vec<ContextNotFollowed>,
    baked_outside_undo: HashMap<InstanceId, BakeThatLandedOutsideUndo>,
}

impl Document {
    pub(crate) fn open(&mut self, rec: EditRecord) {
        *self = Self {
            rec: Some(Arc::new(rec)),
            content: ContentVersion::next(),
            drawn: DrawnVersionWatch::fresh(),
            ..Self::default()
        };
    }

    pub(crate) fn rec(&self) -> Option<&EditRecord> {
        self.rec.as_deref()
    }

    #[cfg(test)]
    pub(crate) fn record_behind_the_apps_back(&mut self) -> &mut EditRecord {
        self.with_pending = OnceCell::new();
        EditRecord::copy_on_write(self.rec.as_mut().expect("an open photo"))
    }

    pub(crate) fn snapshot(&self) -> Option<Arc<EditRecord>> {
        self.rec.clone()
    }

    pub(crate) fn content_version(&self) -> ContentVersion {
        self.content
    }

    pub(crate) fn drawn_version(&self) -> DrawnVersion {
        self.drawn.now()
    }

    pub(crate) fn overlay_drawn_version(&self) -> OverlayDrawnVersion {
        self.overlay_drawn
    }

    pub(crate) fn drawn_version_watch(&self) -> DrawnVersionWatch {
        self.drawn.clone()
    }

    pub(crate) fn redraw(&mut self) {
        self.drawn.advance();
    }

    pub(crate) fn gesture_running(&self) -> bool {
        self.running_gesture.is_some()
    }

    pub(crate) fn live_edit(&self) -> Option<InstanceId> {
        self.running_gesture.as_ref()?.dragged
    }

    pub(crate) fn history(&self) -> &History {
        &self.history
    }

    pub(crate) fn history_mut(&mut self) -> &mut History {
        &mut self.history
    }

    pub(in crate::session) fn apply<T>(
        &mut self,
        eng: &Engine,
        change: Change,
        f: impl FnOnce(&mut RecordEdit<'_>) -> T,
    ) -> Applied<T> {
        let Some(rec) = self.rec.as_ref() else {
            return Applied::nothing_applied();
        };
        let in_a_gesture = change.undo == Undo::Recorded
            && (change.progress != Progress::Completed || self.gesture_start.is_some());
        let seen = match in_a_gesture {
            true => {
                let start = self.gesture_start.get_or_insert_with(|| {
                    GestureStart::of(
                        rec,
                        ContextsAt::computed_now(eng, Caller::Gesture, rec),
                        self.content,
                    )
                });
                ContextsSeen::during_a_gesture_step(
                    eng,
                    start.at.clone(),
                    rec,
                    start.following.clone(),
                )
            }
            false => ContextsSeen::before_the_record_changes(rec),
        };
        self.apply_since(eng, change, &seen, f)
    }

    pub(in crate::session) fn apply_since<T>(
        &mut self,
        eng: &Engine,
        change: Change,
        seen: &ContextsSeen,
        f: impl FnOnce(&mut RecordEdit<'_>) -> T,
    ) -> Applied<T> {
        if change.undo == Undo::NotRecorded {
            return self.apply_outside_undo(eng, change, seen, f);
        }
        let Some(rec) = self.rec.as_mut() else {
            return Applied::nothing_applied();
        };
        let gesture_start = &self.gesture_start;
        let contexts_now = || match gesture_start {
            Some(start) if Arc::ptr_eq(&start.at.record, rec) => start.at.contexts.clone(),
            _ => ContextsAt::computed_now(eng, Caller::Gesture, rec),
        };
        self.history.before_edit(rec, contexts_now);
        let before = match change.progress {
            Progress::Completed => Some(rec.clone()),
            progress => {
                let start = self.gesture_start.get_or_insert_with(|| {
                    GestureStart::of(
                        rec,
                        ContextsAt::computed_now(eng, Caller::Gesture, rec),
                        self.content,
                    )
                });
                start.drawn_by_an_overlay |= progress == Progress::GestureStepDrawnByAnOverlay;
                None
            }
        };
        let (out, followed) = EditRecord::copy_on_write(rec).edit(eng.registry(), |rec| {
            let out = f(rec);
            (
                out,
                follow_and_say_what_was_written(eng, Caller::Gesture, rec, seen),
            )
        });
        if let Some(start) = &mut self.gesture_start {
            start.following.note(&followed);
        }
        self.contexts_not_followed.extend(followed.not_followed);
        if let Some(before) = &before {
            for id in rebaked_instances(before, rec) {
                self.baked_outside_undo.remove(&id);
            }
        }
        self.with_pending = OnceCell::new();
        self.running_gesture = match change.progress {
            Progress::GestureStep | Progress::GestureStepDrawnByAnOverlay => Some(RunningGesture {
                dragged: change.dragged,
            }),
            Progress::Completed => None,
        };
        if change.progress == Progress::Completed {
            self.history.end_gesture(rec, Some(eng));
        }
        match (before, change.progress) {
            (Some(before), _) => self.complete_gesture(&before),
            (None, Progress::GestureStepDrawnByAnOverlay) => {
                self.content = ContentVersion::next();
                self.overlay_drawn = OverlayDrawnVersion(next_version());
            }
            (None, _) => {
                self.content = ContentVersion::next();
                self.drawn.advance();
            }
        }
        Applied {
            out: Some(out),
            pending: self.pending_after_the_record_changed(),
        }
    }

    fn apply_outside_undo<T>(
        &mut self,
        eng: &Engine,
        change: Change,
        seen: &ContextsSeen,
        f: impl FnOnce(&mut RecordEdit<'_>) -> T,
    ) -> Applied<T> {
        assert_eq!(
            change.progress,
            Progress::Completed,
            "a change outside undo is never a step of a gesture"
        );
        let Some(rec) = self.rec.as_mut() else {
            return Applied::nothing_applied();
        };
        let before = rec.clone();
        let (out, not_followed) = EditRecord::copy_on_write(rec).edit(eng.registry(), |rec| {
            let out = f(rec);
            (
                out,
                follow_a_changed_context(eng, Caller::Gesture, rec, seen),
            )
        });
        self.contexts_not_followed.extend(not_followed);
        self.with_pending = OnceCell::new();
        for id in rebaked_instances(&before, rec) {
            if let Some(inst) = rec.find(id) {
                self.baked_outside_undo
                    .insert(id, BakeThatLandedOutsideUndo::of(inst));
            }
        }
        if *before != **rec {
            self.content = ContentVersion::next();
            self.drawn.advance();
        }
        Applied {
            out: Some(out),
            pending: self.pending_after_the_record_changed(),
        }
    }

    fn complete_gesture(&mut self, before_this_change: &EditRecord) {
        let Some(rec) = self.rec.as_deref() else {
            return;
        };
        let changed_by_this = *before_this_change != *rec;
        let (start_version, drawn_by_an_overlay, same_as_start) = match self.gesture_start.take() {
            Some(start) => (
                start.version,
                start.drawn_by_an_overlay,
                *start.content() == *rec,
            ),
            None => (self.content, false, !changed_by_this),
        };
        self.content = if same_as_start {
            start_version
        } else {
            ContentVersion::next()
        };
        if changed_by_this || (drawn_by_an_overlay && !same_as_start) {
            self.drawn.advance();
        }
    }

    pub(crate) fn take_contexts_not_followed(&mut self) -> Vec<ContextNotFollowed> {
        std::mem::take(&mut self.contexts_not_followed)
    }

    pub(crate) fn end_gesture(&mut self, eng: Option<&Engine>) {
        self.running_gesture = None;
        let Some(rec) = &self.rec else { return };
        self.history.end_gesture(rec, eng);
        let Some(start) = self.gesture_start.take() else {
            return;
        };
        if *start.content() == **rec {
            self.content = start.version;
        } else if start.drawn_by_an_overlay {
            self.drawn.advance();
        }
    }

    pub(in crate::session) fn take_history_steps(
        &mut self,
        dir: Dir,
        steps: usize,
        eng: &Engine,
    ) -> Applied<()> {
        let Some(now) = self.rec.as_ref() else {
            return Applied::nothing_applied();
        };
        let Some((before, its_contexts)) = self.history.take(dir, steps, now, || {
            ContextsAt::computed_now(eng, Caller::Gesture, now)
        }) else {
            return Applied::nothing_applied();
        };
        self.restore(&before, its_contexts, eng)
    }

    pub(in crate::session) fn abandon_gesture(&mut self, eng: &Engine) -> Applied<()> {
        let Some((before, its_contexts)) = self.history.abandon_gesture() else {
            return Applied::nothing_applied();
        };
        self.restore(&before, its_contexts, eng)
    }

    pub(in crate::session) fn take_back_the_gesture(&mut self, eng: &Engine) -> Applied<()> {
        let was_pending =
            (self.gesture_start.as_mut()).and_then(|start| start.committed_the_pending_tool.take());
        let taken_back = self.abandon_gesture(eng);
        let (Some(()), Some(pending)) = (taken_back.out, was_pending) else {
            return taken_back;
        };
        self.open = OpenTool::Pending(pending);
        self.with_pending = OnceCell::new();
        Applied {
            out: Some(()),
            pending: self.pending_after_the_record_changed(),
        }
    }

    fn restore(&mut self, to: &EditRecord, its_contexts: ContextsAt, eng: &Engine) -> Applied<()> {
        let Some(rec) = self.rec.as_mut() else {
            return Applied::nothing_applied();
        };
        let now = rec.clone();
        let host = eng.host_data();
        let baked_outside_undo = &self.baked_outside_undo;
        let not_followed = EditRecord::copy_on_write(rec).edit(eng.registry(), |rec| {
            rec.set_raw(to.raw().cloned());
            rec.set_stack(to.stack().to_vec());
            rec.merge_blobs(to.blobs());
            rec.keep_bakes_that_still_hold(&now, &host, |baked| {
                baked_outside_undo
                    .get(&baked.id())
                    .is_some_and(|landed| *landed == BakeThatLandedOutsideUndo::of(baked))
            });
            follow_a_changed_context(
                eng,
                Caller::Gesture,
                rec,
                &ContextsSeen::Computed(its_contexts),
            )
        });
        self.contexts_not_followed.extend(not_followed);
        self.with_pending = OnceCell::new();
        self.running_gesture = None;
        self.gesture_start = None;
        self.content = ContentVersion::next();
        self.drawn.advance();
        Applied {
            out: Some(()),
            pending: self.pending_after_the_record_changed(),
        }
    }

    pub(in crate::session) fn follow_a_tool_reload(
        &mut self,
        reloaded: &Engine,
    ) -> PendingAfterChange {
        if self.apply(reloaded, Change::OUTSIDE_UNDO, |_| {}).pending
            == PendingAfterChange::ItsPlaceIsGone
        {
            return PendingAfterChange::ItsPlaceIsGone;
        }
        let OpenTool::Pending(pending) = &mut self.open else {
            return PendingAfterChange::Kept;
        };
        if reloaded.registry().tool(pending.instance.tool()).is_none() {
            return PendingAfterChange::ItsToolIsGone;
        }
        reloaded.registry().upgrade_instance(&mut pending.instance);
        self.with_pending = OnceCell::new();
        PendingAfterChange::Kept
    }

    fn pending_after_the_record_changed(&self) -> PendingAfterChange {
        match (self.open.pending(), self.rec.as_deref()) {
            (Some(pending), Some(rec)) if !rec.has_place(pending.place) => {
                PendingAfterChange::ItsPlaceIsGone
            }
            _ => PendingAfterChange::Kept,
        }
    }

    pub(crate) fn open_tool(&self) -> &OpenTool {
        &self.open
    }

    pub(crate) fn find_committed(&self, id: InstanceId) -> Option<&Instance> {
        self.rec()?.find(id)
    }

    pub(crate) fn open_the_committed(&mut self, id: InstanceId) {
        assert!(
            self.open.pending().is_none(),
            "a pending tool is dropped through Session::drop_pending before another tool opens"
        );
        self.open = OpenTool::Committed(id);
    }

    pub(crate) fn close_the_committed(&mut self) {
        if self.open.committed().is_some() {
            self.open = OpenTool::Nothing;
        }
    }

    pub(crate) fn pending(&self) -> Option<&Instance> {
        self.open.pending().map(PendingTool::instance)
    }

    pub(crate) fn pending_place(&self, id: InstanceId) -> Option<Place> {
        self.open
            .pending()
            .filter(|p| p.instance.id() == id)
            .map(PendingTool::place)
    }

    pub(crate) fn is_pending(&self, id: InstanceId) -> bool {
        self.pending_place(id).is_some()
    }

    pub(crate) fn mint_pending(
        &mut self,
        def: &prism_core::tool::ToolDef,
        place: Place,
    ) -> Option<&Instance> {
        let instance = EditRecord::copy_on_write(self.rec.as_mut()?).instance(def);
        self.with_pending = OnceCell::new();
        self.open = OpenTool::Pending(PendingTool { instance, place });
        self.pending()
    }

    pub(in crate::session) fn drop_pending(&mut self) -> Option<Instance> {
        let pending = self.take_pending()?;
        self.with_pending = OnceCell::new();
        Some(pending.instance)
    }

    fn take_pending(&mut self) -> Option<PendingTool> {
        match std::mem::take(&mut self.open) {
            OpenTool::Pending(pending) => Some(pending),
            other => {
                self.open = other;
                None
            }
        }
    }

    pub(in crate::session) fn commit_pending<T>(
        &mut self,
        eng: &Engine,
        change: Change,
        set: impl FnOnce(&mut Instance) -> Result<(), T>,
    ) -> Option<Result<(), T>> {
        let mut pending = self.take_pending()?;
        let before = pending.clone();
        if let Err(refused) = set(&mut pending.instance) {
            self.open = OpenTool::Pending(pending);
            return Some(Err(refused));
        }
        let PendingTool { instance, place } = pending;
        let id = instance.id();
        let Applied { out, pending } = self.apply(eng, change, |rec| {
            assert!(
                add_in_the_usual_order(rec, eng.registry(), place, instance),
                "a pending tool's place is in the record"
            )
        });
        assert_eq!(
            pending,
            PendingAfterChange::Kept,
            "a committed pending tool leaves no pending tool behind"
        );
        if out.is_some() {
            self.open = OpenTool::Committed(id);
            if let Some(start) = &mut self.gesture_start {
                start.committed_the_pending_tool = Some(before);
            }
        }
        out.map(Ok)
    }

    pub(crate) fn rec_with_pending(&self, registry: &Registry) -> Option<&EditRecord> {
        self.snapshot_with_pending_ref(registry).map(|rec| &**rec)
    }

    pub(crate) fn snapshot_with_pending(&self, registry: &Registry) -> Option<Arc<EditRecord>> {
        self.snapshot_with_pending_ref(registry).cloned()
    }

    fn snapshot_with_pending_ref(&self, registry: &Registry) -> Option<&Arc<EditRecord>> {
        let rec = self.rec.as_ref()?;
        let Some(PendingTool { instance, place }) = self.open.pending() else {
            return Some(rec);
        };
        Some(self.with_pending.get_or_init(|| {
            let mut with = EditRecord::clone(rec);
            with.edit(registry, |with| {
                assert!(
                    add_in_the_usual_order(with, registry, *place, instance.clone()),
                    "a pending tool's place is in the record"
                )
            });
            Arc::new(with)
        }))
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
struct BakeThatLandedOutsideUndo(Vec<prism_core::params::BlobRef>);

impl BakeThatLandedOutsideUndo {
    fn of(inst: &Instance) -> Self {
        let blobs = inst.params().values().filter_map(|v| match v {
            prism_core::ParamValue::Blob(Some(r)) => Some(r.clone()),
            _ => None,
        });
        Self(blobs.collect())
    }
}

fn rebaked_instances(before: &EditRecord, after: &EditRecord) -> Vec<InstanceId> {
    let mut rebaked = Vec::new();
    after.walk(|node, _| {
        if let Some(inst) = node.instance()
            && before
                .find(inst.id())
                .is_none_or(|was| was.bake_read() != inst.bake_read())
        {
            rebaked.push(inst.id());
        }
        ControlFlow::<()>::Continue(())
    });
    rebaked
}

#[cfg(test)]
mod tests;
