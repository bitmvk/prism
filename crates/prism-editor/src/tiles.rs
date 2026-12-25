use crate::document::DrawnVersion;
use crate::fit_size::FitRoom;
use crate::geometry::{CoveredShare, ImageSize, UnroundedSize, UvRect};
use prism_core::Engine;
use prism_core::edit::EditRecord;
use prism_core::engine::RenderRequest;
use prism_core::render::Display;
use prism_core::{Region, RenderScale};
use std::collections::{BTreeMap, HashMap, HashSet, VecDeque};
use std::ops::{Deref, DerefMut};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Condvar, Mutex, MutexGuard};
use std::time::Instant;

use crate::gpu_image::GpuImage;
use crate::{CropView, PREVIEW_LONG_EDGE, Quality, guard};

pub(crate) const TILE_PX: u32 = 256;

#[cfg(not(target_os = "android"))]
pub(crate) const DEFAULT_CACHE_BUDGET_BYTES: usize = 96 * 1024 * 1024;

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub(crate) enum TileNamespace {
    Edited,
    Original,
}

impl TileNamespace {
    fn other(self) -> Self {
        match self {
            Self::Edited => Self::Original,
            Self::Original => Self::Edited,
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub(crate) struct TileRef {
    pub namespace: TileNamespace,
    pub crop: Option<CropView>,
    pub frame_px: crate::geometry::ImageSize,
    pub level: u8,
    pub tx: u32,
    pub ty: u32,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub(crate) struct TileGrid {
    pub namespace: TileNamespace,
    pub crop: Option<CropView>,
    pub frame_px: crate::geometry::ImageSize,
    pub level: u8,
}

impl TileGrid {
    pub(crate) fn tile(self, tx: u32, ty: u32) -> TileRef {
        let TileGrid {
            namespace,
            crop,
            frame_px,
            level,
        } = self;
        TileRef {
            namespace,
            crop,
            frame_px,
            level,
            tx,
            ty,
        }
    }

    pub(crate) fn tiles_in(self, (tx0, tx1, ty0, ty1): TileRange) -> impl Iterator<Item = TileRef> {
        (ty0..=ty1).flat_map(move |ty| (tx0..=tx1).map(move |tx| self.tile(tx, ty)))
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub(crate) struct VersionedTile {
    pub tile: TileRef,
    pub version: DrawnVersion,
}

pub(crate) struct CachedTile {
    pub edit_rev: DrawnVersion,
    pub pixels: GpuImage,
    pub uv: crate::geometry::UvRect,
    pub bytes: usize,
    pub last_used: u64,
    pub arrival: Arrival,
}

pub(crate) enum Arrival {
    SwapsIn,
    FadesInFromItsFirstDrawnFrame(std::cell::OnceCell<Instant>),
}

impl Arrival {
    #[cfg(test)]
    pub(crate) fn fades_in(&self) -> bool {
        matches!(self, Self::FadesInFromItsFirstDrawnFrame(_))
    }

    #[cfg(test)]
    pub(crate) fn fade_started(&self) -> Option<Instant> {
        match self {
            Self::SwapsIn => None,
            Self::FadesInFromItsFirstDrawnFrame(first_drawn) => first_drawn.get().copied(),
        }
    }

    pub(crate) fn fade_start_drawn_at(&self, now: Instant) -> Option<Instant> {
        match self {
            Self::SwapsIn => None,
            Self::FadesInFromItsFirstDrawnFrame(first_drawn) => {
                Some(*first_drawn.get_or_init(|| now))
            }
        }
    }
}

pub(crate) struct StagedTile {
    pub edit_rev: DrawnVersion,
    pub image: GpuImage,
    pub uv: crate::geometry::UvRect,
    pub from_a_final_pass: bool,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(crate) struct CommittedLevel {
    pub tiles: usize,
    pub any_from_a_final_pass: bool,
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub(crate) struct Pyramid {
    pub frame_px: crate::geometry::ImageSize,
    pub level0_scale: f32,
    pub max_level: u8,
}

#[derive(Clone, Copy, Debug)]
pub(crate) struct FrameInView {
    pub(crate) pyramid: Pyramid,
    pub(crate) visible_uv: UvRect,
    pub(crate) target_level: u8,
    crop: Option<CropView>,
}

impl FrameInView {
    pub(crate) fn new(
        crop: Option<CropView>,
        frame_px: ImageSize,
        aspect: crate::geometry::Aspect,
        zoom: &crate::stage::ZoomView,
    ) -> Self {
        let pyramid = Pyramid::new(frame_px);
        Self {
            pyramid,
            visible_uv: zoom.visible_uv(aspect),
            target_level: pyramid.target_level(zoom.displayed_width_px(aspect)),
            crop,
        }
    }

    pub(crate) fn grid(&self, namespace: TileNamespace, level: u8) -> TileGrid {
        TileGrid {
            namespace,
            crop: self.crop,
            frame_px: self.pyramid.frame_px,
            level,
        }
    }

    pub(crate) fn visible_in(&self, level: u8) -> TileRange {
        self.pyramid.visible_tile_range(level, self.visible_uv)
    }

    pub(crate) fn visible_tiles(
        &self,
        namespace: TileNamespace,
        level: u8,
    ) -> impl Iterator<Item = TileRef> + use<> {
        self.grid(namespace, level).tiles_in(self.visible_in(level))
    }
}

const SCALE_STEP_PER_LEVEL: f32 = std::f32::consts::SQRT_2;

fn scale_over_level0(level: u8) -> f32 {
    SCALE_STEP_PER_LEVEL.powi(level as i32)
}

impl Pyramid {
    pub(crate) fn new(frame_px: crate::geometry::ImageSize) -> Self {
        let long = frame_px.width.max(frame_px.height).max(1) as f32;
        let level0_scale = (PREVIEW_LONG_EDGE / long).min(1.0);
        let mut max_level: u8 = 0;
        while max_level < 16 && level0_scale * scale_over_level0(max_level) < 1.0 - 1e-4 {
            max_level += 1;
        }
        Self {
            frame_px,
            level0_scale,
            max_level,
        }
    }

    pub(crate) fn level_scale(&self, level: u8) -> f32 {
        let lvl = level.min(self.max_level);
        if lvl == self.max_level && self.level0_scale * scale_over_level0(lvl) >= 1.0 - 1e-4 {
            1.0
        } else {
            (self.level0_scale * scale_over_level0(lvl)).min(1.0)
        }
    }

    pub(crate) fn coarse_level(level: u8) -> u8 {
        level.saturating_sub(2)
    }

    pub(crate) fn develop_scale(&self, level: u8, fit: FitRoom) -> RenderScale {
        let alone = self.develop_scale_of_the_level_alone(level);
        if alone == RenderScale::SOURCE {
            return alone;
        }
        let ImageSize { width, height } = self.frame_px;
        let shared_with_the_fit = fit.develop_scale_of(prism_core::Size::new(width, height));
        RenderScale::new(shared_with_the_fit.get().max(alone.get()))
    }

    pub(crate) fn develop_scale_of_the_level_alone(&self, level: u8) -> RenderScale {
        match self.level_scale(level) {
            s if s >= 1.0 => RenderScale::SOURCE,
            s => RenderScale::new(s),
        }
    }

    pub(crate) fn target_level(&self, displayed_width_px: f32) -> u8 {
        let screen_scale = (displayed_width_px / self.frame_px.width.max(1) as f32).min(1.0);
        for lvl in 0..=self.max_level {
            if self.level_scale(lvl) >= screen_scale - 1e-4 {
                return lvl;
            }
        }
        self.max_level
    }

    pub(crate) fn level_dims(&self, level: u8) -> crate::geometry::ImageSize {
        let s = self.level_scale(level);
        ImageSize::new(
            ((self.frame_px.width as f32 * s).round() as u32).max(1),
            ((self.frame_px.height as f32 * s).round() as u32).max(1),
        )
    }

    fn unrounded_level_dims(&self, level: u8) -> UnroundedSize {
        self.frame_px.at_scale(self.level_scale(level))
    }

    pub(crate) fn grid_dims(&self, level: u8) -> (u32, u32) {
        let crate::geometry::ImageSize {
            width: lw,
            height: lh,
        } = self.level_dims(level);
        (lw.div_ceil(TILE_PX), lh.div_ceil(TILE_PX))
    }

    pub(crate) fn tile_px_rect(&self, level: u8, tx: u32, ty: u32) -> Option<[u32; 4]> {
        let crate::geometry::ImageSize {
            width: lw,
            height: lh,
        } = self.level_dims(level);
        let x0 = tx.checked_mul(TILE_PX)?;
        let y0 = ty.checked_mul(TILE_PX)?;
        if x0 >= lw || y0 >= lh {
            return None;
        }
        let x1 = x0.saturating_add(TILE_PX).min(lw);
        let y1 = y0.saturating_add(TILE_PX).min(lh);
        Some([x0, y0, x1 - x0, y1 - y0])
    }

    pub(crate) fn tile_uv(&self, level: u8, tx: u32, ty: u32) -> Option<crate::geometry::UvRect> {
        let dims = self.level_dims(level);
        let level_px = self.unrounded_level_dims(level);
        let [x0, y0, w, h] = self.tile_px_rect(level, tx, ty)?;
        let ends_at = |edge: u32, last_edge: u32, level_px: f32| match edge == last_edge {
            true => 1.0,
            false => edge as f32 / level_px,
        };
        Some(UvRect::new(
            x0 as f32 / level_px.width,
            y0 as f32 / level_px.height,
            ends_at(x0 + w, dims.width, level_px.width),
            ends_at(y0 + h, dims.height, level_px.height),
        ))
    }

    pub(crate) fn tile_covers(&self, level: u8, tx: u32, ty: u32) -> Option<CoveredShare> {
        let [x0, y0, width, height] = self.tile_px_rect(level, tx, ty)?;
        let dims = self.level_dims(level);
        let level_px = self.unrounded_level_dims(level);
        let place =
            |start: u32, px: u32, last_edge: u32, level_px: f32| match start + px == last_edge {
                true => level_px - start as f32,
                false => px as f32,
            };
        Some(CoveredShare::by_whole_pixels(
            ImageSize::new(width, height),
            UnroundedSize {
                width: place(x0, width, dims.width, level_px.width),
                height: place(y0, height, dims.height, level_px.height),
            },
        ))
    }

    pub(crate) fn visible_tile_range(
        &self,
        level: u8,
        visible_uv: crate::geometry::UvRect,
    ) -> TileRange {
        let crate::geometry::ImageSize {
            width: lw,
            height: lh,
        } = self.level_dims(level);
        let level_px = self.unrounded_level_dims(level);
        let (gx, gy) = self.grid_dims(level);
        let px0 = ((visible_uv.u0.clamp(0.0, 1.0) * level_px.width).floor() as u32).min(lw - 1);
        let py0 = ((visible_uv.v0.clamp(0.0, 1.0) * level_px.height).floor() as u32).min(lh - 1);
        let px1 = ((visible_uv.u1.clamp(0.0, 1.0) * level_px.width).ceil() as u32)
            .max(px0 + 1)
            .min(lw);
        let py1 = ((visible_uv.v1.clamp(0.0, 1.0) * level_px.height).ceil() as u32)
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
        visible_uv: crate::geometry::UvRect,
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
        let crate::geometry::ImageSize {
            width: lw,
            height: _,
        } = self.level_dims(level);
        displayed_width_px / lw.max(1) as f32
    }
}

struct ByNamespace<T> {
    edited: HashMap<TileRef, T>,
    original: HashMap<TileRef, T>,
}

impl<T> Default for ByNamespace<T> {
    fn default() -> Self {
        Self {
            edited: HashMap::new(),
            original: HashMap::new(),
        }
    }
}

impl<T> ByNamespace<T> {
    fn of(&self, ns: TileNamespace) -> &HashMap<TileRef, T> {
        match ns {
            TileNamespace::Edited => &self.edited,
            TileNamespace::Original => &self.original,
        }
    }

    fn of_mut(&mut self, ns: TileNamespace) -> &mut HashMap<TileRef, T> {
        match ns {
            TileNamespace::Edited => &mut self.edited,
            TileNamespace::Original => &mut self.original,
        }
    }

    fn get(&self, slot: &TileRef) -> Option<&T> {
        self.of(slot.namespace).get(slot)
    }

    fn get_mut(&mut self, slot: &TileRef) -> Option<&mut T> {
        self.of_mut(slot.namespace).get_mut(slot)
    }

    fn insert(&mut self, slot: TileRef, value: T) {
        self.of_mut(slot.namespace).insert(slot, value);
    }

    fn remove(&mut self, slot: &TileRef) -> Option<T> {
        self.of_mut(slot.namespace).remove(slot)
    }

    fn take_namespace(&mut self, ns: TileNamespace) -> HashMap<TileRef, T> {
        std::mem::take(self.of_mut(ns))
    }

    fn iter(&self) -> impl Iterator<Item = (&TileRef, &T)> {
        self.edited.iter().chain(self.original.iter())
    }

    fn len(&self) -> usize {
        self.edited.len() + self.original.len()
    }
}

#[derive(Default)]
struct CachedTiles {
    by_slot: ByNamespace<CachedTile>,
    by_mark: HashMap<u32, TileRef>,
}

impl CachedTiles {
    fn get(&self, slot: &TileRef) -> Option<&CachedTile> {
        self.by_slot.get(slot)
    }

    fn showing(&self, mark: u32) -> Option<&CachedTile> {
        self.by_slot.get(self.by_mark.get(&mark)?)
    }

    fn iter(&self) -> impl Iterator<Item = (&TileRef, &CachedTile)> {
        self.by_slot.iter()
    }

    fn len(&self) -> usize {
        self.by_slot.len()
    }

    fn insert(&mut self, slot: TileRef, tile: CachedTile) {
        self.remove(&slot);
        if let Some(mark) = tile.pixels.mark() {
            self.by_mark.insert(mark, slot);
        }
        self.by_slot.insert(slot, tile);
    }

    fn remove(&mut self, slot: &TileRef) -> Option<CachedTile> {
        let tile = self.by_slot.remove(slot)?;
        Self::forget_mark(&mut self.by_mark, &tile);
        Some(tile)
    }

    fn forget_mark(by_mark: &mut HashMap<u32, TileRef>, tile: &CachedTile) {
        if let Some(mark) = tile.pixels.mark() {
            by_mark.remove(&mark);
        }
    }

    fn take_namespace(&mut self, ns: TileNamespace) -> HashMap<TileRef, CachedTile> {
        let taken = self.by_slot.take_namespace(ns);
        for tile in taken.values() {
            Self::forget_mark(&mut self.by_mark, tile);
        }
        taken
    }

    fn retain_edited(&mut self, mut keep: impl FnMut(&TileRef, &CachedTile) -> bool) {
        let by_mark = &mut self.by_mark;
        self.by_slot
            .of_mut(TileNamespace::Edited)
            .retain(|slot, tile| {
                let kept = keep(slot, tile);
                if !kept {
                    Self::forget_mark(by_mark, tile);
                }
                kept
            });
    }

    fn touch(&mut self, slot: &TileRef, now: u64) {
        if let Some(t) = self.by_slot.get_mut(slot) {
            t.last_used = now;
        }
    }
}

pub(crate) struct TakenTiles {
    _cached: Vec<CachedTile>,
    _staged: ByNamespace<StagedTile>,
}

pub(crate) struct TileCache {
    entries: CachedTiles,
    staged: ByNamespace<StagedTile>,
    total_bytes: usize,
    budget_bytes: usize,
    clock: u64,
}

impl Default for TileCache {
    fn default() -> Self {
        Self::with_budget(crate::device_memory::tile_cache_budget())
    }
}

impl TileCache {
    pub(crate) fn with_budget(budget_bytes: usize) -> Self {
        Self {
            entries: CachedTiles::default(),
            staged: ByNamespace::default(),
            total_bytes: 0,
            budget_bytes: budget_bytes.max(TILE_PX as usize * TILE_PX as usize * 4),
            clock: 0,
        }
    }

    #[cfg(test)]
    pub(crate) fn set_budget(&mut self, budget_bytes: usize) {
        self.budget_bytes = budget_bytes.max(1);
        self.evict_to_budget(&OnScreen::nothing());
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
    pub(crate) fn iter(&self) -> impl Iterator<Item = (&TileRef, &CachedTile)> {
        self.entries.iter()
    }

    pub(crate) fn clear_namespace(&mut self, ns: TileNamespace) {
        crate::test_seam::note(crate::test_seam::Seen::TileNamespaceCleared);
        let dropped: usize = self
            .entries
            .take_namespace(ns)
            .values()
            .map(|t| t.bytes)
            .sum();
        self.total_bytes = self.total_bytes.saturating_sub(dropped);
        self.staged.take_namespace(ns);
    }

    pub(crate) fn get(&self, slot: &TileRef) -> Option<&CachedTile> {
        self.entries.get(slot)
    }

    pub(crate) fn showing(&self, mark: u32) -> Option<&CachedTile> {
        self.entries.showing(mark)
    }

    pub(crate) fn has_fresh(&self, slot: &TileRef, edit_rev: DrawnVersion) -> bool {
        self.entries
            .get(slot)
            .is_some_and(|t| t.edit_rev == edit_rev && t.pixels.size() != (0, 0))
    }

    pub(crate) fn has_staged_or_committed(&self, slot: &TileRef, edit_rev: DrawnVersion) -> bool {
        self.has_fresh(slot, edit_rev)
            || self
                .staged
                .get(slot)
                .is_some_and(|t| t.edit_rev == edit_rev && t.image.size() != (0, 0))
    }

    pub(crate) fn stage(&mut self, slot: TileRef, tile: StagedTile) {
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

    pub(crate) fn commit_level_rev(
        &mut self,
        grid: TileGrid,
        edit_rev: DrawnVersion,
        on_screen: &OnScreen,
    ) -> CommittedLevel {
        let TileGrid {
            namespace: ns,
            crop: crop_view,
            frame_px,
            level,
        } = grid;
        let ready_slots: Vec<TileRef> = self
            .staged
            .of(ns)
            .iter()
            .filter_map(|(slot, tile)| {
                (slot.namespace == ns
                    && slot.crop == crop_view
                    && slot.frame_px == frame_px
                    && slot.level == level
                    && tile.edit_rev == edit_rev)
                    .then_some(*slot)
            })
            .collect();
        let mut committed = CommittedLevel::default();
        for slot in ready_slots {
            if let Some(tile) = self.staged.remove(&slot) {
                let shown = on_screen.shows(&slot, tile.uv);
                committed.any_from_a_final_pass |= tile.from_a_final_pass;
                self.insert_entry(slot, tile.edit_rev, tile.image, tile.uv, shown);
                committed.tiles += 1;
            }
        }
        self.staged.of_mut(ns).retain(|slot, tile| {
            !(slot.crop == crop_view
                && slot.frame_px == frame_px
                && slot.level == level
                && tile.edit_rev < edit_rev)
        });
        if committed.tiles > 0 {
            self.evict_to_budget(on_screen);
        }
        committed
    }

    pub(crate) fn purge_older_edited_revs(
        &mut self,
        crop_view: Option<CropView>,
        frame_px: crate::geometry::ImageSize,
        min_rev: DrawnVersion,
    ) {
        let total_bytes = &mut self.total_bytes;
        self.entries.retain_edited(|slot, tile| {
            if slot.crop == crop_view && slot.frame_px == frame_px && tile.edit_rev < min_rev {
                *total_bytes = total_bytes.saturating_sub(tile.bytes);
                false
            } else {
                true
            }
        });
    }

    pub(crate) fn touch(&mut self, slot: &TileRef) {
        self.clock = self.clock.wrapping_add(1);
        self.entries.touch(slot, self.clock);
    }

    fn insert_entry(
        &mut self,
        slot: TileRef,
        edit_rev: DrawnVersion,
        image: GpuImage,
        uv: crate::geometry::UvRect,
        shown: bool,
    ) {
        let (w, h) = image.size();
        if w == 0 || h == 0 {
            return;
        }
        let bytes = w as usize * h as usize * image.texel_bytes() as usize;
        self.clock = self.clock.wrapping_add(1);
        let now = self.clock;
        let arrival = match self.entries.get(&slot) {
            Some(existing) if edit_rev < existing.edit_rev => return,
            Some(existing) => {
                self.total_bytes = self.total_bytes.saturating_sub(existing.bytes);
                Arrival::SwapsIn
            }
            None if shown
                && slot.namespace == TileNamespace::Edited
                && !self.another_level_covers(&slot, uv) =>
            {
                Arrival::FadesInFromItsFirstDrawnFrame(std::cell::OnceCell::new())
            }
            None => Arrival::SwapsIn,
        };
        self.total_bytes = self.total_bytes.saturating_add(bytes);
        self.entries.insert(
            slot,
            CachedTile {
                edit_rev,
                pixels: image,
                uv,
                bytes,
                last_used: now,
                arrival,
            },
        );
    }

    fn another_level_covers(&self, slot: &TileRef, uv: crate::geometry::UvRect) -> bool {
        let pyramid = Pyramid::new(slot.frame_px);
        let grid = |level| TileGrid {
            namespace: slot.namespace,
            crop: slot.crop,
            frame_px: slot.frame_px,
            level,
        };
        (0..=pyramid.max_level)
            .filter(|&level| level != slot.level)
            .any(|level| {
                let (tx0, tx1, ty0, ty1) = pyramid.visible_tile_range(level, uv);
                (ty0..=ty1).any(|ty| {
                    (tx0..=tx1).any(|tx| {
                        self.entries
                            .get(&grid(level).tile(tx, ty))
                            .is_some_and(|t| t.uv.overlaps(uv))
                    })
                })
            })
    }

    pub(crate) fn insert(
        &mut self,
        slot: TileRef,
        edit_rev: DrawnVersion,
        image: GpuImage,
        uv: crate::geometry::UvRect,
        on_screen: &OnScreen,
    ) {
        self.insert_entry(slot, edit_rev, image, uv, on_screen.shows(&slot, uv));
        self.evict_to_budget(on_screen);
    }

    #[must_use = "dropping the taken tiles frees their textures"]
    pub(crate) fn take_the_unprotected(&mut self, protected: &HashSet<TileRef>) -> TakenTiles {
        let unprotected: Vec<TileRef> = self
            .entries
            .iter()
            .map(|(slot, _)| *slot)
            .filter(|slot| !protected.contains(slot))
            .collect();
        let cached: Vec<CachedTile> = unprotected
            .iter()
            .filter_map(|slot| self.entries.remove(slot))
            .collect();
        let taken_bytes: usize = cached.iter().map(|tile| tile.bytes).sum();
        self.total_bytes = self.total_bytes.saturating_sub(taken_bytes);
        TakenTiles {
            _cached: cached,
            _staged: std::mem::take(&mut self.staged),
        }
    }

    fn evict_to_budget(&mut self, on_screen: &OnScreen) {
        if self.total_bytes <= self.budget_bytes {
            return;
        }
        let tier_of = |slot: &TileRef, tile: &CachedTile| {
            if on_screen.protected.contains(slot) {
                EvictionTier::Protected
            } else if slot.crop == on_screen.crop
                && slot.frame_px == on_screen.frame_px
                && tile.edit_rev == on_screen.drawn
            {
                EvictionTier::CurrentUnprotected
            } else {
                EvictionTier::StaleUnprotected
            }
        };
        let mut victims = Victims::freeing(self.total_bytes - self.budget_bytes);
        for (slot, tile) in self.entries.iter() {
            if victims.free_enough_before_reaching((EvictionTier::StaleUnprotected, tile.last_used))
            {
                continue;
            }
            victims.offer((tier_of(slot, tile), tile.last_used), *slot, tile.bytes);
        }
        let all_but_one = self.entries.len().saturating_sub(1);
        for victim in victims.first_evicted_first().take(all_but_one) {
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

type EvictionRank = (EvictionTier, u64);

struct Victims {
    bytes_to_free: usize,
    bytes: usize,
    by_rank: BTreeMap<EvictionRank, (TileRef, usize)>,
}

impl Victims {
    fn freeing(bytes_to_free: usize) -> Self {
        Self {
            bytes_to_free,
            bytes: 0,
            by_rank: BTreeMap::new(),
        }
    }

    fn free_enough_before_reaching(&self, rank: EvictionRank) -> bool {
        self.bytes >= self.bytes_to_free
            && self
                .by_rank
                .last_key_value()
                .is_some_and(|(&last, _)| last < rank)
    }

    fn offer(&mut self, rank: EvictionRank, slot: TileRef, bytes: usize) {
        if self.free_enough_before_reaching(rank) {
            return;
        }
        let same_rank = self.by_rank.insert(rank, (slot, bytes));
        assert!(
            same_rank.is_none(),
            "the cache's clock gives every tile its own last use"
        );
        self.bytes += bytes;
        while let Some(last) = self.by_rank.last_entry() {
            let bytes_of_the_last = last.get().1;
            if self.bytes - bytes_of_the_last < self.bytes_to_free {
                break;
            }
            last.remove();
            self.bytes -= bytes_of_the_last;
        }
    }

    fn first_evicted_first(self) -> impl Iterator<Item = TileRef> {
        self.by_rank.into_values().map(|(slot, _)| slot)
    }
}

#[cfg(test)]
#[allow(dead_code)]
pub(crate) struct TileJob {
    pub eng: Arc<Engine>,
    pub at: VersionedTile,
    pub scale: RenderScale,
    pub develop: RenderScale,
    pub px_rect: [u32; 4],
    pub uv: crate::geometry::UvRect,
    pub rec: Arc<EditRecord>,
    pub session_id: crate::session::SessionId,
    pub is_visible: bool,
    pub quality: Quality,
}

pub(crate) struct TileBatchJob {
    pub eng: Arc<Engine>,
    pub grid: TileGrid,
    pub version: DrawnVersion,
    pub generation: u64,
    pub tx0: u32,
    pub tx1: u32,
    pub ty0: u32,
    pub ty1: u32,
    pub scale: RenderScale,
    pub develop: RenderScale,
    pub binned: bool,
    pub rec: Arc<EditRecord>,
    pub session_id: crate::session::SessionId,
    pub life: crate::session::SessionLife,
    pub is_visible: bool,
    pub is_coarse_pass: bool,
    pub quality: Quality,
    pub live: Option<prism_core::edit::InstanceId>,
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub(crate) struct BatchAsk {
    pub grid: TileGrid,
    pub version: DrawnVersion,
    pub session_id: crate::session::SessionId,
    pub scale: RenderScale,
    pub develop: RenderScale,
    pub binned: bool,
    pub live: Option<prism_core::edit::InstanceId>,
    pub quality: Quality,
    pub is_visible: bool,
    pub is_coarse_pass: bool,
}

type JobKey = (BatchAsk, [u32; 4]);

impl TileBatchJob {
    fn priority(&self) -> crate::render::Priority {
        match self.is_visible {
            true => crate::render::Priority::Visible,
            false => crate::render::Priority::Background,
        }
    }

    fn tiles(&self) -> impl Iterator<Item = TileRef> + '_ {
        (self.ty0..=self.ty1)
            .flat_map(move |ty| (self.tx0..=self.tx1).map(move |tx| self.grid.tile(tx, ty)))
    }

    fn ask(&self) -> BatchAsk {
        let Self {
            eng: _,
            grid,
            version,
            generation: _,
            tx0: _,
            tx1: _,
            ty0: _,
            ty1: _,
            scale,
            develop,
            binned,
            rec: _,
            session_id,
            life: _,
            is_visible,
            is_coarse_pass,
            quality,
            live,
        } = self;
        BatchAsk {
            grid: *grid,
            version: *version,
            session_id: *session_id,
            scale: *scale,
            develop: *develop,
            binned: *binned,
            live: *live,
            quality: *quality,
            is_visible: *is_visible,
            is_coarse_pass: *is_coarse_pass,
        }
    }

    fn failed(&self, cause: String) -> FailedTileBatch {
        FailedTileBatch {
            grid: self.grid,
            version: self.version,
            tiles: self.tiles().collect(),
            cause,
        }
    }

    fn key(&self) -> JobKey {
        (self.ask(), [self.tx0, self.tx1, self.ty0, self.ty1])
    }

    fn tiles_on_screen(&self) -> u32 {
        match self.is_visible {
            true => (self.tx1 - self.tx0 + 1) * (self.ty1 - self.ty0 + 1),
            false => 0,
        }
    }
}

pub(crate) struct TileResult {
    pub at: VersionedTile,
    pub uv: crate::geometry::UvRect,
    pub image: GpuImage,
}

pub(crate) struct TileBatchResult {
    pub asked: BatchAsk,
    pub generation: u64,
    pub elapsed_ms: u64,
    pub tiles: Vec<TileResult>,
}

type Epoch = u64;

struct Queued {
    epoch: Epoch,
    job: TileBatchJob,
}

struct Finished {
    namespace: TileNamespace,
    cancellation: Epoch,
    result: Result<TileBatchResult, FailedTileBatch>,
}

impl Finished {
    fn answers(&self, job: &TileBatchJob) -> bool {
        match &self.result {
            Ok(batch) => {
                let rendered: HashSet<TileRef> = batch.tiles.iter().map(|t| t.at.tile).collect();
                batch.asked == job.ask() && job.tiles().all(|t| rendered.contains(&t))
            }
            Err(failed) => failed.gives_up_every_tile_of(job),
        }
    }
}

pub(crate) struct FailedTileBatch {
    pub grid: TileGrid,
    pub version: DrawnVersion,
    pub tiles: Vec<TileRef>,
    pub cause: String,
}

impl FailedTileBatch {
    fn gives_up_every_tile_of(&self, job: &TileBatchJob) -> bool {
        self.grid == job.grid
            && self.version == job.version
            && job.tiles().all(|t| self.tiles.contains(&t))
    }
}

#[derive(Default)]
pub(crate) struct GivenUpTiles {
    at: Option<(DrawnVersion, crate::state::EngineEpoch)>,
    tiles: HashSet<TileRef>,
    causes_told: HashSet<String>,
}

impl GivenUpTiles {
    pub(crate) fn give_up(
        &mut self,
        failed: FailedTileBatch,
        drawn: DrawnVersion,
        epoch: crate::state::EngineEpoch,
    ) -> TellTheCause {
        if failed.version != drawn {
            return TellTheCause::ItIsOfAnotherDrawnVersion;
        }
        if self.at != Some((drawn, epoch)) {
            *self = Self {
                at: Some((drawn, epoch)),
                ..Self::default()
            };
        }
        self.tiles.extend(failed.tiles);
        match self.causes_told.insert(failed.cause) {
            true => TellTheCause::FirstTime,
            false => TellTheCause::AlreadyTold,
        }
    }

    pub(crate) fn has_given_up(
        &self,
        slot: &TileRef,
        drawn: DrawnVersion,
        epoch: crate::state::EngineEpoch,
    ) -> bool {
        self.at == Some((drawn, epoch)) && self.tiles.contains(slot)
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct TilesInView {
    pub grid: TileGrid,
    pub range: TileRange,
    pub drawn: DrawnVersion,
    pub epoch: crate::state::EngineEpoch,
}

pub(crate) type TileRange = (u32, u32, u32, u32);

fn bounds_of(tiles: impl Iterator<Item = (u32, u32)>) -> Option<TileRange> {
    tiles.fold(None, |bounds, (tx, ty)| {
        Some(match bounds {
            None => (tx, tx, ty, ty),
            Some((x0, x1, y0, y1)) => (x0.min(tx), x1.max(tx), y0.min(ty), y1.max(ty)),
        })
    })
}

fn tiles_in((x0, x1, y0, y1): TileRange) -> u64 {
    u64::from(x1 - x0 + 1) * u64::from(y1 - y0 + 1)
}

type BandOfACut = fn((u32, u32), u32) -> bool;

pub(crate) fn rectangles_covering(tiles: &[(u32, u32)]) -> Vec<TileRange> {
    let Some(whole) = bounds_of(tiles.iter().copied()) else {
        return Vec::new();
    };
    let (x0, x1, y0, y1) = whole;
    let above_the_row: BandOfACut = |(_, ty), cut| ty <= cut;
    let left_of_the_column: BandOfACut = |(tx, _), cut| tx <= cut;
    let two_bands = (y0..y1)
        .map(|cut| (cut, above_the_row))
        .chain((x0..x1).map(|cut| (cut, left_of_the_column)))
        .filter_map(|(cut, first_band)| {
            let band = |first: bool| {
                bounds_of((tiles.iter().copied()).filter(|&t| first_band(t, cut) == first))
            };
            Some([band(true)?, band(false)?])
        })
        .min_by_key(|bands| bands.map(tiles_in).iter().sum::<u64>());
    match two_bands {
        Some(bands) if bands.map(tiles_in).iter().sum::<u64>() < tiles_in(whole) => bands.to_vec(),
        _ => vec![whole],
    }
}

impl TilesInView {
    fn shows_the_same_view_as(self, other: Self) -> bool {
        self.grid.crop == other.grid.crop
            && self.grid.frame_px == other.grid.frame_px
            && self.grid.level == other.grid.level
            && self.range == other.range
            && self.drawn == other.drawn
            && self.epoch == other.epoch
    }
}

#[derive(Default)]
pub(crate) struct MarginRingsLanded {
    around: Option<TilesInView>,
    slots: HashSet<TileRef>,
}

impl MarginRingsLanded {
    pub(crate) fn landed(&mut self, around: TilesInView, slots: impl IntoIterator<Item = TileRef>) {
        if self.around != Some(around) {
            *self = Self {
                around: Some(around),
                slots: HashSet::new(),
            };
        }
        self.slots.extend(slots);
    }

    pub(crate) fn has_landed(&self, slot: &TileRef, around: TilesInView) -> bool {
        self.around == Some(around) && self.slots.contains(slot)
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum TellTheCause {
    FirstTime,
    AlreadyTold,
    ItIsOfAnotherDrawnVersion,
}

struct RunningBatch {
    key: JobKey,
    namespace: TileNamespace,
    epoch: Epoch,
    is_visible: bool,
    is_live_edit: bool,
}

struct TileQueue {
    asked_for: [Option<TilesInView>; 2],
    epochs: [Epoch; 2],
    cancellations: [Epoch; 2],
    pending: VecDeque<Queued>,
    completed: Vec<Finished>,
    running: Option<RunningBatch>,
    wake: crate::jobs::AppWake,
    closed: bool,
}

impl TileQueue {
    fn ns_idx(ns: TileNamespace) -> usize {
        match ns {
            TileNamespace::Edited => 0,
            TileNamespace::Original => 1,
        }
    }

    fn epoch_for(&self, ns: TileNamespace) -> Epoch {
        self.epochs[Self::ns_idx(ns)]
    }

    fn is_current(&self, ns: TileNamespace, epoch: Epoch) -> bool {
        !self.closed && self.epoch_for(ns) == epoch
    }

    fn bump_epoch(&mut self, ns: TileNamespace) {
        let i = Self::ns_idx(ns);
        self.epochs[i] = self.epochs[i].wrapping_add(1);
    }

    fn supersede(&mut self, ns: TileNamespace) {
        self.bump_epoch(ns);
        self.pending.retain(|q| q.job.grid.namespace != ns);
    }

    fn supersede_what_this_view_replaces(&mut self, view: TilesInView) {
        let ns = view.grid.namespace;
        self.supersede(ns);
        if self.asked_for[Self::ns_idx(ns.other())]
            .is_some_and(|before| !before.shows_the_same_view_as(view))
        {
            self.supersede(ns.other());
        }
        self.asked_for[Self::ns_idx(ns)] = Some(view);
    }

    fn put_the_visible_work_first(&mut self, asked_now: TileNamespace) {
        self.pending.make_contiguous().sort_by_key(|queued| {
            (
                !queued.job.is_visible,
                queued.job.grid.namespace != asked_now,
            )
        });
    }

    fn cancellation_for(&self, ns: TileNamespace) -> Epoch {
        self.cancellations[Self::ns_idx(ns)]
    }

    fn cancel_namespace(&mut self, ns: TileNamespace) {
        self.bump_epoch(ns);
        let i = Self::ns_idx(ns);
        self.cancellations[i] = self.cancellations[i].wrapping_add(1);
    }

    fn cancel_all(&mut self) {
        self.cancel_namespace(TileNamespace::Edited);
        self.cancel_namespace(TileNamespace::Original);
    }

    fn is_finished_current(&self, f: &Finished) -> bool {
        !self.closed && self.cancellation_for(f.namespace) == f.cancellation
    }

    fn has_finished_undrained(&self, job: &TileBatchJob) -> bool {
        (self.completed.iter()).any(|f| self.is_finished_current(f) && f.answers(job))
    }

    fn is_queued_current(&self, q: &Queued) -> bool {
        self.is_current(q.job.grid.namespace, q.epoch)
    }

    fn running_is_current(&self) -> bool {
        self.running
            .as_ref()
            .is_some_and(|r| self.is_current(r.namespace, r.epoch))
    }

    fn next_current_job(&mut self) -> Option<TileBatchJob> {
        while let Some(queued) = self.pending.pop_front() {
            if self.is_queued_current(&queued) && !queued.job.life.ended() {
                return Some(queued.job);
            }
        }
        None
    }
}

struct TileShared {
    queue: Mutex<TileQueue>,
    work: Condvar,
    running_is_current: AtomicBool,
}

impl TileShared {
    fn lock(&self) -> LockedQueue<'_> {
        LockedQueue {
            guard: Some(self.queue.lock().unwrap_or_else(|p| p.into_inner())),
            running_is_current: &self.running_is_current,
        }
    }

    fn running_is_still_current(&self) -> bool {
        self.running_is_current.load(Ordering::Acquire)
    }
}

const THE_QUEUE_IS_HELD: &str = "a locked queue holds its guard until it waits or drops";

struct LockedQueue<'s> {
    guard: Option<MutexGuard<'s, TileQueue>>,
    running_is_current: &'s AtomicBool,
}

impl<'s> LockedQueue<'s> {
    fn wait(mut self, work: &Condvar) -> Self {
        let guard = self.guard.take().expect(THE_QUEUE_IS_HELD);
        Self::mirror_the_running_currency(&guard, self.running_is_current);
        let guard = work.wait(guard).unwrap_or_else(|p| p.into_inner());
        Self {
            guard: Some(guard),
            running_is_current: self.running_is_current,
        }
    }

    fn mirror_the_running_currency(queue: &TileQueue, running_is_current: &AtomicBool) {
        running_is_current.store(queue.running_is_current(), Ordering::Release);
    }
}

impl Deref for LockedQueue<'_> {
    type Target = TileQueue;

    fn deref(&self) -> &TileQueue {
        self.guard.as_ref().expect(THE_QUEUE_IS_HELD)
    }
}

impl DerefMut for LockedQueue<'_> {
    fn deref_mut(&mut self) -> &mut TileQueue {
        self.guard.as_mut().expect(THE_QUEUE_IS_HELD)
    }
}

impl Drop for LockedQueue<'_> {
    fn drop(&mut self) {
        if let Some(queue) = &self.guard {
            Self::mirror_the_running_currency(queue, self.running_is_current);
        }
    }
}

pub(crate) struct TileWorker {
    shared: Arc<TileShared>,
}

impl TileWorker {
    pub(crate) fn new(wake: &crate::jobs::AppWake) -> Self {
        let wake = wake.clone();
        let shared = Arc::new(TileShared {
            queue: Mutex::new(TileQueue {
                asked_for: [None, None],
                epochs: [0, 0],
                cancellations: [0, 0],
                pending: VecDeque::new(),
                completed: Vec::new(),
                running: None,
                wake,
                closed: false,
            }),
            work: Condvar::new(),
            running_is_current: AtomicBool::new(false),
        });
        let worker_side = shared.clone();
        crate::test_seam::spawn(TILE_WORKER_THREAD, move || run_tile_worker(&worker_side))
            .expect("a thread for the tile worker");
        Self { shared }
    }
}

impl Drop for TileWorker {
    fn drop(&mut self) {
        let mut g = self.shared.lock();
        g.closed = true;
        g.cancel_all();
        g.pending.clear();
        g.completed.clear();
        drop(g);
        self.shared.work.notify_all();
    }
}

impl TileWorker {
    pub(crate) fn set_jobs(&self, view: TilesInView, mut jobs: Vec<TileBatchJob>) {
        assert!(
            jobs.iter().all(|j| j.grid.namespace == view.grid.namespace),
            "a view asks for the tiles of one namespace"
        );
        let mut g = self.shared.lock();
        g.supersede_what_this_view_replaces(view);
        jobs.retain(|j| !g.has_finished_undrained(j));
        let running_key = g.running.as_ref().map(|r| r.key);
        let before = jobs.len();
        jobs.retain(|j| Some(j.key()) != running_key);
        if jobs.len() < before {
            let running = g
                .running
                .as_ref()
                .map(|r| r.namespace)
                .expect("a kept job is running");
            let epoch = g.epoch_for(running);
            g.running.as_mut().expect("a kept job is running").epoch = epoch;
        }
        for j in jobs {
            crate::test_seam::note(crate::test_seam::Seen::TileBatchSubmitted {
                level: j.grid.level,
                tiles_on_screen: j.tiles_on_screen(),
            });
            let epoch = g.epoch_for(j.grid.namespace);
            g.pending.push_back(Queued { epoch, job: j });
        }
        g.put_the_visible_work_first(view.grid.namespace);
        drop(g);
        self.shared.work.notify_one();
    }

    pub(crate) fn cancel(&self) {
        crate::test_seam::note(crate::test_seam::Seen::TileWorkCancelled);
        let mut g = self.shared.lock();
        g.cancel_all();
        g.pending.clear();
        g.completed.clear();
    }

    pub(crate) fn cancel_namespace(&self, ns: TileNamespace) {
        crate::test_seam::note(crate::test_seam::Seen::TileWorkCancelled);
        self.shared.lock().cancel_namespace(ns);
    }

    #[cfg(test)]
    pub(crate) fn holds_a_finished_batch(&self) -> bool {
        let g = self.shared.lock();
        g.running.is_none() && (g.completed.iter()).any(|f| g.is_finished_current(f))
    }

    #[cfg(test)]
    pub(crate) fn finish_as_the_worker_would(
        &self,
        result: Result<TileBatchResult, FailedTileBatch>,
    ) {
        let mut g = self.shared.lock();
        let namespace = match &result {
            Ok(batch) => batch.asked.grid.namespace,
            Err(failed) => failed.grid.namespace,
        };
        let cancellation = g.cancellation_for(namespace);
        g.completed.push(Finished {
            namespace,
            cancellation,
            result,
        });
    }

    pub(crate) fn drain_completed(&self) -> Vec<Result<TileBatchResult, FailedTileBatch>> {
        let mut g = self.shared.lock();
        let finished = std::mem::take(&mut g.completed);
        finished
            .into_iter()
            .filter(|f| g.is_finished_current(f))
            .map(|f| f.result)
            .collect()
    }

    pub(crate) fn is_busy(&self) -> bool {
        let g = self.shared.lock();
        g.running.is_some()
            || g.pending.iter().any(|q| g.is_queued_current(q))
            || g.completed.iter().any(|f| g.is_finished_current(f))
    }

    pub(crate) fn running_live_edit(&self) -> bool {
        self.shared
            .lock()
            .running
            .as_ref()
            .is_some_and(|r| r.is_live_edit)
    }

    #[cfg(test)]
    pub(crate) fn has_off_screen_work(&self) -> bool {
        let g = self.shared.lock();
        g.running.as_ref().is_some_and(|r| !r.is_visible)
            || g.pending
                .iter()
                .any(|q| !q.job.is_visible && g.is_queued_current(q))
    }

    pub(crate) fn has_visible_pending_for(&self, ns: TileNamespace) -> bool {
        let g = self.shared.lock();
        g.running
            .as_ref()
            .is_some_and(|r| r.is_visible && r.namespace == ns)
            || g.pending
                .iter()
                .any(|q| q.job.is_visible && q.job.grid.namespace == ns && g.is_queued_current(q))
    }
}

pub(crate) const TILE_WORKER_THREAD: &str = "prism-tiles";

fn run_tile_worker(shared: &TileShared) {
    loop {
        let job = {
            let mut g = shared.lock();
            loop {
                if g.closed {
                    return;
                }
                if let Some(job) = g.next_current_job() {
                    let namespace = job.grid.namespace;
                    g.running = Some(RunningBatch {
                        key: job.key(),
                        namespace,
                        epoch: g.epoch_for(namespace),
                        is_visible: job.is_visible,
                        is_live_edit: job.is_visible
                            && namespace == TileNamespace::Edited
                            && job.quality <= Quality::Interactive,
                    });
                    break job;
                }
                g = g.wait(&shared.work);
            }
        };

        let job_is_visible = job.is_visible;
        crate::test_seam::reached(crate::test_seam::At::TileBatchStarted);
        let res = guard(
            || {
                let stale = || job.life.ended() || !shared.running_is_still_current();
                if stale() {
                    return Ok(None);
                }
                let Some(out) = render_tile_batch_unless(&job.eng, &job, &stale)? else {
                    return Ok(None);
                };
                crate::test_seam::note(crate::test_seam::Seen::TileBatchRendered {
                    visible: job_is_visible,
                });
                Ok(Some(out))
            },
            |panic| panic,
        );

        let abandoned = matches!(res, Ok(None));
        if abandoned {
            crate::test_seam::reached(crate::test_seam::At::TileBatchAbandoned);
        }
        let wake = {
            let mut g = shared.lock();
            let Some(ran) = g.running.take() else {
                return;
            };
            if g.closed {
                return;
            }
            let current = g.is_current(ran.namespace, ran.epoch);
            if abandoned && current && !job.life.ended() {
                g.pending.push_front(Queued {
                    epoch: ran.epoch,
                    job,
                });
                continue;
            }
            let landed = match res {
                Ok(Some(batch)) if current => Some(Ok(batch)),
                Err(cause) if current => Some(Err(job.failed(cause))),
                _ => None,
            };
            let idle = !g.pending.iter().any(|q| g.is_queued_current(q));
            let pushed = landed.is_some();
            if let Some(result) = landed {
                let cancellation = g.cancellation_for(ran.namespace);
                g.completed.push(Finished {
                    namespace: ran.namespace,
                    cancellation,
                    result,
                });
            }
            (pushed || idle).then(|| g.wake.clone())
        };
        if let Some(app) = wake
            && let Err(panic) = guard(
                || {
                    app.wake();
                    Ok(())
                },
                |panic| panic,
            )
        {
            eprintln!("prism: the tile worker's waker panicked: {panic}");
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
    let pyramid = Pyramid::new(job.grid.frame_px);
    let level = job.grid.level;
    let r0 = pyramid
        .tile_px_rect(level, job.tx0, job.ty0)
        .ok_or_else(|| "tile batch: start tile out of bounds".to_string())?;
    let r1 = pyramid
        .tile_px_rect(level, job.tx1, job.ty1)
        .ok_or_else(|| "tile batch: end tile out of bounds".to_string())?;
    let ux0 = r0[0];
    let uy0 = r0[1];
    let ux1 = r1[0] + r1[2];
    let uy1 = r1[1] + r1[3];
    let region = Region::new(
        ux0 as i32,
        uy0 as i32,
        (ux1 - ux0) as i32,
        (uy1 - uy0) as i32,
    );
    let mut req = RenderRequest::full(job.scale)
        .develop_at(job.develop)
        .region(region);
    if job.binned {
        req = req.binned();
    }
    let t0 = std::time::Instant::now();
    let (tex, _) = match eng.render(
        &job.rec,
        &crate::render::preview_with(req, job.live, stale, job.priority()),
        Display,
    ) {
        Ok(r) => r,
        Err(prism_core::EngineError::Abandoned) => return Ok(None),
        Err(e) => return Err(e.to_string()),
    };
    let elapsed_ms = t0.elapsed().as_millis() as u64;
    let placed = (job.grid.namespace == TileNamespace::Edited).then(|| job.rec.clone());
    let mut placements = Vec::new();
    for ty in job.ty0..=job.ty1 {
        for tx in job.tx0..=job.tx1 {
            if let (Some(px_rect), Some(uv), Some(covers)) = (
                pyramid.tile_px_rect(level, tx, ty),
                pyramid.tile_uv(level, tx, ty),
                pyramid.tile_covers(level, tx, ty),
            ) {
                placements.push((tx, ty, px_rect, uv, covers));
            }
        }
    }
    let images = match placements.as_slice() {
        &[(.., covers)] if job.tx0 == job.tx1 && job.ty0 == job.ty1 => {
            vec![GpuImage::of(eng.gpu(), tex, placed, covers)]
        }
        _ => {
            let in_batch = |[px_x, px_y, tw, th]: [u32; 4]| {
                let (ox, oy) = (px_x - ux0, px_y - uy0);
                [ox, oy, ox + tw, oy + th]
            };
            let crops: Vec<([u32; 4], CoveredShare)> = placements
                .iter()
                .map(|&(_, _, px_rect, _, covers)| (in_batch(px_rect), covers))
                .collect();
            GpuImage::of(eng.gpu(), tex, placed.clone(), CoveredShare::ALL)
                .crop_all(eng, &crops, placed)
        }
    };
    let tiles = placements
        .into_iter()
        .zip(images)
        .map(|((tx, ty, _, uv, _), image)| TileResult {
            at: VersionedTile {
                tile: job.grid.tile(tx, ty),
                version: job.version,
            },
            uv,
            image,
        })
        .collect();

    Ok(Some(TileBatchResult {
        asked: job.ask(),
        generation: job.generation,
        elapsed_ms,
        tiles,
    }))
}

#[cfg(test)]
pub(crate) fn render_tile(eng: &Engine, job: &TileJob) -> Result<TileResult, String> {
    let [x0, y0, w, h] = job.px_rect;
    let region = Region::new(x0 as i32, y0 as i32, w as i32, h as i32);
    let req = RenderRequest::full(job.scale)
        .develop_at(job.develop)
        .region(region);
    let (tex, _) = eng
        .render(
            &job.rec,
            &prism_core::render::Render::preview(req, prism_core::render::NEVER_STALE),
            Display,
        )
        .map_err(|e| e.to_string())?;
    Ok(TileResult {
        at: job.at,
        uv: job.uv,
        image: GpuImage::of(
            eng.gpu(),
            tex,
            (job.at.tile.namespace == TileNamespace::Edited).then(|| job.rec.clone()),
            Pyramid::new(job.at.tile.frame_px)
                .tile_covers(job.at.tile.level, job.at.tile.tx, job.at.tile.ty)
                .unwrap_or(CoveredShare::ALL),
        ),
    })
}

pub(crate) struct OnScreen {
    pub(crate) protected: HashSet<TileRef>,
    pub(crate) crop: Option<CropView>,
    pub(crate) frame_px: crate::geometry::ImageSize,
    pub(crate) drawn: DrawnVersion,
    pub(crate) visible_uv: Option<crate::geometry::UvRect>,
}

impl OnScreen {
    #[cfg(test)]
    fn nothing() -> Self {
        Self {
            protected: HashSet::new(),
            crop: None,
            frame_px: ImageSize::EMPTY,
            drawn: DrawnVersion::default(),
            visible_uv: None,
        }
    }

    fn shows(&self, slot: &TileRef, uv: crate::geometry::UvRect) -> bool {
        slot.crop == self.crop
            && slot.frame_px == self.frame_px
            && self.visible_uv.is_some_and(|visible| uv.overlaps(visible))
    }
}
