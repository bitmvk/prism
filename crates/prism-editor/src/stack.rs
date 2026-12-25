use super::*;
use crate::settings::PresetTools;
use prism_core::tool::Advisory;

pub(crate) fn place(s: &State) -> Place {
    s.masks.open_mask().map_or(Place::Stack, Place::Mask)
}

pub(crate) fn usually_comes_before(registry: &Registry, tool: &ToolId, other: &ToolId) -> bool {
    let advises = |of: &ToolId, advice: Advisory| {
        registry
            .tool(of)
            .is_some_and(|def| def.advisories.contains(&advice))
    };
    advises(tool, Advisory::Before(other.clone())) || advises(other, Advisory::After(tool.clone()))
}

pub(crate) fn add_in_the_usual_order(
    rec: &mut RecordEdit<'_>,
    registry: &Registry,
    place: Place,
    added: Instance,
) -> bool {
    let entries = rec.entries_at(place);
    let at = entries
        .iter()
        .position(|e| {
            matches!(e, StackEntry::Tool(i) if usually_comes_before(registry, added.tool(), i.tool()))
        })
        .unwrap_or(entries.len());
    rec.insert(place, at, StackEntry::Tool(added))
}

pub(crate) fn entries_rendered_before<'a>(
    rec: &'a EditRecord,
    id: InstanceId,
) -> Vec<&'a StackEntry> {
    let before = walk_entries(rec.stack(), |n, slot| {
        if n.id() == id {
            ControlFlow::Break(slot.entries_rendered_before())
        } else {
            ControlFlow::Continue(())
        }
    });
    before.unwrap_or_else(|| rec.stack().iter().collect())
}

pub(crate) fn place_of(rec: &EditRecord, id: InstanceId) -> Option<(Place, usize)> {
    walk_entries(rec.stack(), |n, slot| match n {
        Node::Mask(_) | Node::Instance(_, Role::Tool) if n.id() == id => {
            let place = slot.group().map_or(Place::Stack, |m| Place::Mask(m.id()));
            ControlFlow::Break((place, slot.index()))
        }
        _ => ControlFlow::Continue(()),
    })
}

pub(crate) fn mask_path<'a>(
    rec: &'a EditRecord,
    inst: &Instance,
) -> Vec<(&'a [StackEntry], usize)> {
    let found = walk_entries(rec.stack(), |n, slot| match n {
        Node::Instance(i, Role::Tool) if i.id() == inst.id() => {
            let mut path: Vec<_> = slot
                .levels()
                .skip(1)
                .map(|l| (l.entries(), l.index()))
                .collect();
            path.reverse();
            ControlFlow::Break(path)
        }
        _ => ControlFlow::Continue(()),
    });
    found.unwrap_or_default()
}

pub(crate) fn stack_at(level: (&[StackEntry], usize)) -> &MaskStack {
    match &level.0[level.1] {
        StackEntry::Masked(m) => m,
        StackEntry::Tool(_) => unreachable!("a mask path only holds mask stacks"),
    }
}

pub(crate) fn topmost_of(entries: &[StackEntry], tool: &ToolId) -> Option<InstanceId> {
    entries.iter().rev().find_map(|e| match e {
        StackEntry::Tool(i) if i.tool() == tool => Some(i.id()),
        _ => None,
    })
}

pub(crate) fn topmost(s: &State, tool: &ToolId) -> Option<InstanceId> {
    let entries = s.session.doc.rec()?.entries_at(place(s));
    topmost_of(entries, tool).or_else(|| match s.settings.preset_tools {
        PresetTools::ThePresetsOwn => presets::topmost_inside(entries, tool),
        PresetTools::ANewOneOnTop => None,
    })
}

pub(crate) fn tools_reached_from<'a>(
    s: &State,
    rec: &'a EditRecord,
    place: Place,
) -> Vec<&'a Instance> {
    fn reach<'a>(entries: &'a [StackEntry], into_presets: bool, reached: &mut Vec<&'a Instance>) {
        for entry in entries {
            match entry {
                StackEntry::Tool(i) => reached.push(i),
                StackEntry::Masked(m) if into_presets && m.preset().is_some() => {
                    reach(m.entries(), into_presets, reached)
                }
                StackEntry::Masked(_) => {}
            }
        }
    }
    let mut reached = Vec::new();
    let into_presets = s.settings.preset_tools == PresetTools::ThePresetsOwn;
    reach(rec.entries_at(place), into_presets, &mut reached);
    reached
}

pub(crate) fn tap_tool(s: &mut State, tool: &ToolId) {
    let again = tool.clone();
    if pending_guides::defer_until_settled(s, move |s| tap_tool(s, &again)) {
        return;
    }
    let open = match panel_view(s) {
        PanelView::Tool(id) => Some(id),
        _ => None,
    };
    let own = topmost(s, tool).or_else(|| {
        let pending = s.session.doc.pending()?;
        (pending.tool() == tool).then_some(pending.id())
    });
    if own.is_some() && own == open {
        s.close_the_tool();
        return;
    }
    open_tool(s, tool);
    s.close_the_panels_beside_the_tool();
}

pub(crate) fn open_tool(s: &mut State, tool: &ToolId) {
    if s.session.doc.rec().is_none() {
        return;
    }
    if let Some(id) = topmost(s, tool) {
        s.open_the_committed_tool(id);
        return;
    }
    let Some(eng) = s.engine.cloned() else { return };
    let Some(def) = eng.registry().tool(tool) else {
        return;
    };
    s.open_pending(def);
}

pub(crate) fn add_tool(s: &mut State, tool: &ToolId) {
    let Some(eng) = s.engine.cloned() else { return };
    let Some(def) = eng.registry().tool(tool).cloned() else {
        return;
    };
    s.leave_the_pending_tool();
    let mut new_id = None;
    let place = place(s);
    s.apply(Change::COMPLETED, |rec| {
        let inst = rec.instance(&def);
        new_id = Some(inst.id());
        add_in_the_usual_order(rec, eng.registry(), place, inst);
    });
    match new_id {
        Some(id) => s.open_the_committed_tool(id),
        None => s.close_the_tool(),
    }
    s.close_the_panels_beside_the_tool();
}

pub(crate) fn reorder_entry(
    s: &mut State,
    place: Place,
    id: InstanceId,
    target_idx: usize,
) -> bool {
    let (Some(eng), Some(rec)) = (s.engine.cloned(), s.session.doc.rec()) else {
        return false;
    };
    if crate::render::develops_the_raw(rec, id) {
        s.toast_what_happened("RAW entries stay at the bottom", ToastKind::Error);
        return false;
    }
    let entries = rec.entries_at(place);
    let Some(from) = index_of_entry(entries, id) else {
        return false;
    };
    let to = target_idx.min(entries.len() - 1);
    if from == to {
        return false;
    }
    let mut candidate = rec.clone();
    candidate.edit(eng.registry(), |candidate| {
        candidate.move_entry(id, place, to)
    });
    let issues = eng.validate(&candidate);
    if let Some(msg) = issues.iter().find_map(|i| match i {
        Issue::Error { problem, .. } => Some(problem.to_string()),
        Issue::Advisory { .. } => None,
    }) {
        s.toast_what_happened(format!("Cannot move: {msg}"), ToastKind::Error);
        return false;
    }
    s.apply(Change::COMPLETED, |rec| {
        rec.set_stack(candidate.stack().to_vec())
    });
    true
}

pub(crate) fn toggle_entry(s: &mut State, id: InstanceId) {
    if s.session.doc.is_pending(id) {
        return;
    }
    if s.session
        .doc
        .rec()
        .is_some_and(|r| masks::layer(r, id).is_some())
    {
        return masks::toggle_layer(s, id);
    }
    s.apply(Change::COMPLETED, |rec| {
        if let Some(i) = rec.find_mut(id) {
            i.set_enabled(!i.enabled());
        } else if let Some(m) = rec.find_mask_stack_mut(id) {
            m.enabled = !m.enabled;
        }
    });
}

pub(crate) fn remove_entry(s: &mut State, id: InstanceId) {
    if s.open_committed_tool() == Some(id) {
        s.close_the_tool();
    }
    if s.session.doc.is_pending(id) {
        if s.open_tool_id() == Some(id) {
            s.leave_the_pending_tool();
        }
        return;
    }
    s.session.picks.forget(id);
    s.session.jobs.curve_histograms.forget(id);
    s.apply(Change::COMPLETED, |rec| drop(rec.take(id)));
}

pub(crate) fn reset_entry(s: &mut State, id: InstanceId) {
    if s.session.doc.is_pending(id) {
        return;
    }
    let Some(eng) = s.engine.cloned() else { return };
    s.apply(Change::COMPLETED, |rec| {
        if let Some(i) = rec.find_mut(id)
            && let Some(d) = eng.registry().tool(i.tool())
        {
            i.set_params(d, d.default_params())
                .expect("a tool's defaults pass its own schema check");
        }
    });
}

pub(crate) fn is_empty(s: &State) -> bool {
    s.session.doc.rec().is_none_or(|rec| rec.stack().is_empty())
}

pub(crate) fn reset(s: &mut State) {
    if s.masks.open() || is_empty(s) || crate::pending_guides::defer_until_settled(s, reset) {
        return;
    }
    crate::history::reset_the_stack(s);
    s.toast_what_happened("Stack reset", ToastKind::Info);
}

pub(crate) fn entries_with(rec: &EditRecord, place: Place, id: InstanceId) -> &[StackEntry] {
    let found = walk_entries(rec.stack(), |n, slot| match n {
        Node::Mask(_) | Node::Instance(_, Role::Tool) if n.id() == id => {
            ControlFlow::Break(slot.entries())
        }
        _ => ControlFlow::Continue(()),
    });
    found.unwrap_or_else(|| rec.entries_at(place))
}

pub(crate) fn tool_instances<'a>(
    entries: &'a [StackEntry],
    tool: &ToolId,
) -> Vec<(usize, &'a Instance)> {
    entries
        .iter()
        .enumerate()
        .filter_map(|(i, e)| match e {
            StackEntry::Tool(inst) if inst.tool() == tool => Some((i + 1, inst)),
            _ => None,
        })
        .collect()
}

pub(crate) fn siblings<'a>(
    rec: &'a EditRecord,
    place: Place,
    inst: &Instance,
) -> Vec<(usize, &'a Instance)> {
    if let Some((m, _)) = masks::layer(rec, inst.id()) {
        let layers = m.mask.layers.iter().enumerate();
        return layers
            .filter(|(_, l)| l.source.tool() == inst.tool())
            .map(|(i, l)| (i + 1, &l.source))
            .collect();
    }
    tool_instances(entries_with(rec, place, inst.id()), inst.tool())
}

pub(crate) fn instance_name(eng: &Engine, rec: &EditRecord, inst: &Instance) -> String {
    match inst.name().map(str::trim).filter(|n| !n.is_empty()) {
        Some(name) => name.to_string(),
        None => default_instance_name(eng, rec, inst),
    }
}

pub(crate) fn default_instance_name(eng: &Engine, rec: &EditRecord, inst: &Instance) -> String {
    let base = eng
        .registry()
        .tool(inst.tool())
        .map(|d| d.name.clone())
        .unwrap_or_else(|| inst.tool().0.clone());
    let siblings = siblings(rec, Place::Stack, inst);
    match siblings.iter().position(|(_, i)| i.id() == inst.id()) {
        Some(n) if siblings.len() > 1 => format!("{base} · {}", n + 1),
        _ => base,
    }
}

pub(crate) fn switch_instance(s: &mut State, id: InstanceId) {
    s.instance_menu = false;
    if s.session
        .doc
        .rec()
        .is_some_and(|r| masks::layer(r, id).is_some())
    {
        return masks::select_layer(s, id);
    }
    s.open_the_committed_tool(id);
    s.close_the_panels_beside_the_tool();
}

pub(crate) fn open_entry(s: &mut State, id: InstanceId) {
    s.session.drags.stack = None;
    let Some(rec) = s.session.doc.rec() else {
        return;
    };
    if let Some(m) = rec.find_mask_stack(id) {
        return match m.preset() {
            Some(_) => presets::show(s),
            None => masks::enter(s, Some(id)),
        };
    }
    let mask_around_it = match place_of(rec, id) {
        Some((Place::Mask(m), _)) => (rec.find_mask_stack(m))
            .filter(|m| m.preset().is_none())
            .map(MaskStack::id),
        _ => None,
    };
    match mask_around_it.filter(|_| s.masks.open_mask() != mask_around_it) {
        Some(mask) => {
            masks::enter(s, Some(mask));
            s.open_the_committed_tool(id);
        }
        None => switch_instance(s, id),
    }
}

pub(crate) fn delete_instance(s: &mut State, id: InstanceId) {
    let Some(rec) = s.session.doc.rec() else {
        return;
    };
    if masks::layer(rec, id).is_some() {
        return masks::delete_layer(s, id);
    }
    let entries = entries_with(rec, Place::Stack, id);
    let Some(from) = index_of_entry(entries, id) else {
        return;
    };
    let StackEntry::Tool(inst) = &entries[from] else {
        return;
    };
    let tool = inst.tool().clone();
    let was_open = s.open_committed_tool() == Some(id);
    let nearest = tool_instances(entries, &tool)
        .into_iter()
        .filter(|(_, i)| i.id() != id)
        .min_by_key(|&(pos, _)| ((pos - 1).abs_diff(from), pos - 1 > from))
        .map(|(_, i)| i.id());
    remove_entry(s, id);
    if nearest.is_none() {
        s.instance_menu = false;
    }
    if was_open {
        match nearest {
            Some(next) => {
                s.open_the_committed_tool(next);
            }
            None => {
                open_tool(s, &tool);
                s.close_the_panels_beside_the_tool();
            }
        }
    }
}

pub(crate) fn move_entry(s: &mut State, id: InstanceId, to: Place, at: usize) -> bool {
    let (Some(eng), Some(rec)) = (s.engine.cloned(), s.session.doc.rec()) else {
        return false;
    };
    let Some(entry) = walk_entries(rec.stack(), |n, slot| match n.id() == id {
        true => ControlFlow::Break(slot.entry()),
        false => ControlFlow::Continue(()),
    }) else {
        return false;
    };
    if matches!(to, Place::Mask(_)) && !moves_between_lists(&eng, entry) {
        return false;
    }
    let mut candidate = rec.clone();
    let moved = candidate.edit(eng.registry(), |candidate| {
        let entry = candidate.take(id).expect("found above");
        let entries = candidate.entries_at(to).len();
        candidate.insert(to, entries - at.min(entries), entry)
    });
    if !moved {
        return false;
    }
    if let Some(msg) = eng.validate(&candidate).iter().find_map(|i| match i {
        Issue::Error { problem, .. } => Some(problem.to_string()),
        Issue::Advisory { .. } => None,
    }) {
        s.toast_what_happened(format!("Cannot move: {msg}"), ToastKind::Error);
        return false;
    }
    s.apply(Change::COMPLETED, |rec| {
        rec.set_stack(candidate.stack().to_vec())
    });
    true
}
