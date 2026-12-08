//! A GPU device lost while a tool ran (decision 10 of `docs/plans/tool-api-cleanup.md`).
//!
//! When the engine is lost ([`State::engine_lost`]), [`blame`] asks the dead engine which
//! instances the GPU was running ([`prism_core::Engine::gpu_loss_suspects`]) and skips them
//! from then on, the way a missing tool is skipped ([`prism_core::engine::Skip::GpuLost`]):
//! the instance stays in the edit, its row is dimmed, and render leaves it out. The skips
//! outlive the engine: the new one gets them in [`engine_ready`], which also reopens the
//! photo that was open and shows the skipped instance's dialog, the notice with Retry
//! ([`crate::tool_sources_ui::missing_dialog`]). Retry ([`retry`]) renders it again.
//!
//! **Which instance.** The suspects are the instances of the oldest dispatch the GPU hadn't
//! finished (see `prism_core::gpu::InFlight`). A fused pixel dispatch runs up to 8 tools at
//! once, and nothing tells which of them hung. Then the ones from other sources than the
//! built-ins are blamed if there are any (a built-in's shaders are known to finish), else all
//! of them.

use crate::{State, ToastKind};
use prism_core::InstanceId;
use prism_core::edit::SourceId;
use prism_core::tool::ToolId;
use std::collections::BTreeMap;

/// Instances skipped after a GPU loss, and what to do once a new engine is up.
#[derive(Default)]
pub(crate) struct GpuLoss {
    /// Skipped instances, by photo, with their tool.
    pub(crate) skips: BTreeMap<(SourceId, InstanceId), ToolId>,
    /// The library photo that was open when the GPU was lost, and the instance blamed in it:
    /// reopened, with its dialog, once the new engine is up.
    reopen: Option<(u64, InstanceId)>,
}

/// The namespace of the default source's tools ([`crate::tool_sources`]).
const BUILTIN: &str = "builtin.";

/// The engine was lost: skips the instances it was running and notes the photo to reopen.
/// Returns the blamed tool's name for the notice, if one was blamed.
pub(crate) fn blame(s: &mut State) -> Option<String> {
    let eng = s.engine.as_ref()?;
    let mut suspects = eng.gpu_loss_suspects();
    if suspects.iter().any(|g| !g.tool.0.starts_with(BUILTIN)) {
        suspects.retain(|g| !g.tool.0.starts_with(BUILTIN));
    }
    let first = suspects.first()?.clone();
    let name = crate::tool_sources::tool_name(s, &first.tool.0);
    for g in suspects {
        s.gpu_loss.skips.insert((g.source, g.at), g.tool);
    }
    // The open photo is reopened when it holds the blamed instance.
    let open = s.rec.as_ref().is_some_and(|r| r.source.id == first.source);
    s.gpu_loss.reopen = s.lib.editing.filter(|_| open).map(|id| (id, first.at));
    Some(name)
}

/// A new engine `eng` is about to be installed: it skips what the old ones were lost on, and
/// the photo open at the loss comes back with the blamed instance's dialog.
pub(crate) fn engine_ready(s: &mut State, eng: &prism_core::Engine) {
    eng.set_gpu_skips(s.gpu_loss.skips.keys().cloned());
}

/// After [`engine_ready`] and the engine is in place: reopens the photo of the loss.
pub(crate) fn reopen(s: &mut State) {
    if let Some((photo, at)) = s.gpu_loss.reopen.take() {
        crate::library_ui::open_photo(s, photo);
        crate::tool_sources_ui::open_missing(s, at);
    }
}

/// Retry: instance `at` of the open photo runs again.
pub(crate) fn retry(s: &mut State, at: InstanceId) {
    let Some(source) = s.rec.as_ref().map(|r| r.source.id.clone()) else {
        return;
    };
    s.gpu_loss.skips.remove(&(source, at));
    if let Some(eng) = s.engine.clone() {
        eng.set_gpu_skips(s.gpu_loss.skips.keys().cloned());
    }
    s.sources.missing = None;
    s.rows_cache.set(None);
    s.render(crate::Quality::Final);
}

/// The notice for a loss: which tool was skipped, or the old advice without one.
pub(crate) fn notice(s: &mut State, blamed: Option<String>) {
    match blamed {
        Some(name) => s.show_toast(
            format!("The GPU stopped while {name} ran. It's skipped for now."),
            ToastKind::Error,
        ),
        None => s.show_toast("GPU reset — reopen the photo", ToastKind::Error),
    }
}
