use super::*;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Place {
    Stack,
    Mask(InstanceId),
}

impl Place {
    pub(crate) fn entries(self, rec: &EditRecord) -> &[StackEntry] {
        match self {
            Place::Stack => &rec.stack,
            Place::Mask(id) => masks::find_stack(&rec.stack, id).map_or(&[], |m| &m.entries),
        }
    }

    pub(crate) fn entries_mut(self, rec: &mut EditRecord) -> Option<&mut Vec<StackEntry>> {
        match self {
            Place::Stack => Some(&mut rec.stack),
            Place::Mask(id) => rec.find_mask_stack_mut(id).map(|m| &mut m.entries),
        }
    }

    pub(crate) fn insert_index(self, rec: &EditRecord) -> usize {
        self.entries(rec).len()
    }

    pub(crate) fn insert(self, rec: &mut EditRecord, inst: Instance) {
        let at = self.insert_index(rec);
        if let Some(entries) = self.entries_mut(rec) {
            entries.insert(at, StackEntry::Tool(inst));
        }
    }
}

pub(crate) fn place(s: &State) -> Place {
    s.masks.open_mask().map_or(Place::Stack, Place::Mask)
}

pub(crate) fn entries_before<'a>(
    rec: &'a EditRecord,
    inst: &Instance,
    pending: Option<Place>,
) -> Vec<&'a StackEntry> {
    fn walk<'a>(entries: &'a [StackEntry], id: InstanceId, out: &mut Vec<&'a StackEntry>) -> bool {
        for e in entries {
            match e {
                _ if e.id() == id => return true,
                StackEntry::Masked(m) => {
                    if m.mask.layers.iter().any(|l| l.source.id == id) {
                        return true;
                    }
                    let len = out.len();
                    if walk(&m.entries, id, out) {
                        return true;
                    }
                    out.truncate(len);
                }
                StackEntry::Tool(_) => {}
            }
            out.push(e);
        }
        false
    }
    let mut out = Vec::new();
    if let Some(place) = pending {
        if let Place::Mask(id) = place {
            walk(&rec.stack, id, &mut out);
        }
        let at = place.insert_index(rec);
        out.extend(&place.entries(rec)[..at]);
        return out;
    }
    walk(&rec.stack, inst.id, &mut out);
    out
}

pub(crate) fn input_record(
    rec: &EditRecord,
    inst: &Instance,
    pending: Option<Place>,
) -> EditRecord {
    let stack = entries_before(rec, inst, pending)
        .into_iter()
        .cloned()
        .collect();
    with_stack(rec, stack)
}

pub(crate) fn with_stack(rec: &EditRecord, stack: Vec<StackEntry>) -> EditRecord {
    EditRecord {
        format_version: rec.format_version,
        source: rec.source.clone(),
        working: rec.working,
        raw: rec.raw.clone(),
        stack,
        output: OutputTarget {
            space: rec.working.as_color_space(),
            bit_depth: BitDepth::F16,
            dither: false,
            peak_nits: None,
        },
        blobs: rec.blobs.clone(),
        next_id: rec.next_id,
    }
}

pub(crate) fn mask_path<'a>(
    rec: &'a EditRecord,
    inst: &Instance,
    pending: Option<Place>,
) -> Vec<(&'a [StackEntry], usize)> {
    fn walk<'a>(
        entries: &'a [StackEntry],
        holds: &dyn Fn(&MaskStack) -> bool,
        path: &mut Vec<(&'a [StackEntry], usize)>,
    ) -> bool {
        for (i, e) in entries.iter().enumerate() {
            let StackEntry::Masked(m) = e else { continue };
            path.push((entries, i));
            if holds(m) || walk(&m.entries, holds, path) {
                return true;
            }
            path.pop();
        }
        false
    }
    let holds = |m: &MaskStack| match pending {
        Some(Place::Mask(id)) => m.id == id,
        Some(Place::Stack) => false,
        None => m.entries.iter().any(|e| e.id() == inst.id),
    };
    let mut path = Vec::new();
    walk(&rec.stack, &holds, &mut path);
    path
}

pub(crate) fn stack_at(level: (&[StackEntry], usize)) -> &MaskStack {
    match &level.0[level.1] {
        StackEntry::Masked(m) => m,
        StackEntry::Tool(_) => unreachable!("a mask path only holds mask stacks"),
    }
}

pub(crate) fn enclosing_masks(
    rec: &EditRecord,
    inst: &Instance,
    pending: Option<Place>,
) -> (Vec<InstanceId>, EditRecord) {
    let path = mask_path(rec, inst, pending);
    let ids = path.iter().map(|&l| stack_at(l).id).collect();
    let mut inner = Vec::new();
    for &(entries, i) in path.iter().rev() {
        let m = stack_at((entries, i));
        let mut out = entries[..i].to_vec();
        out.push(StackEntry::Masked(MaskStack {
            id: m.id,
            name: m.name.clone(),
            enabled: m.enabled,
            mask: m.mask.clone(),
            opacity: m.opacity,
            entries: inner,
        }));
        inner = out;
    }
    (ids, with_stack(rec, inner))
}

pub(crate) fn topmost(s: &State, tool: &ToolId) -> Option<InstanceId> {
    let entries = place(s).entries(s.rec.as_ref()?);
    entries.iter().rev().find_map(|e| match e {
        StackEntry::Tool(i) if &i.tool == tool => Some(i.id),
        _ => None,
    })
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
        let pending = s.pending.as_ref()?;
        (&pending.tool == tool).then_some(pending.id)
    });
    if own.is_some() && own == open {
        s.clear_pending();
        s.set_selected(None);
        return;
    }
    open_tool(s, tool);
    s.close_other_panels();
}

pub(crate) fn open_tool(s: &mut State, tool: &ToolId) {
    let Some(next_id) = s.rec.as_ref().map(|r| r.next_id) else {
        return;
    };
    s.clear_pending();
    if let Some(id) = topmost(s, tool) {
        s.set_selected(Some(id));
        return;
    }
    let Some(eng) = s.engine.clone() else { return };
    let Some(def) = eng.registry().tool(tool) else {
        return;
    };
    s.set_pending(Some(Instance {
        id: InstanceId(next_id),
        tool: def.id.clone(),
        tool_version: def.version,
        enabled: true,
        params: def.default_params(),
        opacity: 1.0,
        blend: Blend::default(),
        name: None,
    }));
    s.set_selected(None);
}

pub(crate) fn add_tool(s: &mut State, tool: &ToolId) {
    let Some(eng) = s.engine.clone() else { return };
    let Some(def) = eng.registry().tool(tool).cloned() else {
        return;
    };
    s.clear_pending();
    let mut new_id = None;
    let place = place(s);
    s.edit(Quality::Final, |rec| {
        let inst = rec.instance(&def);
        new_id = Some(inst.id);
        place.insert(rec, inst);
    });
    s.set_selected(new_id);
    s.close_other_panels();
}

pub(crate) fn reorder_entry(s: &mut State, place: Place, id: InstanceId, target_idx: usize) -> bool {
    let (Some(eng), Some(rec)) = (s.engine.clone(), s.rec.as_ref()) else {
        return false;
    };
    if let Some(raw) = &rec.raw
        && (raw.demosaic.id == id || raw.tools.iter().any(|t| t.id == id))
    {
        s.show_toast("RAW entries stay at the bottom", ToastKind::Error);
        return false;
    }
    let mut candidate = rec.clone();
    let Some(entries) = place.entries_mut(&mut candidate) else {
        return false;
    };
    let Some(from) = entries.iter().position(|e| e.id() == id) else {
        return false;
    };
    let to = target_idx.min(entries.len() - 1);
    if from == to {
        return false;
    }
    let entry = entries.remove(from);
    entries.insert(to, entry);
    let issues = eng.validate(&candidate);
    if let Some(msg) = issues.iter().find_map(|i| match i {
        Issue::Error { msg, .. } => Some(msg.clone()),
        Issue::Advisory { .. } => None,
    }) {
        s.show_toast(format!("Cannot move: {msg}"), ToastKind::Error);
        return false;
    }
    s.edit(Quality::Final, |rec| {
        rec.stack = candidate.stack;
    });
    true
}

pub(crate) fn toggle_entry(s: &mut State, id: InstanceId) {
    if s.pending.as_ref().is_some_and(|p| p.id == id) {
        return;
    }
    if s.rec
        .as_ref()
        .is_some_and(|r| masks::layer(r, id).is_some())
    {
        return masks::toggle_layer(s, id);
    }
    s.edit(Quality::Final, |rec| {
        if let Some(i) = rec.find_mut(id) {
            i.enabled = !i.enabled;
        } else if let Some(m) = rec.find_mask_stack_mut(id) {
            m.enabled = !m.enabled;
        }
    });
}

pub(crate) fn remove_entry(s: &mut State, id: InstanceId) {
    if s.selected == Some(id) {
        s.set_selected(None);
    }
    if s.pending.as_ref().is_some_and(|p| p.id == id) {
        s.clear_pending();
        return;
    }
    s.wheel_selection.retain(|(instance, _), _| *instance != id);
    s.curve_selection.retain(|(instance, _), _| *instance != id);
    s.band_selection.retain(|(instance, _), _| *instance != id);
    s.curve_histograms
        .retain(|(instance, _), _| *instance != id);
    s.tabs.remove(&id);
    fn remove(entries: &mut Vec<StackEntry>, id: InstanceId) {
        entries.retain(|e| e.id() != id);
        for e in entries {
            if let StackEntry::Masked(m) = e {
                remove(&mut m.entries, id);
            }
        }
    }
    s.edit(Quality::Final, |rec| remove(&mut rec.stack, id));
}

pub(crate) fn reset_entry(s: &mut State, id: InstanceId) {
    if s.pending.as_ref().is_some_and(|p| p.id == id) {
        return;
    }
    let Some(eng) = s.engine.clone() else { return };
    s.edit(Quality::Final, |rec| {
        if let Some(i) = rec.find_mut(id)
            && let Some(d) = eng.registry().tool(&i.tool)
        {
            i.params = d.default_params();
        }
    });
}

pub(crate) fn entries_with(rec: &EditRecord, place: Place, id: InstanceId) -> &[StackEntry] {
    fn walk(entries: &[StackEntry], id: InstanceId) -> Option<&[StackEntry]> {
        if entries.iter().any(|e| e.id() == id) {
            return Some(entries);
        }
        entries.iter().find_map(|e| match e {
            StackEntry::Masked(m) => walk(&m.entries, id),
            StackEntry::Tool(_) => None,
        })
    }
    walk(&rec.stack, id).unwrap_or_else(|| place.entries(rec))
}

pub(crate) fn tool_instances<'a>(entries: &'a [StackEntry], tool: &ToolId) -> Vec<(usize, &'a Instance)> {
    entries
        .iter()
        .enumerate()
        .filter_map(|(i, e)| match e {
            StackEntry::Tool(inst) if &inst.tool == tool => Some((i + 1, inst)),
            _ => None,
        })
        .collect()
}

pub(crate) fn siblings<'a>(rec: &'a EditRecord, place: Place, inst: &Instance) -> Vec<(usize, &'a Instance)> {
    if let Some((m, _)) = masks::layer(rec, inst.id) {
        let layers = m.mask.layers.iter().enumerate();
        return layers
            .filter(|(_, l)| l.source.tool == inst.tool)
            .map(|(i, l)| (i + 1, &l.source))
            .collect();
    }
    tool_instances(entries_with(rec, place, inst.id), &inst.tool)
}

pub(crate) fn instance_name(eng: &Engine, rec: &EditRecord, inst: &Instance) -> String {
    match inst
        .name
        .as_deref()
        .map(str::trim)
        .filter(|n| !n.is_empty())
    {
        Some(name) => name.to_string(),
        None => default_instance_name(eng, rec, inst),
    }
}

pub(crate) fn default_instance_name(eng: &Engine, rec: &EditRecord, inst: &Instance) -> String {
    let base = eng
        .registry()
        .tool(&inst.tool)
        .map(|d| d.name.clone())
        .unwrap_or_else(|| inst.tool.0.clone());
    let siblings = siblings(rec, Place::Stack, inst);
    match siblings.iter().position(|(_, i)| i.id == inst.id) {
        Some(n) if siblings.len() > 1 => format!("{base} · {}", n + 1),
        _ => base,
    }
}

pub(crate) fn switch_instance(s: &mut State, id: InstanceId) {
    s.instance_menu = false;
    if s.rec
        .as_ref()
        .is_some_and(|r| masks::layer(r, id).is_some())
    {
        return masks::open_layer(s, id);
    }
    s.clear_pending();
    s.set_selected(Some(id));
    s.close_other_panels();
}

pub(crate) fn delete_instance(s: &mut State, id: InstanceId) {
    let Some(rec) = s.rec.as_ref() else { return };
    if masks::layer(rec, id).is_some() {
        return masks::delete_layer(s, id);
    }
    let entries = entries_with(rec, Place::Stack, id);
    let Some(from) = entries.iter().position(|e| e.id() == id) else {
        return;
    };
    let StackEntry::Tool(inst) = &entries[from] else {
        return;
    };
    let tool = inst.tool.clone();
    let was_open = s.pending.is_none() && s.selected == Some(id);
    let nearest = tool_instances(entries, &tool)
        .into_iter()
        .filter(|(_, i)| i.id != id)
        .min_by_key(|&(pos, _)| ((pos - 1).abs_diff(from), pos - 1 > from))
        .map(|(_, i)| i.id);
    remove_entry(s, id);
    if nearest.is_none() {
        s.instance_menu = false;
    }
    if was_open {
        match nearest {
            Some(next) => {
                s.set_selected(Some(next));
            }
            None => {
                open_tool(s, &tool);
                s.close_other_panels();
            }
        }
    }
}

pub(crate) fn move_entry(s: &mut State, id: InstanceId, to: Place, at: usize) -> bool {
    let (Some(eng), Some(rec)) = (s.engine.clone(), s.rec.as_ref()) else {
        return false;
    };
    fn take(entries: &mut Vec<StackEntry>, id: InstanceId) -> Option<StackEntry> {
        if let Some(i) = entries.iter().position(|e| e.id() == id) {
            return Some(entries.remove(i));
        }
        entries.iter_mut().find_map(|e| match e {
            StackEntry::Masked(m) => take(&mut m.entries, id),
            StackEntry::Tool(_) => None,
        })
    }
    let mut candidate = rec.clone();
    let Some(entry) = take(&mut candidate.stack, id) else {
        return false;
    };
    if matches!(to, Place::Mask(_)) && !moves_between_lists(&eng, &entry) {
        return false;
    }
    let Some(entries) = to.entries_mut(&mut candidate) else {
        return false;
    };
    let at = entries.len() - at.min(entries.len());
    entries.insert(at, entry);
    if let Some(msg) = eng.validate(&candidate).iter().find_map(|i| match i {
        Issue::Error { msg, .. } => Some(msg.clone()),
        Issue::Advisory { .. } => None,
    }) {
        s.show_toast(format!("Cannot move: {msg}"), ToastKind::Error);
        return false;
    }
    s.edit(Quality::Final, |rec| rec.stack = candidate.stack);
    true
}
