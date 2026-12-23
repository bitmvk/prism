use crate::{State, ToastKind, history};
use prism_core::edit::{EditRecord, SnapshotId, UnixSeconds};
use std::time::{SystemTime, UNIX_EPOCH};

const AUTOMATIC_NAME: &str = "Snapshot";

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(crate) enum StackTab {
    #[default]
    Stack,
    Snapshots,
}

#[derive(Default)]
pub(crate) struct Snapshots {
    pub(crate) tab: StackTab,
    pub(crate) menu: Option<SnapshotId>,
    pub(crate) asked_about: Option<SnapshotId>,
}

fn next_name(rec: &EditRecord) -> String {
    let used = rec.snapshots().iter().filter_map(|s| {
        let number = s.name().strip_prefix(AUTOMATIC_NAME)?;
        number.trim().parse::<u32>().ok()
    });
    let next = used.max().unwrap_or(0).saturating_add(1);
    format!("{AUTOMATIC_NAME} {next}")
}

pub(crate) fn now() -> UnixSeconds {
    let since = SystemTime::now().duration_since(UNIX_EPOCH);
    UnixSeconds(since.map_or(0, |d| d.as_secs().cast_signed()))
}

pub(crate) fn take(s: &mut State) {
    if s.masks.open() || crate::pending_guides::defer_until_settled(s, take) {
        return;
    }
    let Some(name) = s.session.doc.rec().map(next_name) else {
        return;
    };
    history::gesture_settled(s);
    let saved = format!("{name} saved");
    s.apply_outside_undo_rendering_only_what_it_redrew(|rec| rec.take_snapshot(name, now()));
    s.toast_what_happened(saved, ToastKind::Info);
}

pub(crate) fn go_back_to(s: &mut State, id: SnapshotId) {
    if crate::pending_guides::defer_until_settled(s, move |s| go_back_to(s, id)) {
        return;
    }
    history::go_back_to_snapshot(s, id);
}

pub(crate) fn rename(s: &mut State, id: SnapshotId, name: String) {
    s.apply_outside_undo_rendering_only_what_it_redrew(|rec| rec.rename_snapshot(id, name));
}

pub(crate) fn delete(s: &mut State, id: SnapshotId) {
    s.apply_outside_undo_rendering_only_what_it_redrew(|rec| rec.delete_snapshot(id));
}

pub(crate) fn close_menu(s: &mut State) -> bool {
    s.snapshots.menu.take().is_some()
}

pub(crate) fn scene(s: &mut State) {
    const HOUR: i64 = 60 * 60;
    let tools = ["bitmvk.monochrome", "bitmvk.color_grading", "bitmvk.tone"];
    for (at, tool) in (1..).zip(tools) {
        crate::add_tool(s, &prism_core::tool::ToolId::new(tool));
        let taken = UnixSeconds(now().0 - (4 - at) * 20 * HOUR);
        s.apply_outside_undo_rendering_only_what_it_redrew(|rec| {
            rec.take_snapshot(format!("{AUTOMATIC_NAME} {at}"), taken)
        });
    }
    s.open_panel(crate::EditorPanel::Stack);
    s.snapshots.tab = StackTab::Snapshots;
}

#[cfg(test)]
mod tests;
