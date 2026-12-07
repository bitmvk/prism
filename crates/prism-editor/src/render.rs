//! Rendering: `poll`, render scheduling, preview / quick / binned passes, tiles, the
//! original hold and histograms.

use super::*;

/// Long edge of the on-screen preview, in pixels.
pub(crate) const PREVIEW_LONG_EDGE: f32 = 1600.0;

/// Share of the photo's on-screen size an interactive frame (while a control is being
/// dragged) renders at, per side: at fit, of the fitted photo; zoomed, of the visible tiles.
/// The view shows it soft until the gesture's Final render lands, so every step is cheap
/// enough to keep the UI's frames from queueing behind it on the GPU.
pub(crate) const DRAG_SCREEN_SHARE: f32 = 1.0 / 3.0;

/// Pyramid levels between a zoomed view's sharp tiles and its drag tiles: each level is
/// √2 per side, so three levels make 1/2.83, the nearest to [`DRAG_SCREEN_SHARE`].
pub(crate) const DRAG_LEVEL_DROP: u8 = 3;

/// Long edge of the quick low-res pass before a slow Final fit render, in pixels.
pub(crate) const QUICK_LONG_EDGE: f32 = 400.0;

/// Minimum last measured full-render duration (ms) for a view kind (fit or zoomed) above
/// which edits render a quick low-res pass first. Fast/small photos stay below this and
/// skip the extra pass.
pub(crate) const PROGRESSIVE_THRESHOLD_MS: u64 = 100;

/// Minimum source long edge (px) that uses a Stage-2 binned quick develop on open (~2×
/// the 1600 px preview, matching `prism-core`'s quick-bin threshold).
pub(crate) const QUICK_BIN_TARGET_LONG: u32 = 3200;

/// How long an interactive frame may stay the newest one before `poll` renders the final
/// frame, for controls that report no gesture end (the colour picker) so they never stay
/// coarse. A new interactive request cancels the wait, so a continuous drag never pays it.
pub(crate) const SETTLE_MS: u64 = 250;

/// Delay before showing the unobtrusive corner activity indicator for a long render.
pub(crate) const SLOW_RENDER_MS: u64 = 400;

/// Long edge of the small upstream render used to compute curve histograms (pixels).
pub(crate) const HISTOGRAM_LONG_EDGE: f32 = 256.0;

/// Largest GPU texture side per tile: bounds memory on phones (2048² RGBA f32 = 64 MB).
pub(crate) const MAX_TILE: u32 = 2048;

/// How thoroughly a preview is rendered. Ordered from lowest to highest quality so a
/// lower-quality answer can never replace a higher-quality answer of the same generation.
/// [`Quality::Quick`] renders a fast ~400 px pass (or next-coarser pyramid level when
/// zoomed) ahead of slow full renders; [`Quality::Interactive`] runs at
/// [`DRAG_SCREEN_SHARE`] of the on-screen size during live gestures; [`Quality::Final`] renders the full
/// preview when a gesture ends or on a discrete change.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub(crate) enum Quality {
    Quick,
    Interactive,
    Final,
}

/// Cached upstream histogram for one curve tool instance.
#[derive(Clone, Debug)]
pub(crate) struct CachedCurveHist {
    pub(crate) open_gen: u64,
    pub(crate) prefix_sig: u64,
    pub(crate) hist: widgets::CurveHistogram,
}

pub(crate) struct CurveHistOut {
    pub(crate) open_gen: u64,
    pub(crate) id: InstanceId,
    pub(crate) is_pending: bool,
    pub(crate) prefix_sig: u64,
    pub(crate) hist: widgets::CurveHistogram,
}

/// Cached fit-resolution image press-and-hold shows: the unedited photo (empty stack, the
/// photo's raw block), or in Mask mode the edit with the selected mask off (`without`). Valid
/// for the open photo while its raw block and `without` match ([`State::original_fit_fresh`]).
pub(crate) struct CachedOriginalFit {
    pub(crate) pixels: GpuImage,
    pub(crate) open_gen: u64,
    pub(crate) raw: Option<RawBlock>,
    /// The mask it leaves out ([`State::hold_without`]).
    pub(crate) without: Option<(InstanceId, u64)>,
    #[cfg(test)]
    pub(crate) frame_px: (u32, u32),
}

/// Last full-frame fit preview render `(generation, record, crop view, binned, quality)`,
/// for skipping redundant GPU renders. The generation makes an entry obsolete as soon as
/// another request supersedes it, so it is never deduped against a cancelled render.
pub(crate) type LastPreviewRender = (u64, EditRecord, Option<CropView>, bool, Quality);

pub(crate) type LastTileRender = (u64, EditRecord, Option<CropView>, Quality);

impl State {
    /// Cached upstream histogram for curve tool instance `id`, if available for the active photo.
    pub(crate) fn curve_histogram_for(&self, id: InstanceId) -> Option<&widgets::CurveHistogram> {
        let is_pending = self.pending.as_ref().is_some_and(|p| p.id == id);
        let open_gen = self.open_gen.load(Ordering::SeqCst);
        self.curve_histograms
            .get(&(id, is_pending))
            .filter(|c| c.open_gen == open_gen)
            .map(|c| &c.hist)
    }

    /// Whether `preview` is the fit base for the current output frame and crop view. While
    /// this is false, a zoomed ROI would be derived from the wrong shape or content, so
    /// `render_inner` renders the full fit first.
    pub(crate) fn base_is_current(&self, next_crop_view: Option<CropView>) -> bool {
        self.base_crop_view == next_crop_view && self.base_frame_px == self.frame_px
    }

    /// Current preview aspect ratio (output frame width / height).
    pub(crate) fn preview_aspect(&self) -> f32 {
        // The geometry as it is now, so the photo's layers (drawn through their placement,
        // [`crate::gpu_image`]), the guides and the crop box all line up before it renders.
        if let Some(aspect) = self.view_aspect() {
            aspect
        } else if self.frame_px.0 > 0 && self.frame_px.1 > 0 {
            self.frame_px.0 as f32 / self.frame_px.1 as f32
        } else {
            let (w, h) = self.preview.size();
            if w > 0 { w as f32 / h.max(1) as f32 } else { 1.0 }
        }
    }

    /// Long edge of an Interactive fit render, px: [`DRAG_SCREEN_SHARE`] of the long edge
    /// the fitted photo takes on screen ([`PREVIEW_LONG_EDGE`] stands in for it before the
    /// stage has a size).
    pub(crate) fn drag_long_edge(&self) -> f32 {
        let on_screen = self.zoom.fit_long_edge_px(self.preview_aspect());
        let on_screen = if on_screen > 0.0 { on_screen } else { PREVIEW_LONG_EDGE };
        (on_screen * DRAG_SCREEN_SHARE).clamp(1.0, PREVIEW_LONG_EDGE)
    }

    /// Work the user waits on without a render behind it: an open or an export.
    pub(crate) fn waiting_on_open_or_export(&self) -> bool {
        self.open_in_flight || self.exported.is_pending()
    }

    pub(crate) fn any_render_in_flight(&self) -> bool {
        self.render_in_flight.is_some()
            || (self.holding_original && self.original_in_flight.is_some())
            || self
                .tile_worker
                .has_visible_pending_for(tiles::TileNamespace::Edited)
            || (self.holding_original
                && self
                    .tile_worker
                    .has_visible_pending_for(tiles::TileNamespace::Original))
    }

    /// Viewport used for tile scheduling, commit checks, and LRU protection: while a zoom-in
    /// animation is running, targets the destination view so tiles land as the animation ends
    /// without requesting intermediate animation frames.
    pub(crate) fn effective_tile_zoom(&self) -> ZoomView {
        if let Some(anim) = self.zoom_anim
            && !anim.to_fit
        {
            self.zoom.with_zoom_pan(anim.to_zoom, anim.to_pan)
        } else {
            self.zoom.clone()
        }
    }

    /// Visible pyramid tile slots at `level` for `(ns, crop_view, frame_px)` under the active
    /// (or animating-to) zoom view.
    pub(crate) fn visible_tile_list(
        &self,
        ns: tiles::TileNamespace,
        crop_view: Option<CropView>,
        frame_px: (u32, u32),
        level: u8,
    ) -> Vec<tiles::TileSlot> {
        let z = self.effective_tile_zoom();
        if !z.is_zoomed() || frame_px.0 == 0 || frame_px.1 == 0 {
            return Vec::new();
        }
        let pyramid = tiles::Pyramid::new(frame_px);
        let aspect = frame_px.0 as f32 / frame_px.1.max(1) as f32;
        let uv = z.visible_uv(aspect);
        let (tx0, tx1, ty0, ty1) = pyramid.visible_tile_range(level, uv);
        let mut out = Vec::with_capacity(((tx1 - tx0 + 1) * (ty1 - ty0 + 1)) as usize);
        for ty in ty0..=ty1 {
            for tx in tx0..=tx1 {
                out.push(tiles::TileSlot {
                    ns,
                    crop_view,
                    frame_px,
                    level,
                    tx,
                    ty,
                });
            }
        }
        out
    }

    /// Currently visible pyramid tile slots at the active zoom level (used to protect
    /// on-screen tiles from LRU eviction). When `ns == Original`, visible `Edited` tiles are
    /// protected too so hold release always swaps straight back with zero re-render.
    pub(crate) fn visible_tile_slots(&self, ns: tiles::TileNamespace) -> HashSet<tiles::TileSlot> {
        let mut out = HashSet::new();
        let z = self.effective_tile_zoom();
        if !z.is_zoomed() || self.base_frame_px.0 == 0 || self.base_frame_px.1 == 0 {
            return out;
        }
        let pyramid = tiles::Pyramid::new(self.base_frame_px);
        let aspect = self.base_frame_px.0 as f32 / self.base_frame_px.1.max(1) as f32;
        let uv = z.visible_uv(aspect);
        let level = pyramid.target_level(z.displayed_width_px(aspect));
        let (tx0, tx1, ty0, ty1) = pyramid.visible_tile_range(level, uv);
        for ty in ty0..=ty1 {
            for tx in tx0..=tx1 {
                out.insert(tiles::TileSlot {
                    ns,
                    crop_view: self.base_crop_view,
                    frame_px: self.base_frame_px,
                    level,
                    tx,
                    ty,
                });
                if ns == tiles::TileNamespace::Original {
                    out.insert(tiles::TileSlot {
                        ns: tiles::TileNamespace::Edited,
                        crop_view: self.base_crop_view,
                        frame_px: self.base_frame_px,
                        level,
                        tx,
                        ty,
                    });
                }
            }
        }
        // Protect the next-coarser pyramid level and the drag level while zoomed so quick
        // progressive passes and drag frames are not evicted before the target level lands.
        let lower = [
            tiles::Pyramid::coarse_level(level),
            level.saturating_sub(DRAG_LEVEL_DROP),
        ];
        for coarse in lower.into_iter().filter(|&l| ns == tiles::TileNamespace::Edited && l < level) {
            let (cx0, cx1, cy0, cy1) = pyramid.visible_tile_range(coarse, uv);
            for ty in cy0..=cy1 {
                for tx in cx0..=cx1 {
                    out.insert(tiles::TileSlot {
                        ns,
                        crop_view: self.base_crop_view,
                        frame_px: self.base_frame_px,
                        level: coarse,
                        tx,
                        ty,
                    });
                }
            }
        }
        out
    }

    /// True when every visible tile at the current (or target) zoom level is already committed for `edit_rev`.
    pub(crate) fn visible_tiles_fresh(&self, ns: tiles::TileNamespace) -> bool {
        let z = self.effective_tile_zoom();
        if !z.is_zoomed() || self.base_frame_px.0 == 0 || self.base_frame_px.1 == 0 {
            return true;
        }
        let pyramid = tiles::Pyramid::new(self.base_frame_px);
        let aspect = self.base_frame_px.0 as f32 / self.base_frame_px.1.max(1) as f32;
        let uv = z.visible_uv(aspect);
        let level = pyramid.target_level(z.displayed_width_px(aspect));
        let (tx0, tx1, ty0, ty1) = pyramid.visible_tile_range(level, uv);
        for ty in ty0..=ty1 {
            for tx in tx0..=tx1 {
                let slot = tiles::TileSlot {
                    ns,
                    crop_view: self.base_crop_view,
                    frame_px: self.base_frame_px,
                    level,
                    tx,
                    ty,
                };
                if !self.tile_cache.has_fresh(&slot, self.edit_rev) {
                    return false;
                }
            }
        }
        true
    }

    /// Finds the best complete uniform visible `Edited` level in `0..=target_level` whose
    /// visible tiles all exist and share one `edit_rev >= self.fit_preview_rev`. Maximizes
    /// `(edit_rev, level)` so a fresher coarser pass atomically replaces an older target
    /// level, and the fresher target level then atomically replaces the coarser pass.
    pub(crate) fn best_uniform_edited_level(
        &self,
        pyramid: &tiles::Pyramid,
        visible_uv: [f32; 4],
        target_level: u8,
    ) -> Option<(u8, u64)> {
        let mut best: Option<(u64, u8)> = None;
        for lvl in 0..=target_level {
            let (lx0, lx1, ly0, ly1) = pyramid.visible_tile_range(lvl, visible_uv);
            let mut common: Option<u64> = None;
            let mut uniform = true;
            'check: for ty in ly0..=ly1 {
                for tx in lx0..=lx1 {
                    let slot = tiles::TileSlot {
                        ns: tiles::TileNamespace::Edited,
                        crop_view: self.base_crop_view,
                        frame_px: self.base_frame_px,
                        level: lvl,
                        tx,
                        ty,
                    };
                    let Some(tile) = self.tile_cache.get(&slot) else {
                        uniform = false;
                        break 'check;
                    };
                    if tile.edit_rev < self.fit_preview_rev || tile.pixels.size() == (0, 0) {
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

    /// If any pyramid level `0..=target_level` in `Edited` has a complete uniform visible set
    /// with `edit_rev >= fit_preview_rev`, returns that highest displayed revision.
    pub(crate) fn displayed_edited_tile_rev(&self) -> Option<u64> {
        if !self.zoom.is_zoomed() || self.base_frame_px.0 == 0 || self.base_frame_px.1 == 0 {
            return None;
        }
        let pyramid = tiles::Pyramid::new(self.base_frame_px);
        let aspect = self.base_frame_px.0 as f32 / self.base_frame_px.1.max(1) as f32;
        let uv = self.zoom.visible_uv(aspect);
        let level = pyramid.target_level(self.zoom.displayed_width_px(aspect));
        self.best_uniform_edited_level(&pyramid, uv, level)
            .map(|(_, rev)| rev)
    }

    /// Queues missing pyramid tiles for the current zoomed viewport:
    /// - An `Edited + Interactive` update (a slider drag) renders the visible area
    ///   [`DRAG_LEVEL_DROP`] levels below the target, at [`DRAG_SCREEN_SHARE`] of the screen.
    /// - When the last zoomed Final render was slow (> 100 ms) and `target_level > 0`, a
    ///   Final update first queues one batched visible ROI at [`tiles::Pyramid::coarse_level`]
    ///   (quick coarser pass) before the target level.
    /// - The entire missing visible tile-aligned region renders in ONE single-ROI engine call
    ///   and slices into 256 px tiles on the CPU so the visible set arrives together in one go.
    /// - On `Edited + Final`, the 1-tile margin ring around the viewport is batched into at
    ///   most 4 side strips (top, bottom, left, right) so panning reveals ready tiles.
    pub(crate) fn schedule_tiles(&mut self, ns: tiles::TileNamespace, quality: Quality) {
        let (Some(eng), Some(view_rec)) = (self.engine.clone(), self.shared_preview_record()) else {
            return;
        };
        let frame_px = self.base_frame_px;
        let z = self.effective_tile_zoom();
        if !z.is_zoomed() || frame_px.0 == 0 || frame_px.1 == 0 {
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
        let crop_view = self.base_crop_view;
        let pyramid = tiles::Pyramid::new(frame_px);
        let aspect = frame_px.0 as f32 / frame_px.1.max(1) as f32;
        let visible_uv = z.visible_uv(aspect);
        let target = pyramid.target_level(z.displayed_width_px(aspect));
        // A crop view the user is still working in gets the level below as a coarse pass
        // (so it neither sets off the gesture-end fallback nor stands in for the sharp
        // render's timing) and no margin ring: the sharp tiles follow once it settles.
        let unsettled = ns == tiles::TileNamespace::Edited && self.crop_unsettled();
        // A slider drag renders its tiles at [`DRAG_SCREEN_SHARE`] of the screen; the
        // release's Final render brings the sharp tiles back.
        let dragging = ns == tiles::TileNamespace::Edited && quality == Quality::Interactive;
        let level = if dragging {
            target.saturating_sub(DRAG_LEVEL_DROP)
        } else if unsettled {
            tiles::Pyramid::coarse_level(target)
        } else {
            target
        };
        let (gx, gy) = pyramid.grid_dims(level);
        let (tx0, tx1, ty0, ty1) = pyramid.visible_tile_range(level, visible_uv);
        let open_gen = self.open_gen.load(Ordering::SeqCst);
        let generation = self.generation.load(Ordering::SeqCst);
        let edit_rev = self.edit_rev;
        let needs_full_proxy = self.needs_full_proxy;
        let live = self.live_edit.filter(|_| quality == Quality::Interactive);

        let make_batch = |lvl: u8,
                          bx0: u32,
                          bx1: u32,
                          by0: u32,
                          by1: u32,
                          is_visible: bool,
                          is_coarse_pass: bool,
                          q: Quality| {
            let scale = pyramid.level_scale(lvl);
            let proxy_scale = pyramid.proxy_scale_for(lvl);
            tiles::TileBatchJob {
                eng: eng.clone(),
                ns,
                edit_rev,
                generation,
                crop_view,
                frame_px,
                level: lvl,
                tx0: bx0,
                tx1: bx1,
                ty0: by0,
                ty1: by1,
                scale,
                proxy_scale,
                binned: lvl == 0 && needs_full_proxy,
                rec: rec.clone(),
                open_gen,
                is_visible,
                is_coarse_pass,
                quality: q,
                live,
            }
        };

        let mut jobs = Vec::new();

        // Find tight tile-aligned bounding box of missing tiles at `lvl` -> 1 ROI.
        let mut missing_bounds =
            |lvl: u8, rx0: u32, rx1: u32, ry0: u32, ry1: u32| -> Option<(u32, u32, u32, u32)> {
                let mut bx0 = u32::MAX;
                let mut bx1 = 0u32;
                let mut by0 = u32::MAX;
                let mut by1 = 0u32;
                for ty in ry0..=ry1 {
                    for tx in rx0..=rx1 {
                        let slot = tiles::TileSlot {
                            ns,
                            crop_view,
                            frame_px,
                            level: lvl,
                            tx,
                            ty,
                        };
                        if self.tile_cache.has_fresh(&slot, edit_rev) {
                            self.tile_cache.touch(&slot);
                            continue;
                        }
                        if self.tile_cache.has_staged_or_committed(&slot, edit_rev) {
                            continue;
                        }
                        bx0 = bx0.min(tx);
                        bx1 = bx1.max(tx);
                        by0 = by0.min(ty);
                        by1 = by1.max(ty);
                    }
                }
                (bx0 <= bx1 && by0 <= by1).then_some((bx0, bx1, by0, by1))
            };

        let target_missing = missing_bounds(level, tx0, tx1, ty0, ty1);

        // 0. Adaptive quick coarser pass when the last zoomed render was slow (> 100 ms):
        //    re-render the visible area at the coarse level first, then `level`.
        if ns == tiles::TileNamespace::Edited
            && !unsettled
            && !dragging
            && level > 0
            && self.last_zoom_final_ms > PROGRESSIVE_THRESHOLD_MS
            && target_missing.is_some()
        {
            let coarse = tiles::Pyramid::coarse_level(level);
            let (cx0, cx1, cy0, cy1) = pyramid.visible_tile_range(coarse, visible_uv);
            if let Some((cvx0, cvx1, cvy0, cvy1)) = missing_bounds(coarse, cx0, cx1, cy0, cy1) {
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

        // 1. Visible region at target level.
        if let Some((vx0, vx1, vy0, vy1)) = target_missing {
            jobs.push(make_batch(level, vx0, vx1, vy0, vy1, true, unsettled, quality));
        }

        // 2. Margin ring (1 tile around visible) on `Edited + Final`: batched per ring side.
        if ns == tiles::TileNamespace::Edited && quality == Quality::Final && !unsettled {
            let mx0 = tx0.saturating_sub(1);
            let mx1 = tx1.saturating_add(1).min(gx - 1);
            if ty0 > 0
                && let Some((bx0, bx1, by0, by1)) =
                    missing_bounds(level, mx0, mx1, ty0 - 1, ty0 - 1)
            {
                jobs.push(make_batch(level, bx0, bx1, by0, by1, false, false, quality));
            }
            if ty1 + 1 < gy
                && let Some((bx0, bx1, by0, by1)) =
                    missing_bounds(level, mx0, mx1, ty1 + 1, ty1 + 1)
            {
                jobs.push(make_batch(level, bx0, bx1, by0, by1, false, false, quality));
            }
            if tx0 > 0
                && let Some((bx0, bx1, by0, by1)) =
                    missing_bounds(level, tx0 - 1, tx0 - 1, ty0, ty1)
            {
                jobs.push(make_batch(level, bx0, bx1, by0, by1, false, false, quality));
            }
            if tx1 + 1 < gx
                && let Some((bx0, bx1, by0, by1)) =
                    missing_bounds(level, tx1 + 1, tx1 + 1, ty0, ty1)
            {
                jobs.push(make_batch(level, bx0, bx1, by0, by1, false, false, quality));
            }
        }

        self.tile_worker
            .set_jobs(jobs, self.render_lock.clone(), self.open_gen.clone());
        if (ns == tiles::TileNamespace::Edited || self.holding_original)
            && self.tile_worker.has_visible_pending_for(ns)
        {
            let tag = self.generation.load(Ordering::SeqCst);
            self.note_render_started(tag);
        } else {
            self.sync_render_indicator();
        }
    }

    /// Quietly refreshes the fit preview in the background after a zoomed `Final` edit's visible
    /// tiles have committed, so the fit layer underneath stays at the same `edit_rev` as the tiles
    /// (preventing stale-rev exposure on far pans or unzooms) without cancelling margin tiles.
    pub(crate) fn refresh_fit_in_background(&mut self) {
        let next_crop_view = self.base_crop_view;
        let generation = self.generation.fetch_add(1, Ordering::SeqCst) + 1;
        let edit_rev = self.edit_rev;
        let binned = self.needs_full_proxy;
        self.request_fit_render(
            None,
            generation,
            Quality::Final,
            next_crop_view,
            edit_rev,
            binned,
            false,
        );
    }

    /// Submits one fit preview render on `self.rendered` for `(generation, quality)`: of
    /// `rec`, or of the preview record when `None`.
    #[allow(clippy::too_many_arguments)]
    pub(crate) fn request_fit_render(
        &mut self,
        rec: Option<EditRecord>,
        generation: u64,
        quality: Quality,
        next_crop_view: Option<CropView>,
        edit_rev: u64,
        binned: bool,
        track_slow: bool,
    ) {
        let (Some(eng), Some(rec)) = (self.engine.clone(), rec.or_else(|| self.preview_record()))
        else {
            return;
        };
        let (lock, gens) = (self.render_lock.clone(), self.generation.clone());
        let live = self.live_edit.filter(|_| quality == Quality::Interactive);
        let drag_long_edge = self.drag_long_edge();
        self.render_in_flight = Some(generation);
        if track_slow {
            self.note_render_started(generation);
        }
        self.rendered.request((), move |_| {
            guard(
                move || {
                    // Stale while queued: a newer render or photo open superseded this one.
                    if gens.load(Ordering::SeqCst) != generation {
                        return Ok(PreviewOut::skip(generation, quality));
                    }
                    // One GPU render at a time; a panic under the lock must not poison it.
                    let _held = lock.lock().unwrap_or_else(|p| p.into_inner());
                    // Stale after waiting behind another render: skip the GPU work.
                    if gens.load(Ordering::SeqCst) != generation {
                        return Ok(PreviewOut::skip(generation, quality));
                    }
                    // An edit while it runs makes it stale: abandoned between stack entries.
                    render_preview_with(
                        &eng,
                        &rec,
                        generation,
                        quality,
                        next_crop_view,
                        edit_rev,
                        binned,
                        &|| gens.load(Ordering::SeqCst) != generation,
                        live,
                        drag_long_edge,
                    )
                },
                |e| e,
            )
        });
    }

    /// Stage 3: builds the full-quality 1600 px preview proxy in the background after Stage 2
    /// has put an editable binned preview on screen.
    pub(crate) fn schedule_full_proxy_upgrade(&mut self) {
        #[cfg(test)]
        if self.hold_stage3 {
            return;
        }
        if !self.needs_full_proxy || self.proxy_upgrade.is_pending() {
            return;
        }
        let (Some(eng), Some(rec)) = (self.engine.clone(), self.preview_record()) else {
            return;
        };
        let open_gen = self.open_gen.load(Ordering::SeqCst);
        let edit_rev = self.edit_rev;
        let next_crop_view = self.base_crop_view;
        let (lock, open_gens) = (self.render_lock.clone(), self.open_gen.clone());
        let drag_long_edge = self.drag_long_edge();
        self.proxy_upgrade.request((), move |_| {
            guard(
                move || {
                    if open_gens.load(Ordering::SeqCst) != open_gen {
                        return Ok(ProxyUpgradeOut {
                            open_gen,
                            edit_rev,
                            crop_view: next_crop_view,
                            preview: PreviewOut::skip(0, Quality::Final),
                        });
                    }
                    let _held = lock.lock().unwrap_or_else(|p| p.into_inner());
                    if open_gens.load(Ordering::SeqCst) != open_gen {
                        return Ok(ProxyUpgradeOut {
                            open_gen,
                            edit_rev,
                            crop_view: next_crop_view,
                            preview: PreviewOut::skip(0, Quality::Final),
                        });
                    }
                    let preview = render_preview_with(
                        &eng,
                        &rec,
                        0,
                        Quality::Final,
                        next_crop_view,
                        edit_rev,
                        false,
                        &|| open_gens.load(Ordering::SeqCst) != open_gen,
                        None,
                        drag_long_edge,
                    )?;
                    Ok(ProxyUpgradeOut {
                        open_gen,
                        edit_rev,
                        crop_view: next_crop_view,
                        preview,
                    })
                },
                |e| e,
            )
        });
    }

    pub(crate) fn note_render_started(&mut self, tag: u64) {
        if !self.show_render_indicator && !self.slow_render.is_pending() {
            self.slow_render.request(tag, |g| g);
        }
    }

    pub(crate) fn sync_render_indicator(&mut self) {
        if !self.any_render_in_flight() {
            self.show_render_indicator = false;
            self.slow_render.cancel();
        }
    }

    pub(crate) fn clear_render_busy(&mut self) {
        self.render_in_flight = None;
        self.sync_render_indicator();
    }

    pub(crate) fn clear_original_busy(&mut self) {
        self.original_in_flight = None;
        self.sync_render_indicator();
    }

    /// Re-renders the preview (full frame at fit, or visible ROI while zoomed) on a worker
    /// thread. Pixels are applied in `poll` only when the answer is still the newest.
    pub(crate) fn render(&mut self, quality: Quality) {
        self.render_inner(quality, true, true);
    }

    /// Whether the fit base shows other geometry than `rec` (a geometry drag's identity
    /// base, or a geometry edit whose fit has not landed): the fit layer then must not wait
    /// for the tiles above it, since zooming out would show the base warped, with gaps.
    pub(crate) fn base_shows_other_geometry(&self, rec: Option<&EditRecord>) -> bool {
        let Some(eng) = self.engine.as_ref() else {
            return false;
        };
        self.base_rec
            .as_ref()
            .zip(rec)
            .is_some_and(|(base, rec)| only_geometry_differs(eng, base, rec).is_some())
    }

    /// Renders the full fit frame even while zoomed. Used when the frame or the crop view
    /// changed: the base pixels must match the new view before a fresh ROI is derived.
    pub(crate) fn render_fit(&mut self, quality: Quality) {
        self.render_inner(quality, false, true);
    }

    /// Shows a committed crop at once: when the preview's fit base shows instance `id`
    /// uncropped (its crop view) as the record is now, replaces it with the part inside
    /// `id`'s crop box as the crop view frames it (`prism_tools::geometry_crop_view`: the
    /// base is drawn without Constrain's Scale), scaled to fit, until the real render lands.
    /// The caller returns the view to fit first. Only when that is what the render will
    /// show: the base is current (an edit in a zoomed crop view renders tiles, not the
    /// base), `id` is in the photo's own stack, nothing enabled above it is a mask or
    /// depends on the frame ([`frame_sensitive`]), and the cropped frame's size is the
    /// box's share of the uncropped one. Returns whether it did.
    pub(crate) fn show_rough_crop(&mut self, id: InstanceId) -> bool {
        if self.base_crop_view != Some(CropView::Crop(id))
            || !self.has_preview
            || self.base_rec.is_none()
            || self.base_rec != self.view_record(Some(CropView::Crop(id)))
        {
            return false;
        }
        let (Some(eng), Some(rec)) = (self.engine.clone(), self.rec.as_ref()) else {
            return false;
        };
        let Some(at) = rec
            .stack
            .iter()
            .position(|e| matches!(e, StackEntry::Tool(i) if i.id == id))
        else {
            return false;
        };
        let above_changes_crop = rec.stack[at + 1..].iter().any(|e| match e {
            StackEntry::Masked(m) => m.enabled,
            StackEntry::Tool(i) => {
                i.enabled && eng.registry().tool(&i.tool).is_none_or(frame_sensitive)
            }
        });
        if above_changes_crop {
            return false;
        }
        let Some(inst) = rec.find(id) else {
            return false;
        };
        let Some(bounds) = eng
            .registry()
            .tool(&inst.tool)
            .and_then(|d| d.callbacks.bounds.clone())
        else {
            return false;
        };
        let (Ok(ctx), Ok(frame)) = (
            eng.tool_ctx(rec, id),
            eng.render_size(rec, RenderRequest::full(1.0)),
        ) else {
            return false;
        };
        let pre = prism_tools::geometry_pre_crop_frame(&inst.params, ctx.frame);
        let crop = bounds(&inst.params, &ctx, ctx.frame);
        // The part of the base to show: the box over the photo at the base's Scale.
        let Some(shown) = prism_tools::geometry_crop_view(&inst.params, ctx.frame)
            .map(|view| bounds(&view, &ctx, ctx.frame))
        else {
            return false;
        };
        // The edit's frame is the stored box's share of the uncropped frame at its Scale.
        let base = self.base_frame_px;
        let share = [crop.width() / pre[0], crop.height() / pre[1]];
        let matches = |share: f32, base: u32, now: u32| {
            (share * base as f32 - now as f32).abs() <= 2.0 + now as f32 * 0.01
        };
        if !(pre[0] > 0.0 && pre[1] > 0.0)
            || !matches(share[0], base.0, frame.w)
            || !matches(share[1], base.1, frame.h)
        {
            return false;
        }
        let (w, h) = self.preview.size();
        let px = |v: f32, size: u32| ((v * size as f32).round() as u32).min(size);
        // Not a render of any record: it shows as laid out until the real render lands.
        let cropped = self.preview.crop(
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
        self.frame_px = (frame.w, frame.h);
        self.base_frame_px = self.frame_px;
        self.base_crop_view = None;
        self.base_rec = None;
        true
    }

    /// `progressive` allows the quick first pass on slow photos; off when the preview
    /// already shows a rough version of the result ([`Self::show_rough_crop`]), which a
    /// 400 px pass would only blur.
    pub(crate) fn render_inner(&mut self, quality: Quality, allow_zoom: bool, progressive: bool) {
        let (Some(eng), Some(rec)) = (self.engine.clone(), self.preview_record()) else {
            return;
        };
        let next_crop_view = crop_view(self);
        self.shown_crop_view = next_crop_view;
        let binned = self.needs_full_proxy;
        // A geometry drag renders once, at its start: the record with the dragged instance
        // at identity, which the display warps to each step of the drag (`gpu_image`), so
        // the photo keeps up with the guides and crop box. Tools above the instance ride
        // along with the warp until the release's Final render corrects them.
        if quality == Quality::Final {
            self.geometry_drag = None;
        } else if self.geometry_drag.as_ref() == Some(&rec) {
            // The drag crossed its own identity: its render shows exactly this.
            return;
        } else if let Some(base) = self.geometry_drag_base(&eng, &rec) {
            if self.geometry_drag.as_ref() != Some(&base) {
                let generation = self.generation.fetch_add(1, Ordering::SeqCst) + 1;
                self.settle.cancel();
                self.tile_worker.cancel();
                self.last_preview_render =
                    Some((generation, base.clone(), next_crop_view, binned, Quality::Final));
                self.geometry_drag = Some(base.clone());
                let edit_rev = self.edit_rev;
                self.request_fit_render(
                    Some(base),
                    generation,
                    Quality::Final,
                    next_crop_view,
                    edit_rev,
                    binned,
                    true,
                );
            }
            return;
        }
        // Dedup BEFORE bumping the generation or cancelling `settle`: the previous render
        // may still be in flight. Returning early here leaves it running so it lands,
        // whereas bumping first would silently abort it and leave the photo stale.
        // Skip redundant GPU renders when an edit does not change what the preview draws
        // (e.g. dragging the crop box on Crop & Rotate while Constrain scale does not change).
        let current_gen = self.generation.load(Ordering::SeqCst);
        if allow_zoom
            && next_crop_view.is_some()
            && !self.effective_tile_zoom().is_zoomed()
            && self.has_preview
            && self.base_crop_view == next_crop_view
            // The render it matches is still coming, or has landed: one a generation bump
            // dropped can't stand in for this edit.
            && (self.rendered.is_pending() || self.applied_preview_tag.0 == current_gen)
            && self.last_preview_render.as_ref().is_some_and(
                |(prev_gen, prev_rec, prev_cv, prev_binned, prev_q)| {
                    *prev_gen == current_gen
                        && prev_rec == &rec
                        && *prev_cv == next_crop_view
                        && *prev_binned == binned
                        && *prev_q >= quality
                },
            )
        {
            // The frame already requested reflects this edit's preview content. The fit
            // layer is current for this edit once that frame has landed: now, if its Final
            // already has, else when it does (`fit_requested`, applied in `poll`). Claiming
            // it at request time would survive a generation bump that drops the render.
            if self.applied_preview_tag == (current_gen, Quality::Final) {
                self.fit_preview_rev = self.edit_rev;
            } else {
                self.fit_requested = (current_gen, self.edit_rev);
            }
            return;
        }
        // Zoomed, the same for tiles (see `last_tile_render`): only mid-drag steps benefit.
        if allow_zoom
            && next_crop_view.is_some()
            && self.effective_tile_zoom().is_zoomed()
            && self.has_preview
            && self.base_crop_view == next_crop_view
            && self.last_tile_render.as_ref().is_some_and(
                |(prev_gen, prev_rec, prev_cv, prev_q)| {
                    *prev_gen == current_gen
                        && prev_rec == &rec
                        && *prev_cv == next_crop_view
                        && *prev_q >= quality
                },
            )
        {
            return;
        }
        // Finish the current, render the latest: while a live edit's render runs (the
        // Interactive fit render, or zoomed its visible tiles), a newer live edit waits for
        // it instead of abandoning it (a stack slower than the finger would otherwise never
        // land a frame). It lands and shows; then one render of the record as it is by then
        // follows (`deferred_interactive`, in `poll`).
        let zoomed = self.effective_tile_zoom().is_zoomed();
        let live_fit_running = !zoomed
            && self.rendered.is_pending()
            && self
                .last_preview_render
                .as_ref()
                .is_some_and(|(g, _, cv, _, q)| {
                    *g == current_gen && *q == Quality::Interactive && *cv == next_crop_view
                });
        let live_tiles_running = zoomed && self.tile_worker.running_live_edit();
        if quality == Quality::Interactive && (live_fit_running || live_tiles_running) {
            self.deferred_interactive = true;
            return;
        }
        self.deferred_interactive = false;
        let generation = self.generation.fetch_add(1, Ordering::SeqCst) + 1;
        // A new request supersedes any gesture-end fallback. `poll` starts one only when
        // an interactive frame has actually landed and nothing newer is in flight, so a
        // continuous drag never pays for a full render; the release renders Final itself.
        self.settle.cancel();
        // Pyramid tiles are derived from the base preview's frame and crop view. If both
        // match the record's current full output size, schedule tiles directly on the
        // pyramid worker; otherwise render a fresh full fit base first and schedule tiles
        // once that base lands. So too when the base shows other geometry (a geometry
        // drag's identity base, a Straighten in the zoomed crop view): zooming out would
        // otherwise show it warped, with gaps, until a fit render landed.
        if allow_zoom
            && self.effective_tile_zoom().is_zoomed()
            && self.has_preview
            && self.base_crop_view == next_crop_view
            && !self.base_shows_other_geometry(Some(&rec))
            && let Ok(frame) = eng.render_size(&rec, RenderRequest::full(1.0))
            && self.base_frame_px == (frame.w, frame.h)
            && frame.w > 0
            && frame.h > 0
        {
            self.frame_px = (frame.w, frame.h);
            self.render_in_flight = None;
            self.last_tile_render = Some((generation, rec, next_crop_view, quality));
            self.schedule_tiles(tiles::TileNamespace::Edited, quality);
            return;
        }
        // Full-frame fit render: cancel any tile work for the old frame/view while keeping
        // previously cached tiles visible until the new base lands.
        self.tile_worker.cancel();
        let edit_rev = self.edit_rev;
        // Adaptive quick pass: on slow fit renders (> 100 ms), render a ~400 px quick frame
        // from the existing proxy first, then chain the 1600 px Final when it lands.
        let long_edge = self.base_frame_px.0.max(self.base_frame_px.1);
        let initial_quality = if quality == Quality::Final
            && progressive
            && self.has_preview
            && self.open_stage >= OpenStage::Binned
            && self.last_fit_final_ms > PROGRESSIVE_THRESHOLD_MS
            && long_edge > QUICK_LONG_EDGE as u32
        {
            Quality::Quick
        } else {
            quality
        };
        self.last_preview_render = Some((generation, rec, next_crop_view, binned, quality));
        self.request_fit_render(
            None,
            generation,
            initial_quality,
            next_crop_view,
            edit_rev,
            binned,
            true,
        );
    }

    /// During a geometry drag, the record to render for it: `rec` with the dragged
    /// instance at identity. The dragged instance is the one top-level geometry instance
    /// whose params alone set `rec` apart from the running drag's record or, at its start,
    /// from the shown fit base. `None` for any other edit, or when the display can't warp
    /// a render of the base to `rec` (a geometry tool with no CPU inverse): every step of
    /// that drag renders.
    fn geometry_drag_base(&self, eng: &Engine, rec: &EditRecord) -> Option<EditRecord> {
        let id = [self.geometry_drag.as_ref(), self.base_rec.as_ref()]
            .into_iter()
            .flatten()
            .find_map(|from| only_geometry_differs(eng, from, rec))?;
        let mut base = rec.clone();
        let inst = base.find_mut(id)?;
        inst.params = eng.registry().tool(&inst.tool)?.default_params();
        eng.output_map(&base, rec).ok().flatten()?;
        Some(base)
    }

    /// What press-and-hold leaves out in Mask mode: the selected mask, as of this `edit_rev`.
    /// The hold then shows the whole edit with only that mask off.
    pub(crate) fn hold_without(&self) -> Option<(InstanceId, u64)> {
        let id = self.masks.open_mask()?;
        masks::find_stack(&self.rec.as_ref()?.stack, id)?;
        Some((id, self.edit_rev))
    }

    /// Whether `original_fit` shows the open photo with its current raw block, and in Mask
    /// mode without the selected mask of the current record ([`State::hold_without`]).
    pub(crate) fn original_fit_fresh(&self) -> bool {
        let open_gen = self.open_gen.load(Ordering::SeqCst);
        let without = self.hold_without();
        self.original_fit.as_ref().is_some_and(|o| {
            o.open_gen == open_gen
                && o.without == without
                && self.rec.as_ref().is_some_and(|r| r.raw == o.raw)
        })
    }

    /// Pre-renders the fit-resolution unedited photo in the background (once per open photo
    /// and raw block, after the edited fit preview lands) so press-and-hold Original at fit
    /// is instant. In Mask mode it renders the edit without the selected mask instead
    /// ([`State::hold_without`]), only once a hold begins.
    pub(crate) fn schedule_original_fit(&mut self) {
        let Some(rec) = self.rec.as_ref() else { return };
        let in_flight = self.original_in_flight.is_some() || self.original_rendered.is_pending();
        let without = self.hold_without();
        // A render in flight for another raw block or mask is superseded below (new
        // generation).
        if self.original_fit_fresh()
            || (in_flight && self.original_raw == rec.raw && self.original_without == without)
        {
            return;
        }
        let Some(eng) = self.engine.clone() else {
            return;
        };
        let orig_rec = match without {
            None => original_fit_record(rec),
            Some((mask, _)) => {
                let Some(r) = self.preview_record() else {
                    return;
                };
                without_mask(&eng, r, mask)
            }
        };
        self.original_raw = orig_rec.raw.clone();
        self.original_without = without;
        let generation = self.original_gen.fetch_add(1, Ordering::SeqCst) + 1;
        let open_gen = self.open_gen.load(Ordering::SeqCst);
        let (lock, gens, open_gens) = (
            self.render_lock.clone(),
            self.original_gen.clone(),
            self.open_gen.clone(),
        );
        let edit_rev = self.edit_rev;
        let binned = self.needs_full_proxy;
        let drag_long_edge = self.drag_long_edge();
        self.original_in_flight = Some(generation);
        if self.holding_original {
            self.note_render_started(generation);
        }
        self.original_rendered.request((), move |_| {
            guard(
                move || {
                    if gens.load(Ordering::SeqCst) != generation
                        || open_gens.load(Ordering::SeqCst) != open_gen
                    {
                        return Ok(PreviewOut::skip(generation, Quality::Final));
                    }
                    let _held = lock.lock().unwrap_or_else(|p| p.into_inner());
                    if gens.load(Ordering::SeqCst) != generation
                        || open_gens.load(Ordering::SeqCst) != open_gen
                    {
                        return Ok(PreviewOut::skip(generation, Quality::Final));
                    }
                    let mut out = render_preview_with(
                        &eng,
                        &orig_rec,
                        generation,
                        Quality::Final,
                        None,
                        edit_rev,
                        binned,
                        &|| {
                            gens.load(Ordering::SeqCst) != generation
                                || open_gens.load(Ordering::SeqCst) != open_gen
                        },
                        None,
                        drag_long_edge,
                    )?;
                    out.open_gen = open_gen;
                    Ok(out)
                },
                |e| e,
            )
        });
    }

    /// Drops the Mask-mode hold's image ([`State::hold_without`]), cached or in flight: it
    /// serves one hold, must not keep the render lock from the next edit, and must not stand in
    /// for the original once Mask mode is left.
    pub(crate) fn drop_mask_off_original(&mut self) {
        if self.original_without.take().is_some() {
            self.original_gen.fetch_add(1, Ordering::SeqCst);
            self.original_rendered.cancel();
            self.clear_original_busy();
        }
        if self
            .original_fit
            .as_ref()
            .is_some_and(|o| o.without.is_some())
        {
            self.original_fit = None;
        }
    }

    /// Mask mode was left: its hold's image goes, and the original is pre-rendered again for
    /// the next hold.
    pub(crate) fn left_mask_mode(&mut self) {
        self.drop_mask_off_original();
        if self.has_preview && !self.needs_full_proxy && !self.original_fit_fresh() {
            self.schedule_original_fit();
        }
    }

    /// Speculatively renders the visible Original tile set in ONE ROI batch as soon as a
    /// single-finger press starts on a zoomed photo, so Original pixels are already ready by
    /// the 300 ms hold threshold.
    pub(crate) fn speculate_original_tiles(&mut self) {
        if !self.has_preview
            || self.rec.is_none()
            || !self.zoom.is_zoomed()
            || self.holding_original
            || !self.base_is_current(crop_view(self))
            || !self.visible_tiles_fresh(tiles::TileNamespace::Edited)
            || self.visible_tiles_fresh(tiles::TileNamespace::Original)
        {
            return;
        }
        self.schedule_tiles(tiles::TileNamespace::Original, Quality::Final);
    }

    /// Cancels an unactivated speculative Original tile render (when a press turns into a pan,
    /// pinch, double-tap, handle drag, or quick tap release). Keeps `original_fit` untouched.
    pub(crate) fn cancel_original_speculation(&mut self) {
        self.hold_armed = false;
        if !self.holding_original {
            self.tile_worker
                .cancel_namespace(tiles::TileNamespace::Original);
            self.tile_cache
                .clear_namespace(tiles::TileNamespace::Original);
            self.sync_render_indicator();
        }
    }

    /// Starts press-and-hold "show original". Keeps the edited image visible until the
    /// original pixels are ready (or swaps immediately from pre-rendered/speculative cache).
    /// Never mutates `rec`.
    pub(crate) fn start_original_hold(&mut self) {
        if !self.has_preview || self.rec.is_none() {
            return;
        }
        self.holding_original = true;
        if self.zoom.is_zoomed() {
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
                let tag = self.generation.load(Ordering::SeqCst);
                self.note_render_started(tag);
            }
            return;
        }
        if self.original_fit_fresh() {
            return;
        }
        self.schedule_original_fit();
        if let Some(orig_gen) = self.original_in_flight {
            self.note_render_started(orig_gen);
        }
    }

    /// Ends press-and-hold "show original", swapping straight back to the cached edited
    /// pixels with no re-render. Keeps `original_fit` (and any in-flight background fit
    /// pre-render for the current photo) intact until the next photo open.
    pub(crate) fn end_original_hold(&mut self) {
        self.hold_armed = false;
        let was_holding = self.holding_original;
        self.holding_original = false;
        self.tile_cache
            .clear_namespace(tiles::TileNamespace::Original);
        self.tile_worker
            .cancel_namespace(tiles::TileNamespace::Original);
        if was_holding {
            self.drop_mask_off_original();
            self.sync_render_indicator();
        }
    }

    /// What the preview renders: the record, except that while a crop is being edited
    /// ([`crop_view`]) that instance renders as [`CropView::params`] says: without its crop,
    /// so the crop box can be drawn over the whole photo.
    pub(crate) fn preview_record(&self) -> Option<EditRecord> {
        self.view_record(crop_view(self))
    }

    /// The record as the preview renders it in crop view `view` ([`CropView::params`]).
    pub(crate) fn view_record(&self, view: Option<CropView>) -> Option<EditRecord> {
        let mut rec = self.rec.clone()?;
        if let Some(view) = view
            && let Some(inst) = rec.find_mut(view.id())
            && let Some(p) = view.params(&inst.params)
        {
            inst.params = p;
        }
        Some(rec)
    }

    /// True when the engine's GPU device was lost; it must be recreated.
    pub(crate) fn gpu_lost(&self) -> bool {
        self.engine.as_ref().is_some_and(|e| e.is_gpu_lost())
    }

    /// A lost GPU device: drop the engine, clear everything derived from it and start a
    /// fresh one. The photo must be reopened on the new engine.
    pub(crate) fn engine_lost(&mut self) {
        // The photo is dropped below: keep its edits first, unapplied guides settled.
        pending_guides::settle(self);
        library_ui::save_now(self);
        self.lib.editing = None;
        self.generation.fetch_add(1, Ordering::SeqCst);
        // Everything in flight belongs to the dead engine: cancel it so no answer
        // lands, and bump the open generation and engine epoch so an answer that
        // already landed is dropped by the tags in `poll` and `open_result`.
        self.opened.cancel();
        self.open_in_flight = false;
        self.proxy_upgrade.cancel();
        self.settle.cancel();
        self.slow_render.cancel();
        self.original_rendered.cancel();
        self.curve_hist_req.cancel();
        self.exported.cancel();
        *self.embedded_slot.lock().unwrap_or_else(|p| p.into_inner()) = None;
        self.open_gen.fetch_add(1, Ordering::SeqCst);
        self.engine_epoch += 1;
        self.engine = None;
        // Images made on the dead device.
        self.preview = GpuImage::new();
        self.original_fit = None;
        self.export_source = None;
        self.closed_export = false;
        self.rec = None;
        self.name.clear();
        self.reset_view_state();
        self.has_preview = false;
        self.original = None;
        self.open_key = None;
        self.export_panel = None;
        self.show_toast("GPU reset — reopen the photo", ToastKind::Error);
        // Rune makes a new device and hands it over ([`State::gpu_arrived`]); tests have
        // their own.
        if let Some(gpu) = own_gpu() {
            self.start_engine(gpu);
        }
    }

    /// Rune's device, handed over by [`crate::PhotoCompositor`] on the first frame and
    /// whenever Rune replaces it (after a device loss). The engine is built on it, so its
    /// renders are textures Rune draws directly. `supported` is false for a device Prism's
    /// compute can't run on (Android's GLES).
    pub(crate) fn gpu_arrived(&mut self, gpu: GpuContext, supported: bool) {
        if let Some(old) = &self.engine {
            old.gpu().mark_lost();
            self.engine_lost();
        }
        self.startup.cancel();
        if !supported {
            self.show_toast("GPU unavailable: Vulkan required", ToastKind::Error);
            return;
        }
        self.start_engine(gpu);
    }

    /// Builds an engine on `gpu` off the UI thread; `poll` installs it.
    pub(crate) fn start_engine(&mut self, gpu: GpuContext) {
        self.startup
            .request(gpu, |gpu| guard(move || make_engine(gpu), |e| e));
    }

    pub(crate) fn set_engine(&mut self, eng: Arc<Engine>) {
        self.app_data.apply_lens_profiles(&eng);
        let raster = |icon: &Icon| match icon {
            Icon::Svg(svg) => svg_pixels(svg),
            Icon::Raster(png) => png_pixels(png),
        };
        for def in eng.registry().tools() {
            if let Some(p) = raster(&def.icon) {
                self.icons.insert(def.id.0.clone(), p);
            }
            for (file, icon) in &def.option_icons {
                if let Some(p) = raster(icon) {
                    self.icons.insert(option_icon_id(&def.id.0, file), p);
                }
            }
        }
        if let Some(store) = &self.ai.store {
            eng.set_tool_data(prism_tools::ai_mask::MaskModels(store.clone()));
        }
        self.engine = Some(eng);
        if let Some(scene) = self.scene_pending.take() {
            scene(self);
        }
    }
}

// ── background work ─────────────────────────────────────────────────

/// Runs a background job, turning a panic into an error: Rune settles a panicking
/// worker with nothing and never wakes the UI, so every worker must answer, even on
/// panic. `on_panic` builds the error the slot expects from the panic's text.
pub(crate) fn guard<T, E>(
    work: impl FnOnce() -> Result<T, E>,
    on_panic: impl FnOnce(String) -> E,
) -> Result<T, E> {
    match std::panic::catch_unwind(std::panic::AssertUnwindSafe(work)) {
        Ok(r) => r,
        // `&*p`, never `&p`: coercing `&Box<dyn Any …>` at the call site builds a fat
        // pointer to the box itself, and every payload downcast would fail.
        Err(p) => Err(on_panic(panic_text(&*p))),
    }
}

/// A panic payload as text (`panic!` payloads are `String` or `&str`).
pub(crate) fn panic_text(p: &(dyn Any + Send)) -> String {
    if let Some(s) = p.downcast_ref::<&str>() {
        (*s).to_string()
    } else if let Some(s) = p.downcast_ref::<String>() {
        s.clone()
    } else {
        "worker panicked".into()
    }
}

/// The device to build an engine on without waiting for Rune's: none in the app (the engine
/// shares Rune's, [`State::gpu_arrived`]); under test, where no frame is drawn, the test
/// binary's one device (`tests::gpu_context`).
#[cfg(not(test))]
pub(crate) fn own_gpu() -> Option<GpuContext> {
    None
}

#[cfg(test)]
pub(crate) fn own_gpu() -> Option<GpuContext> {
    crate::tests::gpu_context().ok()
}

/// An engine with the built-in tools on `gpu`.
pub(crate) fn make_engine(gpu: GpuContext) -> Result<Arc<Engine>, String> {
    let mut reg = Registry::new(DeviceLimits::MOBILE);
    reg.install(&prism_tools::Builtins)
        .map_err(|e| e.to_string())?;
    let eng = Engine::new(gpu, reg);
    eng.set_max_tile(MAX_TILE.min(eng.max_tile()));
    // Memory budgets: the cache and upload LRUs cap GPU memory, the megapixel limit is the
    // decode threshold — raws over it still open, but as a downscaled proxy for editing
    // (export stays full resolution). Phones get tighter budgets than the desktop runner.
    #[cfg(target_os = "android")]
    {
        eng.set_cache_budget(64 * 1024 * 1024);
        eng.set_upload_budget(48 * 1024 * 1024);
        eng.set_max_megapixels(64);
    }
    #[cfg(not(target_os = "android"))]
    {
        eng.set_cache_budget(256 * 1024 * 1024);
        eng.set_upload_budget(128 * 1024 * 1024);
        eng.set_max_megapixels(128);
    }
    Ok(Arc::new(eng))
}

/// One finished full-frame preview render: pixels plus the generation they belong to.
/// `poll` applies the pixels only when the generation still matches the app's.
pub(crate) struct PreviewOut {
    pub(crate) generation: u64,
    /// Which gesture state produced this frame: an Interactive one arms the settle fallback.
    pub(crate) quality: Quality,
    /// Output frame size at scale 1.0 (after crop/rotate).
    pub(crate) frame_px: (u32, u32),
    /// Which instance this request showed uncropped ([`crop_view`]), captured with the
    /// request so a full-frame answer can record exactly what its base pixels show.
    pub(crate) crop_view: Option<CropView>,
    /// Edit revision of the record that produced these pixels.
    pub(crate) edit_rev: u64,
    /// The preview record that produced these pixels (`None` for a skipped job).
    pub(crate) rec: Option<EditRecord>,
    /// Open generation (checked for background `original_fit` renders).
    pub(crate) open_gen: u64,
    /// True when rendered from the engine's Stage-2 binned source variant.
    pub(crate) binned: bool,
    /// Measured wall time (ms) of `Engine::render_texture`.
    pub(crate) elapsed_ms: u64,
    /// Wall time minus source-develop time (`base_micros`), used to calibrate adaptive
    /// quick-pass timing on the initial cold proxy build without counting the one-time
    /// open develop.
    pub(crate) stack_ms: u64,
    /// The rendered frame, on the GPU (empty for a skipped job).
    pub(crate) image: GpuImage,
}

impl PreviewOut {
    /// Answer of a job that found itself stale; `poll` drops it by generation.
    pub(crate) fn skip(generation: u64, quality: Quality) -> Self {
        Self {
            generation,
            quality,
            frame_px: (0, 0),
            crop_view: None,
            edit_rev: 0,
            rec: None,
            open_gen: 0,
            binned: false,
            elapsed_ms: 0,
            stack_ms: 0,
            image: GpuImage::new(),
        }
    }
}

/// Renders the full-frame fit preview off the UI thread. Quick, Interactive and Final all
/// pass `.develop_at(fit_proxy_scale)`, reusing the cached 1600 px full-frame proxy with
/// zero rebuilds. Zoomed tiles are rendered separately through [`tiles::TileWorker`].
pub(crate) fn render_preview(
    eng: &Engine,
    rec: &EditRecord,
    generation: u64,
    quality: Quality,
    crop_view: Option<CropView>,
    edit_rev: u64,
) -> Result<PreviewOut, String> {
    let drag_long_edge = PREVIEW_LONG_EDGE * DRAG_SCREEN_SHARE;
    render_preview_with(
        eng, rec, generation, quality, crop_view, edit_rev, false, &|| false, None, drag_long_edge,
    )
}

/// [`render_preview`], abandoned (answering [`PreviewOut::skip`]) once `stale` says a newer
/// request superseded it. An Interactive render is `drag_long_edge` px on its long edge
/// ([`State::drag_long_edge`]).
#[allow(clippy::too_many_arguments)]
pub(crate) fn render_preview_with(
    eng: &Engine,
    rec: &EditRecord,
    generation: u64,
    quality: Quality,
    crop_view: Option<CropView>,
    edit_rev: u64,
    binned: bool,
    stale: &(dyn Fn() -> bool + Sync),
    live: Option<InstanceId>,
    drag_long_edge: f32,
) -> Result<PreviewOut, String> {
    // The frame at scale 1 sets the preview density.
    let frame = eng
        .render_size(rec, RenderRequest::full(1.0))
        .map_err(|e| e.to_string())?;
    let fit_proxy_scale = (PREVIEW_LONG_EDGE / frame.long_edge().max(1) as f32).min(1.0);
    let scale = match quality {
        Quality::Final => fit_proxy_scale,
        Quality::Interactive => (drag_long_edge / frame.long_edge().max(1) as f32).min(1.0),
        Quality::Quick => (QUICK_LONG_EDGE / frame.long_edge().max(1) as f32).min(1.0),
    };
    let mut req = RenderRequest::full(scale).develop_at(fit_proxy_scale);
    if binned {
        req = req.binned();
    }

    // Straight into a texture Rune samples: no readback, CPU copy or upload.
    let t0 = std::time::Instant::now();
    let (tex, stats) = match eng.render_texture_live(rec, req, stale, live) {
        Ok(r) => r,
        Err(prism_core::engine::EngineError::Abandoned) => {
            return Ok(PreviewOut::skip(generation, quality));
        }
        Err(e) => return Err(e.to_string()),
    };
    let elapsed_ms = t0.elapsed().as_millis() as u64;
    let stack_ms = elapsed_ms.saturating_sub(stats.base_micros / 1000);
    Ok(PreviewOut {
        generation,
        quality,
        frame_px: (frame.w, frame.h),
        crop_view,
        edit_rev,
        rec: Some(rec.clone()),
        open_gen: 0,
        binned,
        elapsed_ms,
        stack_ms,
        image: GpuImage::of(eng.gpu(), tex, Some(Arc::new(rec.clone()))),
    })
}

/// [`render_curve_histogram`]'s error when the masks and the image came out in different
/// sizes: a miss to retry, not a failure to remember.
pub(crate) const HIST_SIZE_MISMATCH: &str = "histogram: the masks and the image differ in size";

/// Renders the stack strictly BEFORE `inst` at low resolution (~256 px) into linear working-space
/// pixels using `Engine::render_pixels` and bins the curve histograms in one pass. Inside
/// masks, each pixel counts as much as the product of the [`enclosing_masks`] there.
pub(crate) fn render_curve_histogram(
    eng: &Engine,
    rec: &EditRecord,
    inst: &Instance,
    pending: Option<Place>,
    binned: bool,
) -> Result<widgets::CurveHistogram, String> {
    let prefix = input_record(rec, inst, pending);
    let frame = eng
        .render_size(&prefix, RenderRequest::full(1.0))
        .map_err(|e| e.to_string())?;
    let long = frame.long_edge().max(1) as f32;
    let fit_proxy_scale = (PREVIEW_LONG_EDGE / long).min(1.0);
    let hist_scale = (HISTOGRAM_LONG_EDGE / long).min(1.0);
    let mut req = RenderRequest::full(hist_scale).develop_at(fit_proxy_scale);
    if binned {
        req = req.binned();
    }
    let (px, _) = eng.render_pixels(&prefix, req).map_err(|e| e.to_string())?;
    let (masks, masks_rec) = enclosing_masks(rec, inst, pending);
    let mut weights: Option<Vec<f32>> = None;
    for id in masks {
        let (size, mask, _) = eng
            .render_mask(&masks_rec, id, req)
            .map_err(|e| e.to_string())?;
        if (size.w, size.h) != (px.size.w, px.size.h) {
            return Err(HIST_SIZE_MISMATCH.into());
        }
        match &mut weights {
            Some(w) => w.iter_mut().zip(&mask).for_each(|(w, m)| *w *= m),
            None => weights = Some(mask),
        }
    }
    Ok(widgets::compute_curve_histogram(
        &px.data,
        weights.as_deref(),
        &prefix.working,
    ))
}

pub(crate) fn tool_has_curves(def: &ToolDef) -> bool {
    fn kind_has_curve(kind: &ParamKind) -> bool {
        match kind {
            ParamKind::Curve { .. } => true,
            ParamKind::Struct { fields } => {
                fields.iter().any(|f| !f.hidden && kind_has_curve(&f.kind))
            }
            ParamKind::List { item, .. } => kind_has_curve(item),
            _ => false,
        }
    }
    def.params
        .iter()
        .any(|p| !p.hidden && kind_has_curve(&p.kind))
}

pub(crate) fn lcm_u32(a: u32, b: u32) -> u32 {
    fn gcd(a: u32, b: u32) -> u32 {
        if b == 0 { a } else { gcd(b, a % b) }
    }
    let a = a.max(1);
    let b = b.max(1);
    a / gcd(a, b) * b
}

/// Whether `eng`'s opened source is large enough that `RenderRequest::binned` will use a
/// smaller CFA-aware binned source variant for Stage 2 before Stage 3 builds the full proxy.
pub(crate) fn should_use_binned_stage(eng: &Engine, rec: &EditRecord, size: prism_core::Size) -> bool {
    let period = eng
        .source_cfa(rec)
        .map_or(1, |c| lcm_u32(c.width, c.height));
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

/// Unedited record for press-and-hold "show original" at fit: an empty stack on the photo's
/// own raw block. The raw block stays as edited (demosaic and raw tools with their params):
/// it does the RGB conversion and the corrections the photo needs, and sharing it lets the
/// original reuse the edit's preview proxy.
pub(crate) fn original_fit_record(rec: &EditRecord) -> EditRecord {
    let mut orig = EditRecord::new(rec.source.clone());
    orig.working = rec.working;
    orig.output = rec.output.clone();
    orig.raw = rec.raw.clone();
    orig
}

/// What press-and-hold shows in Mask mode: `rec` with mask `mask` and everything above it
/// turned off (in its own list and, for a mask inside another, in each list holding it).
/// Geometry above stays on, so the view holds (as in [`original_zoomed_record`]).
pub(crate) fn without_mask(eng: &Engine, mut rec: EditRecord, mask: InstanceId) -> EditRecord {
    fn walk(eng: &Engine, entries: &mut [StackEntry], mask: InstanceId) -> bool {
        let Some(at) = entries.iter_mut().position(|e| match e {
            StackEntry::Masked(m) if m.id == mask => {
                m.enabled = false;
                true
            }
            StackEntry::Masked(m) => walk(eng, &mut m.entries, mask),
            StackEntry::Tool(_) => false,
        }) else {
            return false;
        };
        for e in &mut entries[at + 1..] {
            match e {
                StackEntry::Tool(i) => {
                    if !eng.registry().tool(&i.tool).is_some_and(|d| d.is_geometry()) {
                        i.enabled = false;
                    }
                }
                StackEntry::Masked(m) => m.enabled = false,
            }
        }
        true
    }
    walk(eng, &mut rec.stack, mask);
    rec
}

/// Content-only record for press-and-hold "show original" while zoomed: keeps geometry
/// transforms as-is so pixels line up at the exact on-screen location and zoom level, and
/// disables every non-geometry stack entry. The raw block stays as edited, as at fit.
pub(crate) fn original_zoomed_record(eng: &Engine, rec: &EditRecord) -> EditRecord {
    let mut orig = rec.clone();
    for entry in &mut orig.stack {
        match entry {
            StackEntry::Tool(inst) => {
                let is_geometry = eng
                    .registry()
                    .tool(&inst.tool)
                    .is_some_and(|d| matches!(d.kind, ToolKind::Geometry(_)));
                if !is_geometry {
                    inst.enabled = false;
                }
            }
            StackEntry::Masked(m) => {
                m.enabled = false;
            }
        }
    }
    orig
}

pub(crate) fn poll(s: &mut State, clock: f64, tx: &mut Tx) -> bool {
    s.clock = clock;
    let mut changed = history::poll(s, tx);
    // A panel fling steps once a frame until it stops, or its panel changes or closes.
    if let Some(to) = s.panel_fling.step(clock, panel_view(s)) {
        tx.scroll_to_y("panel", to);
        if s.panel_fling.running() {
            tx.wake_after(Duration::ZERO);
        }
    }
    changed |= library_ui::poll(s, clock, tx);
    changed |= ai_masks::poll(s);
    changed |= crate::ai_bench::poll(s);
    if s.ai.run.is_some() {
        // The progress dialog's estimate moves on.
        tx.wake_after(Duration::from_millis(100));
    }
    pending_guides::poll(s);
    // A matrix cell tap that no second tap turned into a reset opens the value dialog.
    if s.matrix_last_tap
        .as_ref()
        .is_some_and(|(_, t0, _)| clock - t0 > DOUBLE_TAP_WINDOW_SECS)
        && let Some((_, _, field)) = s.matrix_last_tap.take()
    {
        value_entry::open(s, field, clock);
        changed = true;
    }
    // A single photo tap that no second tap turned into a double-tap hides or shows the
    // controls; zoom and pan stay as they are.
    if s.pending_chrome_toggle
        .is_some_and(|t0| clock - t0 > DOUBLE_TAP_WINDOW_SECS)
    {
        s.pending_chrome_toggle = None;
        if can_toggle_chrome(s) && !s.holding_original && !s.hold_armed {
            s.chrome_hidden = !s.chrome_hidden;
            changed = true;
        }
    }
    // Step smooth double-tap / reset-zoom ease-out animation via GPU `Live` scale+offset
    // without rebuilding `view()` or issuing intermediate tile/fit renders per frame.
    if let Some(anim) = s.zoom_anim {
        let aspect = s.preview_aspect();
        // `view()` lays the baked baseline out against the CURRENT stage and aspect, so
        // re-clamp the baseline here before deriving the live offset. A panel toggle,
        // crop-view change or rotation mid-animation then keeps the live transform
        // aligned instead of jumping on a stale baseline.
        let (bz, bp) = s.zoom_baked.get();
        let stage = s.zoom.stage_size();
        let fit = s.zoom.fit_rect(stage[0], stage[1], aspect);
        s.zoom_baked
            .set((bz, s.zoom.clamp_pan(stage, fit[2] * bz, fit[3] * bz, bp)));
        let u = if anim.duration > 0.0 {
            ((clock - anim.start_clock) / anim.duration).clamp(0.0, 1.0)
        } else {
            1.0
        };
        if u >= 1.0 {
            s.zoom_anim = None;
            s.sync_free_pan();
            if anim.to_fit {
                s.zoom.reset();
                s.finish_unzoom();
            } else {
                s.zoom.zoom = anim.to_zoom;
                s.zoom.pan = anim.to_pan;
                s.zoom.reclamp(aspect);
            }
            tx.instant();
            changed = true;
        } else {
            let inv = 1.0 - u as f32;
            let ease = 1.0 - inv * inv * inv;
            let z = anim.from_zoom + (anim.to_zoom - anim.from_zoom) * ease;
            let lerp = |a: f32, b: f32| a + (b - a) * ease;
            let pan = match anim.anchor {
                // Zoom about the anchor, drifting into `to_pan` by the end: no edge stops
                // the zoom part-way.
                Some(at) => {
                    let a = [at[0] - stage[0] * 0.5, at[1] - stage[1] * 0.5];
                    let held = |z: f32| {
                        let k = z / anim.from_zoom.max(1e-4);
                        [
                            a[0] - (a[0] - anim.from_pan[0]) * k,
                            a[1] - (a[1] - anim.from_pan[1]) * k,
                        ]
                    };
                    let (now, end) = (held(z), held(anim.to_zoom));
                    [
                        now[0] + (anim.to_pan[0] - end[0]) * ease,
                        now[1] + (anim.to_pan[1] - end[1]) * ease,
                    ]
                }
                None => [
                    lerp(anim.from_pan[0], anim.to_pan[0]),
                    lerp(anim.from_pan[1], anim.to_pan[1]),
                ],
            };
            s.zoom.zoom = z;
            s.zoom.pan = s.zoom.clamp_pan(stage, fit[2] * z, fit[3] * z, pan);
            s.sync_zoom_live();
            tx.wake_after(Duration::ZERO);
        }
    }
    // Smooth ease-out photo stage & panel resize animation: when a panel opens, closes, or
    // switches height, or the controls hide or show, animate the photo layers via GPU `live_scale`/`live_offset` in lockstep
    // with the panel tween with zero per-frame re-renders; settle sharp tiles once done.
    let desired_panel_h = chrome_height(s);
    if (desired_panel_h - s.chrome_h_target).abs() > 0.5 {
        let cur_panel_h = if let Some(prev) = s.stage_anim {
            let u = if prev.duration > 0.0 {
                ((clock - prev.start_clock) / prev.duration).clamp(0.0, 1.0)
            } else {
                1.0
            };
            let e = Easing::EASE_OUT.eval(u as f32);
            prev.from_panel_h + (prev.to_panel_h - prev.from_panel_h) * e
        } else {
            s.chrome_h_target
        };
        let stage = s.zoom.stage_size();
        let cur_stage_h = if let Some(prev) = s.stage_anim {
            let u = if prev.duration > 0.0 {
                ((clock - prev.start_clock) / prev.duration).clamp(0.0, 1.0)
            } else {
                1.0
            };
            let e = Easing::EASE_OUT.eval(u as f32);
            prev.from_stage_h + (prev.to_stage_h - prev.from_stage_h) * e
        } else {
            stage[1]
        };
        let to_stage_h = (cur_stage_h + (cur_panel_h - desired_panel_h)).max(1.0);
        s.chrome_h_target = desired_panel_h;
        if s.has_preview && stage[0] > 0.0 && cur_stage_h > 0.0 {
            s.stage_anim = Some(StageAnim {
                start_clock: clock,
                duration: PANEL_ANIM_SECS,
                from_panel_h: cur_panel_h,
                to_panel_h: desired_panel_h,
                from_stage_h: cur_stage_h,
                to_stage_h,
                stage_w: stage[0],
            });
            s.sync_zoom_live();
            tx.wake_after(Duration::ZERO);
        } else {
            s.stage_anim = None;
        }
        changed = true;
    } else if let Some(anim) = s.stage_anim {
        let u = if anim.duration > 0.0 {
            ((clock - anim.start_clock) / anim.duration).clamp(0.0, 1.0)
        } else {
            1.0
        };
        if u >= 1.0 {
            s.stage_anim = None;
            s.zoom.stage.set([anim.stage_w, anim.to_stage_h]);
            s.zoom.reclamp(s.preview_aspect());
            s.sync_zoom_live();
            changed = true;
        } else {
            s.sync_zoom_live();
            tx.wake_after(Duration::ZERO);
        }
    }
    // Auto-dismiss transient toast notifications after TOAST_DURATION_SECS.
    if let Some(toast) = &mut s.toast {
        match toast.expires_at {
            None => {
                toast.expires_at = Some(clock + TOAST_DURATION_SECS);
                tx.wake_after(Duration::from_secs_f64(TOAST_DURATION_SECS));
            }
            Some(exp) if clock >= exp => {
                s.toast = None;
                changed = true;
            }
            Some(exp) => {
                tx.wake_after(Duration::from_secs_f64((exp - clock).max(0.0)));
            }
        }
    }
    // An undo or redo that changed the guide list's length leaves the selection pointing at
    // another guide (or none): clear it.
    if s.guide_selected.is_some()
        && s.guided_open
            .and_then(|id| s.find_instance(id))
            .is_none_or(|i| pending_guides::shown(s, i).len() != s.guide_selected_len)
    {
        s.guide_selected = None;
        s.guide_flash_until = 0.0;
        changed = true;
    }
    // A guide picked in the Guided panel flashes: redraw every frame until it ends.
    if s.guide_flash_until > 0.0 {
        if clock >= s.guide_flash_until {
            s.guide_flash_until = 0.0;
        } else {
            tx.wake_after(Duration::ZERO);
        }
        changed = true;
    }
    // Opening or leaving a crop (tab switch, panel close, another tool) changes what the
    // preview shows without editing the record. The crop view frames its box
    // ([`crop_frame::keep_framed`]); any other view starts at fit, since the zoom was on
    // another frame. While zoomed the fit base is stale too, so refresh it first; pyramid
    // tiles are scheduled once that full frame lands.
    if s.has_preview && s.rec.is_some() && crop_view(s) != s.shown_crop_view {
        if let Some(CropView::Crop(id)) = s.shown_crop_view {
            crop_frame::leave(s, id);
        }
        s.edit_rev += 1;
        // The crop view frames its box (`crop_frame`); entering or leaving it starts from
        // the fit view, so the rough crop below also applies after a zoomed crop view.
        let is_crop = |v: Option<CropView>| matches!(v, Some(CropView::Crop(_)));
        if (is_crop(crop_view(s)) || is_crop(s.shown_crop_view))
            && (s.zoom.is_zoomed() || s.zoom_anim.is_some())
        {
            s.clear_zoom();
        }
        if matches!(crop_view(s), Some(CropView::Crop(_))) {
            s.crop_framed = None;
            crop_frame::keep_framed(s, tx);
        }
        if s.zoom.is_zoomed() {
            s.render_fit(Quality::Final);
        } else {
            // Leaving a crop (closing the tool or opening another): show the crop from the
            // pixels on screen while the cropped frame renders (it may develop a finer
            // proxy, which takes a moment). A tab switch within the tool renders normally.
            let rough = match (crop_view(s), s.shown_crop_view) {
                (None, Some(CropView::Crop(id))) if panel_view(s) != PanelView::Tool(id) => {
                    s.show_rough_crop(id)
                }
                _ => false,
            };
            s.render_inner(Quality::Final, true, !rough);
        }
        changed = true;
    }
    if crop_frame::commit_orphaned_draft(s, clock, tx) {
        changed = true;
    }
    if heal_fit_base(s) {
        changed = true;
    }
    // The crop view keeps its box framed after a resize or any other change of the box.
    if s.has_preview && crop_frame::keep_framed(s, tx) {
        changed = true;
    }
    // The crop view settled (no photo touch or panel control still held): clear the hold
    // so the zoom refresh below renders sharp tiles.
    if let Some(at) = s.crop_settle {
        if !matches!(crop_view(s), Some(CropView::Crop(_))) {
            s.crop_settle = None;
        } else if at.is_finite()
            && clock >= at
            && !history::gesture_live(s)
            && !s.zoom_gesture_active
            && s.zoom_anim.is_none()
        {
            s.crop_settle = None;
            changed = true;
        } else if at.is_finite() {
            tx.wake_after(Duration::from_secs_f64((at - clock).max(0.0)));
        }
    }
    // A geometry drag whose release sent no Final (dragged back to where it started, a
    // tap): render the edit now, as a release would, which ends the drag. Free when the
    // edit is what its render already shows (the dedup in `render_inner`).
    if s.geometry_drag.is_some() && !history::gesture_live(s) && s.guide_drag.is_none() {
        s.render(Quality::Final);
        changed = true;
    }
    // A zoomed view keeps its pan and visible tiles valid through stage changes (the panel
    // opening or closing) and frame changes. Re-clamp every frame; if any visible tile at
    // the current level is missing (and nothing is already rendering), schedule tiles.
    // While a zoom/pan gesture or animation (or stage resize animation) is active, defer all
    // tile scheduling until it ends.
    let mut zoom_refresh = false;
    if s.has_preview
        && s.zoom.is_zoomed()
        && s.crop_settle.is_none()
        && !s.zoom_gesture_active
        && s.zoom_anim.is_none()
        && s.stage_anim.is_none()
    {
        let aspect = s.preview_aspect();
        s.zoom.reclamp(aspect);
        // A geometry drag's base is not the edit's frame: its tiles wait for the release.
        if !s.holding_original
            && !s.hold_armed
            && s.geometry_drag.is_none()
            && !s.rendered.is_pending()
            && !s.tile_worker.is_busy()
            && s.base_is_current(crop_view(s))
            && !s.visible_tiles_fresh(tiles::TileNamespace::Edited)
        {
            zoom_refresh = true;
        }
    }
    // Rune lost the device the engine shares (`PhotoCompositor::release_gpu`): drop
    // everything made on it before the next render fails on it.
    if s.gpu_lost() {
        changed = true;
        s.engine_lost();
    }
    if let Some(r) = s.startup.take() {
        changed = true;
        match r {
            Ok(eng) => s.set_engine(eng),
            Err(e) => s.show_toast(format!("GPU unavailable: {e}"), ToastKind::Error),
        }
    }
    // Drain Stage-1 embedded JPEG preview before `opened.take()` so Stage 1 always lands
    // cleanly ahead of `open_result` even when both finish between two `poll` ticks.
    let embedded = s
        .embedded_slot
        .lock()
        .unwrap_or_else(|p| p.into_inner())
        .take();
    if let Some(emb) = embedded {
        let current_open = s.open_gen.load(Ordering::SeqCst);
        if emb.open_gen == current_open
            && s.open_stage == OpenStage::None
            && emb.w > 0
            && emb.h > 0
            && !emb.rgba.is_empty()
        {
            changed = true;
            s.set_preview_rgba(emb.w, emb.h, &emb.rgba);
            s.has_preview = true;
            s.frame_px = (emb.w, emb.h);
            s.base_frame_px = (emb.w, emb.h);
            s.embedded_open_gen = emb.open_gen;
            s.set_open_stage(OpenStage::Embedded);
        }
    }
    if let Some(r) = s.opened.take() {
        changed = true;
        s.open_result(r);
    }
    let tile_results = s.tile_worker.drain_completed();
    if !tile_results.is_empty() {
        changed = true;
        let current_open = s.open_gen.load(Ordering::SeqCst);
        let mut saw_interactive = false;
        let mut need_bg_fit_refresh = false;
        for res in tile_results {
            match res {
                Ok(batch) => {
                    if batch.open_gen != current_open || s.rec.is_none() {
                        continue;
                    }
                    if batch.ns == tiles::TileNamespace::Original
                        && !s.holding_original
                        && !s.hold_armed
                    {
                        continue;
                    }
                    // Guard against stale low-res coarse passes overwriting newer or
                    // target-level results, using (edit_rev, generation, level).
                    if batch.ns == tiles::TileNamespace::Edited {
                        let tag = (batch.edit_rev, batch.generation, batch.level);
                        if batch.is_coarse_pass {
                            // An older live edit's pass still shows while a newer one waits
                            // for it (`deferred_interactive`): it is that drag's progress.
                            let behind = batch.edit_rev < s.edit_rev && !s.deferred_interactive;
                            if behind || tag <= s.last_committed_tile {
                                continue;
                            }
                        } else if batch.edit_rev < s.last_committed_tile.0
                            && batch.generation < s.last_committed_tile.1
                        {
                            continue;
                        }
                    }
                    if batch.quality == Quality::Interactive
                        && batch.is_visible
                        && !batch.is_coarse_pass
                    {
                        saw_interactive = true;
                    }
                    for tile in batch.tiles {
                        let slot = tiles::TileSlot {
                            ns: tile.key.ns,
                            crop_view: tile.key.crop_view,
                            frame_px: tile.frame_px,
                            level: tile.key.level,
                            tx: tile.key.tx,
                            ty: tile.key.ty,
                        };
                        s.tile_cache.stage(
                            slot,
                            tiles::StagedTile {
                                edit_rev: tile.key.edit_rev,
                                image: tile.image,
                                uv: tile.uv,
                                px_rect: tile.px_rect,
                            },
                        );
                    }
                    // Double-buffer swap: only promote staged tiles to the front buffer once
                    // EVERY visible tile for `(ns, crop_view, frame_px, level, edit_rev)` is
                    // ready, so an edit swaps the entire visible area in one atomic frame.
                    let vis_slots =
                        s.visible_tile_list(batch.ns, batch.crop_view, batch.frame_px, batch.level);
                    if s.tile_cache.visible_set_ready(&vis_slots, batch.edit_rev) {
                        let protected = s.visible_tile_slots(batch.ns);
                        let committed = s.tile_cache.commit_level_rev(
                            batch.ns,
                            batch.crop_view,
                            batch.frame_px,
                            batch.level,
                            batch.edit_rev,
                            &protected,
                            s.base_crop_view,
                            s.base_frame_px,
                            s.edit_rev,
                        );
                        if committed > 0 && batch.ns == tiles::TileNamespace::Edited {
                            if batch.is_visible {
                                let tag = (batch.edit_rev, batch.generation, batch.level);
                                if tag > s.last_committed_tile {
                                    s.last_committed_tile = tag;
                                }
                                // A drag's small tiles say nothing about how
                                // long the sharp level takes.
                                if !batch.is_coarse_pass && batch.quality == Quality::Final {
                                    s.last_zoom_final_ms = batch.elapsed_ms;
                                }
                            }
                            #[cfg(test)]
                            s.applied_tile_log.push((
                                batch.edit_rev,
                                batch.level,
                                batch.quality,
                                batch.is_coarse_pass,
                            ));
                            s.tile_cache.purge_older_edited_revs(
                                batch.crop_view,
                                batch.frame_px,
                                batch.edit_rev,
                            );
                            if !batch.is_coarse_pass
                                && batch.quality == Quality::Final
                                && batch.edit_rev == s.edit_rev
                                && s.fit_preview_rev < batch.edit_rev
                                && s.base_crop_view == batch.crop_view
                                && s.base_frame_px == batch.frame_px
                            {
                                need_bg_fit_refresh = true;
                            }
                        }
                    }
                }
                Err(e) => {
                    if s.gpu_lost() {
                        s.engine_lost();
                        break;
                    } else if s.engine.is_some() {
                        s.show_toast(format!("Render failed: {e}"), ToastKind::Error);
                    }
                }
            }
        }
        if need_bg_fit_refresh
            && s.geometry_drag.is_none()
            && s.zoom.is_zoomed()
            && !s.holding_original
            && !s.rendered.is_pending()
        {
            s.refresh_fit_in_background();
        }
        if saw_interactive
            && s.zoom.is_zoomed()
            && !s.tile_worker.is_busy()
            && !s.rendered.is_pending()
            && !s.holding_original
        {
            let generation = s.generation.load(Ordering::SeqCst);
            s.settle.request(generation, |g| g);
        }
        s.sync_render_indicator();
    }
    if let Some(r) = s.rendered.take() {
        changed = true;
        match r {
            Ok(p) => {
                // Only the current generation's pixels reach the preview, and only when
                // strictly higher `(generation, quality)` than already applied: a late
                // Quick or Interactive answer can never overwrite a Final frame.
                let current_gen = s.generation.load(Ordering::SeqCst);
                let newer_than_applied = (p.generation, p.quality) > s.applied_preview_tag;
                if p.generation == current_gen
                    && newer_than_applied
                    && s.rec.is_some()
                    && p.image.size() != (0, 0)
                {
                    let same_geometry = s.has_preview
                        && p.frame_px == s.base_frame_px
                        && p.crop_view == s.base_crop_view;
                    // Fit-layer consistency guard: never advance the fit layer underneath to a
                    // newer `edit_rev` than tiles currently displayed above it for the same frame.
                    let fit_ahead_of_tiles = s.zoom.is_zoomed()
                        && same_geometry
                        && s.displayed_edited_tile_rev()
                            .is_some_and(|disp_rev| p.edit_rev > disp_rev)
                        && !s.base_shows_other_geometry(p.rec.as_ref());
                    let prev_stage = s.open_stage;
                    let landed_long_edge = { let (w, h) = p.image.size(); w.max(h) };
                    if !fit_ahead_of_tiles {
                        if p.frame_px.0 > 0 && p.frame_px.1 > 0 {
                            s.frame_px = p.frame_px;
                            s.base_frame_px = p.frame_px;
                        }
                        s.set_preview(p.image);
                        s.has_preview = true;
                        s.applied_preview_tag = (p.generation, p.quality);
                        #[cfg(test)]
                        s.applied_fit_log
                            .push((p.generation, p.quality, landed_long_edge));
                        let _ = landed_long_edge;
                        if p.quality == Quality::Final {
                            // Never move back behind an edit that was deduped as
                            // preview-neutral (e.g. a crop-handle nudge while this Final
                            // was in flight); that would force a spurious re-render.
                            s.fit_preview_rev = s.fit_preview_rev.max(p.edit_rev);
                            if s.fit_requested.0 == p.generation {
                                s.fit_preview_rev = s.fit_preview_rev.max(s.fit_requested.1);
                            }
                            if p.binned {
                                s.set_open_stage(OpenStage::Binned);
                                if prev_stage == OpenStage::Binned {
                                    s.last_fit_final_ms = p.elapsed_ms;
                                }
                            } else {
                                s.set_open_stage(OpenStage::Full);
                                s.last_fit_final_ms = if prev_stage < OpenStage::Full {
                                    p.stack_ms
                                } else {
                                    p.elapsed_ms
                                };
                            }
                        }
                        // The answer names what it actually rendered uncropped; never infer
                        // that from the newest request, which this answer may have superseded.
                        s.base_crop_view = p.crop_view;
                        s.base_rec = p.rec;
                    }
                    // When a Quick (~400 px) pass lands, immediately chain the full 1600 px
                    // Final render for the same generation while keeping the Quick pixels on
                    // screen until Final swaps in atomically.
                    if p.quality == Quality::Quick && !s.rendered.is_pending() {
                        s.request_fit_render(
                            None,
                            p.generation,
                            Quality::Final,
                            p.crop_view,
                            p.edit_rev,
                            s.needs_full_proxy,
                            false,
                        );
                    }
                    if !s.rendered.is_pending() {
                        s.render_in_flight = None;
                    }
                    // Stage 2 landed -> start Stage 3 (full-quality proxy) in the background.
                    if p.quality == Quality::Final && p.binned && s.needs_full_proxy {
                        s.schedule_full_proxy_upgrade();
                    }
                    // Pre-render the unedited fit image in the background once per opened photo
                    // (once full quality is ready) so press-and-hold Original at fit is instant.
                    if p.quality == Quality::Final
                        && !s.needs_full_proxy
                        && s.has_preview
                        && !s.rendered.is_pending()
                        && s.hold_without().is_none()
                        && !s.original_fit_fresh()
                    {
                        s.schedule_original_fit();
                    }
                    // Keep pan valid whenever the frame, the stage (panel open/close) or
                    // the aspect changed, then schedule pyramid tiles against the new base.
                    if s.zoom.is_zoomed() && !s.zoom_anim.is_some_and(|a| a.to_fit) {
                        let aspect = s.preview_aspect();
                        s.zoom.reclamp(aspect);
                        if p.quality != Quality::Quick
                            && !s.holding_original
                            && !s.hold_armed
                            && s.geometry_drag.is_none()
                            && (!same_geometry
                                || !s.visible_tiles_fresh(tiles::TileNamespace::Edited))
                        {
                            s.schedule_tiles(tiles::TileNamespace::Edited, p.quality);
                            zoom_refresh = false;
                        }
                    } else if p.quality == Quality::Interactive && !s.rendered.is_pending() {
                        // A control with no end flag (the colour picker) must not stay
                        // coarse: once its interactive frame is on screen and no newer
                        // render is in flight, a short pause renders the final frame.
                        s.settle.request(p.generation, |g| g);
                    }
                    s.sync_render_indicator();
                } else if !s.rendered.is_pending()
                    && s.render_in_flight.is_some_and(|g| g != current_gen)
                {
                    s.clear_render_busy();
                }
            }
            Err(e) => {
                s.last_preview_render = None;
                if !s.rendered.is_pending() {
                    s.clear_render_busy();
                }
                if s.gpu_lost() {
                    s.engine_lost();
                } else if s.engine.is_some() {
                    s.show_toast(format!("Render failed: {e}"), ToastKind::Error);
                }
                // No engine: it was already lost and dropped; this error is stale.
            }
        }
    }
    // A live edit that waited for the live render just landed renders now.
    if s.deferred_interactive && !s.rendered.is_pending() && !s.tile_worker.running_live_edit()
    {
        s.render(Quality::Interactive);
    }
    // Stage 3 (full-quality preview proxy) completion.
    if let Some(r) = s.proxy_upgrade.take() {
        changed = true;
        match r {
            Ok(up) => {
                let current_open = s.open_gen.load(Ordering::SeqCst);
                if up.open_gen == current_open && s.rec.is_some() {
                    s.needs_full_proxy = false;
                    let p = up.preview;
                    if up.edit_rev == s.edit_rev
                        && up.crop_view == crop_view(s)
                        && p.image.size() != (0, 0)
                    {
                        let same_geometry = s.has_preview
                            && p.frame_px == s.base_frame_px
                            && p.crop_view == s.base_crop_view;
                        let fit_ahead_of_tiles = s.zoom.is_zoomed()
                            && same_geometry
                            && s.displayed_edited_tile_rev()
                                .is_some_and(|disp_rev| p.edit_rev > disp_rev)
                            && !s.base_shows_other_geometry(p.rec.as_ref());
                        if !fit_ahead_of_tiles {
                            if p.frame_px.0 > 0 && p.frame_px.1 > 0 {
                                s.frame_px = p.frame_px;
                                s.base_frame_px = p.frame_px;
                            }
                            s.set_preview(p.image);
                            s.has_preview = true;
                            s.fit_preview_rev = s.fit_preview_rev.max(p.edit_rev);
                            s.base_crop_view = p.crop_view;
                            s.base_rec = p.rec;
                        }
                        s.last_fit_final_ms = p.stack_ms;
                        s.set_open_stage(OpenStage::Full);
                        // Refresh original_fit at full quality if none cached yet (or if a
                        // binned original_fit was cached during a Stage-2 hold).
                        if !s.holding_original
                            && s.hold_without().is_none()
                            && !s.original_fit_fresh()
                        {
                            s.schedule_original_fit();
                        }
                    } else if s.geometry_drag.is_none() {
                        // Edits landed while Stage 3 built the full-quality proxy: do NOT
                        // overwrite the screen with stale unedited pixels. The full proxy is
                        // now warm, so re-render the current edited record onto it cleanly.
                        // (A geometry drag renders on its release.)
                        s.render(Quality::Final);
                    }
                }
            }
            Err(e) => {
                if s.gpu_lost() {
                    s.engine_lost();
                } else {
                    s.needs_full_proxy = false;
                    if s.engine.is_some() {
                        s.show_toast(format!("Render failed: {e}"), ToastKind::Error);
                    }
                }
            }
        }
    }
    if let Some(r) = s.original_rendered.take() {
        changed = true;
        match r {
            Ok(p) => {
                let current_open = s.open_gen.load(Ordering::SeqCst);
                if p.generation == s.original_gen.load(Ordering::SeqCst)
                    && p.open_gen == current_open
                    && s.rec.is_some()
                    && p.image.size() != (0, 0)
                {
                    s.original_fit = Some(CachedOriginalFit {
                        pixels: p.image,
                        open_gen: p.open_gen,
                        raw: s.original_raw.clone(),
                        without: s.original_without,
                        #[cfg(test)]
                        frame_px: p.frame_px,
                    });
                }
                if !s.original_rendered.is_pending() {
                    s.clear_original_busy();
                }
            }
            Err(e) => {
                if !s.original_rendered.is_pending() {
                    s.clear_original_busy();
                }
                if s.gpu_lost() {
                    s.engine_lost();
                } else if s.engine.is_some() {
                    s.show_toast(format!("Render failed: {e}"), ToastKind::Error);
                }
            }
        }
    }
    // Drain completed off-UI-thread curve histogram render.
    if let Some(r) = s.curve_hist_req.take() {
        // With a newer request still running, this answer is not the in-flight key's.
        let key = if s.curve_hist_req.is_pending() {
            None
        } else {
            s.curve_hist_in_flight.take()
        };
        match r {
            Ok(out) => {
                let current_open = s.open_gen.load(Ordering::SeqCst);
                if out.open_gen == current_open && s.rec.is_some() {
                    s.curve_histograms.insert(
                        (out.id, out.is_pending),
                        CachedCurveHist {
                            open_gen: out.open_gen,
                            prefix_sig: out.prefix_sig,
                            hist: out.hist,
                        },
                    );
                    #[cfg(test)]
                    {
                        s.curve_hist_renders += 1;
                    }
                    changed = true;
                }
            }
            Err(_) if s.gpu_lost() => {
                s.engine_lost();
                changed = true;
            }
            // The histogram is an aid, not an error to report: the curve draws without one,
            // and the same prefix is not retried until something below the curve changes. A
            // size mismatch is only a miss: the next poll asks again.
            Err(e) => {
                if key.is_some() && e != HIST_SIZE_MISMATCH {
                    s.curve_hist_failed = key;
                }
            }
        }
    }
    // Request an upstream curve histogram off the UI thread when a curve tool panel is open
    // and its cached histogram is missing or stale (an edit landed below the curve instance).
    // Not while a photo opens: `open_gen` is already the new photo's, but `rec` is still the
    // old one, whose source the open worker is releasing.
    if let PanelView::Tool(id) = panel_view(s)
        && !s.open_in_flight
        && let (Some(eng), Some(rec)) = (s.engine.clone(), s.rec.as_ref())
        && let Some(inst) = s.find_instance(id).cloned()
        && let Some(def) = eng.registry().tool(&inst.tool)
        && tool_has_curves(def)
    {
        let pending = s.pending_place(id);
        let is_pending = pending.is_some();
        let open_gen = s.open_gen.load(Ordering::SeqCst);
        let sig = s.prefix_sig(rec, &inst, pending);
        let fresh = s
            .curve_histograms
            .get(&(id, is_pending))
            .is_some_and(|c| c.open_gen == open_gen && c.prefix_sig == sig);
        let key = Some((open_gen, id, is_pending, sig));
        let in_flight = s.curve_hist_in_flight == key;
        let failed = s.curve_hist_failed == key;
        if !fresh && !in_flight && !failed {
            #[cfg(test)]
            {
                s.curve_hist_requests += 1;
            }
            let rec_clone = rec.clone();
            let lock = s.render_lock.clone();
            let open_gens = s.open_gen.clone();
            let binned = s.needs_full_proxy;
            s.curve_hist_in_flight = Some((open_gen, id, is_pending, sig));
            s.curve_hist_req.request((), move |_| {
                guard(
                    move || {
                        if open_gens.load(Ordering::SeqCst) != open_gen {
                            return Err("superseded".into());
                        }
                        let _held = lock.lock().unwrap_or_else(|p| p.into_inner());
                        if open_gens.load(Ordering::SeqCst) != open_gen {
                            return Err("superseded".into());
                        }
                        let hist =
                            render_curve_histogram(&eng, &rec_clone, &inst, pending, binned)?;
                        Ok(CurveHistOut {
                            open_gen,
                            id,
                            is_pending,
                            prefix_sig: sig,
                            hist,
                        })
                    },
                    |e| e,
                )
            });
        }
    }
    if s.slow_render.take().is_some() && s.has_preview && s.any_render_in_flight() {
        s.show_render_indicator = true;
        changed = true;
    }
    if let Some(generation) = s.settle.take() {
        // No interactive frame replaced this gesture's newest one within the pause, so it
        // ended without reporting (the colour picker has no end flag): render the final.
        changed = true;
        if generation == s.generation.load(Ordering::SeqCst) && s.rec.is_some() {
            history::gesture_settled(s);
            s.render(Quality::Final);
        }
    }
    if let Some(r) = s.exported.take() {
        changed = true;
        // A photo closed while this export rendered is no longer needed once it lands.
        s.export_source = None;
        let closed = std::mem::take(&mut s.closed_export);
        match r {
            Ok(out) => {
                let saved = format!("Exported {} to {}", out.name, out.location);
                match out.notice {
                    Some(n) => {
                        let kind = if n.warning {
                            ToastKind::Error
                        } else {
                            ToastKind::Info
                        };
                        s.show_toast(format!("{saved}. {}", n.text), kind)
                    }
                    None => s.show_toast(saved, ToastKind::Info),
                }
            }
            Err(e) => {
                if s.gpu_lost() {
                    s.engine_lost();
                } else if s.engine.is_some() {
                    s.show_toast(format!("Export failed: {e}"), ToastKind::Error);
                }
                // No engine: it was already lost and dropped; this error is stale.
            }
        }
        // Unless a photo opened since (its open released these pixels) or one is opening.
        if closed && s.rec.is_none() && !s.open_in_flight {
            s.free_sources(s.open_gen.load(Ordering::SeqCst));
        }
    }
    if zoom_refresh && !s.rendered.is_pending() && !s.tile_worker.is_busy() {
        s.schedule_tiles(tiles::TileNamespace::Edited, Quality::Final);
        changed = true;
    }
    changed |= eyedropper::poll(s, tx);
    changed | masks::poll(s, tx)
}

/// Re-requests a Final fit render when nothing is rendering and the fit base on screen was
/// rendered for another crop view than the one shown. Normally every view change requests
/// its own render; this heals one that was lost (a generation bump dropped it), which
/// would otherwise leave stale pixels and a crop view without handles or framing (both wait
/// for a matching base) until the next edit. A base from an older record is not healed
/// here: `fit_preview_rev` trails it, so the next zoom-out renders it. Once per
/// `edit_rev`. True when it requested a render.
pub(crate) fn heal_fit_base(s: &mut State) -> bool {
    if !s.has_preview
        || s.rec.is_none()
        || s.engine.is_none()
        || s.rendered.is_pending()
        || s.holding_original
        || s.fit_heal_rev == Some((s.edit_rev, crop_view(s)))
        || crop_view(s) != s.shown_crop_view
        || s.base_crop_view == crop_view(s)
    {
        return false;
    }
    s.fit_heal_rev = Some((s.edit_rev, crop_view(s)));
    s.render_fit(Quality::Final);
    true
}

/// The one top-level geometry instance whose params are all that differ between `a` and
/// `b`, if that is so.
fn only_geometry_differs(eng: &Engine, a: &EditRecord, b: &EditRecord) -> Option<InstanceId> {
    if a.source != b.source
        || a.raw != b.raw
        || a.working != b.working
        || a.output != b.output
        || a.stack.len() != b.stack.len()
    {
        return None;
    }
    let mut diff = a.stack.iter().zip(&b.stack).filter(|(x, y)| x != y);
    let (StackEntry::Tool(x), StackEntry::Tool(y)) = diff.next()? else {
        return None;
    };
    let same_but_params = Instance {
        params: y.params.clone(),
        ..x.clone()
    };
    (diff.next().is_none()
        && same_but_params == *y
        && eng.registry().tool(&y.tool)?.is_geometry())
    .then_some(y.id)
}
