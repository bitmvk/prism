use crate::document::DrawnVersion;
use prism_core::tool::Caller;
use prism_core::render::{Cancel, CoverageInItsFrame, Developed, Display, InputInItsFrame, Render};
use prism_core::RenderScale;
use super::*;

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

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub(crate) enum Quality {
    Quick,
    Interactive,
    Final,
}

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

pub(crate) struct CachedOriginalFit {
    pub(crate) pixels: GpuImage,
    pub(crate) open_gen: u64,
    pub(crate) raw: Option<RawBlock>,
    pub(crate) without: Option<(InstanceId, DrawnVersion)>,
    #[cfg(test)]
    pub(crate) frame_px: (u32, u32),
}

pub(crate) type LastPreviewRender = (u64, Arc<EditRecord>, Option<CropView>, bool, Quality);

pub(crate) type LastTileRender = (u64, Arc<EditRecord>, Option<CropView>, Quality);

impl State {
    pub(crate) fn curve_histogram_for(&self, id: InstanceId) -> Option<&widgets::CurveHistogram> {
        let is_pending = self.doc.pending().is_some_and(|p| p.id() == id);
        let open_gen = self.open_gen.load(Ordering::SeqCst);
        self.curve_histograms
            .get(&(id, is_pending))
            .filter(|c| c.open_gen == open_gen)
            .map(|c| &c.hist)
    }

    pub(crate) fn base_is_current(&self, next_crop_view: Option<CropView>) -> bool {
        self.base_crop_view == next_crop_view && self.base_frame_px == self.frame_px
    }

    pub(crate) fn preview_aspect(&self) -> f32 {
        if let Some(aspect) = self.view_aspect() {
            aspect
        } else if self.frame_px.0 > 0 && self.frame_px.1 > 0 {
            self.frame_px.0 as f32 / self.frame_px.1 as f32
        } else {
            let (w, h) = self.preview.size();
            if w > 0 { w as f32 / h.max(1) as f32 } else { 1.0 }
        }
    }

    pub(crate) fn drag_long_edge(&self) -> f32 {
        let on_screen = self.zoom.fit_long_edge_px(self.preview_aspect());
        let on_screen = if on_screen > 0.0 { on_screen } else { PREVIEW_LONG_EDGE };
        (on_screen * DRAG_SCREEN_SHARE).clamp(1.0, PREVIEW_LONG_EDGE)
    }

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

    pub(crate) fn effective_tile_zoom(&self) -> ZoomView {
        if let Some(anim) = self.zoom_anim
            && !anim.to_fit
        {
            self.zoom.with_zoom_pan(anim.to_zoom, anim.to_pan)
        } else {
            self.zoom.clone()
        }
    }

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
                if !self.tile_cache.has_fresh(&slot, self.doc.drawn_version()) {
                    return false;
                }
            }
        }
        true
    }

    pub(crate) fn best_uniform_edited_level(
        &self,
        pyramid: &tiles::Pyramid,
        visible_uv: [f32; 4],
        target_level: u8,
    ) -> Option<(u8, DrawnVersion)> {
        let mut best: Option<(DrawnVersion, u8)> = None;
        for lvl in 0..=target_level {
            let (lx0, lx1, ly0, ly1) = pyramid.visible_tile_range(lvl, visible_uv);
            let mut common: Option<DrawnVersion> = None;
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

    pub(crate) fn displayed_edited_tile_rev(&self) -> Option<DrawnVersion> {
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
        let unsettled = ns == tiles::TileNamespace::Edited && self.crop_unsettled();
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
        let edit_rev = self.doc.drawn_version();
        let uses_binned_stage = self.uses_binned_stage;
        let live = self.live_edit.filter(|_| quality == Quality::Interactive);

        let make_batch = |lvl: u8,
                          bx0: u32,
                          bx1: u32,
                          by0: u32,
                          by1: u32,
                          is_visible: bool,
                          is_coarse_pass: bool,
                          q: Quality| {
            let scale = RenderScale::new(pyramid.level_scale(lvl));
            let develop = RenderScale::new(pyramid.proxy_scale_for(lvl));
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
                develop,
                binned: lvl == 0 && uses_binned_stage,
                rec: rec.clone(),
                open_gen,
                is_visible,
                is_coarse_pass,
                quality: q,
                live,
            }
        };

        let mut jobs = Vec::new();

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

        if let Some((vx0, vx1, vy0, vy1)) = target_missing {
            jobs.push(make_batch(level, vx0, vx1, vy0, vy1, true, unsettled, quality));
        }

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
            .set_jobs(jobs, self.open_gen.clone());
        if (ns == tiles::TileNamespace::Edited || self.holding_original)
            && self.tile_worker.has_visible_pending_for(ns)
        {
            let tag = self.generation.load(Ordering::SeqCst);
            self.note_render_started(tag);
        } else {
            self.sync_render_indicator();
        }
    }

    pub(crate) fn refresh_fit_in_background(&mut self) {
        let next_crop_view = self.base_crop_view;
        let generation = self.generation.fetch_add(1, Ordering::SeqCst) + 1;
        let edit_rev = self.doc.drawn_version();
        let binned = self.uses_binned_stage;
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

    #[allow(clippy::too_many_arguments)]
    pub(crate) fn request_fit_render(
        &mut self,
        rec: Option<Arc<EditRecord>>,
        generation: u64,
        quality: Quality,
        next_crop_view: Option<CropView>,
        edit_rev: DrawnVersion,
        binned: bool,
        track_slow: bool,
    ) {
        let (Some(eng), Some(rec)) = (self.engine.clone(), rec.or_else(|| self.preview_record()))
        else {
            return;
        };
        let gens = self.generation.clone();
        let live = self.live_edit.filter(|_| quality == Quality::Interactive);
        let drag_long_edge = self.drag_long_edge();
        self.render_in_flight = Some(generation);
        if track_slow {
            self.note_render_started(generation);
        }
        self.rendered.request((), move |_| {
            guard(
                move || {
                    if gens.load(Ordering::SeqCst) != generation {
                        return Ok(PreviewOut::skip(generation, quality));
                    }
                    if gens.load(Ordering::SeqCst) != generation {
                        return Ok(PreviewOut::skip(generation, quality));
                    }
                    render_preview_with(
                        &eng,
                        &rec,
                        Shown::Edit,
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

    pub(crate) fn schedule_full_proxy_upgrade(&mut self) {
        #[cfg(test)]
        if self.hold_stage3 {
            return;
        }
        if !self.uses_binned_stage || self.proxy_upgrade.is_pending() {
            return;
        }
        let (Some(eng), Some(rec)) = (self.engine.clone(), self.preview_record()) else {
            return;
        };
        let open_gen = self.open_gen.load(Ordering::SeqCst);
        let edit_rev = self.doc.drawn_version();
        let next_crop_view = self.base_crop_view;
        let open_gens = self.open_gen.clone();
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
                        Shown::Edit,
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

    pub(crate) fn render(&mut self, quality: Quality) {
        self.render_inner(quality, true, true);
    }

    pub(crate) fn render_document(&mut self) {
        let quality = match self.doc.gesture_running() {
            true => Quality::Interactive,
            false => Quality::Final,
        };
        self.render(quality);
    }

    pub(crate) fn base_shows_other_geometry(&self, rec: Option<&EditRecord>) -> bool {
        let Some(eng) = self.engine.as_ref() else {
            return false;
        };
        self.base_rec
            .as_ref()
            .zip(rec)
            .is_some_and(|(base, rec)| only_geometry_differs(eng, base, rec).is_some())
    }

    pub(crate) fn render_fit(&mut self, quality: Quality) {
        self.render_inner(quality, false, true);
    }

    pub(crate) fn show_rough_crop(&mut self, id: InstanceId) -> bool {
        if self.base_crop_view != Some(CropView::Crop(id))
            || !self.has_preview
            || self.base_rec.is_none()
            || self.base_rec != self.view_record(Some(CropView::Crop(id)))
        {
            return false;
        }
        let (Some(eng), Some(rec)) = (self.engine.clone(), self.doc.rec()) else {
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
                i.enabled && eng.registry().output_depends_on_frame(&i.tool).unwrap_or(true)
            }
        });
        if above_changes_crop {
            return false;
        }
        let Some(inst) = rec.find(id) else {
            return false;
        };
        let Some(def) = eng.registry().tool(&inst.tool) else {
            return false;
        };
        if def.crop_controls().is_none() {
            return false;
        }
        let bounds = |p: &Params, ctx: &Ctx, frame: Rect| def.callbacks.bounds(Caller::Gesture, p, ctx, frame).defined().ok().flatten();
        let (Ok(ctx), Ok(frame)) = (
            eng.tool_ctx(Caller::Gesture, rec, id),
            eng.render_size(Caller::Gesture, rec, RenderRequest::full(RenderScale::SOURCE)),
        ) else {
            return false;
        };
        let (Some(uncropped), Some(crop), Some(shown)) = (
            def.uncropped(Caller::Gesture, &inst.params).defined().ok().flatten().and_then(|view| bounds(&view, &ctx, ctx.frame)),
            bounds(&inst.params, &ctx, ctx.frame),
            def.cropping(Caller::Gesture, &inst.params, &ctx).defined().ok().flatten().and_then(|view| bounds(&view, &ctx, ctx.frame)),
        ) else {
            return false;
        };
        let pre = [uncropped.width(), uncropped.height()];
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

    pub(crate) fn render_inner(&mut self, quality: Quality, allow_zoom: bool, progressive: bool) {
        let (Some(eng), Some(rec)) = (self.engine.clone(), self.preview_record()) else {
            return;
        };
        let next_crop_view = crop_view(self);
        self.shown_crop_view = next_crop_view;
        let binned = self.uses_binned_stage;
        if quality == Quality::Final {
            self.geometry_drag = None;
        } else if self.geometry_drag.as_ref() == Some(&rec) {
            return;
        } else if let Some(base) = self.geometry_drag_base(&eng, &rec).map(Arc::new) {
            if self.geometry_drag.as_ref() != Some(&base) {
                let generation = self.generation.fetch_add(1, Ordering::SeqCst) + 1;
                self.settle.cancel();
                self.tile_worker.cancel();
                self.last_preview_render =
                    Some((generation, base.clone(), next_crop_view, binned, Quality::Final));
                self.geometry_drag = Some(base.clone());
                let edit_rev = self.doc.drawn_version();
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
        let current_gen = self.generation.load(Ordering::SeqCst);
        if allow_zoom
            && next_crop_view.is_some()
            && !self.effective_tile_zoom().is_zoomed()
            && self.has_preview
            && self.base_crop_view == next_crop_view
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
            if self.applied_preview_tag == (current_gen, Quality::Final) {
                self.fit_preview_rev = self.doc.drawn_version();
            } else {
                self.fit_requested = (current_gen, self.doc.drawn_version());
            }
            return;
        }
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
        self.settle.cancel();
        if allow_zoom
            && self.effective_tile_zoom().is_zoomed()
            && self.has_preview
            && self.base_crop_view == next_crop_view
            && !self.base_shows_other_geometry(Some(&*rec))
            && let Ok(frame) = eng.render_size(Caller::Gesture, &rec, RenderRequest::full(RenderScale::SOURCE))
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
        self.tile_worker.cancel();
        let edit_rev = self.doc.drawn_version();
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

    fn geometry_drag_base(&self, eng: &Engine, rec: &EditRecord) -> Option<EditRecord> {
        let id = [self.geometry_drag.as_ref(), self.base_rec.as_ref()]
            .into_iter()
            .flatten()
            .find_map(|from| only_geometry_differs(eng, from, rec))?;
        let defaults = eng.registry().tool(&rec.find(id)?.tool)?.default_params();
        let mut base = rec.clone();
        base.edit(eng.registry(), |base| base.find_mut(id).expect("found above").params = defaults);
        eng.output_map(Caller::Gesture, &base, rec).ok().flatten()?;
        Some(base)
    }

    pub(crate) fn hold_without(&self) -> Option<(InstanceId, DrawnVersion)> {
        let id = self.masks.open_mask()?;
        self.doc.rec()?.find_mask_stack(id)?;
        Some((id, self.doc.drawn_version()))
    }

    pub(crate) fn original_fit_fresh(&self) -> bool {
        let open_gen = self.open_gen.load(Ordering::SeqCst);
        let without = self.hold_without();
        self.original_fit.as_ref().is_some_and(|o| {
            o.open_gen == open_gen
                && o.without == without
                && self.doc.rec().is_some_and(|r| r.raw() == o.raw.as_ref())
        })
    }

    pub(crate) fn schedule_original_fit(&mut self) {
        let Some(rec) = self.doc.rec() else { return };
        let in_flight = self.original_in_flight.is_some() || self.original_rendered.is_pending();
        let without = self.hold_without();
        if self.original_fit_fresh()
            || (in_flight && self.original_raw.as_ref() == rec.raw() && self.original_without == without)
        {
            return;
        }
        let Some(eng) = self.engine.clone() else {
            return;
        };
        let (orig_rec, shown) = match without {
            None => (self.doc.snapshot().expect("an open photo"), Shown::Developed),
            Some((mask, _)) => {
                let Some(r) = self.preview_record() else {
                    return;
                };
                (Arc::new(without_mask(&eng, EditRecord::clone(&r), mask)), Shown::Edit)
            }
        };
        self.original_raw = orig_rec.raw().cloned();
        self.original_without = without;
        let generation = self.original_gen.fetch_add(1, Ordering::SeqCst) + 1;
        let open_gen = self.open_gen.load(Ordering::SeqCst);
        let (gens, open_gens) = (self.original_gen.clone(), self.open_gen.clone());
        let edit_rev = self.doc.drawn_version();
        let binned = self.uses_binned_stage;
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
                    if gens.load(Ordering::SeqCst) != generation
                        || open_gens.load(Ordering::SeqCst) != open_gen
                    {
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

    pub(crate) fn left_mask_mode(&mut self) {
        self.drop_mask_off_original();
        if self.has_preview && !self.uses_binned_stage && !self.original_fit_fresh() {
            self.schedule_original_fit();
        }
    }

    pub(crate) fn speculate_original_tiles(&mut self) {
        if !self.has_preview
            || self.doc.rec().is_none()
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

    pub(crate) fn start_original_hold(&mut self) {
        if !self.has_preview || self.doc.rec().is_none() {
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

    pub(crate) fn preview_record(&self) -> Option<Arc<EditRecord>> {
        self.view_record(crop_view(self))
    }

    pub(crate) fn view_record(&self, view: Option<CropView>) -> Option<Arc<EditRecord>> {
        let mut rec = self.doc.snapshot()?;
        if let Some(view) = view
            && let Some(eng) = self.engine.as_ref()
            && let Some(inst) = rec.find(view.id())
            && let Some(def) = eng.registry().tool(&inst.tool)
            && let Some(p) = self.hook_value(def, view.params(def, &inst.params))
        {
            Arc::make_mut(&mut rec).edit(eng.registry(), |rec| rec.find_mut(view.id()).expect("found above").params = p);
        }
        Some(rec)
    }

    pub(crate) fn gpu_lost(&self) -> bool {
        self.engine.as_ref().is_some_and(|e| e.is_gpu_lost())
    }

    pub(crate) fn engine_lost(&mut self) {
        let blamed = crate::gpu_loss::blame(self);
        pending_guides::settle(self);
        library_ui::save_now(self);
        self.lib.editing = None;
        self.generation.fetch_add(1, Ordering::SeqCst);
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
        self.preview = GpuImage::new();
        self.original_fit = None;
        self.export_source = None;
        self.source = None;
        self.doc.close();
        self.name.clear();
        self.reset_view_state();
        self.has_preview = false;
        self.source_exif = None;
        self.open_key = None;
        self.export_panel = None;
        crate::gpu_loss::notice(self, blamed);
        if let Some(gpu) = own_gpu() {
            self.start_engine(gpu);
        }
    }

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

    pub(crate) fn start_engine(&mut self, gpu: GpuContext) {
        let tools = self.sources.tool_set();
        self.startup.request(gpu, move |gpu| {
            guard(move || {
                let limits = prism_core::DeviceLimits::of(&gpu);
                make_engine_with(gpu, tools.registry(limits))
            }, |e| e)
        });
    }

    pub(crate) fn set_engine(&mut self, eng: Arc<Engine>) {
        crate::gpu_loss::engine_ready(self, &eng);
        self.app_data.apply_lens_profiles(&eng);
        crate::tool_sources::learn_tools(self, &eng);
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
        if let Some(before) = &self.engine {
            self.hook_failures.borrow_mut().forget_tools_redefined(before.registry(), eng.registry());
        }
        self.engine = Some(eng);
        crate::ai_masks::replace_the_installed_models(self);
        crate::tool_sources::install_those_awaiting_the_device(self);
        crate::gpu_loss::reopen(self);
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
pub(crate) fn make_engine(gpu: GpuContext) -> Result<Arc<Engine>, String> {
    let mut reg = Registry::new(DeviceLimits::MOBILE);
    reg.install(&prism_tools::Builtins)
        .map_err(|e| e.to_string())?;
    make_engine_with(gpu, reg)
}

pub(crate) fn make_engine_with(gpu: GpuContext, reg: Registry) -> Result<Arc<Engine>, String> {
    let eng = Engine::new(gpu, reg);
    eng.set_max_tile(MAX_TILE_SIDE_PX.min(eng.max_tile()));
    #[cfg(target_os = "android")]
    {
        eng.set_cache_budget(prism_core::engine::PHONE_CACHE_TOTAL);
        eng.set_max_megapixels(64);
    }
    #[cfg(not(target_os = "android"))]
    {
        eng.set_cache_budget(prism_core::engine::DESKTOP_CACHE_TOTAL);
        eng.set_max_megapixels(128);
    }
    Ok(Arc::new(eng))
}

pub(crate) struct PreviewOut {
    pub(crate) generation: u64,
    pub(crate) quality: Quality,
    pub(crate) frame_px: (u32, u32),
    pub(crate) crop_view: Option<CropView>,
    pub(crate) edit_rev: DrawnVersion,
    pub(crate) rec: Option<Arc<EditRecord>>,
    pub(crate) open_gen: u64,
    pub(crate) binned: bool,
    pub(crate) elapsed_ms: u64,
    pub(crate) stack_ms: u64,
    pub(crate) image: GpuImage,
}

impl PreviewOut {
    pub(crate) fn skip(generation: u64, quality: Quality) -> Self {
        Self {
            generation,
            quality,
            frame_px: (0, 0),
            crop_view: None,
            edit_rev: DrawnVersion::default(),
            rec: None,
            open_gen: 0,
            binned: false,
            elapsed_ms: 0,
            stack_ms: 0,
            image: GpuImage::new(),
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
    let drag_long_edge = PREVIEW_LONG_EDGE * DRAG_SCREEN_SHARE;
    render_preview_with(
        eng, rec, Shown::Edit, generation, quality, crop_view, edit_rev, false, &|| false, None, drag_long_edge,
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
    drag_long_edge: f32,
) -> Result<PreviewOut, String> {
    let whole = RenderRequest::full(RenderScale::SOURCE);
    let frame = match shown {
        Shown::Edit => eng.render_size_of(Caller::Plan, rec, whole, Display),
        Shown::Developed => eng.render_size_of(Caller::Plan, rec, whole, Developed(Display)),
    }
    .map_err(|e| e.to_string())?;
    let fit_proxy_scale = RenderScale::fitting(PREVIEW_LONG_EDGE, frame);
    let scale = match quality {
        Quality::Final => fit_proxy_scale,
        Quality::Interactive => RenderScale::fitting(drag_long_edge, frame),
        Quality::Quick => RenderScale::fitting(QUICK_LONG_EDGE, frame),
    };
    let mut req = RenderRequest::full(scale).develop_at(fit_proxy_scale);
    if binned {
        req = req.binned();
    }

    let t0 = std::time::Instant::now();
    let render = preview_with(req, live, stale);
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
        frame_px: (frame.w, frame.h),
        crop_view,
        edit_rev,
        rec: Some(Arc::clone(rec)),
        open_gen: 0,
        binned,
        elapsed_ms,
        stack_ms,
        image: GpuImage::of(eng.gpu(), tex, Some(Arc::clone(rec))),
    })
}

pub(crate) fn preview_with<'a>(req: RenderRequest, dragged: Option<InstanceId>, stale: Cancel<'a>) -> Render<'a> {
    match dragged {
        Some(inst) => Render::live_preview(req, inst, stale),
        None => Render::preview(req, stale),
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
    binned: bool,
    stale: Cancel,
) -> Result<widgets::CurveHistogram, String> {
    let input = InputInItsFrame(inst.id());
    let frame = eng
        .render_size_of(Caller::Plan, rec, RenderRequest::full(RenderScale::SOURCE), input)
        .map_err(|e| e.to_string())?;
    let fit_proxy_scale = RenderScale::fitting(PREVIEW_LONG_EDGE, frame);
    let hist_scale = RenderScale::fitting(HISTOGRAM_LONG_EDGE, frame);
    let mut req = RenderRequest::full(hist_scale).develop_at(fit_proxy_scale);
    if binned {
        req = req.binned();
    }
    let (px, _) = eng.render(rec, &Render::preview(req, stale), input).map_err(render_failure)?;
    let mut weights: Option<Vec<f32>> = None;
    for level in mask_path(rec, inst) {
        let ((size, mask), _) = eng
            .render(rec, &Render::preview(req, stale), CoverageInItsFrame(stack_at(level).id()))
            .map_err(render_failure)?;
        assert_eq!(size, px.size, "a record holding a frame-changing tool inside a mask is refused, so every mask covers the frame its tools read");
        match &mut weights {
            Some(w) => w.iter_mut().zip(&mask).for_each(|(w, m)| *w *= m),
            None => weights = Some(mask),
        }
    }
    Ok(widgets::compute_curve_histogram(&px, weights.as_deref()))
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
    rec.edit(eng.registry(), |rec| disable_all_but_geometry(eng, rec, &rendered_from_the_mask_on));
    rec
}

fn disable_all_but_geometry(eng: &Engine, rec: &mut RecordEdit<'_>, entries: &[InstanceId]) {
    for &id in entries {
        if let Some(i) = rec.find_mut(id) {
            if !eng.registry().tool(&i.tool).is_some_and(|d| d.is_geometry()) {
                i.enabled = false;
            }
        } else if let Some(m) = rec.find_mask_stack_mut(id) {
            m.enabled = false;
        }
    }
}

pub(crate) fn original_zoomed_record(eng: &Engine, rec: &EditRecord) -> EditRecord {
    let mut orig = rec.clone();
    let top: Vec<InstanceId> = rec.stack().iter().map(StackEntry::id).collect();
    orig.edit(eng.registry(), |orig| disable_all_but_geometry(eng, orig, &top));
    orig
}

fn poll_bakes_then_ai_masks(s: &mut State, tx: &mut Tx) -> bool {
    let bakes_changed = crate::bakes::poll(s, tx);
    bakes_changed | ai_masks::poll(s)
}

pub(crate) fn poll(s: &mut State, clock: f64, tx: &mut Tx) -> bool {
    s.clock = clock;
    let mut changed = history::poll(s, tx);
    changed |= widgets::pointer_slider::settle_nudge(s, tx);
    if let Some(to) = s.panel_fling.step(clock, panel_view(s)) {
        tx.scroll_to_y("panel", to);
        if s.panel_fling.running() {
            tx.wake_after(Duration::ZERO);
        }
    }
    changed |= library_ui::poll(s, clock, tx);
    changed |= poll_bakes_then_ai_masks(s, tx);
    changed |= crate::ai_bench::poll(s);
    changed |= crate::tool_sources::poll(s);
    pending_guides::poll(s);
    if s.matrix_last_tap
        .as_ref()
        .is_some_and(|t| clock - t.at_secs > DOUBLE_TAP_WINDOW_SECS)
        && let Some(tap) = s.matrix_last_tap.take()
    {
        value_entry::open(s, tap.field, clock);
        changed = true;
    }
    if s.pending_chrome_toggle
        .is_some_and(|t0| clock - t0 > DOUBLE_TAP_WINDOW_SECS)
    {
        s.pending_chrome_toggle = None;
        if can_toggle_chrome(s) && !s.holding_original && !s.hold_armed {
            s.chrome_hidden = !s.chrome_hidden;
            changed = true;
        }
    }
    if let Some(anim) = s.zoom_anim {
        let aspect = s.preview_aspect();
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
    if let Some(room) = s.stage_room.get() {
        let target = StageTarget {
            chrome: chrome_target(s),
            covers: covers_target(s),
            room,
            safe: s.safe_bottom_pt.get(),
        };
        if s.stage_anim.is_some_and(|a| a.held) && s.panel_swipe.is_none() {
            release_panel(s, clock, 0.0, 0.0);
        }
        if !s.stage_anim.is_some_and(|a| a.held) && !same_target(&target, &s.stage_target) {
            s.retarget_stage(target, clock);
            changed = true;
        }
    }
    if let Some(anim) = s.stage_anim {
        if anim.done(clock) {
            s.stage_anim = None;
            s.zoom.reclamp(s.preview_aspect());
        } else if !anim.held {
            tx.wake_after(Duration::ZERO);
        }
        s.sync_zoom_live();
        changed = true;
    }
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
    if s.guide_selected.is_some()
        && s.guided_open
            .and_then(|id| s.find_instance(id))
            .is_none_or(|i| pending_guides::shown(s, i).len() != s.guide_selected_len)
    {
        s.guide_selected = None;
        s.guide_flash_until_secs = 0.0;
        changed = true;
    }
    if s.guide_flash_until_secs > 0.0 {
        if clock >= s.guide_flash_until_secs {
            s.guide_flash_until_secs = 0.0;
        } else {
            tx.wake_after(Duration::ZERO);
        }
        changed = true;
    }
    if s.has_preview && s.doc.rec().is_some() && crop_view(s) != s.shown_crop_view {
        if let Some(CropView::Crop(id)) = s.shown_crop_view {
            crop_frame::leave(s, id);
        }
        s.doc.redraw();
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
    if s.has_preview && crop_frame::keep_framed(s, tx) {
        changed = true;
    }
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
    if s.geometry_drag.is_some() && !history::gesture_live(s) && s.guide_drag.is_none() {
        s.render(Quality::Final);
        changed = true;
    }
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
                    if batch.open_gen != current_open || s.doc.rec().is_none() {
                        continue;
                    }
                    if batch.ns == tiles::TileNamespace::Original
                        && !s.holding_original
                        && !s.hold_armed
                    {
                        continue;
                    }
                    if batch.ns == tiles::TileNamespace::Edited {
                        let tag = (batch.edit_rev, batch.generation, batch.level);
                        if batch.is_coarse_pass {
                            let behind = batch.edit_rev < s.doc.drawn_version() && !s.deferred_interactive;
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
                            s.doc.drawn_version(),
                        );
                        if committed > 0 && batch.ns == tiles::TileNamespace::Edited {
                            if batch.is_visible {
                                let tag = (batch.edit_rev, batch.generation, batch.level);
                                if tag > s.last_committed_tile {
                                    s.last_committed_tile = tag;
                                }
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
                                && batch.edit_rev == s.doc.drawn_version()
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
                let current_gen = s.generation.load(Ordering::SeqCst);
                let newer_than_applied = (p.generation, p.quality) > s.applied_preview_tag;
                if p.generation == current_gen
                    && newer_than_applied
                    && s.doc.rec().is_some()
                    && p.image.size() != (0, 0)
                {
                    let same_geometry = s.has_preview
                        && p.frame_px == s.base_frame_px
                        && p.crop_view == s.base_crop_view;
                    let fit_ahead_of_tiles = s.zoom.is_zoomed()
                        && same_geometry
                        && s.displayed_edited_tile_rev()
                            .is_some_and(|disp_rev| p.edit_rev > disp_rev)
                        && !s.base_shows_other_geometry(p.rec.as_deref());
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
                        s.base_crop_view = p.crop_view;
                        s.base_rec = p.rec;
                    }
                    if p.quality == Quality::Quick && !s.rendered.is_pending() {
                        s.request_fit_render(
                            None,
                            p.generation,
                            Quality::Final,
                            p.crop_view,
                            p.edit_rev,
                            s.uses_binned_stage,
                            false,
                        );
                    }
                    if !s.rendered.is_pending() {
                        s.render_in_flight = None;
                    }
                    if p.quality == Quality::Final && p.binned && s.uses_binned_stage {
                        s.schedule_full_proxy_upgrade();
                    }
                    if p.quality == Quality::Final
                        && !s.uses_binned_stage
                        && s.has_preview
                        && !s.rendered.is_pending()
                        && s.hold_without().is_none()
                        && !s.original_fit_fresh()
                    {
                        s.schedule_original_fit();
                    }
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
            }
        }
    }
    if s.deferred_interactive && !s.rendered.is_pending() && !s.tile_worker.running_live_edit()
    {
        s.render(Quality::Interactive);
    }
    if let Some(r) = s.proxy_upgrade.take() {
        changed = true;
        match r {
            Ok(up) => {
                let current_open = s.open_gen.load(Ordering::SeqCst);
                if up.open_gen == current_open && s.doc.rec().is_some() {
                    s.uses_binned_stage = false;
                    let p = up.preview;
                    if up.edit_rev == s.doc.drawn_version()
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
                            && !s.base_shows_other_geometry(p.rec.as_deref());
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
                        if !s.holding_original
                            && s.hold_without().is_none()
                            && !s.original_fit_fresh()
                        {
                            s.schedule_original_fit();
                        }
                    } else if s.geometry_drag.is_none() {
                        s.render(Quality::Final);
                    }
                }
            }
            Err(e) => {
                if s.gpu_lost() {
                    s.engine_lost();
                } else {
                    s.uses_binned_stage = false;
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
                    && s.doc.rec().is_some()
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
    if let Some(r) = s.curve_hist_req.take() {
        let key = if s.curve_hist_req.is_pending() {
            None
        } else {
            s.curve_hist_in_flight.take()
        };
        match r {
            Ok(out) => {
                let current_open = s.open_gen.load(Ordering::SeqCst);
                if out.open_gen == current_open && s.doc.rec().is_some() {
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
            Err(_) => {
                if key.is_some() {
                    s.curve_hist_failed = key;
                }
            }
        }
    }
    if let PanelView::Tool(id) = panel_view(s)
        && !s.open_in_flight
        && let Some(eng) = s.engine.clone()
        && let Some(rec) = s.doc.rec_with_pending(eng.registry())
        && let Some(inst) = s.find_instance(id).cloned()
        && let Some(def) = eng.registry().tool(&inst.tool)
        && tool_has_curves(def)
    {
        let is_pending = s.doc.is_pending(id);
        let open_gen = s.open_gen.load(Ordering::SeqCst);
        let sig = s.open_record_prefix_sig(rec, &inst);
        let fresh = s
            .curve_histograms
            .get(&(id, is_pending))
            .is_some_and(|c| c.open_gen == open_gen && c.prefix_sig == sig);
        let key = Some(crate::state::ToolInputKey {
            open_gen,
            id,
            prefix_sig: sig,
        });
        let in_flight = s.curve_hist_in_flight == key;
        let failed = s.curve_hist_failed == key;
        if !fresh && !in_flight && !failed {
            #[cfg(test)]
            {
                s.curve_hist_requests += 1;
            }
            let rec_clone = rec.clone();
            let open_gens = s.open_gen.clone();
            let binned = s.uses_binned_stage;
            s.curve_hist_in_flight = key;
            s.curve_hist_req.request((), move |_| {
                guard(
                    move || {
                        let superseded = || open_gens.load(Ordering::SeqCst) != open_gen;
                        let hist = render_curve_histogram(&eng, &rec_clone, &inst, binned, &superseded)?;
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
        changed = true;
        if generation == s.generation.load(Ordering::SeqCst) && s.doc.rec().is_some() {
            history::gesture_settled(s);
            s.render(Quality::Final);
        }
    }
    if let Some(r) = s.exported.take() {
        changed = true;
        s.export_source = None;
        match r {
            Ok(out) => {
                let saved = format!("Exported {} to {}", out.name, out.location);
                match out.warning {
                    Some(w) => s.show_toast(format!("{saved}. {w}"), ToastKind::Error),
                    None => s.show_toast(saved, ToastKind::Info),
                }
            }
            Err(e) => {
                if s.gpu_lost() {
                    s.engine_lost();
                } else if s.engine.is_some() {
                    s.show_toast(format!("Export failed: {e}"), ToastKind::Error);
                }
            }
        }
    }
    if zoom_refresh && !s.rendered.is_pending() && !s.tile_worker.is_busy() {
        s.schedule_tiles(tiles::TileNamespace::Edited, Quality::Final);
        changed = true;
    }
    changed |= eyedropper::poll(s, tx);
    changed | masks::poll(s, tx)
}

pub(crate) fn heal_fit_base(s: &mut State) -> bool {
    if !s.has_preview
        || s.doc.rec().is_none()
        || s.engine.is_none()
        || s.rendered.is_pending()
        || s.holding_original
        || s.fit_heal_rev == Some((s.doc.drawn_version(), crop_view(s)))
        || crop_view(s) != s.shown_crop_view
        || s.base_crop_view == crop_view(s)
    {
        return false;
    }
    s.fit_heal_rev = Some((s.doc.drawn_version(), crop_view(s)));
    s.render_fit(Quality::Final);
    true
}

fn only_geometry_differs(eng: &Engine, a: &EditRecord, b: &EditRecord) -> Option<InstanceId> {
    if a.source() != b.source()
        || a.raw() != b.raw()
        || a.working() != b.working()
        || a.output() != b.output()
        || a.stack().len() != b.stack().len()
    {
        return None;
    }
    let mut diff = a.stack().iter().zip(b.stack()).filter(|(x, y)| x != y);
    let (StackEntry::Tool(x), StackEntry::Tool(y)) = diff.next()? else {
        return None;
    };
    let same_but_params = x.with_params(y.params.clone());
    (diff.next().is_none()
        && same_but_params == *y
        && eng.registry().tool(&y.tool)?.is_geometry())
    .then_some(y.id())
}

#[cfg(test)]
mod quality_and_constants_tests {
    use super::*;

    #[test]
    fn quality_orders_quick_below_interactive_below_final_so_a_lower_answer_never_replaces_a_higher() {
        assert!(Quality::Quick < Quality::Interactive);
        assert!(Quality::Interactive < Quality::Final);
    }

    #[test]
    fn drag_level_drop_is_the_whole_number_of_sqrt2_levels_nearest_the_drag_screen_share() {
        let levels = (1.0 / DRAG_SCREEN_SHARE).log(std::f32::consts::SQRT_2);
        assert_eq!(DRAG_LEVEL_DROP, levels.round() as u8);
    }

    #[test]
    fn panic_text_reads_str_and_string_payloads() {
        let caught = |f: fn()| panic_text(std::panic::catch_unwind(f).unwrap_err());
        assert_eq!(caught(|| panic!("plain")), "plain");
        assert_eq!(caught(|| panic!("formatted {}", 1)), "formatted 1");
    }
}
