//! The stack: [`Place`], entries, reorder / toggle / remove / reset, instance names and
//! moving entries between lists.

use super::*;

/// Where tools live: the photo's stack, or one mask's adjustments.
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

    /// [`Engine::insert_index`] among this place's entries.
    pub(crate) fn insert_index(self, eng: &Engine, rec: &EditRecord, tool: &ToolId) -> usize {
        match self {
            Place::Stack => eng.insert_index(rec, tool),
            Place::Mask(_) => {
                let mut list = EditRecord::new(rec.source.clone());
                list.stack = self.entries(rec).to_vec();
                eng.insert_index(&list, tool)
            }
        }
    }

    /// Adds `inst` where its tool belongs.
    pub(crate) fn insert(self, eng: &Engine, rec: &mut EditRecord, inst: Instance) {
        let at = self.insert_index(eng, rec, &inst.tool);
        if let Some(entries) = self.entries_mut(rec) {
            entries.insert(at, StackEntry::Tool(inst));
        }
    }
}

/// The place whose tools the tool row and panels edit: the open mask's adjustments in Mask
/// mode (whether the mask or one of its layers is selected), else the photo's stack.
pub(crate) fn place(s: &State) -> Place {
    s.masks.open_mask().map_or(Place::Stack, Place::Mask)
}

/// The stack entries whose result `inst` sees: those before it and, when it is in a mask,
/// those before that mask and then, for an adjustment, the ones before it inside (mask entries
/// see the whole image). A pending instance counts as inserted in its place.
pub(crate) fn entries_before<'a>(
    eng: &Engine,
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
        let at = place.insert_index(eng, rec, &inst.tool);
        out.extend(&place.entries(rec)[..at]);
        return out;
    }
    walk(&rec.stack, inst.id, &mut out);
    out
}

/// A record whose output is what `inst` sees, in the linear working space.
pub(crate) fn input_record(
    eng: &Engine,
    rec: &EditRecord,
    inst: &Instance,
    pending: Option<Place>,
) -> EditRecord {
    let stack = entries_before(eng, rec, inst, pending)
        .into_iter()
        .cloned()
        .collect();
    with_stack(rec, stack)
}

/// `rec` with `stack` in place of its own, output in the linear working space.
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

/// Where the mask stacks around `inst` (an adjustment inside them, or pending in one) are:
/// per level, outermost first, the entries holding that level's stack and its index there.
/// Empty outside masks.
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

/// The mask stack at one level of a [`mask_path`].
pub(crate) fn stack_at(level: (&[StackEntry], usize)) -> &MaskStack {
    match &level.0[level.1] {
        StackEntry::Masked(m) => m,
        StackEntry::Tool(_) => unreachable!("a mask path only holds mask stacks"),
    }
}

/// The mask stacks around `inst` ([`mask_path`]), outermost first, and a record of only what
/// their masks need: each stack keeps just the entries before the next one in, and the
/// innermost keeps none (its mask is evaluated on its input, before its entries run). Their
/// masks rendered from this record lie in the frame `inst` sees, as long as geometry runs
/// outside masks. A disabled stack is kept as it is: its mask still says where `inst` acts, as
/// its overlay does.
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

// ── edits ───────────────────────────────────────────────────────────

/// The topmost instance of `tool` in the place being edited.
pub(crate) fn topmost(s: &State, tool: &ToolId) -> Option<InstanceId> {
    let entries = place(s).entries(s.rec.as_ref()?);
    entries.iter().rev().find_map(|e| match e {
        StackEntry::Tool(i) if &i.tool == tool => Some(i.id),
        _ => None,
    })
}

/// Selects the topmost instance of `tool` if it is already in the place being edited, closes
/// its panel if it already owns the open panel, or opens a pending (not-yet-added) instance at
/// defaults. A pending tool is only inserted on its first real parameter change.
pub(crate) fn tap_tool(s: &mut State, tool: &ToolId) {
    let again = tool.clone();
    if pending_guides::hold(s, move |s| tap_tool(s, &again)) {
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

/// Opens the topmost instance of `tool` in the place being edited, or a pending one.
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
    // Reserve the next available InstanceId without mutating `rec.next_id` until commit:
    // widget keys, `wheel_selection`, and active drag closures keep the same id across
    // promotion into the stack so an active drag never drops mid-gesture.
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

/// Commits a new default instance of `tool` to the place being edited, where its tool belongs,
/// and opens it (the "+" in a tool header). Opening a tool from the tool bar stays pending
/// instead ([`tap_tool`]).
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
        place.insert(&eng, rec, inst);
    });
    s.set_selected(new_id);
    s.close_other_panels();
}

/// Moves entry `id` among the entries of `place` to `target_idx` (0 = first-applied / bottom,
/// `len - 1` = last-applied / top). Validates the proposed stack against [`Engine::validate`]
/// and refuses invalid moves (raw block entries, input-kind violations, or any
/// `Issue::Error`) with a transient toast. Valid moves trigger exactly one [`Quality::Final`] render.
pub(crate) fn reorder_entry(s: &mut State, place: Place, id: InstanceId, target_idx: usize) -> bool {
    let (Some(eng), Some(rec)) = (s.engine.clone(), s.rec.as_ref()) else {
        return false;
    };
    // Raw block entries (demosaic and mosaic tools) are fixed at the bottom.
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
    // A pending tool is already at defaults; resetting it must not insert it into the stack.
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

/// The list holding entry `id`: a mask's entries, the stack, or (for a pending instance) those
/// of `place`.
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

/// The instances of `tool` in one list of entries, bottom (first-applied) to top, each with
/// its 1-based position in that list.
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

/// The instances of `inst`'s tool where it is, first-applied first, each with its 1-based
/// position there: among its mask's layers for a layer's source, else in its list of entries.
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

/// An instance's display name: the user's own name when set ([`Instance::name`]), else
/// [`default_instance_name`].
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

/// The name an instance shows without one of its own: the tool name, numbered "Basic · 2" (in
/// the order they apply) when the stack (or the mask it is in) holds several instances of the
/// tool.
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

/// Opens instance `id` in the tool panel (dropping an untouched pending instance), or the mask
/// layer it is the source of.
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

/// Deletes instance `id` from the instance dropdown. When it was the open instance, the panel
/// moves to the nearest remaining instance of the same tool (by stack position, the one below
/// on a tie), or, when none remain, to a fresh pending instance (a mask layer's panel closes).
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

/// Moves entry `id` from wherever it is (the stack or a mask) into the entries of `to`, `at`
/// rows from their top as the panel lists them (last applied first). Refuses anything but an
/// adjustment going into a mask ([`moves_between_lists`]; any entry may leave one), and a move
/// [`Engine::validate`] finds an error in (with a toast). One undo step.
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
