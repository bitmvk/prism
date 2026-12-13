use crate::{State, ToastKind};
use prism_core::InstanceId;
use prism_core::edit::SourceId;
use prism_core::tool::ToolId;
use std::collections::BTreeMap;

#[derive(Default)]
pub(crate) struct GpuLoss {
    pub(crate) skips: BTreeMap<(SourceId, InstanceId), ToolId>,
    reopen: Option<(crate::library::PhotoId, InstanceId)>,
}

const BUILTIN_ID_PREFIX: &str = "builtin.";

pub(crate) fn blame(s: &mut State) -> Option<String> {
    let eng = s.engine.get()?;
    let suspects = third_party_suspects_if_any(eng.gpu_loss_suspects());
    let first = suspects.first()?.clone();
    let name = crate::tool_sources::tool_name(s, &first.tool.0);
    for g in suspects {
        s.gpu_loss.skips.insert((g.source, g.at), g.tool);
    }
    let open_photo_holds_blamed = s
        .session
        .doc
        .rec()
        .is_some_and(|r| r.source().id == first.source);
    s.gpu_loss.reopen = s
        .lib
        .editing
        .filter(|_| open_photo_holds_blamed)
        .map(|id| (id, first.at));
    Some(name)
}

fn third_party_suspects_if_any(
    mut suspects: Vec<prism_core::GpuSuspect>,
) -> Vec<prism_core::GpuSuspect> {
    if suspects
        .iter()
        .any(|g| !g.tool.0.starts_with(BUILTIN_ID_PREFIX))
    {
        suspects.retain(|g| !g.tool.0.starts_with(BUILTIN_ID_PREFIX));
    }
    suspects
}

pub(crate) fn engine_ready(s: &mut State, eng: &prism_core::Engine) {
    eng.set_gpu_skips(s.gpu_loss.skips.keys().cloned());
}

pub(crate) fn reopen(s: &mut State) {
    if let Some((photo, at)) = s.gpu_loss.reopen.take() {
        crate::library_ui::open_photo(s, photo);
        crate::tool_sources_ui::open_missing(s, at);
    }
}

pub(crate) fn retry(s: &mut State, at: InstanceId) {
    let Some(source) = s.session.doc.rec().map(|r| r.source().id.clone()) else {
        return;
    };
    s.gpu_loss.skips.remove(&(source, at));
    if let Some(eng) = s.engine.cloned() {
        eng.set_gpu_skips(s.gpu_loss.skips.keys().cloned());
    }
    s.the_engines_output_changed(|s| s.sources.missing = None);
}

pub(crate) fn notice(s: &mut State, blamed: Option<String>) {
    match blamed {
        Some(name) => s.toast_what_happened(
            format!("The GPU stopped while {name} ran. It's skipped for now."),
            ToastKind::Error,
        ),
        None => s.toast_what_happened("GPU reset — reopen the photo", ToastKind::Error),
    }
}
