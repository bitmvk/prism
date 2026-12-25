use super::{EditRecord, Instance, InstanceId, MaskStack, RawBlock, StackEntry};
use std::ops::ControlFlow;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Role {
    Demosaic,
    RawTool,
    Tool,
    MaskSource,
    MaskModifier,
}

impl Role {
    pub fn is_part_of_a_mask(self) -> bool {
        matches!(self, Role::MaskSource | Role::MaskModifier)
    }
}

#[derive(Clone, Copy, Debug)]
pub enum Node<'a> {
    Instance(&'a Instance, Role),
    Mask(&'a MaskStack),
}

impl<'a> Node<'a> {
    pub fn id(self) -> InstanceId {
        match self {
            Node::Instance(i, _) => i.id(),
            Node::Mask(m) => m.id,
        }
    }

    pub fn instance(self) -> Option<&'a Instance> {
        match self {
            Node::Instance(i, _) => Some(i),
            Node::Mask(_) => None,
        }
    }
}

#[derive(Clone, Copy)]
pub struct Slot<'a, 's> {
    entries: &'a [StackEntry],
    index: usize,
    outer: Option<&'s Slot<'a, 's>>,
}

impl<'a, 's> Slot<'a, 's> {
    pub fn entries(&self) -> &'a [StackEntry] {
        self.entries
    }

    pub fn index(&self) -> usize {
        self.index
    }

    pub fn entry(&self) -> &'a StackEntry {
        &self.entries[self.index]
    }

    pub fn siblings_before(&self) -> &'a [StackEntry] {
        &self.entries[..self.index]
    }

    pub fn siblings_after(&self) -> &'a [StackEntry] {
        &self.entries[self.index + 1..]
    }

    pub fn outer(&self) -> Option<&'s Slot<'a, 's>> {
        self.outer
    }

    pub fn group(&self) -> Option<&'a MaskStack> {
        match self.outer?.entry() {
            StackEntry::Masked(m) => Some(m),
            StackEntry::Tool(_) => unreachable!("an outer slot always holds a mask stack"),
        }
    }

    pub fn levels(&self) -> impl Iterator<Item = &Slot<'a, 's>> {
        std::iter::successors(Some(self), |s| s.outer)
    }

    pub fn top_index(&self) -> usize {
        self.levels().last().map_or(self.index, |s| s.index)
    }

    pub fn entries_rendered_before(&self) -> Vec<&'a StackEntry> {
        let mut levels: Vec<&Slot<'a, 's>> = self.levels().collect();
        levels.reverse();
        levels
            .into_iter()
            .flat_map(|s| s.siblings_before())
            .collect()
    }
}

pub fn walk_entries<'a, B>(
    entries: &'a [StackEntry],
    mut visit: impl FnMut(Node<'a>, &Slot<'a, '_>) -> ControlFlow<B>,
) -> Option<B> {
    walk_level(entries, None, &mut visit).break_value()
}

fn walk_level<'a, 's, B>(
    entries: &'a [StackEntry],
    outer: Option<&'s Slot<'a, 's>>,
    visit: &mut impl FnMut(Node<'a>, &Slot<'a, '_>) -> ControlFlow<B>,
) -> ControlFlow<B> {
    for index in 0..entries.len() {
        let slot = Slot {
            entries,
            index,
            outer,
        };
        match &entries[index] {
            StackEntry::Tool(i) => visit(Node::Instance(i, Role::Tool), &slot)?,
            StackEntry::Masked(m) => {
                visit(Node::Mask(m), &slot)?;
                for l in &m.mask.layers {
                    visit(Node::Instance(&l.source, Role::MaskSource), &slot)?;
                }
                for x in &m.mask.modifiers {
                    visit(Node::Instance(x, Role::MaskModifier), &slot)?;
                }
                walk_level(&m.entries, Some(&slot), visit)?;
            }
        }
    }
    ControlFlow::Continue(())
}

pub(super) fn walk_raw_then_stack<'a, B>(
    raw: Option<&'a RawBlock>,
    stack: &'a [StackEntry],
    mut visit: impl FnMut(Node<'a>, Option<&Slot<'a, '_>>) -> ControlFlow<B>,
) -> Option<B> {
    if let Some(raw) = raw {
        if let ControlFlow::Break(b) = visit(Node::Instance(&raw.demosaic, Role::Demosaic), None) {
            return Some(b);
        }
        for t in &raw.tools {
            if let ControlFlow::Break(b) = visit(Node::Instance(t, Role::RawTool), None) {
                return Some(b);
            }
        }
    }
    walk_entries(stack, |n, slot| visit(n, Some(slot)))
}

pub(super) fn walk_instances_mut<'a, B>(
    raw: Option<&'a mut RawBlock>,
    stack: &'a mut [StackEntry],
    mut visit: impl FnMut(&'a mut Instance, Role) -> ControlFlow<B>,
) -> Option<B> {
    if let Some(raw) = raw {
        if let ControlFlow::Break(b) = visit(&mut raw.demosaic, Role::Demosaic) {
            return Some(b);
        }
        for t in &mut raw.tools {
            if let ControlFlow::Break(b) = visit(t, Role::RawTool) {
                return Some(b);
            }
        }
    }
    walk_level_mut(stack, &mut visit).break_value()
}

fn walk_level_mut<'a, B>(
    entries: &'a mut [StackEntry],
    visit: &mut impl FnMut(&'a mut Instance, Role) -> ControlFlow<B>,
) -> ControlFlow<B> {
    for e in entries {
        match e {
            StackEntry::Tool(i) => visit(i, Role::Tool)?,
            StackEntry::Masked(m) => {
                for l in &mut m.mask.layers {
                    visit(&mut l.source, Role::MaskSource)?;
                }
                for x in &mut m.mask.modifiers {
                    visit(x, Role::MaskModifier)?;
                }
                walk_level_mut(&mut m.entries, visit)?;
            }
        }
    }
    ControlFlow::Continue(())
}

pub(super) fn for_each_id_mut(entry: &mut StackEntry, f: &mut impl FnMut(&mut InstanceId)) {
    match entry {
        StackEntry::Tool(i) => f(i.id_mut()),
        StackEntry::Masked(m) => {
            f(&mut m.id);
            for l in &mut m.mask.layers {
                f(l.source.id_mut());
            }
            for x in &mut m.mask.modifiers {
                f(x.id_mut());
            }
            for e in &mut m.entries {
                for_each_id_mut(e, f);
            }
        }
    }
}

pub(super) fn retain_entries(
    entries: &mut Vec<StackEntry>,
    keep: &mut impl FnMut(&mut StackEntry) -> bool,
) {
    entries.retain_mut(|e| keep(e));
    for e in entries {
        if let StackEntry::Masked(m) = e {
            retain_entries(&mut m.entries, keep);
        }
    }
}

pub fn index_of_entry(entries: &[StackEntry], id: InstanceId) -> Option<usize> {
    entries.iter().position(|e| e.id() == id)
}

pub(super) fn level_holding_mut(
    entries: &mut Vec<StackEntry>,
    id: InstanceId,
) -> Option<(&mut Vec<StackEntry>, usize)> {
    if let Some(at) = index_of_entry(entries, id) {
        return Some((entries, at));
    }
    entries.iter_mut().find_map(|e| match e {
        StackEntry::Masked(m) => level_holding_mut(&mut m.entries, id),
        StackEntry::Tool(_) => None,
    })
}

pub(super) fn take_entry(entries: &mut Vec<StackEntry>, id: InstanceId) -> Option<StackEntry> {
    let (level, at) = level_holding_mut(entries, id)?;
    Some(level.remove(at))
}

impl StackEntry {
    pub fn holds(&self, id: InstanceId) -> bool {
        walk_entries(std::slice::from_ref(self), |n, _| {
            if n.id() == id {
                ControlFlow::Break(())
            } else {
                ControlFlow::Continue(())
            }
        })
        .is_some()
    }

    pub fn holds_mask(&self, id: InstanceId) -> bool {
        match self {
            StackEntry::Masked(m) => m.holds_mask(id),
            StackEntry::Tool(_) => false,
        }
    }
}

impl MaskStack {
    pub fn holds_mask(&self, id: InstanceId) -> bool {
        self.id == id || index_holding_mask(&self.entries, id).is_some()
    }
}

pub fn index_holding(entries: &[StackEntry], id: InstanceId) -> Option<usize> {
    walk_entries(entries, |n, slot| {
        if n.id() == id {
            ControlFlow::Break(slot.top_index())
        } else {
            ControlFlow::Continue(())
        }
    })
}

pub fn index_holding_mask(entries: &[StackEntry], id: InstanceId) -> Option<usize> {
    walk_entries(entries, |n, slot| match n {
        Node::Mask(m) if m.id == id => ControlFlow::Break(slot.top_index()),
        _ => ControlFlow::Continue(()),
    })
}

impl EditRecord {
    pub fn walk<'a, B>(
        &'a self,
        visit: impl FnMut(Node<'a>, Option<&Slot<'a, '_>>) -> ControlFlow<B>,
    ) -> Option<B> {
        walk_raw_then_stack(self.raw.as_ref(), &self.stack, visit)
    }

    pub(super) fn walk_mut<'a, B>(
        &'a mut self,
        visit: impl FnMut(&'a mut Instance, Role) -> ControlFlow<B>,
    ) -> Option<B> {
        walk_instances_mut(self.raw.as_mut(), &mut self.stack, visit)
    }

    pub fn instances(&self) -> Vec<&Instance> {
        let mut out = Vec::new();
        self.walk(|n, _| {
            out.extend(n.instance());
            ControlFlow::<()>::Continue(())
        });
        out
    }

    pub fn find(&self, id: InstanceId) -> Option<&Instance> {
        self.walk(|n, _| match n {
            Node::Instance(i, _) if i.id() == id => ControlFlow::Break(i),
            _ => ControlFlow::Continue(()),
        })
    }

    pub(super) fn find_mut(&mut self, id: InstanceId) -> Option<&mut Instance> {
        self.walk_mut(|i, _| {
            if i.id() == id {
                ControlFlow::Break(i)
            } else {
                ControlFlow::Continue(())
            }
        })
    }

    pub fn role_of(&self, id: InstanceId) -> Option<Role> {
        self.walk(|n, _| match n {
            Node::Instance(i, role) if i.id() == id => ControlFlow::Break(role),
            _ => ControlFlow::Continue(()),
        })
    }

    pub fn find_mask_stack(&self, id: InstanceId) -> Option<&MaskStack> {
        walk_entries(&self.stack, |n, _| match n {
            Node::Mask(m) if m.id == id => ControlFlow::Break(m),
            _ => ControlFlow::Continue(()),
        })
    }

    pub fn mask_holding(&self, id: InstanceId) -> Option<&MaskStack> {
        walk_entries(&self.stack, |n, slot| match n {
            Node::Instance(i, role) if i.id() == id && role.is_part_of_a_mask() => {
                match slot.entry() {
                    StackEntry::Masked(m) => ControlFlow::Break(m),
                    StackEntry::Tool(_) => unreachable!("a mask part lies in its mask stack"),
                }
            }
            _ => ControlFlow::Continue(()),
        })
    }

    pub(super) fn entry_mut(&mut self, id: InstanceId) -> Option<&mut StackEntry> {
        let (level, at) = level_holding_mut(&mut self.stack, id)?;
        Some(&mut level[at])
    }

    pub(super) fn find_mask_stack_mut(&mut self, id: InstanceId) -> Option<&mut MaskStack> {
        match self.entry_mut(id)? {
            StackEntry::Masked(m) => Some(m),
            StackEntry::Tool(_) => None,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::edit::{Mask, MaskLayer, RawBlock, SourceId, SourceRef};

    use crate::tool::ToolId;

    fn inst(id: u64) -> Instance {
        Instance::for_test(InstanceId(id), ToolId::new("t"))
    }

    fn masked(id: u64, source: u64, modifier: u64, entries: Vec<StackEntry>) -> StackEntry {
        StackEntry::Masked(MaskStack {
            id: InstanceId(id),
            kind: Default::default(),
            name: None,
            enabled: true,
            mask: Mask {
                layers: vec![MaskLayer {
                    source: inst(source),
                    combine: Default::default(),
                    density: 1.0,
                    invert: false,
                }],
                modifiers: vec![inst(modifier)],
                invert: false,
            },
            opacity: 1.0,
            entries,
        })
    }

    fn record() -> EditRecord {
        let mut rec = EditRecord::new(SourceRef {
            id: SourceId("s".into()),
            content_hash: 0,
        });
        rec.raw = Some(RawBlock {
            demosaic: inst(1),
            tools: vec![inst(2)],
        });
        rec.stack = vec![
            StackEntry::Tool(inst(3)),
            masked(
                4,
                5,
                6,
                vec![
                    StackEntry::Tool(inst(7)),
                    masked(8, 9, 10, vec![StackEntry::Tool(inst(11))]),
                ],
            ),
            StackEntry::Tool(inst(12)),
        ];
        rec
    }

    #[test]
    fn walk_visits_raw_block_then_stack_in_render_order_with_roles() {
        let rec = record();
        let mut seen = Vec::new();
        rec.walk(|n, _| {
            seen.push(match n {
                Node::Instance(i, role) => (i.id().0, Some(role)),
                Node::Mask(m) => (m.id.0, None),
            });
            ControlFlow::<()>::Continue(())
        });
        use Role::*;
        assert_eq!(
            seen,
            [
                (1, Some(Demosaic)),
                (2, Some(RawTool)),
                (3, Some(Tool)),
                (4, None),
                (5, Some(MaskSource)),
                (6, Some(MaskModifier)),
                (7, Some(Tool)),
                (8, None),
                (9, Some(MaskSource)),
                (10, Some(MaskModifier)),
                (11, Some(Tool)),
                (12, Some(Tool)),
            ]
        );
    }

    #[test]
    fn a_mask_modifier_is_part_of_its_mask() {
        let rec = record();
        let mask_entry = &rec.stack[1];
        assert!(
            mask_entry.holds(InstanceId(6)),
            "a modifier is held by its mask entry"
        );
        assert!(
            mask_entry.holds(InstanceId(10)),
            "and by every enclosing mask entry"
        );
        assert_eq!(
            rec.mask_holding(InstanceId(10)).map(|m| m.id),
            Some(InstanceId(8))
        );
        assert_eq!(index_holding(&rec.stack, InstanceId(10)), Some(1));
    }

    #[test]
    fn entries_rendered_before_a_nested_tool_are_every_outer_level_then_its_own() {
        let rec = record();
        let before = walk_entries(&rec.stack, |n, slot| {
            if n.id() == InstanceId(11) {
                ControlFlow::Break(
                    slot.entries_rendered_before()
                        .iter()
                        .map(|e| e.id().0)
                        .collect(),
                )
            } else {
                ControlFlow::Continue(())
            }
        });
        assert_eq!(before, Some(vec![3, 7]));
    }

    #[test]
    fn retain_entries_filters_every_level_it_keeps() {
        let mut rec = record();
        let mut asked = Vec::new();
        retain_entries(&mut rec.stack, &mut |e| {
            asked.push(e.id().0);
            !matches!(e.id().0, 7 | 12)
        });
        assert_eq!(
            asked,
            [3, 4, 12, 7, 8, 11],
            "each level, then the levels inside what it kept"
        );
        let ids = |entries: &[StackEntry]| entries.iter().map(|e| e.id().0).collect::<Vec<_>>();
        assert_eq!(ids(&rec.stack), [3, 4]);
        assert_eq!(
            ids(&rec.find_mask_stack(InstanceId(4)).unwrap().entries),
            [8]
        );
        let mut rec = record();
        retain_entries(&mut rec.stack, &mut |e| e.id().0 != 4);
        assert_eq!(
            ids(&rec.stack),
            [3, 12],
            "a dropped mask stack takes its entries with it"
        );
    }

    #[test]
    fn take_entry_lifts_an_entry_out_of_whichever_level_holds_it() {
        let mut rec = record();
        assert_eq!(
            take_entry(&mut rec.stack, InstanceId(11)).map(|e| e.id()),
            Some(InstanceId(11))
        );
        assert!(
            rec.find_mask_stack(InstanceId(8))
                .unwrap()
                .entries
                .is_empty()
        );
        assert!(
            take_entry(&mut rec.stack, InstanceId(9)).is_none(),
            "a mask source is not an entry"
        );
        let (level, at) = level_holding_mut(&mut rec.stack, InstanceId(8)).unwrap();
        assert_eq!((level.len(), at), (2, 1));
    }

    #[test]
    fn find_mut_reaches_instances_at_every_depth() {
        let mut rec = record();
        for id in 1..=12 {
            let id = InstanceId(id);
            let is_mask = matches!(id.0, 4 | 8);
            assert_eq!(rec.find_mut(id).is_some(), !is_mask, "{id:?}");
            assert_eq!(rec.find_mask_stack_mut(id).is_some(), is_mask, "{id:?}");
        }
    }
}
