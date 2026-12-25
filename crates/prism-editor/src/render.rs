use super::*;
use crate::document::DrawnVersion;
use crate::drag_detail::DragDetail;
use crate::fit_size::{FitRoom, PreviewDetail};
use crate::geometry::ImageSize;
use crate::preview::{Ask, Asking, AtLanding, Busy, Landed, Landing, Route, Settle, Ticket};
use crate::readback::ReadbacksWanted;
use crate::session::view::CropSettle;
use prism_core::RenderScale;
use prism_core::render::{Cancel, CoverageInItsFrame, Developed, Display, InputInItsFrame, Render};
use prism_core::tool::Caller;

pub(crate) const PREVIEW_LONG_EDGE: f32 = 1600.0;

pub(crate) const DRAG_SCREEN_SHARE: f32 = 1.0 / 3.0;

pub(crate) const DRAG_LEVEL_DROP: u8 = 3;

pub(crate) const QUICK_LONG_EDGE: f32 = 400.0;

pub(crate) const PROGRESSIVE_THRESHOLD_MS: u64 = 100;

pub(crate) const QUICK_BIN_TARGET_LONG: u32 = 2 * PREVIEW_LONG_EDGE as u32;

pub(crate) const SETTLE_MS: u64 = 250;

pub(crate) const SLOW_RENDER_MS: u64 = 400;

pub(crate) const HISTOGRAM_LONG_EDGE: f32 = 256.0;

pub(crate) const MAX_TILE_SIDE_PX: u32 = 2048;

const MIB_BYTES: u64 = 1024 * 1024;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Priority {
    Visible,
    Background,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub(crate) enum Quality {
    Quick,
    Interactive,
    Final,
}

pub(crate) type LastTileRender = (u64, Arc<EditRecord>, Option<CropView>, Quality);

impl State {
    pub(crate) fn base_is_current(&self, next_crop_view: Option<CropView>) -> bool {
        self.session.shown.fit.crop_view() == next_crop_view
            && self.session.shown.base_frame_px == self.session.shown.frame_px
    }

    pub(crate) fn preview_aspect(&self) -> crate::geometry::Aspect {
        if let Some(aspect) = self.early_picture_aspect().or_else(|| self.view_aspect()) {
            aspect
        } else if self.session.shown.frame_px.width > 0 && self.session.shown.frame_px.height > 0 {
            crate::geometry::Aspect::of_frame(self.session.shown.frame_px)
        } else {
            let (w, h) = self.preview.size();
            if w > 0 {
                crate::geometry::Aspect::of_frame(ImageSize::new(w, h))
            } else {
                crate::geometry::Aspect::SQUARE
            }
        }
    }

    pub(crate) fn drag_detail(&self) -> DragDetail {
        self.session.rendered.drag_detail.now()
    }

    pub(crate) fn an_interactive_render_took(&mut self, ms: u64) {
        self.session
            .rendered
            .drag_detail
            .an_interactive_render_took(ms);
    }

    pub(crate) fn waiting_on_open_or_export(&self) -> bool {
        self.open_in_flight() || self.exporting.in_flight()
    }

    pub(crate) fn any_render_in_flight(&self) -> bool {
        self.session.shown.render_in_flight.is_some()
            || (self.session.original.holding() && self.session.original.in_flight().is_some())
            || self
                .tile_worker
                .has_visible_pending_for(tiles::TileNamespace::Edited)
            || (self.session.original.holding()
                && self
                    .tile_worker
                    .has_visible_pending_for(tiles::TileNamespace::Original))
    }

    pub(crate) fn effective_tile_zoom(&self) -> ZoomView {
        if let Some(anim) = self.session.view.animation()
            && !anim.to_fit
        {
            self.zoom().with_zoom_pan(anim.to_zoom, anim.to_pan)
        } else {
            self.zoom()
        }
    }

    pub(crate) fn visible_tile_list(
        &self,
        ns: tiles::TileNamespace,
        crop_view: Option<CropView>,
        frame_px: crate::geometry::ImageSize,
        level: u8,
    ) -> Vec<tiles::TileRef> {
        let z = self.effective_tile_zoom();
        if !z.is_zoomed() || frame_px.is_empty() {
            return Vec::new();
        }
        let pyramid = tiles::Pyramid::new(frame_px);
        let aspect = crate::geometry::Aspect::of_frame(frame_px);
        let uv = z.visible_uv(aspect);
        let (tx0, tx1, ty0, ty1) = pyramid.visible_tile_range(level, uv);
        let mut out = Vec::with_capacity(((tx1 - tx0 + 1) * (ty1 - ty0 + 1)) as usize);
        for ty in ty0..=ty1 {
            for tx in tx0..=tx1 {
                out.push(tiles::TileRef {
                    namespace: ns,
                    crop: crop_view,
                    frame_px,
                    level,
                    tx,
                    ty,
                });
            }
        }
        out
    }

    pub(crate) fn on_screen_tiles(&self, ns: tiles::TileNamespace) -> tiles::OnScreen {
        let z = self.effective_tile_zoom();
        let frame_px = self.session.shown.base_frame_px;
        tiles::OnScreen {
            protected: self.visible_tile_slots(ns),
            crop: self.session.shown.fit.crop_view(),
            frame_px,
            drawn: self.session.doc.drawn_version(),
            visible_uv: (z.is_zoomed() && !frame_px.is_empty())
                .then(|| z.visible_uv(crate::geometry::Aspect::of_frame(frame_px))),
        }
    }

    fn visible_tile_slots(&self, ns: tiles::TileNamespace) -> HashSet<tiles::TileRef> {
        let mut out = HashSet::new();
        let z = self.effective_tile_zoom();
        if !z.is_zoomed() || self.session.shown.base_frame_px.is_empty() {
            return out;
        }
        let pyramid = tiles::Pyramid::new(self.session.shown.base_frame_px);
        let aspect = crate::geometry::Aspect::of_frame(self.session.shown.base_frame_px);
        let uv = z.visible_uv(aspect);
        let level = pyramid.target_level(z.displayed_width_px(aspect));
        let (tx0, tx1, ty0, ty1) = pyramid.visible_tile_range(level, uv);
        for ty in ty0..=ty1 {
            for tx in tx0..=tx1 {
                out.insert(
                    tiles::TileGrid {
                        namespace: ns,
                        crop: self.session.shown.fit.crop_view(),
                        frame_px: self.session.shown.base_frame_px,
                        level,
                    }
                    .tile(tx, ty),
                );
                if ns == tiles::TileNamespace::Original {
                    out.insert(
                        tiles::TileGrid {
                            namespace: tiles::TileNamespace::Edited,
                            crop: self.session.shown.fit.crop_view(),
                            frame_px: self.session.shown.base_frame_px,
                            level,
                        }
                        .tile(tx, ty),
                    );
                }
            }
        }
        let lower = [
            tiles::Pyramid::coarse_level(level),
            level.saturating_sub(self.drag_detail().level_drop),
        ];
        for coarse in lower
            .into_iter()
            .filter(|&l| ns == tiles::TileNamespace::Edited && l < level)
        {
            let (cx0, cx1, cy0, cy1) = pyramid.visible_tile_range(coarse, uv);
            for ty in cy0..=cy1 {
                for tx in cx0..=cx1 {
                    out.insert(
                        tiles::TileGrid {
                            namespace: ns,
                            crop: self.session.shown.fit.crop_view(),
                            frame_px: self.session.shown.base_frame_px,
                            level: coarse,
                        }
                        .tile(tx, ty),
                    );
                }
            }
        }
        out
    }

    pub(crate) fn visible_tiles_fresh(&self, ns: tiles::TileNamespace) -> bool {
        let z = self.effective_tile_zoom();
        if !z.is_zoomed() || self.session.shown.base_frame_px.is_empty() {
            return true;
        }
        let pyramid = tiles::Pyramid::new(self.session.shown.base_frame_px);
        let aspect = crate::geometry::Aspect::of_frame(self.session.shown.base_frame_px);
        let uv = z.visible_uv(aspect);
        let level = pyramid.target_level(z.displayed_width_px(aspect));
        let (tx0, tx1, ty0, ty1) = pyramid.visible_tile_range(level, uv);
        for ty in ty0..=ty1 {
            for tx in tx0..=tx1 {
                let slot = tiles::TileGrid {
                    namespace: ns,
                    crop: self.session.shown.fit.crop_view(),
                    frame_px: self.session.shown.base_frame_px,
                    level,
                }
                .tile(tx, ty);
                let drawn = self.session.doc.drawn_version();
                if !self
                    .session
                    .rendered
                    .slot_is_fresh(&slot, drawn, self.engine.epoch())
                {
                    return false;
                }
            }
        }
        true
    }

    pub(crate) fn margin_rings_are_owed(&self) -> bool {
        let Some(view) = self.edited_tiles_in_view() else {
            return false;
        };
        let rendered = &self.session.rendered;
        margin_ring_slots_of(view).any(|slot| {
            !rendered.slot_may_commit(&slot, view.drawn, view.epoch)
                && !rendered.margin_rings_landed.has_landed(&slot, view)
        })
    }

    pub(crate) fn edited_tiles_in_view(&self) -> Option<tiles::TilesInView> {
        let z = self.effective_tile_zoom();
        let frame_px = self.session.shown.base_frame_px;
        if !z.is_zoomed() || frame_px.is_empty() {
            return None;
        }
        let pyramid = tiles::Pyramid::new(frame_px);
        let aspect = crate::geometry::Aspect::of_frame(frame_px);
        let level = pyramid.target_level(z.displayed_width_px(aspect));
        Some(tiles::TilesInView {
            grid: tiles::TileGrid {
                namespace: tiles::TileNamespace::Edited,
                crop: self.session.shown.fit.crop_view(),
                frame_px,
                level,
            },
            range: pyramid.visible_tile_range(level, z.visible_uv(aspect)),
            drawn: self.session.doc.drawn_version(),
            epoch: self.engine.epoch(),
        })
    }

    #[cfg(test)]
    pub(crate) fn margin_ring_slots(&self) -> Vec<tiles::TileRef> {
        (self.edited_tiles_in_view().into_iter())
            .flat_map(margin_ring_slots_of)
            .collect()
    }

    pub(crate) fn best_uniform_edited_level(
        &self,
        pyramid: &tiles::Pyramid,
        visible_uv: crate::geometry::UvRect,
        target_level: u8,
    ) -> Option<(u8, DrawnVersion)> {
        let mut best: Option<(DrawnVersion, u8)> = None;
        for lvl in 0..=target_level {
            let (lx0, lx1, ly0, ly1) = pyramid.visible_tile_range(lvl, visible_uv);
            let mut common: Option<DrawnVersion> = None;
            let mut uniform = true;
            'check: for ty in ly0..=ly1 {
                for tx in lx0..=lx1 {
                    let slot = tiles::TileGrid {
                        namespace: tiles::TileNamespace::Edited,
                        crop: self.session.shown.fit.crop_view(),
                        frame_px: self.session.shown.base_frame_px,
                        level: lvl,
                    }
                    .tile(tx, ty);
                    if self.session.rendered.given_up_tiles.has_given_up(
                        &slot,
                        self.session.doc.drawn_version(),
                        self.engine.epoch(),
                    ) {
                        continue;
                    }
                    let Some(tile) = self.session.rendered.tiles.get(&slot) else {
                        uniform = false;
                        break 'check;
                    };
                    if tile.edit_rev < self.session.shown.fit.drawn()
                        || tile.pixels.size() == (0, 0)
                    {
                        uniform = false;
                        break 'check;
                    }
                    match common {
                        None => common = Some(tile.edit_rev),
                        Some(r) if r == tile.edit_rev => {}
                        Some(_) => {
                            uniform = false;
                            break 'check;
                        }
                    }
                }
            }
            if uniform
                && let Some(rev) = common
                && best.is_none_or(|b| (rev, lvl) > b)
            {
                best = Some((rev, lvl));
            }
        }
        best.map(|(rev, lvl)| (lvl, rev))
    }

    pub(crate) fn displayed_edited_tile_rev(&self) -> Option<DrawnVersion> {
        if !self.zoom().is_zoomed() || self.session.shown.base_frame_px.is_empty() {
            return None;
        }
        let pyramid = tiles::Pyramid::new(self.session.shown.base_frame_px);
        let aspect = crate::geometry::Aspect::of_frame(self.session.shown.base_frame_px);
        let uv = self.zoom().visible_uv(aspect);
        let level = pyramid.target_level(self.zoom().displayed_width_px(aspect));
        self.best_uniform_edited_level(&pyramid, uv, level)
            .map(|(_, rev)| rev)
    }

    pub(crate) fn commit_a_settled_level(
        &mut self,
        grid: tiles::TileGrid,
        version: DrawnVersion,
        by: CommitBy,
    ) {
        let visible = self.visible_tile_list(grid.namespace, grid.crop, grid.frame_px, grid.level);
        if !self
            .session
            .rendered
            .visible_set_settled(&visible, version, self.engine.epoch())
        {
            return;
        }
        let original = &self.session.original;
        let spared_by_eviction = match original.armed() || original.holding() {
            true => tiles::TileNamespace::Original,
            false => grid.namespace,
        };
        let on_screen = self.on_screen_tiles(spared_by_eviction);
        let committed = self
            .session
            .rendered
            .tiles
            .commit_level_rev(grid, version, &on_screen);
        if committed.tiles == 0 || grid.namespace != tiles::TileNamespace::Edited {
            return;
        }
        if committed.any_from_a_final_pass {
            self.session.rendered.last_settled_tiles =
                self.session.rendered.last_settled_tiles.max(version);
        }
        self.session
            .rendered
            .tiles
            .purge_older_edited_revs(grid.crop, grid.frame_px, version);
        let pass = match by {
            CommitBy::ALandedBatch(pass) => pass,
            CommitBy::TilesStagedEarlier => LandedPass {
                generation: self.preview_asks.current().0,
                quality: if committed.any_from_a_final_pass {
                    Quality::Final
                } else {
                    Quality::Interactive
                },
                coarse: false,
                visible: true,
                elapsed_ms: None,
            },
        };
        let from_a_final_pass = !pass.coarse && pass.quality == Quality::Final;
        if pass.visible {
            let rendered = &mut self.session.rendered;
            rendered.last_committed_tile =
                rendered
                    .last_committed_tile
                    .max((version, pass.generation, grid.level));
            if from_a_final_pass && let Some(ms) = pass.elapsed_ms {
                rendered.last_zoom_final_ms = ms;
            }
        }
        crate::test_seam::note(crate::test_seam::Seen::TilesApplied {
            version,
            level: grid.level,
            quality: pass.quality,
            coarse: pass.coarse,
        });
        if from_a_final_pass
            && version == self.session.doc.drawn_version()
            && self.session.shown.fit.drawn() < version
            && self.session.shown.fit.crop_view() == grid.crop
            && self.session.shown.base_frame_px == grid.frame_px
        {
            self.session.rendered.a_commit_wants_the_fit_refreshed = true;
        }
    }

    pub(crate) fn schedule_tiles(&mut self, ns: tiles::TileNamespace, quality: Quality) {
        let (Some(eng), Some(view_rec)) = (self.engine.cloned(), self.preview_record()) else {
            return;
        };
        let frame_px = self.session.shown.base_frame_px;
        let z = self.effective_tile_zoom();
        if !z.is_zoomed() || frame_px.is_empty() {
            return;
        }
        let rec = match ns {
            tiles::TileNamespace::Edited => view_rec,
            tiles::TileNamespace::Original => {
                let base_rec = (*view_rec).clone();
                Arc::new(match self.hold_without() {
                    Some((mask, _)) => without_mask(&eng, base_rec, mask),
                    None => original_zoomed_record(&eng, &base_rec),
                })
            }
        };
        let crop_view = self.session.shown.fit.crop_view();
        let pyramid = tiles::Pyramid::new(frame_px);
        let aspect = crate::geometry::Aspect::of_frame(frame_px);
        let visible_uv = z.visible_uv(aspect);
        let target = pyramid.target_level(z.displayed_width_px(aspect));
        let unsettled = ns == tiles::TileNamespace::Edited && self.crop_unsettled();
        let dragging = ns == tiles::TileNamespace::Edited && quality == Quality::Interactive;
        let level = if dragging {
            target.saturating_sub(self.drag_detail().level_drop)
        } else if unsettled {
            tiles::Pyramid::coarse_level(target)
        } else {
            target
        };
        let (gx, gy) = pyramid.grid_dims(level);
        let (tx0, tx1, ty0, ty1) = pyramid.visible_tile_range(level, visible_uv);
        let session_id = self.session.id();
        let generation = self.preview_asks.current().0;
        let edit_rev = self.session.doc.drawn_version();
        self.commit_a_settled_level(
            tiles::TileGrid {
                namespace: ns,
                crop: crop_view,
                frame_px,
                level,
            },
            edit_rev,
            CommitBy::TilesStagedEarlier,
        );
        let engine_epoch = self.engine.epoch();
        let uses_binned_stage = self.session.shown.uses_binned_stage;
        let live = (self.session.doc.live_edit()).filter(|_| quality == Quality::Interactive);
        let a_drag_redevelops_the_raw = live.is_some_and(|id| develops_the_raw(&rec, id));
        let life = self.session.life();
        let fit = self.fit_room();

        let make_batch = |lvl: u8,
                          bx0: u32,
                          bx1: u32,
                          by0: u32,
                          by1: u32,
                          is_visible: bool,
                          is_coarse_pass: bool,
                          q: Quality| {
            let scale = RenderScale::new(pyramid.level_scale(lvl));
            let develop = match a_drag_redevelops_the_raw {
                true => pyramid.develop_scale_of_the_level_alone(lvl),
                false => pyramid.develop_scale(lvl, fit),
            };
            tiles::TileBatchJob {
                eng: eng.clone(),
                grid: tiles::TileGrid {
                    namespace: ns,
                    crop: crop_view,
                    frame_px,
                    level: lvl,
                },
                version: edit_rev,
                generation,
                tx0: bx0,
                tx1: bx1,
                ty0: by0,
                ty1: by1,
                scale,
                develop,
                binned: lvl == 0 && uses_binned_stage,
                rec: rec.clone(),
                session_id,
                life: life.clone(),
                is_visible,
                is_coarse_pass,
                quality: q,
                live,
            }
        };

        let mut jobs = Vec::new();

        let around = tiles::TilesInView {
            grid: tiles::TileGrid {
                namespace: ns,
                crop: crop_view,
                frame_px,
                level,
            },
            range: (tx0, tx1, ty0, ty1),
            drawn: edit_rev,
            epoch: engine_epoch,
        };
        let mut missing_bounds_asked = |asked: AskedAs,
                                        lvl: u8,
                                        rx0: u32,
                                        rx1: u32,
                                        ry0: u32,
                                        ry1: u32|
         -> Vec<tiles::TileRange> {
            let mut missing = Vec::new();
            for ty in ry0..=ry1 {
                for tx in rx0..=rx1 {
                    let slot = tiles::TileRef {
                        namespace: ns,
                        crop: crop_view,
                        frame_px,
                        level: lvl,
                        tx,
                        ty,
                    };
                    if self.session.rendered.tiles.has_fresh(&slot, edit_rev) {
                        self.session.rendered.tiles.touch(&slot);
                        continue;
                    }
                    if self
                        .session
                        .rendered
                        .tiles
                        .has_staged_or_committed(&slot, edit_rev)
                        || self.session.rendered.given_up_tiles.has_given_up(
                            &slot,
                            edit_rev,
                            engine_epoch,
                        )
                        || (asked == AskedAs::AMarginRing
                            && (self.session.rendered.margin_rings_landed)
                                .has_landed(&slot, around))
                    {
                        continue;
                    }
                    missing.push((tx, ty));
                }
            }
            tiles::rectangles_covering(&missing)
        };

        let mut missing_bounds = |lvl: u8, rx0: u32, rx1: u32, ry0: u32, ry1: u32| {
            missing_bounds_asked(AskedAs::OnScreen, lvl, rx0, rx1, ry0, ry1)
        };
        let target_missing = missing_bounds(level, tx0, tx1, ty0, ty1);

        if ns == tiles::TileNamespace::Edited
            && !unsettled
            && !dragging
            && level > 0
            && self.session.rendered.last_zoom_final_ms > PROGRESSIVE_THRESHOLD_MS
            && !target_missing.is_empty()
        {
            let coarse = tiles::Pyramid::coarse_level(level);
            let (cx0, cx1, cy0, cy1) = pyramid.visible_tile_range(coarse, visible_uv);
            for (cvx0, cvx1, cvy0, cvy1) in missing_bounds(coarse, cx0, cx1, cy0, cy1) {
                jobs.push(make_batch(
                    coarse,
                    cvx0,
                    cvx1,
                    cvy0,
                    cvy1,
                    true,
                    true,
                    Quality::Quick,
                ));
            }
        }

        let the_visible_tiles_are_in_hand = target_missing.is_empty();
        for (vx0, vx1, vy0, vy1) in target_missing {
            jobs.push(make_batch(
                level, vx0, vx1, vy0, vy1, true, unsettled, quality,
            ));
        }

        if ns == tiles::TileNamespace::Edited
            && quality == Quality::Final
            && !unsettled
            && the_visible_tiles_are_in_hand
        {
            for (rx0, rx1, ry0, ry1) in the_margin_rings_around((tx0, tx1, ty0, ty1), (gx, gy)) {
                for (bx0, bx1, by0, by1) in
                    missing_bounds_asked(AskedAs::AMarginRing, level, rx0, rx1, ry0, ry1)
                {
                    jobs.push(make_batch(level, bx0, bx1, by0, by1, false, false, quality));
                }
            }
        }

        self.tile_worker.set_jobs(around, jobs);
        if (ns == tiles::TileNamespace::Edited || self.session.original.holding())
            && self.tile_worker.has_visible_pending_for(ns)
        {
            let tag = self.preview_asks.current().0;
            self.note_render_started(tag);
        }
    }

    pub(crate) fn ask_a_final_while_zoomed(
        &mut self,
        crop_view: Option<CropView>,
        route: Route,
    ) -> Option<Ticket> {
        let ask = Ask {
            rec: self.preview_record()?,
            engine_epoch: self.engine.epoch(),
            crop_view,
            binned: self.session.shown.uses_binned_stage,
            quality: Quality::Final,
            readbacks: self.readbacks_of_the_preview(Quality::Final),
        };
        let busy = Busy {
            zoomed: true,
            fit_rendering: self.session.jobs.rendered.in_flight(),
            live_tiles_rendering: self.tile_worker.running_live_edit(),
        };
        match self.preview_asks.ask(ask, false, busy, || route) {
            Asking::Fit { ticket, .. } | Asking::Tiles { ticket } => Some(ticket),
            asking => unreachable!(
                "a final ask for a changed view is neither already asked nor deferred: {asking:?}"
            ),
        }
    }

    pub(crate) fn refresh_fit_in_background(&mut self) {
        let next_crop_view = self.session.shown.fit.crop_view();
        let Some(ticket) =
            self.ask_a_final_while_zoomed(next_crop_view, Route::Fit { slow_final: false })
        else {
            return;
        };
        let edit_rev = self.session.doc.drawn_version();
        let binned = self.session.shown.uses_binned_stage;
        self.request_fit_render(
            FitOf::TheDocument,
            ticket,
            Quality::Final,
            next_crop_view,
            edit_rev,
            binned,
            false,
        );
    }

    #[allow(clippy::too_many_arguments)]
    pub(crate) fn request_fit_render(
        &mut self,
        of: FitOf,
        ticket: Ticket,
        quality: Quality,
        next_crop_view: Option<CropView>,
        edit_rev: DrawnVersion,
        binned: bool,
        track_slow: bool,
    ) {
        let readbacks = match &of {
            FitOf::GeometryDragBase(_) => ReadbacksWanted::Nothing,
            FitOf::TheDocument => self.readbacks_of_the_preview(quality),
        };
        let rec = match of {
            FitOf::GeometryDragBase(base) => Some(base),
            FitOf::TheDocument => self.preview_record(),
        };
        let (Some(eng), Some(rec)) = (self.engine.cloned(), rec) else {
            return;
        };
        let wanted = self.preview_asks.wanted();
        let generation = ticket.0;
        let live = (self.session.doc.live_edit()).filter(|_| quality == Quality::Interactive);
        let detail = self.preview_detail();
        self.session.shown.render_in_flight = Some(generation);
        self.session.jobs.reads_of_the_fit = Some(crate::session::FitReads {
            ticket,
            edit_rev,
            readbacks,
        });
        if track_slow {
            self.note_render_started(generation);
        }
        self.session.jobs.rendered.request(move || {
            guard(
                move || {
                    let superseded = || !wanted.still(ticket);
                    if superseded() {
                        return Ok(PreviewOut::skip(generation, quality));
                    }
                    let out = render_preview_with(
                        &eng,
                        &rec,
                        Shown::Edit,
                        generation,
                        quality,
                        next_crop_view,
                        edit_rev,
                        binned,
                        &superseded,
                        live,
                        detail,
                        Priority::Visible,
                    )?;
                    crate::test_seam::reached(crate::test_seam::At::PreviewRendered);
                    let readbacks = if superseded() {
                        ReadbacksWanted::Nothing
                    } else {
                        readbacks
                    };
                    Ok(out.with_readbacks_made_here(&eng, readbacks))
                },
                |e| e,
            )
        });
    }

    fn what_the_zoomed_view_owes(&self) -> ReadbacksWanted {
        let consumers = crate::desktop::scopes::preview_consumers(self);
        let drawn = self.session.doc.drawn_version();
        let rendered = &self.session.rendered;
        let desktop_panels_follow_the_drag = consumers.shown.any();
        let the_shells_histogram_is_owed =
            self.shell_shows_the_histogram && rendered.last_settled_tiles == drawn;
        if !self.zoom().is_zoomed()
            || !(desktop_panels_follow_the_drag || the_shells_histogram_is_owed)
        {
            ReadbacksWanted::Nothing
        } else if rendered.last_committed_tile.0 == drawn {
            ReadbacksWanted::Look(consumers.shown)
        } else {
            ReadbacksWanted::Nothing
        }
    }

    fn published_holds(&self, wanted: ReadbacksWanted) -> bool {
        let drawn = self.session.doc.drawn_version();
        let published = &self.session.published;
        match wanted {
            ReadbacksWanted::Nothing => true,
            ReadbacksWanted::Look(_) => {
                published.look.as_ref().is_some_and(|l| l.edit_rev == drawn)
            }
        }
    }

    fn a_pending_fit_render_will_read(&self, wanted: ReadbacksWanted) -> bool {
        self.session.jobs.rendered.is_pending()
            && self.session.jobs.reads_of_the_fit.is_some_and(|fit| {
                fit.ticket == self.preview_asks.current()
                    && fit.edit_rev == self.session.doc.drawn_version()
                    && fit.readbacks.reads_at_least(wanted)
            })
    }

    fn ask_the_look_of_the_zoomed_photo(&mut self) {
        let wanted = self.what_the_zoomed_view_owes();
        if wanted == ReadbacksWanted::Nothing {
            self.session.jobs.look_while_zoomed.asked_for = None;
            return;
        }
        let drawn = self.session.doc.drawn_version();
        let job = &self.session.jobs.look_while_zoomed;
        if self.published_holds(wanted)
            || self.a_pending_fit_render_will_read(wanted)
            || job.job.in_flight()
            || job
                .asked_for
                .is_some_and(|(v, asked)| v == drawn && asked.reads_at_least(wanted))
        {
            return;
        }
        let (Some(eng), Some(rec)) = (self.engine.cloned(), self.preview_record()) else {
            return;
        };
        let crop_view = crop_view(self);
        let detail = PreviewDetail {
            interactive_long_edge: crate::readback::LOOK_LONG_EDGE_PX as f32,
            ..self.preview_detail()
        };
        let life = self.session.life();
        let drawn_now = self.session.doc.drawn_version_watch();
        self.session.jobs.look_while_zoomed.asked_for = Some((drawn, wanted));
        self.session.jobs.look_while_zoomed.job.request(move || {
            guard(
                move || {
                    let no_longer_owed = || life.ended() || drawn_now.moved_past(drawn);
                    if no_longer_owed() {
                        return Ok(crate::readback::Readbacks::default());
                    }
                    let small = render_preview_with(
                        &eng,
                        &rec,
                        Shown::Edit,
                        0,
                        Quality::Interactive,
                        crop_view,
                        drawn,
                        false,
                        &no_longer_owed,
                        None,
                        detail,
                        Priority::Background,
                    )?;
                    let image = small.image;
                    if image.size() == (0, 0) {
                        return Ok(crate::readback::Readbacks::default());
                    }
                    let worker = crate::readback::OffTheUiThread::on_this_worker();
                    Ok(crate::readback::Readbacks::of_a_preview(
                        &eng, &image, drawn, crop_view, wanted, &worker,
                    ))
                },
                |e| e,
            )
        });
    }

    pub(crate) fn schedule_full_proxy_upgrade(&mut self) {
        if crate::test_seam::held(crate::test_seam::Hold::TheFullProxyUpgrade) {
            return;
        }
        if !self.session.shown.uses_binned_stage || self.session.jobs.proxy_upgrade.is_pending() {
            return;
        }
        let (Some(eng), Some(rec)) = (self.engine.cloned(), self.preview_record()) else {
            return;
        };
        let session_id = self.session.id();
        let edit_rev = self.session.doc.drawn_version();
        let next_crop_view = self.session.shown.fit.crop_view();
        let life = self.session.life();
        let detail = self.preview_detail();
        let readbacks = self.readbacks_of_the_preview(Quality::Final);
        self.session.jobs.proxy_upgrade.request(move || {
            guard(
                move || {
                    if life.ended() {
                        return Ok(ProxyUpgradeOut {
                            session_id,
                            edit_rev,
                            crop_view: next_crop_view,
                            preview: PreviewOut::skip(0, Quality::Final),
                        });
                    }
                    let preview = render_preview_with(
                        &eng,
                        &rec,
                        Shown::Edit,
                        0,
                        Quality::Final,
                        next_crop_view,
                        edit_rev,
                        false,
                        &|| life.ended(),
                        None,
                        detail,
                        Priority::Background,
                    )?;
                    let wanted = if life.ended() {
                        ReadbacksWanted::Nothing
                    } else {
                        readbacks
                    };
                    let preview = preview.with_readbacks_made_here(&eng, wanted);
                    Ok(ProxyUpgradeOut {
                        session_id,
                        edit_rev,
                        crop_view: next_crop_view,
                        preview,
                    })
                },
                |e| e,
            )
        });
    }

    fn render_the_full_photo_the_upgrade_did_not_bring(&mut self) {
        if self.session.drags.geometry.is_none() {
            self.render(Quality::Final);
        }
    }

    fn a_render_failed(&mut self, why: &str) {
        if self.gpu_lost() {
            self.engine_lost();
        } else if self.engine.get().is_some() {
            self.toast_what_happened(format!("Render failed: {why}"), ToastKind::Error);
        }
    }

    pub(crate) fn note_render_started(&mut self, tag: u64) {
        if !self.session.shown.show_render_indicator && !self.session.jobs.slow_render.is_pending()
        {
            self.session.jobs.slow_render.request(tag);
        }
    }

    fn restart_the_slow_render_clock(&mut self) {
        let watched = std::mem::take(&mut self.session.shown.show_render_indicator)
            || self.session.jobs.slow_render.is_pending();
        if watched {
            let tag = self.preview_asks.current().0;
            self.session.jobs.slow_render.request(tag);
        }
    }

    fn hide_render_indicator_once_idle(&mut self) -> Needs {
        if self.any_render_in_flight() {
            return Needs::NOTHING;
        }
        self.session.jobs.slow_render.cancel();
        Needs::rebuild_if(std::mem::take(
            &mut self.session.shown.show_render_indicator,
        ))
    }

    fn fit_has_the_shown_geometry(&self, p: &PreviewOut) -> bool {
        self.has_preview
            && p.frame_px == self.session.shown.base_frame_px
            && p.crop_view == self.session.shown.fit.crop_view()
    }

    fn fit_is_behind_sharper_tiles(&self, p: &PreviewOut) -> bool {
        self.zoom().is_zoomed()
            && self.fit_has_the_shown_geometry(p)
            && self
                .displayed_edited_tile_rev()
                .is_some_and(|shown| p.edit_rev > shown)
            && !self.base_shows_other_geometry(p.rec.as_deref())
    }

    pub(crate) fn clear_render_busy(&mut self) {
        self.session.shown.render_in_flight = None;
    }

    pub(crate) fn render(&mut self, quality: Quality) {
        self.render_inner(quality, true, true);
    }

    pub(crate) fn render_document(&mut self) {
        let quality = match self.session.doc.gesture_running() {
            true => Quality::Interactive,
            false => Quality::Final,
        };
        self.render(quality);
    }

    pub(crate) fn base_shows_other_geometry(&self, rec: Option<&EditRecord>) -> bool {
        let Some(eng) = self.engine.get() else {
            return false;
        };
        self.session
            .shown
            .fit
            .rec()
            .as_ref()
            .zip(rec)
            .is_some_and(|(base, rec)| only_geometry_differs(eng, base, rec).is_some())
    }

    fn readbacks_of_the_preview(&self, quality: Quality) -> ReadbacksWanted {
        ReadbacksWanted::for_a_preview(quality, crate::desktop::scopes::preview_consumers(self))
    }

    pub(crate) fn render_fit(&mut self, quality: Quality) {
        self.render_inner(quality, false, true);
    }

    pub(crate) fn show_rough_crop(&mut self, id: InstanceId) -> bool {
        if self.session.shown.fit.crop_view() != Some(CropView::Crop(id))
            || !self.has_preview
            || self.session.shown.fit.rec().is_none()
            || self.session.shown.fit.rec() != self.view_record(Some(CropView::Crop(id))).as_ref()
        {
            return false;
        }
        let (Some(eng), Some(rec)) = (self.engine.cloned(), self.session.doc.rec()) else {
            return false;
        };
        let Some(at) = rec
            .stack()
            .iter()
            .position(|e| matches!(e, StackEntry::Tool(i) if i.id() == id))
        else {
            return false;
        };
        let above_changes_crop = rec.stack()[at + 1..].iter().any(|e| match e {
            StackEntry::Masked(m) => m.enabled,
            StackEntry::Tool(i) => {
                i.enabled()
                    && eng
                        .registry()
                        .output_depends_on_frame(i.tool())
                        .unwrap_or(true)
            }
        });
        if above_changes_crop {
            return false;
        }
        let Some(inst) = rec.find(id) else {
            return false;
        };
        let Some(def) = eng.registry().tool(inst.tool()) else {
            return false;
        };
        if def.crop_controls().is_none() {
            return false;
        }
        let bounds = |p: &Params, ctx: &Ctx, frame: Rect| {
            def.callbacks
                .bounds(Caller::Gesture, p, ctx, frame)
                .defined()
                .ok()
                .flatten()
        };
        let (Ok(ctx), Ok(frame)) = (
            eng.tool_ctx(Caller::Gesture, rec, id),
            eng.render_size(
                Caller::Gesture,
                rec,
                RenderRequest::full(RenderScale::SOURCE),
            ),
        ) else {
            return false;
        };
        let (Some(uncropped), Some(crop), Some(shown)) = (
            def.uncropped(Caller::Gesture, inst.params())
                .defined()
                .ok()
                .flatten()
                .and_then(|view| bounds(&view, &ctx, ctx.frame)),
            bounds(inst.params(), &ctx, ctx.frame),
            def.cropping(Caller::Gesture, inst.params(), &ctx)
                .defined()
                .ok()
                .flatten()
                .and_then(|view| bounds(&view, &ctx, ctx.frame)),
        ) else {
            return false;
        };
        let pre = [uncropped.width(), uncropped.height()];
        let base = self.session.shown.base_frame_px;
        let share = [crop.width() / pre[0], crop.height() / pre[1]];
        let matches = |share: f32, base: u32, now: u32| {
            (share * base as f32 - now as f32).abs() <= 2.0 + now as f32 * 0.01
        };
        if !(pre[0] > 0.0 && pre[1] > 0.0)
            || !matches(share[0], base.width, frame.w)
            || !matches(share[1], base.height, frame.h)
        {
            return false;
        }
        let (w, h) = self.preview.size();
        let px = |v: f32, size: u32| ((v * size as f32).round() as u32).min(size);
        let cropped = self.preview.crop(
            &eng,
            [
                px(shown.min.x / pre[0], w),
                px(shown.min.y / pre[1], h),
                px(shown.max.x / pre[0], w),
                px(shown.max.y / pre[1], h),
            ],
            None,
        );
        if cropped.size() == (0, 0) {
            return false;
        }
        self.set_preview(cropped);
        self.session.shown.frame_px = ImageSize::new(frame.w, frame.h);
        self.session.shown.base_frame_px = self.session.shown.frame_px;
        self.session.shown.fit.cropped_by_the_stage();
        true
    }

    pub(crate) fn render_inner(&mut self, quality: Quality, allow_zoom: bool, progressive: bool) {
        let (
            Some(crate::state::EngineAtEpoch {
                eng,
                epoch: engine_epoch,
            }),
            Some(rec),
        ) = (self.engine.with_epoch(), self.preview_record())
        else {
            return;
        };
        let eng = eng.clone();
        let next_crop_view = crop_view(self);
        self.session.shown.fit.ask_for(next_crop_view);
        let binned = self.session.shown.uses_binned_stage;
        if quality == Quality::Final {
            self.session.drags.geometry = None;
        } else if self.session.drags.geometry.as_ref().is_some_and(|base| {
            base.engine_epoch == engine_epoch && base.rec.draws_the_same_as(&rec)
        }) {
            return;
        } else if let Some(base) = self.geometry_drag_base(&eng, &rec).map(Arc::new) {
            let drag_base = crate::session::GeometryDragBase {
                rec: base.clone(),
                engine_epoch,
            };
            if self.session.drags.geometry.as_ref() == Some(&drag_base) {
                return;
            }
            if self.the_shown_fit_draws(&eng, &base, next_crop_view) {
                self.tile_worker.cancel();
                self.session.drags.geometry = Some(drag_base);
            } else {
                let ask = Ask {
                    rec: base.clone(),
                    engine_epoch,
                    crop_view: next_crop_view,
                    binned,
                    quality: Quality::Final,
                    readbacks: ReadbacksWanted::Nothing,
                };
                let ticket = self.preview_asks.ask_a_drag_base(ask);
                self.tile_worker.cancel();
                self.session.drags.geometry = Some(drag_base);
                let edit_rev = self.session.doc.drawn_version();
                self.request_fit_render(
                    FitOf::GeometryDragBase(base),
                    ticket,
                    Quality::Final,
                    next_crop_view,
                    edit_rev,
                    binned,
                    true,
                );
            }
            return;
        }
        let zoomed = self.effective_tile_zoom().is_zoomed();
        let view_unchanged = allow_zoom
            && self.has_preview
            && self.session.shown.fit.crop_view() == next_crop_view
            && (next_crop_view.is_some()
                || (quality == Quality::Final
                    && (self.session.shown.fit.rec()).is_some_and(|r| r.draws_the_same_as(&rec))));
        let current = self.preview_asks.current();
        if view_unchanged
            && zoomed
            && self.session.rendered.last_tile_render.as_ref().is_some_and(
                |(prev_gen, prev_rec, prev_cv, prev_q)| {
                    *prev_gen == current.0
                        && prev_rec.draws_the_same_as(&rec)
                        && *prev_cv == next_crop_view
                        && *prev_q >= quality
                },
            )
        {
            return;
        }
        let busy = Busy {
            zoomed,
            fit_rendering: self.session.jobs.rendered.in_flight(),
            live_tiles_rendering: self.tile_worker.running_live_edit(),
        };
        let may_use_tiles = allow_zoom
            && zoomed
            && self.has_preview
            && self.session.shown.fit.crop_view() == next_crop_view
            && !self.base_shows_other_geometry(Some(&*rec));
        let base_frame_px = self.session.shown.base_frame_px;
        let mut tile_frame = None;
        let long_edge = self
            .session
            .shown
            .base_frame_px
            .width
            .max(self.session.shown.base_frame_px.height);
        let slow_final = progressive
            && self.has_preview
            && self.session.shown.open_stage >= OpenStage::Binned
            && self.session.rendered.last_fit_final_ms > PROGRESSIVE_THRESHOLD_MS
            && long_edge > QUICK_LONG_EDGE as u32
            && !self.the_preview_warps_onto(&eng, &rec);
        let readbacks = self.readbacks_of_the_preview(quality);
        let ask = Ask {
            rec: rec.clone(),
            engine_epoch,
            crop_view: next_crop_view,
            binned,
            quality,
            readbacks,
        };
        let route = || {
            tile_frame = may_use_tiles
                .then(|| {
                    eng.render_size(
                        Caller::Gesture,
                        &rec,
                        RenderRequest::full(RenderScale::SOURCE),
                    )
                    .ok()
                })
                .flatten()
                .filter(|frame| {
                    base_frame_px == ImageSize::new(frame.w, frame.h) && frame.w > 0 && frame.h > 0
                });
            match tile_frame {
                Some(_) => Route::Tiles,
                None => Route::Fit { slow_final },
            }
        };
        match self.preview_asks.ask(ask, view_unchanged, busy, route) {
            Asking::AlreadyAsked { shown_final: true } => self
                .session
                .shown
                .fit
                .shows_the_final_of(self.session.doc.drawn_version()),
            Asking::AlreadyAsked { shown_final: false } => {
                self.session
                    .shown
                    .fit
                    .already_asked_for(current.0, self.session.doc.drawn_version());
            }
            Asking::Deferred => {}
            Asking::Tiles { ticket } => {
                let frame = tile_frame.expect("the tile route has a frame");
                self.session.shown.frame_px = ImageSize::new(frame.w, frame.h);
                self.session.shown.render_in_flight = None;
                self.session.rendered.last_tile_render =
                    Some((ticket.0, rec, next_crop_view, quality));
                self.schedule_tiles(tiles::TileNamespace::Edited, quality);
            }
            Asking::Fit { ticket, first } => {
                self.tile_worker.cancel();
                let edit_rev = self.session.doc.drawn_version();
                self.request_fit_render(
                    FitOf::TheDocument,
                    ticket,
                    first,
                    next_crop_view,
                    edit_rev,
                    binned,
                    true,
                );
            }
        }
    }

    fn the_shown_fit_draws(
        &self,
        eng: &Engine,
        rec: &EditRecord,
        crop_view: Option<CropView>,
    ) -> bool {
        let Some(shown) = self.session.shown.fit.rec() else {
            return false;
        };
        self.has_preview
            && self.session.shown.fit.crop_view() == crop_view
            && self.preview_asks.shows_a_final_of(self.engine.epoch())
            && (shown.draws_the_same_as(rec)
                || only_geometry_differs(eng, shown, rec).is_some()
                    && eng
                        .output_map(Caller::Gesture, shown, rec)
                        .ok()
                        .flatten()
                        .is_some_and(|map| map.is_identity()))
    }

    fn the_preview_warps_onto(&self, eng: &Engine, rec: &Arc<EditRecord>) -> bool {
        let Some(placed) = self.preview.placed() else {
            return false;
        };
        (placed.draws_the_same_as(rec) || only_geometry_differs(eng, &placed, rec).is_some())
            && !matches!(
                self.placement(&placed),
                crate::gpu_image::Placement::Unknown
            )
    }

    fn geometry_drag_base(&self, eng: &Engine, rec: &EditRecord) -> Option<EditRecord> {
        let id = [
            self.session.drags.geometry.as_ref().map(|base| &base.rec),
            self.session.shown.fit.rec(),
        ]
        .into_iter()
        .flatten()
        .find_map(|from| only_geometry_differs(eng, from, rec))?;
        let def = eng.registry().tool(rec.find(id)?.tool())?;
        let mut base = rec.clone();
        base.edit(eng.registry(), |base| {
            (base
                .find_mut(id)
                .expect("found above")
                .set_params(def, def.default_params()))
            .expect("a tool's defaults pass its own schema check")
        });
        eng.output_map(Caller::Gesture, &base, rec).ok().flatten()?;
        Some(base)
    }

    pub(crate) fn hold_without(&self) -> Option<(InstanceId, DrawnVersion)> {
        let id = self.masks.open_mask()?;
        self.session.doc.rec()?.find_mask_stack(id)?;
        Some((id, self.session.doc.drawn_version()))
    }

    pub(crate) fn original_fit_fresh(&self) -> bool {
        let session_id = self.session.id();
        let without = self.hold_without();
        let output = (self.session.doc.snapshot())
            .map(|rec| self.drawn_for_this_screen(rec).output().clone());
        self.session.original.fit().is_some_and(|o| {
            o.session_id == session_id
                && o.pixels.placed().map(|rec| rec.output().clone()) == output
                && o.without == without
                && self
                    .session
                    .doc
                    .rec()
                    .is_some_and(|r| r.raw() == o.raw.as_ref())
        })
    }

    pub(crate) fn schedule_original_fit(&mut self) {
        let Some(rec) = self.session.doc.rec() else {
            return;
        };
        let in_flight = self.session.original.in_flight().is_some()
            || self.session.jobs.original_rendered.is_pending();
        let without = self.hold_without();
        if self.original_fit_fresh()
            || (in_flight && self.session.original.is_asked_for(rec.raw(), without))
        {
            return;
        }
        let Some(eng) = self.engine.cloned() else {
            return;
        };
        let (orig_rec, shown) = match without {
            None => (
                self.drawn_for_this_screen(self.session.doc.snapshot().expect("an open photo")),
                Shown::Developed,
            ),
            Some((mask, _)) => {
                let Some(r) = self.preview_record() else {
                    return;
                };
                (
                    Arc::new(without_mask(&eng, EditRecord::clone(&r), mask)),
                    Shown::Edit,
                )
            }
        };
        let (generation, gens) = self.session.original.ask(orig_rec.raw().cloned(), without);
        let session_id = self.session.id();
        let life = self.session.life();
        let edit_rev = self.session.doc.drawn_version();
        let binned = self.session.shown.uses_binned_stage;
        let detail = self.preview_detail();
        let priority = match self.session.original.holding() {
            true => Priority::Visible,
            false => Priority::Background,
        };
        if priority == Priority::Visible {
            self.note_render_started(generation);
        }
        self.session.jobs.original_rendered.request(move || {
            guard(
                move || {
                    if gens.load(Ordering::SeqCst) != generation || life.ended() {
                        return Ok(PreviewOut::skip(generation, Quality::Final));
                    }
                    if gens.load(Ordering::SeqCst) != generation || life.ended() {
                        return Ok(PreviewOut::skip(generation, Quality::Final));
                    }
                    let mut out = render_preview_with(
                        &eng,
                        &orig_rec,
                        shown,
                        generation,
                        Quality::Final,
                        None,
                        edit_rev,
                        binned,
                        &|| gens.load(Ordering::SeqCst) != generation || life.ended(),
                        None,
                        detail,
                        priority,
                    )?;
                    out.session_id = session_id;
                    Ok(out)
                },
                |e| e,
            )
        });
    }

    pub(crate) fn drop_mask_off_original(&mut self) {
        if self.session.original.drop_mask_off() {
            self.session.jobs.original_rendered.cancel();
        }
    }

    pub(crate) fn left_mask_mode(&mut self) {
        self.drop_mask_off_original();
        if self.has_preview && !self.session.shown.uses_binned_stage && !self.original_fit_fresh() {
            self.schedule_original_fit();
        }
    }

    pub(crate) fn speculate_original_tiles(&mut self) {
        if !self.has_preview
            || self.session.doc.rec().is_none()
            || !self.zoom().is_zoomed()
            || self.session.original.holding()
            || !self.base_is_current(crop_view(self))
            || !self.visible_tiles_fresh(tiles::TileNamespace::Edited)
            || self.visible_tiles_fresh(tiles::TileNamespace::Original)
        {
            return;
        }
        self.schedule_tiles(tiles::TileNamespace::Original, Quality::Final);
    }

    pub(crate) fn cancel_original_speculation(&mut self) {
        if self.session.original.holding() {
            self.session.original.disarm();
        } else {
            self.end_original_hold();
        }
    }

    pub(crate) fn start_original_hold(&mut self) {
        if !self.has_preview || self.session.doc.rec().is_none() {
            return;
        }
        self.session.original.hold();
        if self.zoom().is_zoomed() {
            if !self.visible_tiles_fresh(tiles::TileNamespace::Original)
                && !self
                    .tile_worker
                    .has_visible_pending_for(tiles::TileNamespace::Original)
            {
                self.schedule_tiles(tiles::TileNamespace::Original, Quality::Final);
            } else if self
                .tile_worker
                .has_visible_pending_for(tiles::TileNamespace::Original)
            {
                let tag = self.preview_asks.current().0;
                self.note_render_started(tag);
            }
            return;
        }
        if self.original_fit_fresh() {
            return;
        }
        self.schedule_original_fit();
        if let Some(orig_gen) = self.session.original.in_flight() {
            self.note_render_started(orig_gen);
        }
    }

    pub(crate) fn end_original_hold(&mut self) {
        if self.end_original_hold_leaving_tile_work() {
            self.tile_worker
                .cancel_namespace(tiles::TileNamespace::Original);
        }
    }

    pub(crate) fn end_original_hold_leaving_tile_work(&mut self) -> bool {
        let crate::session::original::LetGo {
            was_armed,
            was_holding,
        } = self.session.original.let_go();
        if !was_armed && !was_holding {
            return false;
        }
        self.session
            .rendered
            .tiles
            .clear_namespace(tiles::TileNamespace::Original);
        if was_holding {
            self.drop_mask_off_original();
            self.session.drags.photo = self
                .session
                .drags
                .photo
                .take()
                .map(crate::photo_gesture::PhotoGesture::once_its_hold_ends);
        }
        true
    }

    pub(crate) fn view_record(&self, view: Option<CropView>) -> Option<Arc<EditRecord>> {
        let mut rec = self.session.doc.snapshot()?;
        if let Some(view) = view
            && let Some(eng) = self.engine.get()
            && let Some(inst) = rec.find(view.id())
            && let Some(def) = eng.registry().tool(inst.tool())
            && let Some(p) = self.hook_value(def, view.params(def, inst.params()))
        {
            Arc::make_mut(&mut rec)
                .edit(eng.registry(), |rec| {
                    rec.find_mut(view.id())
                        .expect("found above")
                        .set_params(def, p)
                })
                .ok()?;
        }
        Some(self.drawn_for_this_screen(rec))
    }

    pub(crate) fn gpu_lost(&self) -> bool {
        self.engine.get().is_some_and(|e| e.is_gpu_lost())
    }

    pub(crate) fn engine_lost(&mut self) {
        let blamed = crate::gpu_loss::blame(self);
        crate::diag::log(format!(
            "engine_lost reason={}",
            blamed.as_deref().unwrap_or("unknown")
        ));
        pending_guides::settle(self);
        library_ui::save_now(self);
        self.end_session();
        self.exporting.abandon();
        self.engine.lose();
        crate::gpu_loss::notice(self, blamed);
        if let Some(gpu) = own_gpu() {
            self.start_engine(gpu);
        }
    }

    pub(crate) fn gpu_arrived(&mut self, gpu: GpuContext, supported: bool) {
        let adapter = gpu.device.adapter_info();
        let limits = gpu.device.limits();
        crate::diag::log(format!(
            "gpu_arrived supported={supported} name={} backend={:?} device_type={:?} max_texture_dimension_2d={} max_compute_invocations_per_workgroup={}",
            adapter.name,
            adapter.backend,
            adapter.device_type,
            limits.max_texture_dimension_2d,
            limits.max_compute_invocations_per_workgroup
        ));
        if let Some(old) = self.engine.get() {
            old.gpu().mark_lost();
            self.engine_lost();
        }
        self.startup.cancel();
        if !supported {
            self.engine_cannot_start("Vulkan required");
            return;
        }
        self.start_engine(gpu);
    }

    fn engine_cannot_start(&mut self, why: impl std::fmt::Display) {
        let why = why.to_string();
        crate::diag::log(format!("engine_cannot_start why={why}"));
        self.toast_what_happened(format!("GPU unavailable: {why}"), ToastKind::Error);
        self.engine.cannot_start();
        library_ui::batch::start_the_waiting_batch(self);
    }

    pub(crate) fn start_engine(&mut self, gpu: GpuContext) {
        self.engine.starting();
        let tools = self.sources.tool_set();
        self.startup.request(move || {
            guard(
                move || {
                    let limits = prism_core::DeviceLimits::of(&gpu);
                    make_engine_with(gpu, tools.registry(limits))
                },
                |e| e,
            )
        });
    }

    pub(crate) fn set_engine(&mut self, keyed: prism_core::engine::KeyedEngine) {
        let eng = &keyed.engine;
        crate::gpu_loss::engine_ready(self, eng);
        self.app_data.apply_lens_profiles(eng, &keyed.host_data);
        crate::tool_sources::learn_tools(self, eng);
        self.icons.learn_the_icons_of(eng.registry().tools());
        if let Some(before) = self.engine.get() {
            self.hook_failures
                .borrow_mut()
                .forget_tools_redefined(before.registry(), eng.registry());
        }
        self.engine.put(keyed);
        self.warm_the_pipelines_of_the_new_engine();
        crate::ai_masks::replace_the_installed_models(self);
        crate::tool_sources::install_those_awaiting_the_device(self);
        crate::gpu_loss::reopen(self);
        library_ui::develop_the_waiting_thumbnails(self);
        library_ui::batch::start_the_waiting_batch(self);
        if let Some(scene) = self.scene_pending.take() {
            scene(self);
        }
    }
}

pub(crate) fn guard<T, E>(
    work: impl FnOnce() -> Result<T, E>,
    on_panic: impl FnOnce(String) -> E,
) -> Result<T, E> {
    match std::panic::catch_unwind(std::panic::AssertUnwindSafe(work)) {
        Ok(r) => r,
        Err(p) => Err(on_panic(panic_text(p))),
    }
}

pub(crate) fn panic_text(p: Box<dyn Any + Send>) -> String {
    if let Some(s) = p.downcast_ref::<&str>() {
        (*s).to_string()
    } else if let Some(s) = p.downcast_ref::<String>() {
        s.clone()
    } else {
        "worker panicked".into()
    }
}

#[cfg(not(test))]
pub(crate) fn own_gpu() -> Option<GpuContext> {
    None
}

#[cfg(test)]
pub(crate) fn own_gpu() -> Option<GpuContext> {
    Some(prism_core::testing::gpu())
}

#[cfg(test)]
pub(crate) fn make_engine(gpu: GpuContext) -> Result<prism_core::engine::KeyedEngine, String> {
    let mut reg = Registry::new(DeviceLimits::MOBILE);
    reg.install(&prism_tools::Builtins)
        .map_err(|e| e.to_string())?;
    make_engine_with(gpu, reg)
}

pub(crate) fn make_engine_with(
    gpu: GpuContext,
    reg: Registry,
) -> Result<prism_core::engine::KeyedEngine, String> {
    let keyed = prism_core::engine::KeyedEngine::new(gpu, reg);
    let eng = &keyed.engine;
    eng.set_max_tile(MAX_TILE_SIDE_PX.min(eng.max_tile()));
    let cache_budget = {
        #[cfg(target_os = "android")]
        {
            let ram = crate::device_memory::total_ram_bytes();
            let preferred_tile = crate::device_memory::android_preferred_tile_side_px(ram);
            eng.set_preferred_tile(preferred_tile.min(eng.max_tile()));
            let budget = crate::device_memory::android_engine_cache_budget(ram);
            eng.set_cache_budget(budget);
            eng.set_max_megapixels(64);
            budget
        }
        #[cfg(not(target_os = "android"))]
        {
            let budget = prism_core::engine::DESKTOP_CACHE_TOTAL;
            eng.set_cache_budget(budget);
            eng.set_max_megapixels(128);
            budget
        }
    };
    crate::diag::log(format!(
        "engine_config max_tile={} preferred_tile={} cache_mb={} max_mp={}",
        eng.max_tile(),
        eng.preferred_tile(),
        cache_budget / MIB_BYTES,
        eng.max_megapixels()
    ));
    Ok(keyed)
}

pub(crate) enum FitOf {
    TheDocument,
    GeometryDragBase(Arc<EditRecord>),
}

pub(crate) struct PreviewOut {
    pub(crate) generation: u64,
    pub(crate) quality: Quality,
    pub(crate) frame_px: crate::geometry::ImageSize,
    pub(crate) crop_view: Option<CropView>,
    pub(crate) edit_rev: DrawnVersion,
    pub(crate) rec: Option<Arc<EditRecord>>,
    pub(crate) session_id: crate::session::SessionId,
    pub(crate) binned: bool,
    pub(crate) fit_long_edge: u32,
    pub(crate) elapsed_ms: u64,
    pub(crate) stack_ms: u64,
    pub(crate) image: GpuImage,
    pub(crate) readbacks: crate::readback::Readbacks,
}

impl PreviewOut {
    fn with_readbacks_made_here(mut self, eng: &Engine, wanted: ReadbacksWanted) -> Self {
        let worker = crate::readback::OffTheUiThread::on_this_worker();
        self.readbacks = crate::readback::Readbacks::of_a_preview(
            eng,
            &self.image,
            self.edit_rev,
            self.crop_view,
            wanted,
            &worker,
        );
        self
    }
}

impl PreviewOut {
    pub(crate) fn skip(generation: u64, quality: Quality) -> Self {
        Self {
            generation,
            quality,
            frame_px: ImageSize::EMPTY,
            crop_view: None,
            edit_rev: DrawnVersion::default(),
            rec: None,
            session_id: crate::session::SessionId::default(),
            binned: false,
            fit_long_edge: 0,
            elapsed_ms: 0,
            stack_ms: 0,
            image: GpuImage::new(),
            readbacks: crate::readback::Readbacks::default(),
        }
    }
}

pub(crate) fn render_preview(
    eng: &Engine,
    rec: &Arc<EditRecord>,
    generation: u64,
    quality: Quality,
    crop_view: Option<CropView>,
    edit_rev: DrawnVersion,
) -> Result<PreviewOut, String> {
    let detail = PreviewDetail {
        fit: FitRoom::UNMEASURED,
        interactive_long_edge: PREVIEW_LONG_EDGE * DragDetail::THIRD.screen_share,
    };
    render_preview_with(
        eng,
        rec,
        Shown::Edit,
        generation,
        quality,
        crop_view,
        edit_rev,
        false,
        &|| false,
        None,
        detail,
        Priority::Visible,
    )
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Shown {
    Edit,
    Developed,
}

#[allow(clippy::too_many_arguments)]
pub(crate) fn render_preview_with(
    eng: &Engine,
    rec: &Arc<EditRecord>,
    shown: Shown,
    generation: u64,
    quality: Quality,
    crop_view: Option<CropView>,
    edit_rev: DrawnVersion,
    binned: bool,
    stale: &(dyn Fn() -> bool + Sync),
    live: Option<InstanceId>,
    detail: PreviewDetail,
    priority: Priority,
) -> Result<PreviewOut, String> {
    let (req, frame_px) = whole_photo_request(eng, rec, shown, quality, binned, live, detail)?;
    let t0 = std::time::Instant::now();
    let render = preview_with(req, live, stale, priority);
    let rendered = match shown {
        Shown::Edit => eng.render(rec, &render, Display),
        Shown::Developed => eng.render(rec, &render, Developed(Display)),
    };
    let (tex, stats) = match rendered {
        Ok(r) => r,
        Err(prism_core::EngineError::Abandoned) => {
            return Ok(PreviewOut::skip(generation, quality));
        }
        Err(e) => return Err(e.to_string()),
    };
    let elapsed_ms = t0.elapsed().as_millis() as u64;
    let stack_ms = elapsed_ms.saturating_sub(stats.base_micros / 1000);
    Ok(PreviewOut {
        generation,
        quality,
        frame_px,
        crop_view,
        edit_rev,
        rec: Some(Arc::clone(rec)),
        session_id: crate::session::SessionId::default(),
        binned,
        fit_long_edge: detail.fit.long_edge_of(frame_px),
        elapsed_ms,
        stack_ms,
        image: GpuImage::of_a_whole_frame(
            eng.gpu(),
            tex,
            Some(Arc::clone(rec)),
            frame_px.at_scale(req.scale.get()),
        ),
        readbacks: crate::readback::Readbacks::default(),
    })
}

fn whole_photo_request(
    eng: &Engine,
    rec: &EditRecord,
    shown: Shown,
    quality: Quality,
    binned: bool,
    live: Option<InstanceId>,
    detail: PreviewDetail,
) -> Result<(RenderRequest, crate::geometry::ImageSize), String> {
    let whole = RenderRequest::full(RenderScale::SOURCE);
    let frame = match shown {
        Shown::Edit => eng.render_size_of(Caller::Plan, rec, whole, Display),
        Shown::Developed => eng.render_size_of(Caller::Plan, rec, whole, Developed(Display)),
    }
    .map_err(|e| e.to_string())?;
    let scale = match quality {
        Quality::Final => detail.fit.scale_of(frame),
        Quality::Interactive => RenderScale::fitting(detail.interactive_long_edge, frame),
        Quality::Quick => RenderScale::fitting(QUICK_LONG_EDGE, frame),
    };
    let a_drag_redevelops_the_raw =
        quality == Quality::Interactive && live.is_some_and(|id| develops_the_raw(rec, id));
    let develop = match a_drag_redevelops_the_raw {
        true => scale,
        false => detail.fit.develop_scale_of(frame),
    };
    let req = RenderRequest::full(scale).develop_at(develop);
    Ok((
        if binned || a_drag_redevelops_the_raw {
            req.binned()
        } else {
            req
        },
        ImageSize::new(frame.w, frame.h),
    ))
}

pub(crate) fn develops_the_raw(rec: &EditRecord, id: InstanceId) -> bool {
    rec.raw().is_some_and(|raw| {
        std::iter::once(&raw.demosaic)
            .chain(&raw.tools)
            .any(|t| t.id() == id)
    })
}

pub(crate) fn preview_with<'a>(
    req: RenderRequest,
    dragged: Option<InstanceId>,
    stale: Cancel<'a>,
    priority: Priority,
) -> Render<'a> {
    let render = match dragged {
        Some(inst) => Render::live_preview(req, inst, stale),
        None => Render::preview(req, stale),
    };
    match priority {
        Priority::Visible => render,
        Priority::Background => render.in_background(),
    }
}

pub(crate) const SUPERSEDED: &str = "superseded";

pub(crate) fn render_failure(e: prism_core::EngineError) -> String {
    match e {
        prism_core::EngineError::Abandoned => SUPERSEDED.into(),
        e => e.to_string(),
    }
}

pub(crate) fn render_curve_histogram(
    eng: &Engine,
    rec: &EditRecord,
    inst: &Instance,
    fit: FitRoom,
    binned: bool,
    stale: Cancel,
    _: &crate::readback::OffTheUiThread,
) -> Result<widgets::CurveHistogram, String> {
    let input = InputInItsFrame(inst.id());
    let frame = eng
        .render_size_of(
            Caller::Plan,
            rec,
            RenderRequest::full(RenderScale::SOURCE),
            input,
        )
        .map_err(|e| e.to_string())?;
    let hist_scale = RenderScale::fitting(HISTOGRAM_LONG_EDGE, frame);
    let mut req = RenderRequest::full(hist_scale).develop_at(fit.develop_scale_of(frame));
    if binned {
        req = req.binned();
    }
    let (px, _) = eng
        .render(rec, &Render::preview(req, stale).in_background(), input)
        .map_err(render_failure)?;
    let mut weights: Option<Vec<f32>> = None;
    for m in (mask_path(rec, inst).into_iter().map(stack_at)).filter(|m| m.preset().is_none()) {
        let ((size, mask), _) = eng
            .render(
                rec,
                &Render::preview(req, stale).in_background(),
                CoverageInItsFrame(m.id()),
            )
            .map_err(render_failure)?;
        assert_eq!(
            size, px.size,
            "a record holding a frame-changing tool inside a mask is refused, so every mask covers the frame its tools read"
        );
        match &mut weights {
            Some(w) => w.iter_mut().zip(&mask).for_each(|(w, m)| *w *= m),
            None => weights = Some(mask),
        }
    }
    Ok(widgets::compute_curve_histogram(&px, weights.as_deref()))
}

pub(crate) fn tool_is_set_over_a_histogram(def: &ToolDef) -> bool {
    fn kind_is_set_over_a_histogram(kind: &ParamKind) -> bool {
        match kind {
            ParamKind::Curve { .. } | ParamKind::HueZones { .. } => true,
            ParamKind::Struct { fields } => fields
                .iter()
                .any(|f| !f.hidden && kind_is_set_over_a_histogram(&f.kind)),
            ParamKind::List { item, .. } => kind_is_set_over_a_histogram(item),
            _ => false,
        }
    }
    def.params
        .iter()
        .any(|p| !p.hidden && kind_is_set_over_a_histogram(&p.kind))
}

pub(crate) fn lcm_u32(a: u32, b: u32) -> u32 {
    fn gcd(a: u32, b: u32) -> u32 {
        if b == 0 { a } else { gcd(b, a % b) }
    }
    let a = a.max(1);
    let b = b.max(1);
    a / gcd(a, b) * b
}

pub(crate) fn should_use_binned_stage(
    eng: &Engine,
    rec: &EditRecord,
    size: prism_core::Size,
) -> bool {
    let Some(cfa) = eng.source_cfa(rec) else {
        return false;
    };
    let period = lcm_u32(cfa.width, cfa.height);
    let long = size.long_edge();
    if long < QUICK_BIN_TARGET_LONG {
        return false;
    }
    let mut n = period.max(2);
    if !n.is_multiple_of(period) {
        n = n.div_ceil(period) * period;
    }
    let min_ok = if period > 2 {
        800
    } else {
        PREVIEW_LONG_EDGE as u32
    };
    long.div_ceil(n) >= min_ok
}

pub(crate) fn without_mask(eng: &Engine, mut rec: EditRecord, mask: InstanceId) -> EditRecord {
    let Some(rendered_from_the_mask_on) = walk_entries(rec.stack(), |n, slot| match n {
        Node::Mask(m) if m.id() == mask => ControlFlow::Break(
            slot.levels()
                .enumerate()
                .flat_map(|(depth, l)| &l.entries()[l.index() + usize::from(depth > 0)..])
                .map(StackEntry::id)
                .collect::<Vec<_>>(),
        ),
        _ => ControlFlow::Continue(()),
    }) else {
        return rec;
    };
    rec.edit(eng.registry(), |rec| {
        disable_all_but_geometry(eng, rec, &rendered_from_the_mask_on)
    });
    rec
}

fn disable_all_but_geometry(eng: &Engine, rec: &mut RecordEdit<'_>, entries: &[InstanceId]) {
    for &id in entries {
        if let Some(i) = rec.find_mut(id) {
            if !eng
                .registry()
                .tool(i.tool())
                .is_some_and(|d| d.is_geometry())
            {
                i.set_enabled(false);
            }
        } else if let Some(m) = rec.find_mask_stack_mut(id) {
            m.enabled = false;
        }
    }
}

pub(crate) fn original_zoomed_record(eng: &Engine, rec: &EditRecord) -> EditRecord {
    let mut orig = rec.clone();
    let top: Vec<InstanceId> = rec.stack().iter().map(StackEntry::id).collect();
    orig.edit(eng.registry(), |orig| {
        disable_all_but_geometry(eng, orig, &top)
    });
    orig
}

pub(crate) fn poll(s: &mut State, clock: f64, tx: &mut Tx) -> bool {
    s.clock = clock;
    let mut polling = Polling {
        clock,
        tx,
        stale_zoom_tiles: ZoomTiles::Refreshing,
    };
    Needs::all(POLLED.iter().map(|owner| (owner.poll)(s, &mut polling))).answer(polling.tx)
}

struct Polling<'t> {
    clock: f64,
    tx: &'t mut Tx,
    stale_zoom_tiles: ZoomTiles,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum InFlight {
    History,
    PointerNudge,
    PanelFling,
    ThumbnailRetry,
    Library,
    BatchWaitsForTheEngine,
    Bakes,
    AiMasks,
    AiBench,
    ToolSources,
    Luts,
    Presets,
    Variations,
    SettingsWrite,
    ValueEntryTap,
    ChromeToggle,
    ZoomAnimation,
    StageMotion,
    GuideFlash,
    CropSettle,
    Engine,
    Open,
    Tiles,
    FitRefreshACommitAskedFor,
    StaleZoomTiles,
    FitResize,
    Preview,
    ProxyUpgrade,
    LookWhileZoomed,
    LookBuild,
    Original,
    CurveHistograms,
    PreviewSettle,
    Export,
    Eyedropper,
    AreaOfAPickedColor,
    Masks,
}

struct Polled {
    poll: fn(&mut State, &mut Polling) -> Needs,
    owes: fn(&State) -> Option<InFlight>,
}

const ONLY_REACTS_WITHIN_THE_POLL: fn(&State) -> Option<InFlight> = |_| None;

const WAITS_ONLY_FOR_THE_USER: fn(&State) -> Option<InFlight> = |_| None;

const A_TOAST_LEAVING_ON_ITS_TIMER_IS_NOT_WORK: fn(&State) -> Option<InFlight> = |_| None;

const WAITS_ON_RENDERS_OTHER_OWNERS_OWE: fn(&State) -> Option<InFlight> = |_| None;

const POLLED: &[Polled] = &[
    Polled {
        poll: |s, p| history::poll(s, p.tx),
        owes: |s| {
            s.session
                .doc
                .history()
                .waits_for_a_cancelled_gesture()
                .then_some(InFlight::History)
        },
    },
    Polled {
        poll: |s, p| widgets::pointer_slider::settle_nudge(s, p.tx),
        owes: |s| {
            s.desk
                .pointer_nudge
                .is_some()
                .then_some(InFlight::PointerNudge)
        },
    },
    Polled {
        poll: |s, p| poll_panel_fling(s, p.clock, p.tx),
        owes: |s| s.panel_fling.running().then_some(InFlight::PanelFling),
    },
    Polled {
        poll: |s, p| library_ui::poll(s, p.clock, p.tx),
        owes: library_ui::owes,
    },
    Polled {
        poll: |s, p| library_ui::poll_the_batch(s, p.tx),
        owes: |s| {
            library_ui::a_batch_waits_for_the_engine(s).then_some(InFlight::BatchWaitsForTheEngine)
        },
    },
    Polled {
        poll: |s, p| crate::bakes::poll(s, p.tx),
        owes: |s| s.bakes.in_flight().then_some(InFlight::Bakes),
    },
    Polled {
        poll: |s, p| ai_masks::poll(s, p.clock, p.tx),
        owes: |s| s.ai.in_flight().then_some(InFlight::AiMasks),
    },
    Polled {
        poll: |s, _| crate::ai_bench::poll(s),
        owes: |s| s.ai_bench.in_flight().then_some(InFlight::AiBench),
    },
    Polled {
        poll: |s, _| crate::tool_sources::poll(s),
        owes: |s| s.sources.in_flight().then_some(InFlight::ToolSources),
    },
    Polled {
        poll: |s, p| crate::settings_writer::poll(s, p.clock, p.tx),
        owes: |s| {
            s.app_data
                .writer
                .owes_a_write()
                .then_some(InFlight::SettingsWrite)
        },
    },
    Polled {
        poll: |s, _| crate::desktop::tool_list::keep_a_tool_open_in_each_open_section(s),
        owes: ONLY_REACTS_WITHIN_THE_POLL,
    },
    Polled {
        poll: |s, _| pending_guides::poll(s),
        owes: WAITS_ONLY_FOR_THE_USER,
    },
    Polled {
        poll: |s, _| crate::lifecycle::trim_once_memory_ran_low(s),
        owes: ONLY_REACTS_WITHIN_THE_POLL,
    },
    Polled {
        poll: |s, p| value_entry::open_a_single_tap_whose_window_passed(s, p.clock),
        owes: |s| {
            s.matrix_taps
                .waits_out_a_single_tap()
                .then_some(InFlight::ValueEntryTap)
        },
    },
    Polled {
        poll: |s, p| poll_chrome_toggle(s, p.clock),
        owes: |s| {
            s.session
                .taps
                .chrome_toggle_asked()
                .then_some(InFlight::ChromeToggle)
        },
    },
    Polled {
        poll: |s, p| poll_zoom_animation(s, p.clock, p.tx),
        owes: |s| {
            s.session
                .view
                .animation()
                .is_some()
                .then_some(InFlight::ZoomAnimation)
        },
    },
    Polled {
        poll: |s, p| poll_stage_motion(s, p.clock),
        owes: |s| {
            s.session
                .stage
                .anim
                .is_some()
                .then_some(InFlight::StageMotion)
        },
    },
    Polled {
        poll: |s, p| {
            let visible = s.toasts_can_be_seen();
            s.toasts.expire(p.clock, visible, p.tx)
        },
        owes: A_TOAST_LEAVING_ON_ITS_TIMER_IS_NOT_WORK,
    },
    Polled {
        poll: |s, p| poll_guide_selection(s, p.clock),
        owes: |s| s.session.guides.flashing().then_some(InFlight::GuideFlash),
    },
    Polled {
        poll: |s, p| poll_crop(s, p.clock, p.tx),
        owes: |s| {
            s.session
                .view
                .crop
                .settle
                .is_some()
                .then_some(InFlight::CropSettle)
        },
    },
    Polled {
        poll: |s, _| render_once_the_geometry_drag_ends(s),
        owes: ONLY_REACTS_WITHIN_THE_POLL,
    },
    Polled {
        poll: |s, p| {
            p.stale_zoom_tiles = notice_stale_zoom_tiles(s);
            Needs::NOTHING
        },
        owes: ONLY_REACTS_WITHIN_THE_POLL,
    },
    Polled {
        poll: |s, _| poll_the_engine(s),
        owes: |s| s.startup.in_flight().then_some(InFlight::Engine),
    },
    Polled {
        poll: |s, _| poll_the_open(s),
        owes: |s| s.open_in_flight().then_some(InFlight::Open),
    },
    Polled {
        poll: |s, p| crate::photo_loader::poll(s, p.clock, p.tx),
        owes: ONLY_REACTS_WITHIN_THE_POLL,
    },
    Polled {
        poll: |s, _| land_tiles(s),
        owes: |s| match (s.tile_worker.is_busy(), a_fit_refresh_is_due(s)) {
            (true, _) => Some(InFlight::Tiles),
            (false, true) => Some(InFlight::FitRefreshACommitAskedFor),
            (false, false) => None,
        },
    },
    Polled {
        poll: |s, p| poll_the_preview(s, &mut p.stale_zoom_tiles),
        owes: |s| {
            (s.session.jobs.rendered.in_flight() || s.session.shown.render_in_flight.is_some())
                .then_some(InFlight::Preview)
        },
    },
    Polled {
        poll: |s, _| land_the_proxy_upgrade(s),
        owes: |s| {
            (s.session.jobs.proxy_upgrade.in_flight() || s.session.shown.uses_binned_stage)
                .then_some(InFlight::ProxyUpgrade)
        },
    },
    Polled {
        poll: |s, _| render_once_the_settled_preview_owes_more_readbacks(s),
        owes: ONLY_REACTS_WITHIN_THE_POLL,
    },
    Polled {
        poll: |s, _| follow_the_look_of_the_zoomed_photo(s),
        owes: |s| {
            s.session
                .jobs
                .look_while_zoomed
                .job
                .in_flight()
                .then_some(InFlight::LookWhileZoomed)
        },
    },
    Polled {
        poll: |s, _| crate::desktop::scopes::build_what_the_look_shows(s),
        owes: |s| {
            s.session
                .jobs
                .look_builds
                .in_flight()
                .then_some(InFlight::LookBuild)
        },
    },
    Polled {
        poll: |s, _| land_the_original(s),
        owes: |s| {
            (s.session.jobs.original_rendered.in_flight()
                || s.session.original.in_flight().is_some())
            .then_some(InFlight::Original)
        },
    },
    Polled {
        poll: |s, _| crate::curve_histograms::poll(s),
        owes: |s| {
            s.session
                .jobs
                .curve_histograms
                .in_flight()
                .then_some(InFlight::CurveHistograms)
        },
    },
    Polled {
        poll: |s, p| show_the_render_indicator_once_slow(s, p.clock, p.tx),
        owes: WAITS_ON_RENDERS_OTHER_OWNERS_OWE,
    },
    Polled {
        poll: |s, p| settle_the_preview(s, p.clock, p.tx),
        owes: |s| {
            s.preview_asks
                .settle_is_pending()
                .then_some(InFlight::PreviewSettle)
        },
    },
    Polled {
        poll: |s, p| crate::fit_size::resize_the_fit_once_the_stage_settled(s, p.clock, p.tx),
        owes: |s| s.a_fit_resize_is_owed().then_some(InFlight::FitResize),
    },
    Polled {
        poll: |s, _| crate::export_ui::poll(s),
        owes: |s| s.exporting.in_flight().then_some(InFlight::Export),
    },
    Polled {
        poll: |s, p| refresh_stale_zoom_tiles(s, p.stale_zoom_tiles),
        owes: |s| zoom_tiles_are_stale(s).then_some(InFlight::StaleZoomTiles),
    },
    Polled {
        poll: |s, p| eyedropper::poll(s, p.tx),
        owes: |s| s.eyedropper.in_flight().then_some(InFlight::Eyedropper),
    },
    Polled {
        poll: |s, p| crate::color_pick::poll(s, p.tx),
        owes: |s| (s.color_pick.in_flight()).then_some(InFlight::AreaOfAPickedColor),
    },
    Polled {
        poll: |s, p| masks::poll(s, p.tx),
        owes: |s| s.masks.in_flight().then_some(InFlight::Masks),
    },
    Polled {
        poll: |s, _| crate::luts::poll(s),
        owes: |s| s.luts.in_flight().then_some(InFlight::Luts),
    },
    Polled {
        poll: |s, _| crate::presets::poll(s),
        owes: |s| s.presets.in_flight().then_some(InFlight::Presets),
    },
    Polled {
        poll: |s, _| crate::variations::poll(s),
        owes: |s| s.variations.in_flight().then_some(InFlight::Variations),
    },
    Polled {
        poll: |s, _| s.hide_render_indicator_once_idle(),
        owes: ONLY_REACTS_WITHIN_THE_POLL,
    },
    Polled {
        poll: |s, p| {
            crate::haptics::poll(s, p.tx);
            Needs::NOTHING
        },
        owes: ONLY_REACTS_WITHIN_THE_POLL,
    },
];

impl State {
    pub(crate) fn in_flight(&self) -> impl Iterator<Item = InFlight> + '_ {
        POLLED.iter().filter_map(|owner| (owner.owes)(self))
    }

    pub(crate) fn anything_in_flight(&self) -> bool {
        self.in_flight().next().is_some()
    }
}

fn show_the_render_indicator_once_slow(s: &mut State, clock: f64, tx: &mut Tx) -> Needs {
    if s.session.jobs.slow_render.take_due(clock, tx).is_none()
        || !s.has_preview
        || !s.any_render_in_flight()
    {
        return Needs::NOTHING;
    }
    s.session.shown.show_render_indicator = true;
    Needs::REBUILD
}

fn settle_the_preview(s: &mut State, clock: f64, tx: &mut Tx) -> Needs {
    let settle = s.preview_asks.take_settle(clock, tx);
    if settle == Settle::NotDue {
        return Needs::NOTHING;
    }
    if settle == Settle::Settled && s.session.doc.rec().is_some() {
        history::gesture_settled(s);
        if !history::gesture_live(s) {
            s.render(Quality::Final);
        }
    }
    Needs::REBUILD
}

fn poll_the_preview(s: &mut State, stale_zoom_tiles: &mut ZoomTiles) -> Needs {
    let landed = land_the_fit(s, stale_zoom_tiles);
    if s.preview_asks.deferred_is_due(
        s.session.jobs.rendered.is_pending(),
        s.tile_worker.running_live_edit(),
    ) {
        s.render(Quality::Interactive);
    }
    landed
}

fn land_the_fit(s: &mut State, stale_zoom_tiles: &mut ZoomTiles) -> Needs {
    let Some(r) = s.session.jobs.rendered.take() else {
        return Needs::NOTHING;
    };
    match r {
        Ok(p) => {
            let current_gen = s.preview_asks.current().0;
            let landing = Landing {
                ticket: Ticket(p.generation),
                quality: p.quality,
                usable: s.session.doc.rec().is_some() && p.image.size() != (0, 0),
            };
            let at = AtLanding {
                fit_rendering: s.session.jobs.rendered.is_pending(),
                zoomed: s.zoom().is_zoomed()
                    && !s.session.view.animation().is_some_and(|a| a.to_fit),
                binned_frame: p.binned,
                binned_stage: s.session.shown.uses_binned_stage,
            };
            let behind_tiles = s.fit_is_behind_sharper_tiles(&p);
            if let Landed::Answer {
                shown,
                final_after_quick,
                upgrade_the_proxy,
            } = s.preview_asks.landed(landing, at, || behind_tiles)
            {
                let same_geometry = s.fit_has_the_shown_geometry(&p);
                let prev_stage = s.session.shown.open_stage;
                let landed_long_edge = {
                    let (w, h) = p.image.size();
                    w.max(h)
                };
                if shown {
                    s.show_a_render(p.image, p.frame_px);
                    s.publish_readbacks(p.readbacks);
                    s.restart_the_slow_render_clock();
                    crate::test_seam::note(crate::test_seam::Seen::FitApplied {
                        generation: p.generation,
                        quality: p.quality,
                        long_edge: landed_long_edge,
                    });
                    if p.quality == Quality::Interactive {
                        s.an_interactive_render_took(p.elapsed_ms);
                    }
                    if p.quality == Quality::Final {
                        s.session.shown.fit_long_edge = p.fit_long_edge;
                        s.session.shown.fit.a_final_landed(p.generation, p.edit_rev);
                        if p.binned {
                            s.set_open_stage(OpenStage::Binned);
                            if prev_stage == OpenStage::Binned {
                                s.session.rendered.last_fit_final_ms = p.elapsed_ms;
                            }
                        } else {
                            s.set_open_stage(OpenStage::Full);
                            s.session.rendered.last_fit_final_ms = if prev_stage < OpenStage::Full {
                                p.stack_ms
                            } else {
                                p.elapsed_ms
                            };
                        }
                    }
                    s.session.shown.fit.landed(p.crop_view, p.rec);
                }
                if final_after_quick {
                    s.request_fit_render(
                        FitOf::TheDocument,
                        landing.ticket,
                        Quality::Final,
                        p.crop_view,
                        p.edit_rev,
                        s.session.shown.uses_binned_stage,
                        false,
                    );
                }
                if !s.session.jobs.rendered.is_pending() {
                    s.session.shown.render_in_flight = None;
                }
                if upgrade_the_proxy {
                    s.schedule_full_proxy_upgrade();
                }
                if p.quality == Quality::Final
                    && !s.session.shown.uses_binned_stage
                    && s.has_preview
                    && !s.session.jobs.rendered.is_pending()
                    && s.hold_without().is_none()
                    && !history::gesture_live(s)
                    && !s.original_fit_fresh()
                {
                    s.schedule_original_fit();
                }
                if s.zoom().is_zoomed() && !s.session.view.animation().is_some_and(|a| a.to_fit) {
                    let aspect = s.preview_aspect();
                    s.change_view(s.view_how_now(), |z| z.reclamp(aspect));
                    if p.quality != Quality::Quick
                        && !s.session.view.gesture_running()
                        && !s.session.original.holding()
                        && !s.session.original.armed()
                        && s.session.drags.geometry.is_none()
                        && (!same_geometry || !s.visible_tiles_fresh(tiles::TileNamespace::Edited))
                    {
                        s.schedule_tiles(tiles::TileNamespace::Edited, p.quality);
                        *stale_zoom_tiles = ZoomTiles::Refreshing;
                    }
                }
            } else {
                if !s.session.jobs.rendered.is_pending()
                    && s.session
                        .shown
                        .render_in_flight
                        .is_some_and(|g| g != current_gen)
                {
                    s.clear_render_busy();
                }
                return Needs::NOTHING;
            }
        }
        Err(e) => {
            s.preview_asks.forget_the_ask();
            s.no_fit_renders_at_this_size();
            if !s.session.jobs.rendered.is_pending() {
                s.clear_render_busy();
            }
            s.a_render_failed(&e);
        }
    }
    Needs::REBUILD
}

fn land_the_proxy_upgrade(s: &mut State) -> Needs {
    let Some(r) = s.session.jobs.proxy_upgrade.take() else {
        return Needs::NOTHING;
    };
    match r {
        Ok(up) => {
            let current_open = s.session.id();
            if up.session_id == current_open && s.session.doc.rec().is_some() {
                s.session.shown.uses_binned_stage = false;
                let p = up.preview;
                if up.edit_rev == s.session.doc.drawn_version()
                    && up.crop_view == crop_view(s)
                    && p.image.size() != (0, 0)
                {
                    if !s.fit_is_behind_sharper_tiles(&p) {
                        s.show_a_render(p.image, p.frame_px);
                        s.publish_readbacks(p.readbacks);
                        s.session.shown.fit_long_edge = p.fit_long_edge;
                        s.session.shown.fit.drew_at_least(p.edit_rev);
                        s.session.shown.fit.landed(p.crop_view, p.rec);
                    }
                    s.session.rendered.last_fit_final_ms = p.stack_ms;
                    s.set_open_stage(OpenStage::Full);
                    if !s.session.original.holding()
                        && s.hold_without().is_none()
                        && !history::gesture_live(s)
                        && !s.original_fit_fresh()
                    {
                        s.schedule_original_fit();
                    }
                } else {
                    s.render_the_full_photo_the_upgrade_did_not_bring();
                }
            }
        }
        Err(e) => {
            s.session.shown.uses_binned_stage = false;
            s.a_render_failed(&e);
            s.render_the_full_photo_the_upgrade_did_not_bring();
        }
    }
    Needs::REBUILD
}

fn follow_the_look_of_the_zoomed_photo(s: &mut State) -> Needs {
    let landed = land_the_look_of_the_zoomed_photo(s);
    s.ask_the_look_of_the_zoomed_photo();
    landed
}

fn land_the_look_of_the_zoomed_photo(s: &mut State) -> Needs {
    match s.session.jobs.look_while_zoomed.job.take() {
        None => Needs::NOTHING,
        Some(Ok(readbacks)) => {
            let has_a_look = readbacks.look.is_some();
            if s.publish_readbacks(readbacks) && has_a_look {
                crate::test_seam::note(crate::test_seam::Seen::LookOfTheZoomedPhotoPublished);
            }
            Needs::REBUILD
        }
        Some(Err(e)) => {
            s.a_render_failed(&e);
            Needs::REBUILD
        }
    }
}

fn land_the_original(s: &mut State) -> Needs {
    let Some(r) = s.session.jobs.original_rendered.take() else {
        return Needs::NOTHING;
    };
    match r {
        Ok(p) => {
            let current_open = s.session.id();
            if p.session_id == current_open
                && s.session.doc.rec().is_some()
                && p.image.size() != (0, 0)
            {
                s.session.original.land(p.generation, p.session_id, p.image);
            }
            if !s.session.jobs.original_rendered.is_pending() {
                s.session.original.rendering_stopped();
            }
        }
        Err(e) => {
            if !s.session.jobs.original_rendered.is_pending() {
                s.session.original.rendering_stopped();
            }
            s.a_render_failed(&e);
        }
    }
    Needs::REBUILD
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum AskedAs {
    OnScreen,
    AMarginRing,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum ZoomTiles {
    Stale,
    Refreshing,
}

fn the_zoomed_view_is_at_rest(s: &State) -> bool {
    s.has_preview
        && s.zoom().is_zoomed()
        && s.session.view.crop.settle.is_none()
        && !s.session.view.gesture_running()
        && s.session.view.animation().is_none()
        && s.session.stage.anim.is_none()
}

fn zoom_tiles_are_stale(s: &State) -> bool {
    the_zoomed_view_is_at_rest(s)
        && !s.session.original.holding()
        && !s.session.original.armed()
        && s.session.drags.geometry.is_none()
        && !s.session.jobs.rendered.is_pending()
        && !s.tile_worker.is_busy()
        && s.base_is_current(crop_view(s))
        && (!s.visible_tiles_fresh(tiles::TileNamespace::Edited) || s.margin_rings_are_owed())
}

fn margin_ring_slots_of(view: tiles::TilesInView) -> impl Iterator<Item = tiles::TileRef> {
    let grid = view.grid;
    let dims = tiles::Pyramid::new(grid.frame_px).grid_dims(grid.level);
    the_margin_rings_around(view.range, dims).flat_map(move |(rx0, rx1, ry0, ry1)| {
        (ry0..=ry1).flat_map(move |ty| (rx0..=rx1).map(move |tx| grid.tile(tx, ty)))
    })
}

fn the_margin_rings_around(
    (tx0, tx1, ty0, ty1): tiles::TileRange,
    (gx, gy): (u32, u32),
) -> impl Iterator<Item = tiles::TileRange> {
    let wide_x0 = tx0.saturating_sub(1);
    let wide_x1 = tx1.saturating_add(1).min(gx - 1);
    let above = (ty0 > 0).then(|| (wide_x0, wide_x1, ty0 - 1, ty0 - 1));
    let below = (ty1 + 1 < gy).then(|| (wide_x0, wide_x1, ty1 + 1, ty1 + 1));
    let left = (tx0 > 0).then(|| (tx0 - 1, tx0 - 1, ty0, ty1));
    let right = (tx1 + 1 < gx).then(|| (tx1 + 1, tx1 + 1, ty0, ty1));
    [above, below, left, right].into_iter().flatten()
}

fn notice_stale_zoom_tiles(s: &mut State) -> ZoomTiles {
    if !the_zoomed_view_is_at_rest(s) {
        return ZoomTiles::Refreshing;
    }
    let aspect = s.preview_aspect();
    s.change_view(s.view_how_now(), |z| z.reclamp(aspect));
    if zoom_tiles_are_stale(s) {
        ZoomTiles::Stale
    } else {
        ZoomTiles::Refreshing
    }
}

fn refresh_stale_zoom_tiles(s: &mut State, seen: ZoomTiles) -> Needs {
    if seen == ZoomTiles::Refreshing
        || s.session.jobs.rendered.is_pending()
        || s.tile_worker.is_busy()
    {
        return Needs::NOTHING;
    }
    s.schedule_tiles(tiles::TileNamespace::Edited, Quality::Final);
    Needs::REBUILD
}

fn poll_the_engine(s: &mut State) -> Needs {
    let lost = s.gpu_lost();
    if lost {
        s.engine_lost();
    }
    let Some(r) = s.startup.take() else {
        return Needs::rebuild_if(lost);
    };
    match r {
        Ok(eng) => s.set_engine(eng),
        Err(e) => s.engine_cannot_start(e),
    }
    Needs::REBUILD
}

fn poll_the_open(s: &mut State) -> Needs {
    let embedded = s.poll_the_embedded_preview();
    let Some(r) = s.opening.as_mut().and_then(|o| o.opened.take()) else {
        return embedded;
    };
    s.open_result(r);
    Needs::REBUILD
}

#[derive(Clone, Copy, Debug)]
pub(crate) struct LandedPass {
    generation: u64,
    quality: Quality,
    coarse: bool,
    visible: bool,
    elapsed_ms: Option<u64>,
}

#[derive(Clone, Copy, Debug)]
pub(crate) enum CommitBy {
    ALandedBatch(LandedPass),
    TilesStagedEarlier,
}

fn a_fit_refresh_is_due(s: &State) -> bool {
    s.session.rendered.a_commit_wants_the_fit_refreshed && !s.session.original.holding()
}

fn refresh_the_fit_a_commit_asked_for(s: &mut State) {
    if !a_fit_refresh_is_due(s) {
        return;
    }
    s.session.rendered.a_commit_wants_the_fit_refreshed = false;
    if s.session.drags.geometry.is_none()
        && s.zoom().is_zoomed()
        && !s.session.jobs.rendered.is_pending()
    {
        s.refresh_fit_in_background();
    }
}

pub(crate) fn land_tiles(s: &mut State) -> Needs {
    refresh_the_fit_a_commit_asked_for(s);
    let tile_results = s.tile_worker.drain_completed();
    if tile_results.is_empty() {
        return Needs::NOTHING;
    }
    let current_open = s.session.id();
    let mut saw_interactive = false;
    for res in tile_results {
        match res {
            Ok(batch) => {
                if batch.asked.session_id != current_open || s.session.doc.rec().is_none() {
                    continue;
                }
                if batch.asked.grid.namespace == tiles::TileNamespace::Original
                    && !s.session.original.holding()
                    && !s.session.original.armed()
                {
                    continue;
                }
                if batch.asked.grid.namespace == tiles::TileNamespace::Edited {
                    let tag = (
                        batch.asked.version,
                        batch.generation,
                        batch.asked.grid.level,
                    );
                    if batch.asked.is_coarse_pass {
                        let behind = batch.asked.version < s.session.doc.drawn_version()
                            && !s.preview_asks.has_deferred();
                        if behind || tag <= s.session.rendered.last_committed_tile {
                            continue;
                        }
                    } else if batch.asked.version < s.session.rendered.last_committed_tile.0
                        && batch.generation < s.session.rendered.last_committed_tile.1
                    {
                        continue;
                    }
                }
                if batch.asked.is_visible {
                    s.restart_the_slow_render_clock();
                }
                if batch.asked.quality == Quality::Interactive
                    && batch.asked.is_visible
                    && !batch.asked.is_coarse_pass
                {
                    saw_interactive = true;
                    s.an_interactive_render_took(batch.elapsed_ms);
                }
                let from_a_final_pass =
                    !batch.asked.is_coarse_pass && batch.asked.quality == Quality::Final;
                if !batch.asked.is_visible
                    && let Some(view) = s.edited_tiles_in_view()
                    && (view.grid, view.drawn) == (batch.asked.grid, batch.asked.version)
                {
                    let slots = batch.tiles.iter().map(|tile| tile.at.tile);
                    s.session.rendered.margin_rings_landed.landed(view, slots);
                }
                for tile in batch.tiles {
                    s.session.rendered.tiles.stage(
                        tile.at.tile,
                        tiles::StagedTile {
                            edit_rev: tile.at.version,
                            image: tile.image,
                            uv: tile.uv,
                            from_a_final_pass,
                        },
                    );
                }
                let pass = LandedPass {
                    generation: batch.generation,
                    quality: batch.asked.quality,
                    coarse: batch.asked.is_coarse_pass,
                    visible: batch.asked.is_visible,
                    elapsed_ms: Some(batch.elapsed_ms),
                };
                s.commit_a_settled_level(
                    batch.asked.grid,
                    batch.asked.version,
                    CommitBy::ALandedBatch(pass),
                );
            }
            Err(failed) => {
                if s.gpu_lost() {
                    s.engine_lost();
                    break;
                } else if s.engine.get().is_some() {
                    let cause = format!("Render failed: {}", failed.cause);
                    let (grid, version) = (failed.grid, failed.version);
                    let (drawn, epoch) = (s.session.doc.drawn_version(), s.engine.epoch());
                    let given_up = &mut s.session.rendered.given_up_tiles;
                    match given_up.give_up(failed, drawn, epoch) {
                        tiles::TellTheCause::ItIsOfAnotherDrawnVersion => continue,
                        tiles::TellTheCause::AlreadyTold => {}
                        tiles::TellTheCause::FirstTime => {
                            s.toast_what_happened(cause, ToastKind::Error);
                        }
                    }
                    s.commit_a_settled_level(grid, version, CommitBy::TilesStagedEarlier);
                }
            }
        }
    }
    refresh_the_fit_a_commit_asked_for(s);
    if saw_interactive
        && s.zoom().is_zoomed()
        && !s.tile_worker.is_busy()
        && !s.session.jobs.rendered.is_pending()
        && !s.session.original.holding()
    {
        s.preview_asks.settle_the_current_ask();
    }
    Needs::REBUILD
}

fn poll_crop(s: &mut State, clock: f64, tx: &mut Tx) -> Needs {
    Needs::all([
        follow_a_changed_crop_view(s, tx),
        Needs::rebuild_if(crop_frame::commit_orphaned_draft(s, clock, tx)),
        Needs::rebuild_if(heal_fit_base(s)),
        Needs::rebuild_if(s.has_preview && crop_frame::keep_framed(s, tx)),
        settle_the_crop(s, clock, tx),
    ])
}

fn follow_a_changed_crop_view(s: &mut State, tx: &mut Tx) -> Needs {
    if !s.has_preview
        || s.session.doc.rec().is_none()
        || crop_view(s) == s.session.shown.fit.asked_crop_view()
    {
        return Needs::NOTHING;
    }
    if let Some(CropView::Crop(id)) = s.session.shown.fit.asked_crop_view() {
        crop_frame::leave(s, id);
    }
    s.session.doc.redraw();
    let is_crop = |v: Option<CropView>| matches!(v, Some(CropView::Crop(_)));
    if (is_crop(crop_view(s)) || is_crop(s.session.shown.fit.asked_crop_view()))
        && (!s.zoom().is_at_fit() || s.session.view.animation().is_some())
    {
        s.clear_zoom();
    }
    if matches!(crop_view(s), Some(CropView::Crop(_))) {
        s.session.view.crop.framed = None;
        crop_frame::keep_framed(s, tx);
    }
    if s.zoom().is_zoomed() {
        s.render_fit(Quality::Final);
    } else {
        let rough = match (crop_view(s), s.session.shown.fit.asked_crop_view()) {
            (None, Some(CropView::Crop(id))) if panel_view(s) != PanelView::Tool(id) => {
                s.show_rough_crop(id)
            }
            _ => false,
        };
        s.render_inner(Quality::Final, true, !rough);
    }
    Needs::REBUILD
}

fn settle_the_crop(s: &mut State, clock: f64, tx: &mut Tx) -> Needs {
    let Some(settle) = s.session.view.crop.settle else {
        return Needs::NOTHING;
    };
    if !matches!(crop_view(s), Some(CropView::Crop(_))) {
        s.session.view.crop.settle = None;
        return Needs::NOTHING;
    }
    let CropSettle::At(at) = settle else {
        return Needs::NOTHING;
    };
    let secs_left = at - clock;
    if secs_left > 0.0 {
        tx.wake_after(Duration::from_secs_f64(secs_left));
        return Needs::NOTHING;
    }
    if history::gesture_live(s)
        || s.session.view.gesture_running()
        || s.session.view.animation().is_some()
    {
        return Needs::NOTHING;
    }
    s.session.view.crop.settle = None;
    Needs::REBUILD
}

fn render_once_the_geometry_drag_ends(s: &mut State) -> Needs {
    if s.session.drags.geometry.is_none()
        || history::gesture_live(s)
        || s.session.guides.drag().is_some()
    {
        return Needs::NOTHING;
    }
    s.render(Quality::Final);
    Needs::REBUILD
}

fn render_once_the_settled_preview_owes_more_readbacks(s: &mut State) -> Needs {
    let settled = !s.session.doc.gesture_running() && s.session.drags.geometry.is_none();
    if !settled || !s.has_preview || s.zoom().is_zoomed() {
        return Needs::NOTHING;
    }
    let Some(asked) = s.preview_asks.readbacks_the_current_final_ask_reads() else {
        return Needs::NOTHING;
    };
    if asked.reads_at_least(s.readbacks_of_the_preview(Quality::Final)) {
        return Needs::NOTHING;
    }
    s.render_document();
    Needs::REBUILD
}

pub(crate) fn heal_fit_base(s: &mut State) -> bool {
    if !s.has_preview
        || s.session.doc.rec().is_none()
        || s.engine.get().is_none()
        || s.session.jobs.rendered.is_pending()
        || s.session.original.holding()
        || crop_view(s) != s.session.shown.fit.asked_crop_view()
        || s.session.shown.fit.crop_view() == crop_view(s)
    {
        return false;
    }
    let (drawn, crop_view_now) = (s.session.doc.drawn_version(), crop_view(s));
    if !s.session.shown.fit.heal_once_for(drawn, crop_view_now) {
        return false;
    }
    s.render_fit(Quality::Final);
    true
}

fn only_geometry_differs(eng: &Engine, a: &EditRecord, b: &EditRecord) -> Option<InstanceId> {
    if a.source() != b.source()
        || a.raw() != b.raw()
        || a.working() != b.working()
        || a.output() != b.output()
    {
        return None;
    }
    match b.stack().len().checked_sub(a.stack().len())? {
        0 => the_one_geometry_tool_whose_params_differ(eng, a, b),
        1 => the_one_geometry_tool_added(eng, a, b),
        _ => None,
    }
}

fn the_one_geometry_tool_added(eng: &Engine, a: &EditRecord, b: &EditRecord) -> Option<InstanceId> {
    let (a, b) = (a.stack(), b.stack());
    let at = a.iter().zip(b).take_while(|(x, y)| x == y).count();
    let StackEntry::Tool(added) = &b[at] else {
        return None;
    };
    (a[at..] == b[at + 1..] && eng.registry().tool(added.tool())?.is_geometry())
        .then_some(added.id())
}

fn the_one_geometry_tool_whose_params_differ(
    eng: &Engine,
    a: &EditRecord,
    b: &EditRecord,
) -> Option<InstanceId> {
    let mut diff = a.stack().iter().zip(b.stack()).filter(|(x, y)| x != y);
    let (StackEntry::Tool(x), StackEntry::Tool(y)) = diff.next()? else {
        return None;
    };
    let def = eng.registry().tool(y.tool())?;
    (diff.next().is_none()
        && def.is_geometry()
        && x.tool() == y.tool()
        && x.with_params(def, y.params().clone())
            .is_ok_and(|same_but_params| same_but_params == *y))
    .then_some(y.id())
}

#[cfg(test)]
mod quality_and_constants_tests {
    use super::*;

    #[test]
    fn quality_orders_quick_below_interactive_below_final_so_a_lower_answer_never_replaces_a_higher()
     {
        assert!(Quality::Quick < Quality::Interactive);
        assert!(Quality::Interactive < Quality::Final);
    }

    #[test]
    fn panic_text_reads_str_and_string_payloads() {
        let caught = |f: fn()| panic_text(std::panic::catch_unwind(f).unwrap_err());
        assert_eq!(caught(|| panic!("plain")), "plain");
        assert_eq!(caught(|| panic!("formatted {}", 1)), "formatted 1");
    }
}

#[cfg(test)]
mod drag_request_tests {
    use super::*;

    struct RawPhoto {
        eng: prism_core::engine::KeyedEngine,
        _source: prism_core::Source,
        rec: EditRecord,
        denoise: InstanceId,
        tone: InstanceId,
    }

    fn a_raw_photo_with_a_tone_tool() -> RawPhoto {
        let eng = make_engine(prism_core::testing::gpu()).expect("an engine");
        let img = prism_core::testing::mosaic_source(
            "drag request",
            prism_core::Size::new(96, 64),
            prism_core::io::Cfa::bayer("RGGB"),
            |_, _| 0.2,
        );
        let (source, mut rec) = eng.engine.add_source(img).expect("the mosaic opens");
        let tone_def = eng
            .engine
            .registry()
            .tool(&ToolId::new("bitmvk.tone"))
            .expect("the tone tool")
            .clone();
        let tone = rec.instance(&tone_def);
        let tone_id = tone.id();
        rec.edit(eng.engine.registry(), |rec| {
            crate::open::add_default_raw_tools(&eng.engine, rec, &crate::open::DEFAULT_RAW_TOOLS);
            rec.push(Place::Stack, StackEntry::Tool(tone))
        });
        let denoise = rec.raw().expect("a raw block").tools[0].id();
        RawPhoto {
            eng,
            _source: source,
            rec,
            denoise,
            tone: tone_id,
        }
    }

    fn request(photo: &RawPhoto, quality: Quality, live: Option<InstanceId>) -> RenderRequest {
        let detail = PreviewDetail {
            fit: FitRoom::UNMEASURED,
            interactive_long_edge: PREVIEW_LONG_EDGE * DragDetail::QUARTER.screen_share,
        };
        whole_photo_request(
            &photo.eng.engine,
            &photo.rec,
            Shown::Edit,
            quality,
            false,
            live,
            detail,
        )
        .expect("the request is planned")
        .0
    }

    #[test]
    fn a_drag_of_a_raw_tool_develops_the_binned_mosaic_only_as_densely_as_it_shows() {
        let photo = a_raw_photo_with_a_tone_tool();
        let dragged = request(&photo, Quality::Interactive, Some(photo.denoise));
        assert!(dragged.binned, "the raw stage reruns on the binned mosaic");
        assert_eq!(dragged.develop, Some(dragged.scale));
        assert!(develops_the_raw(&photo.rec, photo.denoise));
        assert!(!develops_the_raw(&photo.rec, photo.tone));
    }

    #[test]
    fn a_drag_above_the_raw_stage_and_every_release_develop_as_the_fit_does() {
        let photo = a_raw_photo_with_a_tone_tool();
        let released = request(&photo, Quality::Final, None);
        assert!(!released.binned);
        let above = request(&photo, Quality::Interactive, Some(photo.tone));
        assert!(!above.binned, "a cached develop is shared, not redone");
        assert_eq!(above.develop, released.develop);
        let raw_released = request(&photo, Quality::Final, Some(photo.denoise));
        assert!(!raw_released.binned, "a release renders the full mosaic");
    }
}
