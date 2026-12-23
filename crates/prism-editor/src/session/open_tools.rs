use crate::stack::add_in_the_usual_order;
use prism_core::edit::{EditRecord, InstanceId, Place};
use prism_core::{Instance, Registry};
use std::cell::OnceCell;
use std::sync::Arc;

#[derive(Clone, Debug)]
pub(crate) struct PendingTool {
    instance: Instance,
    place: Place,
    record_with_it: OnceCell<Arc<EditRecord>>,
}

impl PendingTool {
    pub(super) fn new(instance: Instance, place: Place) -> Self {
        Self {
            instance,
            place,
            record_with_it: OnceCell::new(),
        }
    }

    pub(crate) fn instance(&self) -> &Instance {
        &self.instance
    }

    pub(super) fn instance_mut(&mut self) -> &mut Instance {
        self.record_with_it = OnceCell::new();
        &mut self.instance
    }

    pub(crate) fn place(&self) -> Place {
        self.place
    }

    pub(super) fn record_with_it(&self, rec: &EditRecord, registry: &Registry) -> &Arc<EditRecord> {
        self.record_with_it.get_or_init(|| {
            let mut with = rec.clone();
            with.edit(registry, |with| {
                assert!(
                    add_in_the_usual_order(with, registry, self.place, self.instance.clone()),
                    "a pending tool's place is in the record"
                )
            });
            Arc::new(with)
        })
    }
}

#[derive(Clone, Debug)]
pub(crate) enum OpenTool {
    Committed(InstanceId),
    Pending(PendingTool),
}

impl OpenTool {
    pub(crate) fn id(&self) -> InstanceId {
        match self {
            OpenTool::Committed(id) => *id,
            OpenTool::Pending(p) => p.instance.id(),
        }
    }

    pub(crate) fn committed(&self) -> Option<InstanceId> {
        match self {
            OpenTool::Committed(id) => Some(*id),
            OpenTool::Pending(_) => None,
        }
    }

    pub(crate) fn pending(&self) -> Option<&PendingTool> {
        match self {
            OpenTool::Pending(p) => Some(p),
            OpenTool::Committed(_) => None,
        }
    }

    fn pending_mut(&mut self) -> Option<&mut PendingTool> {
        match self {
            OpenTool::Pending(p) => Some(p),
            OpenTool::Committed(_) => None,
        }
    }
}

#[derive(Default)]
pub(crate) struct OpenTools {
    active: Option<OpenTool>,
    beside_the_active: Vec<OpenTool>,
}

impl OpenTools {
    pub(crate) fn active(&self) -> Option<&OpenTool> {
        self.active.as_ref()
    }

    pub(crate) fn beside_the_active(&self) -> &[OpenTool] {
        &self.beside_the_active
    }

    pub(super) fn pending(&self, id: InstanceId) -> Option<&PendingTool> {
        self.active
            .iter()
            .chain(&self.beside_the_active)
            .filter_map(OpenTool::pending)
            .find(|p| p.instance.id() == id)
    }

    pub(super) fn all_pending_mut(&mut self) -> impl Iterator<Item = &mut PendingTool> {
        self.active
            .iter_mut()
            .chain(&mut self.beside_the_active)
            .filter_map(OpenTool::pending_mut)
    }

    pub(super) fn the_record_changed(&mut self) {
        for pending in self.all_pending_mut() {
            pending.record_with_it = OnceCell::new();
        }
    }

    pub(super) fn activate(&mut self, tool: OpenTool) {
        assert!(
            self.active.as_ref().and_then(OpenTool::pending).is_none(),
            "a pending tool is dropped or set aside before another tool opens"
        );
        self.beside_the_active.retain(|t| t.id() != tool.id());
        self.active = Some(tool);
    }

    pub(super) fn open_beside_the_active(&mut self, tool: OpenTool) {
        self.beside_the_active.push(tool);
    }

    pub(super) fn set_the_active_aside(&mut self) {
        self.beside_the_active.extend(self.active.take());
    }

    pub(super) fn bring_forward(&mut self, id: InstanceId) -> bool {
        let Some(at) = self.beside_the_active.iter().position(|t| t.id() == id) else {
            return false;
        };
        let tool = self.beside_the_active.remove(at);
        self.set_the_active_aside();
        self.active = Some(tool);
        true
    }

    pub(super) fn replace(&mut self, id: InstanceId, with: OpenTool) -> bool {
        let found = self
            .active
            .iter_mut()
            .chain(&mut self.beside_the_active)
            .find(|t| t.id() == id);
        found.map(|tool| *tool = with).is_some()
    }

    pub(super) fn close_the_active(&mut self) -> Option<OpenTool> {
        self.active.take()
    }

    pub(super) fn close_beside_the_active(
        &mut self,
        closes: impl Fn(&OpenTool) -> bool,
    ) -> Vec<OpenTool> {
        self.beside_the_active
            .extract_if(.., |tool| closes(tool))
            .collect()
    }
}
