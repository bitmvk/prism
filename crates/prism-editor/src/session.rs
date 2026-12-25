pub(crate) mod document;
pub(crate) mod open_tools;
pub(crate) mod original;
pub(crate) mod view;

use crate::clock_debounce::ClockDebounce;
use crate::document::Document;
use crate::jobs::{AppWake, Background};
use crate::open::{EmbeddedSlot, OpenErr, Opened, ProxyUpgradeOut};
use crate::render::{PreviewOut, SLOW_RENDER_MS};
use prism_core::edit::SourceId;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::time::Duration;

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
pub(crate) struct SessionId(u64);

impl SessionId {
    fn next() -> Self {
        static NEXT: AtomicU64 = AtomicU64::new(1);
        Self(NEXT.fetch_add(1, Ordering::Relaxed))
    }
}

#[derive(Clone, Debug)]
pub(crate) struct SessionLife {
    id: SessionId,
    ended: Arc<AtomicBool>,
}

impl SessionLife {
    pub(crate) fn begin() -> Self {
        Self {
            id: SessionId::next(),
            ended: Arc::new(AtomicBool::new(false)),
        }
    }

    pub(crate) fn id(&self) -> SessionId {
        self.id
    }

    pub(crate) fn ended(&self) -> bool {
        self.ended.load(Ordering::SeqCst)
    }

    fn end(&self) {
        self.ended.store(true, Ordering::SeqCst);
    }
}

pub(crate) struct SessionJobs {
    life: SessionLife,
    pub(crate) rendered: Background<Result<PreviewOut, String>>,
    pub(crate) proxy_upgrade: Background<Result<ProxyUpgradeOut, String>>,
    pub(crate) slow_render: ClockDebounce<u64>,
    pub(crate) fit_resize: ClockDebounce<u32>,
    pub(crate) original_rendered: Background<Result<PreviewOut, String>>,
    pub(crate) curve_histograms: crate::curve_histograms::CurveHistograms,
    pub(crate) look_builds: Background<crate::desktop::scopes::BuiltFromTheLook>,
    pub(crate) look_while_zoomed: LookWhileZoomed,
    pub(crate) reads_of_the_fit: Option<FitReads>,
}

#[derive(Clone, Copy)]
pub(crate) struct FitReads {
    pub(crate) ticket: crate::preview::Ticket,
    pub(crate) edit_rev: crate::document::DrawnVersion,
    pub(crate) readbacks: crate::readback::ReadbacksWanted,
}

pub(crate) struct LookWhileZoomed {
    pub(crate) job: Background<Result<crate::readback::Readbacks, String>>,
    pub(crate) asked_for: Option<(
        crate::document::DrawnVersion,
        crate::readback::ReadbacksWanted,
    )>,
}

impl SessionJobs {
    fn new(wake: &AppWake) -> Self {
        Self {
            life: SessionLife::begin(),
            rendered: wake.background(),
            proxy_upgrade: wake.background(),
            slow_render: ClockDebounce::after(Duration::from_millis(SLOW_RENDER_MS)),
            fit_resize: ClockDebounce::after(Duration::from_millis(
                crate::fit_size::FIT_RESIZE_SETTLE_MS,
            )),
            original_rendered: wake.background(),
            curve_histograms: crate::curve_histograms::CurveHistograms::new(wake),
            look_builds: wake.background(),
            look_while_zoomed: LookWhileZoomed {
                job: wake.background(),
                asked_for: None,
            },
            reads_of_the_fit: None,
        }
    }
}

impl Drop for SessionJobs {
    fn drop(&mut self) {
        self.life.end();
    }
}

#[derive(Default)]
pub(crate) struct OpenPhoto {
    pub(crate) source: Option<prism_core::Source>,
    pub(crate) name: String,
    pub(crate) exif: Option<Arc<[u8]>>,
    pub(crate) key: Option<SourceId>,
    pub(crate) raw_defaults: crate::open::RawDefaults,
}

#[derive(Debug)]
pub(crate) enum PendingDropped {
    ItsPlaceIsGone,
    ItsToolIsGone(prism_core::Instance),
}

pub(crate) struct Session {
    pub(crate) doc: Document,
    pub(crate) photo: OpenPhoto,
    pub(crate) jobs: SessionJobs,
    pub(crate) picks: crate::tool_panel::ToolPicks,
    pub(crate) published: crate::readback::Published,
    pub(crate) view: view::View,
    pub(crate) original: original::Original,
    pub(crate) guides: crate::guided::Guides,
    pub(crate) rendered: RenderedSoFar,
    pub(crate) tool_ctx: std::cell::RefCell<
        std::collections::HashMap<prism_core::edit::InstanceId, crate::tool_panel::CachedToolCtx>,
    >,
    pub(crate) prefix_sigs: std::cell::RefCell<
        std::collections::HashMap<prism_core::edit::InstanceId, crate::tool_panel::CachedPrefixSig>,
    >,
    pub(crate) hues_the_tool_holds: crate::widgets::wheel_hold::HuesTheToolHolds,
    pub(crate) stage: crate::stage::OnStage,
    pub(crate) drags: Drags,
    pub(crate) taps: crate::photo_taps::Taps,
    pub(crate) shown: ShownPreview,
    pub(crate) name_rects: crate::rename::NameRects,
}

pub(crate) struct HeavyToDrop {
    _source: Option<prism_core::Source>,
    _tiles: crate::tiles::TileCache,
    _original: original::Original,
}

#[derive(Default)]
pub(crate) struct ShownPreview {
    pub(crate) frame_px: crate::geometry::ImageSize,
    pub(crate) base_frame_px: crate::geometry::ImageSize,
    pub(crate) fit_long_edge: u32,
    pub(crate) fit: crate::session::view::FitBase,
    pub(crate) open_stage: crate::open::OpenStage,
    pub(crate) uses_binned_stage: bool,
    pub(crate) awaited_preview: Option<EmbeddedSlot>,
    pub(crate) render_in_flight: Option<u64>,
    pub(crate) show_render_indicator: bool,
}

#[derive(Clone, PartialEq)]
pub(crate) struct GeometryDragBase {
    pub(crate) rec: Arc<prism_core::EditRecord>,
    pub(crate) engine_epoch: crate::state::EngineEpoch,
}

#[derive(Default)]
pub(crate) struct Drags {
    pub(crate) geometry: Option<GeometryDragBase>,
    pub(crate) stack: Option<crate::stack_panel::StackDrag>,
    pub(crate) photo: Option<crate::photo_gesture::PhotoGesture>,
}

#[derive(Default)]
pub(crate) struct RenderedSoFar {
    pub(crate) drag_detail: crate::drag_detail::PacedDragDetail,
    pub(crate) last_fit_final_ms: u64,
    pub(crate) last_zoom_final_ms: u64,
    pub(crate) last_committed_tile: (crate::document::DrawnVersion, u64, u8),
    pub(crate) last_settled_tiles: crate::document::DrawnVersion,
    pub(crate) a_commit_wants_the_fit_refreshed: bool,
    pub(crate) last_tile_render: Option<crate::render::LastTileRender>,
    pub(crate) tiles: crate::tiles::TileCache,
    pub(crate) given_up_tiles: crate::tiles::GivenUpTiles,
    pub(crate) margin_rings_landed: crate::tiles::MarginRingsLanded,
}

impl RenderedSoFar {
    pub(crate) fn slot_may_commit(
        &self,
        slot: &crate::tiles::TileRef,
        version: crate::document::DrawnVersion,
        epoch: crate::state::EngineEpoch,
    ) -> bool {
        self.tiles.has_staged_or_committed(slot, version)
            || self.given_up_tiles.has_given_up(slot, version, epoch)
    }

    pub(crate) fn slot_is_fresh(
        &self,
        slot: &crate::tiles::TileRef,
        version: crate::document::DrawnVersion,
        epoch: crate::state::EngineEpoch,
    ) -> bool {
        self.tiles.has_fresh(slot, version)
            || self.given_up_tiles.has_given_up(slot, version, epoch)
    }

    pub(crate) fn visible_set_settled(
        &self,
        visible: &[crate::tiles::TileRef],
        version: crate::document::DrawnVersion,
        epoch: crate::state::EngineEpoch,
    ) -> bool {
        !visible.is_empty()
            && visible
                .iter()
                .all(|slot| self.slot_may_commit(slot, version, epoch))
    }
}

impl Session {
    pub(crate) fn none(wake: &AppWake) -> Self {
        Self::with_fresh_owners(
            Document::default(),
            OpenPhoto::default(),
            SessionJobs::new(wake),
        )
    }

    fn with_fresh_owners(doc: Document, photo: OpenPhoto, jobs: SessionJobs) -> Self {
        Self {
            doc,
            photo,
            jobs,
            picks: Default::default(),
            published: Default::default(),
            view: Default::default(),
            original: Default::default(),
            guides: Default::default(),
            rendered: Default::default(),
            tool_ctx: Default::default(),
            prefix_sigs: Default::default(),
            hues_the_tool_holds: Default::default(),
            stage: Default::default(),
            drags: Default::default(),
            taps: Default::default(),
            shown: Default::default(),
            name_rects: Default::default(),
        }
    }

    pub(crate) fn id(&self) -> SessionId {
        self.jobs.life.id()
    }

    pub(crate) fn into_what_is_heavy_to_drop(self) -> HeavyToDrop {
        HeavyToDrop {
            _source: self.photo.source,
            _tiles: self.rendered.tiles,
            _original: self.original,
        }
    }

    pub(crate) fn life(&self) -> SessionLife {
        self.jobs.life.clone()
    }

    pub(crate) fn follow_a_tool_reload(
        &mut self,
        _: crate::state::ByAStateApplier,
        reloaded: &prism_core::Engine,
    ) -> Option<PendingDropped> {
        self.follow_the_reloaded_tools(reloaded)
    }

    #[cfg(test)]
    pub(crate) fn follow_a_tool_reload_rendering_nothing(
        &mut self,
        reloaded: &prism_core::Engine,
    ) -> Option<PendingDropped> {
        self.follow_the_reloaded_tools(reloaded)
    }

    fn follow_the_reloaded_tools(
        &mut self,
        reloaded: &prism_core::Engine,
    ) -> Option<PendingDropped> {
        self.jobs.curve_histograms.forget_failures();
        let after = self.doc.follow_a_tool_reload(reloaded);
        self.close_tools_beside(|_, tool| {
            tool.pending()
                .is_some_and(|p| reloaded.registry().tool(p.instance().tool()).is_none())
        });
        self.follow_the_pending_tool(after)
    }

    pub(crate) fn apply<T>(
        &mut self,
        _: crate::state::ByAStateApplier,
        eng: &prism_core::Engine,
        change: document::Change,
        f: impl FnOnce(&mut prism_core::edit::RecordEdit<'_>) -> T,
    ) -> Option<T> {
        self.apply_and_follow_the_pending_tool(eng, change, f)
    }

    #[cfg(test)]
    pub(crate) fn apply_rendering_nothing<T>(
        &mut self,
        eng: &prism_core::Engine,
        change: document::Change,
        f: impl FnOnce(&mut prism_core::edit::RecordEdit<'_>) -> T,
    ) -> Option<T> {
        self.apply_and_follow_the_pending_tool(eng, change, f)
    }

    fn apply_and_follow_the_pending_tool<T>(
        &mut self,
        eng: &prism_core::Engine,
        change: document::Change,
        f: impl FnOnce(&mut prism_core::edit::RecordEdit<'_>) -> T,
    ) -> Option<T> {
        let document::Applied { out, pending } = self.doc.apply(eng, change, f);
        self.follow_the_pending_tool(pending);
        out
    }

    pub(crate) fn apply_since<T>(
        &mut self,
        _: crate::state::ByAStateApplier,
        eng: &prism_core::Engine,
        change: document::Change,
        seen: &crate::follow_context::ContextsSeen,
        f: impl FnOnce(&mut prism_core::edit::RecordEdit<'_>) -> T,
    ) -> Option<T> {
        let document::Applied { out, pending } = self.doc.apply_since(eng, change, seen, f);
        self.follow_the_pending_tool(pending);
        out
    }

    pub(crate) fn take_history_steps(
        &mut self,
        _: crate::state::ByAStateApplier,
        dir: crate::history::Dir,
        steps: usize,
        eng: &prism_core::Engine,
    ) -> bool {
        let document::Applied { out, pending } = self.doc.take_history_steps(dir, steps, eng);
        self.follow_the_pending_tool(pending);
        out.is_some()
    }

    pub(crate) fn abandon_gesture(
        &mut self,
        _: crate::state::ByAStateApplier,
        eng: &prism_core::Engine,
    ) -> bool {
        let document::Applied { out, pending } = self.doc.abandon_gesture(eng);
        self.follow_the_pending_tool(pending);
        out.is_some()
    }

    pub(crate) fn take_back_the_gesture(
        &mut self,
        _: crate::state::ByAStateApplier,
        eng: &prism_core::Engine,
    ) -> bool {
        let document::Applied { out, pending } = self.doc.take_back_the_gesture(eng);
        self.follow_the_pending_tool(pending);
        out.is_some()
    }

    pub(crate) fn commit_pending<T>(
        &mut self,
        _: crate::state::ByAStateApplier,
        id: prism_core::edit::InstanceId,
        eng: &prism_core::Engine,
        change: document::Change,
        blobs: Vec<prism_core::tool::Blob>,
        set: impl FnOnce(&mut prism_core::edit::Instance) -> Result<(), T>,
    ) -> Option<Result<(), T>> {
        self.doc.commit_pending(id, eng, change, blobs, set)
    }

    fn follow_the_pending_tool(
        &mut self,
        after: document::PendingAfterChange,
    ) -> Option<PendingDropped> {
        if let Some(rec) = self.doc.rec() {
            self.name_rects.keep_only_the_rows_of(rec);
        }
        self.close_tools_beside(|doc, tool| {
            let place_left = tool.pending().map(document::PendingTool::place);
            place_left.is_some_and(|place| !doc.rec().is_some_and(|rec| rec.has_place(place)))
        });
        match after {
            document::PendingAfterChange::Kept => None,
            document::PendingAfterChange::ItsPlaceIsGone => {
                self.drop_pending().map(|_| PendingDropped::ItsPlaceIsGone)
            }
            document::PendingAfterChange::ItsToolIsGone => {
                self.drop_pending().map(PendingDropped::ItsToolIsGone)
            }
        }
    }

    pub(crate) fn drop_pending(&mut self) -> Option<prism_core::Instance> {
        self.doc.pending()?;
        self.close_the_open_tool()
    }

    pub(crate) fn close_the_open_tool(&mut self) -> Option<prism_core::Instance> {
        let closed = self.doc.close_the_open_tool()?;
        self.forget_if_it_was_pending(&closed)
    }

    pub(crate) fn close_tools_beside(
        &mut self,
        closes: impl Fn(&Document, &document::OpenTool) -> bool,
    ) -> bool {
        let closed = self.doc.close_tools_beside(closes);
        for tool in &closed {
            self.forget_if_it_was_pending(tool);
        }
        !closed.is_empty()
    }

    fn forget_if_it_was_pending(
        &mut self,
        closed: &document::OpenTool,
    ) -> Option<prism_core::Instance> {
        let dropped = closed.pending()?.instance().clone();
        self.forget_what_is_kept_of(dropped.id());
        Some(dropped)
    }

    pub(crate) fn forget_what_is_kept_of(&mut self, id: prism_core::edit::InstanceId) {
        self.picks.forget(id);
        self.jobs.curve_histograms.forget(id);
        self.tool_ctx.get_mut().remove(&id);
        self.prefix_sigs.get_mut().remove(&id);
        self.hues_the_tool_holds.forget(id);
    }

    pub(crate) fn of_an_open(
        opening: Opening,
        o: Opened,
    ) -> (Self, Vec<crate::follow_context::ContextNotFollowed>) {
        let photo = OpenPhoto {
            source: Some(o.source),
            name: o.name,
            exif: o.source_exif,
            key: Some(o.key),
            raw_defaults: opening.raw_defaults,
        };
        let mut doc = Document::default();
        doc.open(o.rec);
        (
            Self::with_fresh_owners(doc, photo, opening.next_jobs),
            o.contexts_not_followed,
        )
    }
}

pub(crate) struct Opening {
    next_jobs: SessionJobs,
    pub(crate) opened: Background<Result<Opened, OpenErr>>,
    pub(crate) embedded: EmbeddedSlot,
    pub(crate) early_picture: Option<crate::gpu_image::GpuImage>,
    library_photo: Option<crate::library::PhotoId>,
    pub(crate) raw_defaults: crate::open::RawDefaults,
}

impl Opening {
    pub(crate) fn new(wake: &AppWake, library_photo: Option<crate::library::PhotoId>) -> Self {
        Self {
            next_jobs: SessionJobs::new(wake),
            opened: wake.background(),
            embedded: EmbeddedSlot::default(),
            early_picture: None,
            library_photo,
            raw_defaults: Default::default(),
        }
    }

    pub(crate) fn id(&self) -> SessionId {
        self.next_jobs.life.id()
    }

    pub(crate) fn life(&self) -> SessionLife {
        self.next_jobs.life.clone()
    }

    pub(crate) fn library_photo(&self) -> Option<crate::library::PhotoId> {
        self.library_photo
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn an_opening_leaves_the_open_session_alive_and_its_life_becomes_the_landed_sessions() {
        let session = Session::none(&AppWake::default());
        let opening = Opening::new(&AppWake::default(), None);
        let (before, next) = (session.life(), opening.life());
        assert!(
            !before.ended(),
            "work for the open photo goes on while another opens"
        );
        assert_ne!(before.id(), next.id());
        drop(session);
        assert!(before.ended());
        assert!(!next.ended());
    }

    #[test]
    fn dropping_an_opening_that_never_landed_ends_its_life() {
        let opening = Opening::new(&AppWake::default(), None);
        let life = opening.life();
        drop(opening);
        assert!(
            life.ended(),
            "a superseded or failed open's work sees it is over"
        );
    }

    #[test]
    fn a_pending_tool_whose_definition_a_reload_removed_is_dropped_with_its_picks() {
        const GONE: &str = "t.removed_by_the_reload";
        let with_it =
            crate::app_tests::engine_with(vec![crate::app_tests::test_tool(GONE, Vec::new())]);
        let mut session = Session::none(&AppWake::default());
        let source = prism_core::edit::SourceRef {
            id: prism_core::edit::SourceId("session".into()),
            content_hash: 0,
        };
        session.doc.open(prism_core::EditRecord::new(source));
        let def = with_it
            .registry()
            .tool(&prism_core::ToolId::new(GONE))
            .unwrap()
            .clone();
        let id = session
            .doc
            .mint_pending(&def, prism_core::Place::Stack)
            .expect("an open photo")
            .id();
        session.picks.select_wheel(id, "wheels", 2);
        let without_it = crate::app_tests::engine_with(Vec::new());
        let dropped = session.follow_a_tool_reload_rendering_nothing(&without_it);
        assert!(
            matches!(dropped, Some(PendingDropped::ItsToolIsGone(ref i)) if i.id() == id),
            "dropped because its tool is gone: {dropped:?}"
        );
        assert!(
            session.doc.pending().is_none(),
            "it can no longer be committed"
        );
        assert_eq!(
            session.picks.wheel_pick(id, "wheels", 3),
            0,
            "its picks are forgotten"
        );
    }

    #[test]
    fn dropping_a_session_ends_its_life() {
        let session = Session::none(&AppWake::default());
        let life = session.life();
        drop(session);
        assert!(life.ended());
    }
}
