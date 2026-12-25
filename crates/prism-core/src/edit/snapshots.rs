use super::walk::walk_instances_mut;
use super::{EditRecord, IdError, RawBlock, RecordEdit, StackEntry, check_instance_ids};
use crate::registry::Registry;
use serde::{Deserialize, Serialize};
use std::collections::HashSet;
use std::ops::ControlFlow;

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub struct SnapshotId(u64);

impl SnapshotId {
    pub fn number(self) -> u64 {
        self.0
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct UnixSeconds(pub i64);

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Snapshot {
    id: SnapshotId,
    name: String,
    taken_at: UnixSeconds,
    raw: Option<RawBlock>,
    stack: Vec<StackEntry>,
}

impl Snapshot {
    pub fn id(&self) -> SnapshotId {
        self.id
    }

    pub fn name(&self) -> &str {
        &self.name
    }

    pub fn taken_at(&self) -> UnixSeconds {
        self.taken_at
    }

    pub fn raw(&self) -> Option<&RawBlock> {
        self.raw.as_ref()
    }

    pub fn stack(&self) -> &[StackEntry] {
        &self.stack
    }

    pub(super) fn upgrade_instances(&mut self, registry: &Registry) {
        walk_instances_mut(self.raw.as_mut(), &mut self.stack, |inst, _| {
            registry.upgrade_instance(inst);
            ControlFlow::<()>::Continue(())
        });
    }

    pub fn is_what_the_photo_shows(&self, rec: &EditRecord) -> bool {
        self.raw == rec.raw && self.stack == rec.stack
    }
}

impl EditRecord {
    pub fn snapshots(&self) -> &[Snapshot] {
        &self.snapshots
    }

    pub fn snapshot(&self, id: SnapshotId) -> Option<&Snapshot> {
        self.snapshots.iter().find(|s| s.id == id)
    }

    pub fn draws_the_same_as(&self, other: &EditRecord) -> bool {
        self.source == other.source
            && self.working == other.working
            && self.output == other.output
            && self.dynamic_range == other.dynamic_range
            && self.raw == other.raw
            && self.stack == other.stack
    }

    pub(super) fn check_snapshot_ids(&self) -> Result<(), IdError> {
        let next_id = self.next_id;
        let mut seen = HashSet::new();
        (self.snapshots.iter()).try_for_each(|s| {
            if s.id.0 >= next_id {
                return Err(IdError::SnapshotNotBelowNext { id: s.id, next_id });
            }
            if !seen.insert(s.id) {
                return Err(IdError::DuplicateSnapshot(s.id));
            }
            check_instance_ids(s.raw.as_ref(), &s.stack, next_id)
        })
    }
}

impl RecordEdit<'_> {
    pub fn take_snapshot(&mut self, name: String, taken_at: UnixSeconds) -> SnapshotId {
        let id = SnapshotId(self.rec.alloc_id().number());
        let snapshot = Snapshot {
            id,
            name,
            taken_at,
            raw: self.rec.raw.clone(),
            stack: self.rec.stack.clone(),
        };
        self.rec.snapshots.push(snapshot);
        id
    }

    pub fn rename_snapshot(&mut self, id: SnapshotId, name: String) {
        if let Some(snapshot) = self.rec.snapshots.iter_mut().find(|s| s.id == id) {
            snapshot.name = name;
        }
    }

    pub fn delete_snapshot(&mut self, id: SnapshotId) {
        self.rec.snapshots.retain(|s| s.id != id);
    }

    pub fn go_back_to_snapshot(&mut self, id: SnapshotId) -> bool {
        let Some(snapshot) = self.rec.snapshot(id).cloned() else {
            return false;
        };
        self.rec.raw = snapshot.raw;
        self.rec.stack = snapshot.stack;
        true
    }
}
