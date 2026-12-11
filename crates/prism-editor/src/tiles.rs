use prism_core::render::Display;
use prism_core::Engine;
use prism_core::edit::EditRecord;
use prism_core::engine::RenderRequest;
use prism_core::geom::{Pt, Rect};
use rune::Waker;
use std::collections::{HashMap, HashSet, VecDeque};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex};

use crate::gpu_image::GpuImage;
use crate::{CropView, PREVIEW_LONG_EDGE, Quality, guard};

pub(crate) const TILE_PX: u32 = 256;

#[cfg(target_os = "android")]
pub(crate) const DEFAULT_CACHE_BUDGET_BYTES: usize = 64 * 1024 * 1024;
#[cfg(not(target_os = "android"))]
pub(crate) const DEFAULT_CACHE_BUDGET_BYTES: usize = 96 * 1024 * 1024;

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub(crate) enum TileNamespace {
    Edited,
    Original,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub(crate) struct TileKey {
    pub ns: TileNamespace,
    pub edit_rev: u64,
    pub crop_view: Option<CropView>,
    pub level: u8,
    pub tx: u32,
    pub ty: u32,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub(crate) struct TileSlot {
    pub ns: TileNamespace,
    pub crop_view: Option<CropView>,
    pub frame_px: (u32, u32),
    pub level: u8,
    pub tx: u32,
    pub ty: u32,
}

pub(crate) struct CachedTile {
    pub edit_rev: u64,
    pub pixels: GpuImage,
    pub uv: [f32; 4],
    pub frame_px: (u32, u32),
    pub px_rect: [u32; 4],
    pub bytes: usize,
    pub last_used: u64,
    pub fades_in_over_fit: bool,
}

pub(crate) struct StagedTile {
    pub edit_rev: u64,
    pub image: GpuImage,
    pub uv: [f32; 4],
    pub px_rect: [u32; 4],
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub(crate) struct Pyramid {
    pub frame_px: (u32, u32),
    pub fit_scale: f32,
    pub max_level: u8,
}

const SCALE_STEP_PER_LEVEL: f32 = std::f32::consts::SQRT_2;

fn scale_over_level0(level: u8) -> f32 {
    SCALE_STEP_PER_LEVEL.powi(level as i32)
}

impl Pyramid {
    pub(crate) fn new(frame_px: (u32, u32)) -> Self {
        let long = frame_px.0.max(frame_px.1).max(1) as f32;
        let fit_scale = (PREVIEW_LONG_EDGE / long).min(1.0);
        let mut max_level: u8 = 0;
        while max_level < 16 && fit_scale * scale_over_level0(max_level) < 1.0 - 1e-4 {
            max_level += 1;
        }
        Self {
            frame_px,
            fit_scale,
            max_level,
        }
    }

    pub(crate) fn level_scale(&self, level: u8) -> f32 {
        let lvl = level.min(self.max_level);
        if lvl == self.max_level && self.fit_scale * scale_over_level0(lvl) >= 1.0 - 1e-4 {
            1.0
        } else {
            (self.fit_scale * scale_over_level0(lvl)).min(1.0)
        }
    }

    pub(crate) fn coarse_level(level: u8) -> u8 {
        level.saturating_sub(2)
    }

    pub(crate) fn proxy_scale_for(&self, level: u8) -> f32 {
        if level == 0 && self.fit_scale < 1.0 {
            self.fit_scale
        } else {
            1.0
        }
    }

    pub(crate) fn target_level(&self, displayed_width_px: f32) -> u8 {
        let screen_scale = (displayed_width_px / self.frame_px.0.max(1) as f32).min(1.0);
        for lvl in 0..=self.max_level {
            if self.level_scale(lvl) >= screen_scale - 1e-4 {
                return lvl;
            }
        }
        self.max_level
    }

    pub(crate) fn level_dims(&self, level: u8) -> (u32, u32) {
        let s = self.level_scale(level);
        (
            ((self.frame_px.0 as f32 * s).round() as u32).max(1),
            ((self.frame_px.1 as f32 * s).round() as u32).max(1),
        )
    }

    pub(crate) fn grid_dims(&self, level: u8) -> (u32, u32) {
        let (lw, lh) = self.level_dims(level);
        (lw.div_ceil(TILE_PX), lh.div_ceil(TILE_PX))
    }

    pub(crate) fn tile_px_rect(&self, level: u8, tx: u32, ty: u32) -> Option<[u32; 4]> {
        let (lw, lh) = self.level_dims(level);
        let x0 = tx.checked_mul(TILE_PX)?;
        let y0 = ty.checked_mul(TILE_PX)?;
        if x0 >= lw || y0 >= lh {
            return None;
        }
        let x1 = x0.saturating_add(TILE_PX).min(lw);
        let y1 = y0.saturating_add(TILE_PX).min(lh);
        Some([x0, y0, x1 - x0, y1 - y0])
    }

    pub(crate) fn tile_uv(&self, level: u8, tx: u32, ty: u32) -> Option<[f32; 4]> {
        let (lw, lh) = self.level_dims(level);
        let [x0, y0, w, h] = self.tile_px_rect(level, tx, ty)?;
        Some([
            x0 as f32 / lw as f32,
            y0 as f32 / lh as f32,
            (x0 + w) as f32 / lw as f32,
            (y0 + h) as f32 / lh as f32,
        ])
    }

    #[cfg(test)]
    pub(crate) fn tile_roi(&self, level: u8, tx: u32, ty: u32, source_long: f32) -> Option<Rect> {
        let [x0, y0, w, h] = self.tile_px_rect(level, tx, ty)?;
        let inv = 1.0 / (source_long.max(1.0) * self.level_scale(level));
        Some(Rect::new(
            Pt::new(x0 as f32 * inv, y0 as f32 * inv),
            Pt::new((x0 + w) as f32 * inv, (y0 + h) as f32 * inv),
        ))
    }

    pub(crate) fn visible_tile_range(
        &self,
        level: u8,
        visible_uv: [f32; 4],
    ) -> (u32, u32, u32, u32) {
        let (lw, lh) = self.level_dims(level);
        let (gx, gy) = self.grid_dims(level);
        let px0 = ((visible_uv[0].clamp(0.0, 1.0) * lw as f32).floor() as u32).min(lw - 1);
        let py0 = ((visible_uv[1].clamp(0.0, 1.0) * lh as f32).floor() as u32).min(lh - 1);
        let px1 = ((visible_uv[2].clamp(0.0, 1.0) * lw as f32).ceil() as u32)
            .max(px0 + 1)
            .min(lw);
        let py1 = ((visible_uv[3].clamp(0.0, 1.0) * lh as f32).ceil() as u32)
            .max(py0 + 1)
            .min(lh);
        let tx0 = (px0 / TILE_PX).min(gx - 1);
        let ty0 = (py0 / TILE_PX).min(gy - 1);
        let tx1 = ((px1 - 1) / TILE_PX).min(gx - 1);
        let ty1 = ((py1 - 1) / TILE_PX).min(gy - 1);
        (tx0, tx1, ty0, ty1)
    }

    #[cfg(test)]
    pub(crate) fn prioritized_tiles(
        &self,
        level: u8,
        visible_uv: [f32; 4],
        margin_ring: u32,
    ) -> Vec<(u32, u32, bool)> {
        let (gx, gy) = self.grid_dims(level);
        let (tx0, tx1, ty0, ty1) = self.visible_tile_range(level, visible_uv);
        let cx = (tx0 as f32 + tx1 as f32) * 0.5;
        let cy = (ty0 as f32 + ty1 as f32) * 0.5;
        let dist2 = |tx: u32, ty: u32| -> u64 {
            let dx = tx as f32 - cx;
            let dy = ty as f32 - cy;
            ((dx * dx + dy * dy) * 1024.0) as u64
        };

        let mut visible = Vec::new();
        for ty in ty0..=ty1 {
            for tx in tx0..=tx1 {
                visible.push((tx, ty));
            }
        }
        visible.sort_by_key(|&(tx, ty)| (dist2(tx, ty), ty, tx));

        let mut out: Vec<(u32, u32, bool)> =
            visible.into_iter().map(|(tx, ty)| (tx, ty, true)).collect();

        if margin_ring > 0 {
            let mx0 = tx0.saturating_sub(margin_ring);
            let my0 = ty0.saturating_sub(margin_ring);
            let mx1 = tx1.saturating_add(margin_ring).min(gx - 1);
            let my1 = ty1.saturating_add(margin_ring).min(gy - 1);
            let mut margin = Vec::new();
            for ty in my0..=my1 {
                for tx in mx0..=mx1 {
                    if tx >= tx0 && tx <= tx1 && ty >= ty0 && ty <= ty1 {
                        continue;
                    }
                    margin.push((tx, ty));
                }
            }
            margin.sort_by_key(|&(tx, ty)| (dist2(tx, ty), ty, tx));
            out.extend(margin.into_iter().map(|(tx, ty)| (tx, ty, false)));
        }
        out
    }

    pub(crate) fn display_scale(&self, level: u8, displayed_width_px: f32) -> f32 {
        let (lw, _) = self.level_dims(level);
        displayed_width_px / lw.max(1) as f32
    }
}

pub(crate) struct TileCache {
    entries: HashMap<TileSlot, CachedTile>,
    staged: HashMap<TileSlot, StagedTile>,
    total_bytes: usize,
    budget_bytes: usize,
    clock: u64,
}

impl Default for TileCache {
    fn default() -> Self {
        Self::with_budget(DEFAULT_CACHE_BUDGET_BYTES)
    }
}

impl TileCache {
    pub(crate) fn with_budget(budget_bytes: usize) -> Self {
        Self {
            entries: HashMap::new(),
            staged: HashMap::new(),
            total_bytes: 0,
            budget_bytes: budget_bytes.max(TILE_PX as usize * TILE_PX as usize * 4),
            clock: 0,
        }
    }

    #[cfg(test)]
    pub(crate) fn set_budget(&mut self, budget_bytes: usize) {
        self.budget_bytes = budget_bytes.max(1);
        self.evict_to_budget(&HashSet::new(), None, (0, 0), 0);
    }

    #[cfg(test)]
    pub(crate) fn total_bytes(&self) -> usize {
        self.total_bytes
    }

    #[cfg(test)]
    pub(crate) fn budget_bytes(&self) -> usize {
        self.budget_bytes
    }

    #[cfg(test)]
    pub(crate) fn len(&self) -> usize {
        self.entries.len()
    }

    #[cfg(test)]
    pub(crate) fn iter(&self) -> impl Iterator<Item = (&TileSlot, &CachedTile)> {
        self.entries.iter()
    }

    pub(crate) fn clear(&mut self) {
        self.entries.clear();
        self.staged.clear();
        self.total_bytes = 0;
    }

    pub(crate) fn clear_namespace(&mut self, ns: TileNamespace) {
        self.entries.retain(|slot, tile| {
            if slot.ns == ns {
                self.total_bytes = self.total_bytes.saturating_sub(tile.bytes);
                false
            } else {
                true
            }
        });
        self.staged.retain(|slot, _| slot.ns != ns);
    }

    pub(crate) fn get(&self, slot: &TileSlot) -> Option<&CachedTile> {
        self.entries.get(slot)
    }

    pub(crate) fn tiles(&self) -> impl Iterator<Item = &CachedTile> {
        self.entries.values()
    }

    pub(crate) fn has_fresh(&self, slot: &TileSlot, edit_rev: u64) -> bool {
        self.entries
            .get(slot)
            .is_some_and(|t| t.edit_rev == edit_rev && t.pixels.size() != (0, 0))
    }

    pub(crate) fn has_staged_or_committed(&self, slot: &TileSlot, edit_rev: u64) -> bool {
        self.has_fresh(slot, edit_rev)
            || self
                .staged
                .get(slot)
                .is_some_and(|t| t.edit_rev == edit_rev && t.image.size() != (0, 0))
    }

    pub(crate) fn visible_set_ready(&self, visible: &[TileSlot], edit_rev: u64) -> bool {
        !visible.is_empty()
            && visible
                .iter()
                .all(|slot| self.has_staged_or_committed(slot, edit_rev))
    }

    pub(crate) fn stage(&mut self, slot: TileSlot, tile: StagedTile) {
        if tile.image.size() == (0, 0) {
            return;
        }
        if self
            .entries
            .get(&slot)
            .is_some_and(|e| e.edit_rev >= tile.edit_rev && e.pixels.size() != (0, 0))
        {
            return;
        }
        if self
            .staged
            .get(&slot)
            .is_some_and(|s| s.edit_rev > tile.edit_rev)
        {
            return;
        }
        self.staged.insert(slot, tile);
    }

    #[allow(clippy::too_many_arguments)]
    pub(crate) fn commit_level_rev(
        &mut self,
        ns: TileNamespace,
        crop_view: Option<CropView>,
        frame_px: (u32, u32),
        level: u8,
        edit_rev: u64,
        protected: &HashSet<TileSlot>,
        active_crop_view: Option<CropView>,
        active_frame_px: (u32, u32),
        active_edit_rev: u64,
    ) -> usize {
        let ready_slots: Vec<TileSlot> = self
            .staged
            .iter()
            .filter_map(|(slot, tile)| {
                (slot.ns == ns
                    && slot.crop_view == crop_view
                    && slot.frame_px == frame_px
                    && slot.level == level
                    && tile.edit_rev == edit_rev)
                    .then_some(*slot)
            })
            .collect();
        let mut committed = 0usize;
        for slot in ready_slots {
            if let Some(tile) = self.staged.remove(&slot) {
                self.insert_entry(slot, tile.edit_rev, tile.image, tile.uv, tile.px_rect);
                committed += 1;
            }
        }
        self.staged.retain(|slot, tile| {
            !(slot.ns == ns
                && slot.crop_view == crop_view
                && slot.frame_px == frame_px
                && slot.level == level
                && tile.edit_rev < edit_rev)
        });
        if committed > 0 {
            self.evict_to_budget(
                protected,
                active_crop_view,
                active_frame_px,
                active_edit_rev,
            );
        }
        committed
    }

    pub(crate) fn purge_older_edited_revs(
        &mut self,
        crop_view: Option<CropView>,
        frame_px: (u32, u32),
        min_rev: u64,
    ) {
        self.entries.retain(|slot, tile| {
            if slot.ns == TileNamespace::Edited
                && slot.crop_view == crop_view
                && slot.frame_px == frame_px
                && tile.edit_rev < min_rev
            {
                self.total_bytes = self.total_bytes.saturating_sub(tile.bytes);
                false
            } else {
                true
            }
        });
    }

    pub(crate) fn touch(&mut self, slot: &TileSlot) {
        self.clock = self.clock.wrapping_add(1);
        let now = self.clock;
        if let Some(t) = self.entries.get_mut(slot) {
            t.last_used = now;
        }
    }

    fn insert_entry(
        &mut self,
        slot: TileSlot,
        edit_rev: u64,
        image: GpuImage,
        uv: [f32; 4],
        px_rect: [u32; 4],
    ) {
        let (w, h) = image.size();
        if w == 0 || h == 0 {
            return;
        }
        let bytes = w as usize * h as usize * 4;
        self.clock = self.clock.wrapping_add(1);
        let now = self.clock;
        if let Some(existing) = self.entries.get_mut(&slot) {
            if edit_rev < existing.edit_rev {
                return;
            }
            self.total_bytes = self
                .total_bytes
                .saturating_sub(existing.bytes)
                .saturating_add(bytes);
            existing.pixels = image;
            existing.edit_rev = edit_rev;
            existing.uv = uv;
            existing.frame_px = slot.frame_px;
            existing.px_rect = px_rect;
            existing.bytes = bytes;
            existing.last_used = now;
            existing.fades_in_over_fit = false;
        } else {
            let pixels = image;
            let overlaps = |a: [f32; 4], b: [f32; 4]| {
                a[0] < b[2] && b[0] < a[2] && a[1] < b[3] && b[1] < a[3]
            };
            let fades_in_over_fit = slot.ns == TileNamespace::Edited
                && !self.entries.iter().any(|(k, t)| {
                    k.ns == slot.ns
                        && k.crop_view == slot.crop_view
                        && k.frame_px == slot.frame_px
                        && overlaps(t.uv, uv)
                });
            self.total_bytes = self.total_bytes.saturating_add(bytes);
            self.entries.insert(
                slot,
                CachedTile {
                    edit_rev,
                    pixels,
                    uv,
                    frame_px: slot.frame_px,
                    px_rect,
                    bytes,
                    last_used: now,
                    fades_in_over_fit,
                },
            );
        }
    }

    #[allow(clippy::too_many_arguments)]
    pub(crate) fn insert(
        &mut self,
        slot: TileSlot,
        edit_rev: u64,
        image: GpuImage,
        uv: [f32; 4],
        px_rect: [u32; 4],
        protected: &HashSet<TileSlot>,
        active_crop_view: Option<CropView>,
        active_frame_px: (u32, u32),
        active_edit_rev: u64,
    ) {
        self.insert_entry(slot, edit_rev, image, uv, px_rect);
        self.evict_to_budget(
            protected,
            active_crop_view,
            active_frame_px,
            active_edit_rev,
        );
    }

    fn evict_to_budget(
        &mut self,
        protected: &HashSet<TileSlot>,
        active_crop_view: Option<CropView>,
        active_frame_px: (u32, u32),
        active_edit_rev: u64,
    ) {
        while self.total_bytes > self.budget_bytes && self.entries.len() > 1 {
            let victim = self
                .entries
                .iter()
                .min_by_key(|&(slot, tile)| {
                    let is_protected = protected.contains(slot);
                    let is_current = slot.crop_view == active_crop_view
                        && slot.frame_px == active_frame_px
                        && tile.edit_rev == active_edit_rev;
                    let tier = if is_protected {
                        EvictionTier::Protected
                    } else if is_current {
                        EvictionTier::CurrentUnprotected
                    } else {
                        EvictionTier::StaleUnprotected
                    };
                    (tier, tile.last_used)
                })
                .map(|(k, _)| *k);
            let Some(victim) = victim else { break };
            if let Some(removed) = self.entries.remove(&victim) {
                self.total_bytes = self.total_bytes.saturating_sub(removed.bytes);
            }
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
enum EvictionTier {
    StaleUnprotected,
    CurrentUnprotected,
    Protected,
}

#[cfg(test)]
#[allow(dead_code)]
pub(crate) struct TileJob {
    pub eng: Arc<Engine>,
    pub key: TileKey,
    pub frame_px: (u32, u32),
    pub scale: f32,
    pub proxy_scale: f32,
    pub px_rect: [u32; 4],
    pub uv: [f32; 4],
    pub rec: Arc<EditRecord>,
    pub open_gen: u64,
    pub is_visible: bool,
    pub quality: Quality,
}

pub(crate) struct TileBatchJob {
    pub eng: Arc<Engine>,
    pub ns: TileNamespace,
    pub edit_rev: u64,
    pub generation: u64,
    pub crop_view: Option<CropView>,
    pub frame_px: (u32, u32),
    pub level: u8,
    pub tx0: u32,
    pub tx1: u32,
    pub ty0: u32,
    pub ty1: u32,
    pub scale: f32,
    pub proxy_scale: f32,
    pub binned: bool,
    pub rec: Arc<EditRecord>,
    pub open_gen: u64,
    pub is_visible: bool,
    pub is_coarse_pass: bool,
    pub quality: Quality,
    pub live: Option<prism_core::edit::InstanceId>,
}

type JobKey = (TileNamespace, u64, Option<CropView>, (u32, u32), u8, [u32; 4], u64);

impl TileBatchJob {
    fn key(&self) -> JobKey {
        (
            self.ns,
            self.edit_rev,
            self.crop_view,
            self.frame_px,
            self.level,
            [self.tx0, self.tx1, self.ty0, self.ty1],
            self.open_gen,
        )
    }
}

pub(crate) struct TileResult {
    pub key: TileKey,
    pub frame_px: (u32, u32),
    pub px_rect: [u32; 4],
    pub uv: [f32; 4],
    pub image: GpuImage,
}

pub(crate) struct TileBatchResult {
    pub ns: TileNamespace,
    pub edit_rev: u64,
    pub generation: u64,
    pub crop_view: Option<CropView>,
    pub frame_px: (u32, u32),
    pub level: u8,
    pub open_gen: u64,
    pub quality: Quality,
    pub is_visible: bool,
    pub is_coarse_pass: bool,
    pub elapsed_ms: u64,
    pub tiles: Vec<TileResult>,
}

struct TileQueueInner {
    epochs: [u64; 2],
    pending: VecDeque<TileBatchJob>,
    completed: Vec<Result<TileBatchResult, String>>,
    running: bool,
    running_visible_ns: Option<TileNamespace>,
    running_job: Option<JobKey>,
    running_kept: bool,
    running_live: bool,
    waker: Option<Waker>,
    closed: bool,
    #[cfg(test)]
    jobs_submitted: u64,
    #[cfg(test)]
    engine_calls: u64,
    #[cfg(test)]
    visible_engine_calls: u64,
    #[cfg(test)]
    max_level_submitted: Option<u8>,
}

impl TileQueueInner {
    fn ns_idx(ns: TileNamespace) -> usize {
        match ns {
            TileNamespace::Edited => 0,
            TileNamespace::Original => 1,
        }
    }

    fn epoch_for(&self, ns: TileNamespace) -> u64 {
        self.epochs[Self::ns_idx(ns)]
    }

    fn bump_epoch(&mut self, ns: TileNamespace) {
        let i = Self::ns_idx(ns);
        self.epochs[i] = self.epochs[i].wrapping_add(1);
    }

    fn bump_all_epochs(&mut self) {
        self.epochs[0] = self.epochs[0].wrapping_add(1);
        self.epochs[1] = self.epochs[1].wrapping_add(1);
    }
}

pub(crate) struct TileWorker {
    inner: Arc<Mutex<TileQueueInner>>,
}

impl Default for TileWorker {
    fn default() -> Self {
        Self {
            inner: Arc::new(Mutex::new(TileQueueInner {
                epochs: [0, 0],
                pending: VecDeque::new(),
                completed: Vec::new(),
                running: false,
                running_visible_ns: None,
                running_job: None,
                running_kept: false,
                running_live: false,
                waker: None,
                closed: false,
                #[cfg(test)]
                jobs_submitted: 0,
                #[cfg(test)]
                engine_calls: 0,
                #[cfg(test)]
                visible_engine_calls: 0,
                #[cfg(test)]
                max_level_submitted: None,
            })),
        }
    }
}

impl Drop for TileWorker {
    fn drop(&mut self) {
        let mut g = self.inner.lock().unwrap_or_else(|p| p.into_inner());
        g.closed = true;
        g.bump_all_epochs();
        g.pending.clear();
        g.completed.clear();
        g.running_kept = false;
    }
}

impl TileWorker {
    pub(crate) fn set_waker(&self, waker: Waker) {
        let mut g = self.inner.lock().unwrap_or_else(|p| p.into_inner());
        g.waker = Some(waker);
    }

    pub(crate) fn set_jobs(
        &self,
        mut jobs: Vec<TileBatchJob>,
        render_lock: Arc<Mutex<()>>,
        open_gens: Arc<AtomicU64>,
    ) {
        let spawn = {
            let mut g = self.inner.lock().unwrap_or_else(|p| p.into_inner());
            g.bump_all_epochs();
            g.pending.clear();
            let running = g.running_job;
            let before = jobs.len();
            jobs.retain(|j| Some(j.key()) != running);
            g.running_kept = jobs.len() < before;
            #[cfg(test)]
            {
                g.jobs_submitted = g.jobs_submitted.saturating_add(jobs.len() as u64);
                for j in &jobs {
                    g.max_level_submitted =
                        Some(g.max_level_submitted.map_or(j.level, |m| m.max(j.level)));
                }
            }
            g.pending.extend(jobs);
            if !g.pending.is_empty() && !g.running && !g.closed {
                g.running = true;
                true
            } else {
                false
            }
        };
        if spawn {
            let inner = self.inner.clone();
            std::thread::spawn(move || {
                run_tile_worker(inner, render_lock, open_gens);
            });
        }
    }

    pub(crate) fn cancel(&self) {
        let mut g = self.inner.lock().unwrap_or_else(|p| p.into_inner());
        g.bump_all_epochs();
        g.pending.clear();
        g.completed.clear();
    }

    pub(crate) fn cancel_namespace(&self, ns: TileNamespace) {
        let mut g = self.inner.lock().unwrap_or_else(|p| p.into_inner());
        g.bump_epoch(ns);
        g.running_kept = false;
        g.pending.retain(|j| j.ns != ns);
        g.completed
            .retain(|r| !matches!(r, Ok(res) if res.ns == ns));
    }

    pub(crate) fn drain_completed(&self) -> Vec<Result<TileBatchResult, String>> {
        let mut g = self.inner.lock().unwrap_or_else(|p| p.into_inner());
        std::mem::take(&mut g.completed)
    }

    pub(crate) fn is_busy(&self) -> bool {
        let g = self.inner.lock().unwrap_or_else(|p| p.into_inner());
        g.running || !g.pending.is_empty() || !g.completed.is_empty()
    }

    pub(crate) fn running_live_edit(&self) -> bool {
        self.inner.lock().unwrap_or_else(|p| p.into_inner()).running_live
    }

    pub(crate) fn has_visible_pending_for(&self, ns: TileNamespace) -> bool {
        let g = self.inner.lock().unwrap_or_else(|p| p.into_inner());
        g.running_visible_ns == Some(ns) || g.pending.iter().any(|j| j.is_visible && j.ns == ns)
    }

    #[cfg(test)]
    pub(crate) fn jobs_submitted(&self) -> u64 {
        let g = self.inner.lock().unwrap_or_else(|p| p.into_inner());
        g.jobs_submitted
    }

    #[cfg(test)]
    pub(crate) fn engine_calls(&self) -> u64 {
        let g = self.inner.lock().unwrap_or_else(|p| p.into_inner());
        g.engine_calls
    }

    #[cfg(test)]
    pub(crate) fn visible_engine_calls(&self) -> u64 {
        let g = self.inner.lock().unwrap_or_else(|p| p.into_inner());
        g.visible_engine_calls
    }

    #[cfg(test)]
    pub(crate) fn max_level_submitted(&self) -> Option<u8> {
        let g = self.inner.lock().unwrap_or_else(|p| p.into_inner());
        g.max_level_submitted
    }
}

fn run_tile_worker(
    inner: Arc<Mutex<TileQueueInner>>,
    render_lock: Arc<Mutex<()>>,
    open_gens: Arc<AtomicU64>,
) {
    loop {
        let (job, epoch) = {
            let mut g = inner.lock().unwrap_or_else(|p| p.into_inner());
            if g.closed {
                g.running = false;
                g.running_visible_ns = None;
                g.running_job = None;
                g.running_live = false;
                return;
            }
            let Some(job) = g.pending.pop_front() else {
                g.running = false;
                g.running_visible_ns = None;
                g.running_job = None;
                g.running_live = false;
                return;
            };
            g.running_visible_ns = job.is_visible.then_some(job.ns);
            g.running_job = Some(job.key());
            g.running_kept = false;
            g.running_live = job.is_visible
                && job.ns == TileNamespace::Edited
                && job.quality <= Quality::Interactive;
            let epoch = g.epoch_for(job.ns);
            (job, epoch)
        };

        if open_gens.load(Ordering::SeqCst) != job.open_gen {
            inner.lock().unwrap_or_else(|p| p.into_inner()).running_job = None;
            continue;
        }

        let job_ns = job.ns;
        let job_is_visible = job.is_visible;
        let res = guard(
            || {
                let _held = render_lock.lock().unwrap_or_else(|p| p.into_inner());
                if open_gens.load(Ordering::SeqCst) != job.open_gen {
                    return Ok(None);
                }
                {
                    let g = inner.lock().unwrap_or_else(|p| p.into_inner());
                    if g.closed || (g.epoch_for(job_ns) != epoch && !g.running_kept) {
                        return Ok(None);
                    }
                }
                let stale = || {
                    let g = inner.lock().unwrap_or_else(|p| p.into_inner());
                    g.closed || (g.epoch_for(job_ns) != epoch && !g.running_kept)
                };
                let Some(out) = render_tile_batch_unless(&job.eng, &job, &stale)? else {
                    return Ok(None);
                };
                #[cfg(test)]
                {
                    let mut g = inner.lock().unwrap_or_else(|p| p.into_inner());
                    g.engine_calls = g.engine_calls.saturating_add(1);
                    if job_is_visible {
                        g.visible_engine_calls = g.visible_engine_calls.saturating_add(1);
                    }
                }
                let _ = job_is_visible;
                Ok(Some(out))
            },
            |panic| panic,
        );

        let (wake, done) = {
            let mut g = inner.lock().unwrap_or_else(|p| p.into_inner());
            g.running_visible_ns = None;
            let kept = std::mem::take(&mut g.running_kept);
            g.running_job = None;
            g.running_live = false;
            if g.closed {
                g.running = false;
                return;
            }
            let done = g.pending.is_empty();
            if done {
                g.running = false;
            }
            let stale = g.epoch_for(job_ns) != epoch && !kept;
            let w = match res {
                Ok(Some(batch)) if !stale => {
                    g.completed.push(Ok(batch));
                    g.waker.clone()
                }
                Ok(_) => done.then(|| g.waker.clone()).flatten(),
                Err(e) if !stale => {
                    g.completed.push(Err(e));
                    g.waker.clone()
                }
                Err(_) => done.then(|| g.waker.clone()).flatten(),
            };
            (w, done)
        };
        if let Some(w) = wake {
            w();
        }
        if done {
            return;
        }
    }
}

pub(crate) fn render_tile_batch(
    eng: &Engine,
    job: &TileBatchJob,
) -> Result<TileBatchResult, String> {
    render_tile_batch_unless(eng, job, &|| false)?
        .ok_or_else(|| "tile batch: abandoned".to_string())
}

pub(crate) fn render_tile_batch_unless(
    eng: &Engine,
    job: &TileBatchJob,
    stale: &(dyn Fn() -> bool + Sync),
) -> Result<Option<TileBatchResult>, String> {
    let pyramid = Pyramid::new(job.frame_px);
    let r0 = pyramid
        .tile_px_rect(job.level, job.tx0, job.ty0)
        .ok_or_else(|| "tile batch: start tile out of bounds".to_string())?;
    let r1 = pyramid
        .tile_px_rect(job.level, job.tx1, job.ty1)
        .ok_or_else(|| "tile batch: end tile out of bounds".to_string())?;
    let ux0 = r0[0];
    let uy0 = r0[1];
    let ux1 = r1[0] + r1[2];
    let uy1 = r1[1] + r1[3];

    let source = eng.source_size(&job.rec).map_err(|e| e.to_string())?;
    let long = source.long_edge().max(1) as f32;
    let inv = 1.0 / (long * job.scale);
    let roi = Rect::new(
        Pt::new(ux0 as f32 * inv, uy0 as f32 * inv),
        Pt::new(ux1 as f32 * inv, uy1 as f32 * inv),
    );
    let req = RenderRequest {
        roi: Some(roi),
        scale: job.scale,
        proxy_scale: Some(job.proxy_scale),
        binned: job.binned,
    };
    let t0 = std::time::Instant::now();
    let (tex, _) = match eng.render(&job.rec, &crate::render::preview_with(req, job.live).cancel_when(stale), Display) {
        Ok(r) => r,
        Err(prism_core::engine::EngineError::Abandoned) => return Ok(None),
        Err(e) => return Err(e.to_string()),
    };
    let elapsed_ms = t0.elapsed().as_millis() as u64;
    let expected_w = ux1 - ux0;
    let expected_h = uy1 - uy0;
    if tex.width() != expected_w || tex.height() != expected_h {
        return Err(format!(
            "tile batch: size mismatch (got {}x{}, expected {}x{})",
            tex.width(),
            tex.height(),
            expected_w,
            expected_h
        ));
    }
    let placed = (job.ns == TileNamespace::Edited).then(|| job.rec.clone());
    let batch = GpuImage::of(eng.gpu(), tex, placed.clone());

    let cols = (job.tx1 - job.tx0 + 1) as usize;
    let rows = (job.ty1 - job.ty0 + 1) as usize;
    let mut tiles = Vec::with_capacity(cols * rows);
    for ty in job.ty0..=job.ty1 {
        for tx in job.tx0..=job.tx1 {
            let Some(px_rect) = pyramid.tile_px_rect(job.level, tx, ty) else {
                continue;
            };
            let Some(uv) = pyramid.tile_uv(job.level, tx, ty) else {
                continue;
            };
            let image = if cols == 1 && rows == 1 {
                batch.clone()
            } else {
                let [px_x, px_y, tw, th] = px_rect;
                let (ox, oy) = (px_x - ux0, px_y - uy0);
                batch.crop([ox, oy, ox + tw, oy + th], placed.clone())
            };
            tiles.push(TileResult {
                key: TileKey {
                    ns: job.ns,
                    edit_rev: job.edit_rev,
                    crop_view: job.crop_view,
                    level: job.level,
                    tx,
                    ty,
                },
                frame_px: job.frame_px,
                px_rect,
                uv,
                image,
            });
        }
    }

    Ok(Some(TileBatchResult {
        ns: job.ns,
        edit_rev: job.edit_rev,
        generation: job.generation,
        crop_view: job.crop_view,
        frame_px: job.frame_px,
        level: job.level,
        open_gen: job.open_gen,
        quality: job.quality,
        is_visible: job.is_visible,
        is_coarse_pass: job.is_coarse_pass,
        elapsed_ms,
        tiles,
    }))
}

#[cfg(test)]
pub(crate) fn render_tile(eng: &Engine, job: &TileJob) -> Result<TileResult, String> {
    let source = eng.source_size(&job.rec).map_err(|e| e.to_string())?;
    let long = source.long_edge().max(1) as f32;
    let [x0, y0, w, h] = job.px_rect;
    let inv = 1.0 / (long * job.scale);
    let roi = Rect::new(
        Pt::new(x0 as f32 * inv, y0 as f32 * inv),
        Pt::new((x0 + w) as f32 * inv, (y0 + h) as f32 * inv),
    );
    let req = RenderRequest {
        roi: Some(roi),
        scale: job.scale,
        proxy_scale: Some(job.proxy_scale),
        binned: false,
    };
    let (tex, _) = eng
        .render(&job.rec, &prism_core::render::Render::preview(req), Display)
        .map_err(|e| e.to_string())?;
    Ok(TileResult {
        key: job.key,
        frame_px: job.frame_px,
        px_rect: job.px_rect,
        uv: job.uv,
        image: GpuImage::of(
            eng.gpu(),
            tex,
            (job.key.ns == TileNamespace::Edited).then(|| job.rec.clone()),
        ),
    })
}
