//! Tiled zoom pyramid: discrete power-of-two levels, fixed integer tile grid per level,
//! uniform develop path per level, LRU byte-budget cache, and prioritized background tile worker.

use prism_core::edit::{EditRecord, InstanceId};
use prism_core::engine::{RenderRequest, RenderedPixels};
use prism_core::geom::{Pt, Rect};
use prism_core::Engine;
use rune::{Color, Pixels, Shape, Waker};
use std::collections::{HashMap, HashSet, VecDeque};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex};

use crate::{PREVIEW_LONG_EDGE, Quality, guard};

/// Subtle neutral pixel-grid line colour (visible over both dark and bright pixels).
const PIXEL_GRID_COLOR: Color = Color {
    r: 0.5,
    g: 0.5,
    b: 0.5,
    a: 0.35,
};

/// Visible image-pixel boundary lines inside the preview stage (in stage points).
#[derive(Clone, Debug, Default)]
pub(crate) struct PixelGrid {
    /// Stage X coordinates of visible vertical integer image-pixel boundaries.
    pub xs: Vec<f32>,
    /// Stage Y coordinates of visible horizontal integer image-pixel boundaries.
    pub ys: Vec<f32>,
    /// Clipped visible image rect `[x0, y0, x1, y1]` inside the stage.
    pub clip: [f32; 4],
}

/// Computes only the visible integer image-pixel boundary lines inside `stage` for an image of
/// full pixel size `frame_px` drawn at `img = [ix, iy, iw, ih]` (in stage points).
pub(crate) fn pixel_grid_lines(
    stage: [f32; 2],
    img: [f32; 4],
    frame_px: (u32, u32),
) -> PixelGrid {
    let [sw, sh] = stage;
    let [ix, iy, iw, ih] = img;
    let (fw, fh) = frame_px;
    if sw <= 0.0 || sh <= 0.0 || iw <= 0.0 || ih <= 0.0 || fw == 0 || fh == 0 {
        return PixelGrid::default();
    }
    let x0 = ix.max(0.0);
    let y0 = iy.max(0.0);
    let x1 = (ix + iw).min(sw);
    let y1 = (iy + ih).min(sh);
    if x1 <= x0 || y1 <= y0 {
        return PixelGrid::default();
    }
    let step_x = iw / fw as f32;
    let step_y = ih / fh as f32;
    let mut xs = Vec::new();
    if fw > 1 && step_x > 0.0 {
        let kx0_f = ((x0 - ix) / step_x).ceil().max(1.0);
        let kx1_f = ((x1 - ix) / step_x).floor().min((fw - 1) as f32);
        if kx0_f <= kx1_f {
            let kx0 = kx0_f as u32;
            let kx1 = kx1_f as u32;
            xs.reserve((kx1 - kx0 + 1) as usize);
            for k in kx0..=kx1 {
                xs.push(ix + k as f32 * step_x);
            }
        }
    }
    let mut ys = Vec::new();
    if fh > 1 && step_y > 0.0 {
        let ky0_f = ((y0 - iy) / step_y).ceil().max(1.0);
        let ky1_f = ((y1 - iy) / step_y).floor().min((fh - 1) as f32);
        if ky0_f <= ky1_f {
            let ky0 = ky0_f as u32;
            let ky1 = ky1_f as u32;
            ys.reserve((ky1 - ky0 + 1) as usize);
            for j in ky0..=ky1 {
                ys.push(iy + j as f32 * step_y);
            }
        }
    }
    PixelGrid {
        xs,
        ys,
        clip: [x0, y0, x1, y1],
    }
}

/// Builds a single Rune [`Shape`] containing 1-physical-px axis-aligned lines for `grid`.
pub(crate) fn pixel_grid_shape(grid: &PixelGrid, dpi_scale: f32) -> Shape {
    let one_px = 1.0 / dpi_scale.max(0.5);
    let [x0, y0, x1, y1] = grid.clip;
    let span_w = (x1 - x0).max(0.0);
    let span_h = (y1 - y0).max(0.0);
    let mut s = Shape::new();
    if span_h > 0.0 {
        for &x in &grid.xs {
            s = s.rect([x, y0, one_px, span_h], PIXEL_GRID_COLOR);
        }
    }
    if span_w > 0.0 {
        for &y in &grid.ys {
            s = s.rect([x0, y, span_w, one_px], PIXEL_GRID_COLOR);
        }
    }
    s
}

/// Side length of one pyramid tile in its level's pixel space.
/// 256 px tiles pack 16 per 1024×1024 Rune image atlas page and align cleanly to integer
/// grid boundaries with fine pan granularity.
pub(crate) const TILE_PX: u32 = 256;

/// Default tile cache byte budget (RGBA8 pixel bytes): tighter on phones, slightly larger on
/// desktop/tests.
#[cfg(target_os = "android")]
pub(crate) const DEFAULT_CACHE_BUDGET: usize = 64 * 1024 * 1024;
#[cfg(not(target_os = "android"))]
pub(crate) const DEFAULT_CACHE_BUDGET: usize = 96 * 1024 * 1024;

/// Cache namespace separating edited tiles from press-and-hold "show original" tiles.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub(crate) enum TileNamespace {
    Edited,
    Original,
}

/// Unique identity of a rendered tile version.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub(crate) struct TileKey {
    pub ns: TileNamespace,
    pub edit_rev: u64,
    pub crop_view: Option<InstanceId>,
    pub level: u8,
    pub tx: u32,
    pub ty: u32,
}

/// Spatial slot in the pyramid cache: holds at most one tile (the newest `edit_rev` that has
/// landed for that slot), so an edit keeps the previous revision visible until the new tile
/// replaces it in place.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub(crate) struct TileSlot {
    pub ns: TileNamespace,
    pub crop_view: Option<InstanceId>,
    pub frame_px: (u32, u32),
    pub level: u8,
    pub tx: u32,
    pub ty: u32,
}

/// One rendered pyramid tile resident in [`TileCache`].
pub(crate) struct CachedTile {
    pub edit_rev: u64,
    pub pixels: Pixels,
    pub uv: [f32; 4],
    pub frame_px: (u32, u32),
    pub px_rect: [u32; 4],
    pub bytes: usize,
    pub last_used: u64,
}

/// Discrete power-of-two zoom pyramid for a photo of full output size `frame_px`.
///
/// Level 0 has `scale = fit_scale` (`PREVIEW_LONG_EDGE / long_edge`, capped at `1.0`).
/// Each higher level doubles scale (`fit_scale * 2^level`) up to `1.0` (1:1).
/// Every tile at level `L` uses the exact same `scale` and `proxy_scale`, and occupies an
/// exact integer grid rect `[tx * TILE_PX .. min((tx+1)*TILE_PX, level_w)]`.
#[derive(Clone, Copy, Debug, PartialEq)]
pub(crate) struct Pyramid {
    pub frame_px: (u32, u32),
    pub fit_scale: f32,
    pub max_level: u8,
}

impl Pyramid {
    pub(crate) fn new(frame_px: (u32, u32)) -> Self {
        let long = frame_px.0.max(frame_px.1).max(1) as f32;
        let fit_scale = (PREVIEW_LONG_EDGE / long).min(1.0);
        let mut max_level: u8 = 0;
        while max_level < 8 && fit_scale * ((1u32 << max_level) as f32) < 1.0 - 1e-4 {
            max_level += 1;
        }
        Self {
            frame_px,
            fit_scale,
            max_level,
        }
    }

    /// Render scale of pyramid `level` (`<= 1.0`).
    pub(crate) fn level_scale(&self, level: u8) -> f32 {
        let lvl = level.min(self.max_level);
        if lvl == self.max_level && self.fit_scale * (1u32 << lvl) as f32 >= 1.0 - 1e-4 {
            1.0
        } else {
            (self.fit_scale * (1u32 << lvl) as f32).min(1.0)
        }
    }

    /// Uniform develop policy for `level`:
    /// - Level 0 (`fit_scale`) reuses the cached 1600 px fit proxy (`develop_at(fit_scale)`).
    /// - Higher levels (`level >= 1`) develop each tile directly at `level_scale` with its halo
    ///   (`develop_at(1.0)`), so the fit proxy is never evicted and every tile in the level
    ///   uses the exact same develop path.
    pub(crate) fn proxy_scale_for(&self, level: u8) -> f32 {
        if level == 0 && self.fit_scale < 1.0 {
            self.fit_scale
        } else {
            1.0
        }
    }

    /// Coarsest pyramid level whose scale is `>= screen_scale` (snapped finer level displayed
    /// downscaled), capped at `max_level`.
    pub(crate) fn target_level(&self, displayed_width_px: f32) -> u8 {
        let screen_scale = (displayed_width_px / self.frame_px.0.max(1) as f32).min(1.0);
        for lvl in 0..=self.max_level {
            if self.level_scale(lvl) >= screen_scale - 1e-4 {
                return lvl;
            }
        }
        self.max_level
    }

    /// Full image dimensions `(w, h)` in `level`'s pixel space.
    pub(crate) fn level_dims(&self, level: u8) -> (u32, u32) {
        let s = self.level_scale(level);
        (
            ((self.frame_px.0 as f32 * s).round() as u32).max(1),
            ((self.frame_px.1 as f32 * s).round() as u32).max(1),
        )
    }

    /// Number of tiles `(cols, rows)` in `level`'s integer grid.
    pub(crate) fn grid_dims(&self, level: u8) -> (u32, u32) {
        let (lw, lh) = self.level_dims(level);
        (lw.div_ceil(TILE_PX), lh.div_ceil(TILE_PX))
    }

    /// Exact integer pixel rect `[x0, y0, w, h]` of tile `(tx, ty)` in `level`'s pixel space.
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

    /// Normalised `[u0, v0, u1, v1]` of tile `(tx, ty)` inside the full image. Adjacent tiles
    /// share the exact `f32` boundary `x1 as f32 / lw as f32`.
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

    /// Frame-coordinate ROI for `Engine::render_pixels_native`, exact to integer pixels in
    /// `Engine::out_region`.
    #[cfg(test)]
    pub(crate) fn tile_roi(&self, level: u8, tx: u32, ty: u32, source_long: f32) -> Option<Rect> {
        let [x0, y0, w, h] = self.tile_px_rect(level, tx, ty)?;
        let inv = 1.0 / (source_long.max(1.0) * self.level_scale(level));
        Some(Rect::new(
            Pt::new(x0 as f32 * inv, y0 as f32 * inv),
            Pt::new((x0 + w) as f32 * inv, (y0 + h) as f32 * inv),
        ))
    }

    /// Inclusive tile coordinate bounds `(tx0, tx1, ty0, ty1)` intersecting `visible_uv`.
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

    /// Tiles to render for `visible_uv`: all visible tiles first (sorted centre-out), followed
    /// by a `margin_ring`-tile ring around them (also centre-out).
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

    /// Physical display pixels per level texel at `displayed_width_px`.
    pub(crate) fn display_scale(&self, level: u8, displayed_width_px: f32) -> f32 {
        let (lw, _) = self.level_dims(level);
        displayed_width_px / lw.max(1) as f32
    }
}

/// LRU byte-budgeted cache of rendered pyramid tiles.
pub(crate) struct TileCache {
    entries: HashMap<TileSlot, CachedTile>,
    total_bytes: usize,
    budget_bytes: usize,
    clock: u64,
}

impl Default for TileCache {
    fn default() -> Self {
        Self::with_budget(DEFAULT_CACHE_BUDGET)
    }
}

impl TileCache {
    pub(crate) fn with_budget(budget_bytes: usize) -> Self {
        Self {
            entries: HashMap::new(),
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
        self.total_bytes = 0;
    }

    /// Drops every cached tile in `ns` (used to clear zoomed original tiles on hold release).
    pub(crate) fn clear_namespace(&mut self, ns: TileNamespace) {
        self.entries.retain(|slot, tile| {
            if slot.ns == ns {
                self.total_bytes = self.total_bytes.saturating_sub(tile.bytes);
                false
            } else {
                true
            }
        });
    }

    pub(crate) fn get(&self, slot: &TileSlot) -> Option<&CachedTile> {
        self.entries.get(slot)
    }

    /// Whether `slot` already holds a fresh tile for `edit_rev`.
    pub(crate) fn has_fresh(&self, slot: &TileSlot, edit_rev: u64) -> bool {
        self.entries
            .get(slot)
            .is_some_and(|t| t.edit_rev == edit_rev && t.pixels.size() != (0, 0))
    }

    /// Marks `slot` as recently used so LRU eviction keeps currently visible tiles resident.
    pub(crate) fn touch(&mut self, slot: &TileSlot) {
        self.clock = self.clock.wrapping_add(1);
        let now = self.clock;
        if let Some(t) = self.entries.get_mut(slot) {
            t.last_used = now;
        }
    }

    /// Inserts or updates a tile in `slot`, reusing its `Pixels` handle in place when the slot
    /// already exists, then evicts least-recently-used tiles to stay within `budget_bytes`.
    #[allow(clippy::too_many_arguments)]
    pub(crate) fn insert(
        &mut self,
        slot: TileSlot,
        edit_rev: u64,
        w: u32,
        h: u32,
        rgba: Vec<u8>,
        uv: [f32; 4],
        px_rect: [u32; 4],
        protected: &HashSet<TileSlot>,
        active_crop_view: Option<InstanceId>,
        active_frame_px: (u32, u32),
        active_edit_rev: u64,
    ) {
        if w == 0 || h == 0 || rgba.len() != (w as usize) * (h as usize) * 4 {
            return;
        }
        let bytes = rgba.len();
        self.clock = self.clock.wrapping_add(1);
        let now = self.clock;
        if let Some(existing) = self.entries.get_mut(&slot) {
            // Never overwrite a newer edit revision with an older one.
            if edit_rev < existing.edit_rev {
                return;
            }
            self.total_bytes = self
                .total_bytes
                .saturating_sub(existing.bytes)
                .saturating_add(bytes);
            existing.pixels.set(w, h, rgba);
            existing.edit_rev = edit_rev;
            existing.uv = uv;
            existing.frame_px = slot.frame_px;
            existing.px_rect = px_rect;
            existing.bytes = bytes;
            existing.last_used = now;
        } else {
            let pixels = Pixels::new();
            pixels.set(w, h, rgba);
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
                },
            );
        }
        self.evict_to_budget(protected, active_crop_view, active_frame_px, active_edit_rev);
    }

    fn evict_to_budget(
        &mut self,
        protected: &HashSet<TileSlot>,
        active_crop_view: Option<InstanceId>,
        active_frame_px: (u32, u32),
        active_edit_rev: u64,
    ) {
        while self.total_bytes > self.budget_bytes && self.entries.len() > 1 {
            // Eviction priority (lowest tuple evicted first):
            // 0 = stale frame/crop/rev and unprotected
            // 1 = current view but unprotected (off-screen / coarser)
            // 2 = protected (only if budget is smaller than currently visible tiles)
            let victim = self
                .entries
                .iter()
                .min_by_key(|&(slot, tile)| {
                    let is_protected = protected.contains(slot);
                    let is_current = slot.crop_view == active_crop_view
                        && slot.frame_px == active_frame_px
                        && tile.edit_rev == active_edit_rev;
                    let tier: u8 = if is_protected {
                        2
                    } else if is_current {
                        1
                    } else {
                        0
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

/// One queued tile render job for [`TileWorker`].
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

/// Completed tile output returned by [`TileWorker`] and consumed in `poll`.
pub(crate) struct TileResult {
    pub key: TileKey,
    pub frame_px: (u32, u32),
    pub px_rect: [u32; 4],
    pub uv: [f32; 4],
    pub open_gen: u64,
    pub original: (u32, u32),
    pub editing: Option<(u32, u32)>,
    pub w: u32,
    pub h: u32,
    pub rgba: Vec<u8>,
    pub quality: Quality,
}

struct TileQueueInner {
    epoch: u64,
    pending: VecDeque<TileJob>,
    completed: Vec<Result<TileResult, String>>,
    running: bool,
    running_visible: bool,
    waker: Option<Waker>,
    closed: bool,
    #[cfg(test)]
    jobs_submitted: u64,
    #[cfg(test)]
    max_level_submitted: Option<u8>,
}

/// Prioritized background worker that renders pyramid tiles back-to-back without vsync pauses
/// between tiles, sharing `render_lock` with fit previews, opens, and exports.
pub(crate) struct TileWorker {
    inner: Arc<Mutex<TileQueueInner>>,
}

impl Default for TileWorker {
    fn default() -> Self {
        Self {
            inner: Arc::new(Mutex::new(TileQueueInner {
                epoch: 0,
                pending: VecDeque::new(),
                completed: Vec::new(),
                running: false,
                running_visible: false,
                waker: None,
                closed: false,
                #[cfg(test)]
                jobs_submitted: 0,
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
        g.epoch = g.epoch.wrapping_add(1);
        g.pending.clear();
        g.completed.clear();
    }
}

impl TileWorker {
    pub(crate) fn set_waker(&self, waker: Waker) {
        let mut g = self.inner.lock().unwrap_or_else(|p| p.into_inner());
        g.waker = Some(waker);
    }

    /// Replaces the pending queue with `jobs` (already sorted visible-centre-out then margin),
    /// skipping any previously queued tiles that fell out of view.
    pub(crate) fn set_jobs(
        &self,
        jobs: Vec<TileJob>,
        render_lock: Arc<Mutex<()>>,
        open_gens: Arc<AtomicU64>,
    ) {
        let spawn = {
            let mut g = self.inner.lock().unwrap_or_else(|p| p.into_inner());
            g.epoch = g.epoch.wrapping_add(1);
            g.pending.clear();
            #[cfg(test)]
            {
                g.jobs_submitted = g.jobs_submitted.saturating_add(jobs.len() as u64);
                for j in &jobs {
                    g.max_level_submitted = Some(
                        g.max_level_submitted
                            .map_or(j.key.level, |m| m.max(j.key.level)),
                    );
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

    /// Cancels all queued tiles and drops unconsumed completed tiles.
    pub(crate) fn cancel(&self) {
        let mut g = self.inner.lock().unwrap_or_else(|p| p.into_inner());
        g.epoch = g.epoch.wrapping_add(1);
        g.pending.clear();
        g.completed.clear();
    }

    /// Cancels only queued tiles in `ns`.
    pub(crate) fn cancel_namespace(&self, ns: TileNamespace) {
        let mut g = self.inner.lock().unwrap_or_else(|p| p.into_inner());
        g.epoch = g.epoch.wrapping_add(1);
        g.pending.retain(|j| j.key.ns != ns);
        g.completed
            .retain(|r| !matches!(r, Ok(res) if res.key.ns == ns));
    }

    /// Drains all completed tile results produced since the last `poll`.
    pub(crate) fn drain_completed(&self) -> Vec<Result<TileResult, String>> {
        let mut g = self.inner.lock().unwrap_or_else(|p| p.into_inner());
        std::mem::take(&mut g.completed)
    }

    /// True while any tile is actively rendering, queued, or waiting to be drained.
    pub(crate) fn is_busy(&self) -> bool {
        let g = self.inner.lock().unwrap_or_else(|p| p.into_inner());
        g.running || !g.pending.is_empty() || !g.completed.is_empty()
    }

    /// True while any *visible* tile is rendering or queued (used for the slow-render indicator
    /// so background margin prefetches never show a spinner).
    pub(crate) fn has_visible_pending(&self) -> bool {
        let g = self.inner.lock().unwrap_or_else(|p| p.into_inner());
        g.running_visible || g.pending.iter().any(|j| j.is_visible)
    }

    #[cfg(test)]
    pub(crate) fn jobs_submitted(&self) -> u64 {
        let g = self.inner.lock().unwrap_or_else(|p| p.into_inner());
        g.jobs_submitted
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
                g.running_visible = false;
                return;
            }
            let Some(job) = g.pending.pop_front() else {
                g.running = false;
                g.running_visible = false;
                return;
            };
            g.running_visible = job.is_visible;
            (job, g.epoch)
        };

        // Skip immediately if a newer photo open superseded this job.
        if open_gens.load(Ordering::SeqCst) != job.open_gen {
            continue;
        }

        let res = guard(
            || {
                let _held = render_lock.lock().unwrap_or_else(|p| p.into_inner());
                if open_gens.load(Ordering::SeqCst) != job.open_gen {
                    return Ok(None);
                }
                // Check if the queue was replaced, cancelled, or closed while waiting for
                // `render_lock`: `set_jobs` already re-queued every tile still needed.
                {
                    let g = inner.lock().unwrap_or_else(|p| p.into_inner());
                    if g.closed || g.epoch != epoch {
                        return Ok(None);
                    }
                }
                render_tile(&job.eng, &job).map(Some)
            },
            |panic| panic,
        );

        let (wake, done) = {
            let mut g = inner.lock().unwrap_or_else(|p| p.into_inner());
            g.running_visible = false;
            if g.closed {
                g.running = false;
                return;
            }
            let done = g.pending.is_empty();
            if done {
                g.running = false;
            }
            let w = match res {
                Ok(Some(tile)) => {
                    g.completed.push(Ok(tile));
                    g.waker.clone()
                }
                Ok(None) => done.then(|| g.waker.clone()).flatten(),
                Err(e) => {
                    g.completed.push(Err(e));
                    g.waker.clone()
                }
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

/// Renders one pyramid tile at its exact integer grid coordinates using the level's uniform
/// develop path (`scale`, `proxy_scale`).
pub(crate) fn render_tile(eng: &Engine, job: &TileJob) -> Result<TileResult, String> {
    let source = eng.source_size(&job.rec).map_err(|e| e.to_string())?;
    let orig = eng
        .source_original_size(&job.rec)
        .map_err(|e| e.to_string())?;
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
    };
    let (size, out, _) = eng
        .render_pixels_native(&job.rec, req)
        .map_err(|e| e.to_string())?;
    let rgba = match out {
        RenderedPixels::Rgba8(bytes) => bytes,
        _ => return Err("tile: non-8-bit output".into()),
    };
    Ok(TileResult {
        key: job.key,
        frame_px: job.frame_px,
        px_rect: job.px_rect,
        uv: job.uv,
        open_gen: job.open_gen,
        original: (orig.w, orig.h),
        editing: (source != orig).then_some((source.w, source.h)),
        w: size.w,
        h: size.h,
        rgba,
        quality: job.quality,
    })
}
