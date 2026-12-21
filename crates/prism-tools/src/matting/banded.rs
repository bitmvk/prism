use super::{
    BG, FG, HARD_AT, NO_SITE, Tile, UNKNOWN, band_radius, bands_unsure_subject, dilate_ellipse,
    felzenszwalb_huttenlocher_1d, is_unsure, margin, ramp, refused_as_smaller_than_the_tile,
    rows_per_worker, tile_grid,
};
use prism_core::geom::Size;

pub trait MaskRows {
    fn size(&self) -> Size;
    fn span(&self, x: u32, y: u32, out: &mut [f32]);
}

pub struct MaskValues<'a> {
    pub values: &'a [f32],
    pub size: Size,
}

impl MaskValues<'_> {
    pub fn sample(&self, x: f32, y: f32) -> f32 {
        let (w, h) = (self.size.w as i64, self.size.h as i64);
        let (x, y) = (x - 0.5, y - 0.5);
        let (x0, y0) = (x.floor(), y.floor());
        let (fx, fy) = (x - x0, y - y0);
        let at = |i: i64, j: i64| self.values[(j.clamp(0, h - 1) * w + i.clamp(0, w - 1)) as usize];
        let (i, j) = (x0 as i64, y0 as i64);
        let top = at(i, j) + (at(i + 1, j) - at(i, j)) * fx;
        let bottom = at(i, j + 1) + (at(i + 1, j + 1) - at(i, j + 1)) * fx;
        top + (bottom - top) * fy
    }
}

pub struct Upsampled<'a> {
    pub coarse: MaskValues<'a>,
    pub size: Size,
}

impl MaskRows for Upsampled<'_> {
    fn size(&self) -> Size {
        self.size
    }

    fn span(&self, x: u32, y: u32, out: &mut [f32]) {
        let coarse = self.coarse.size;
        let (fx, fy) = (
            coarse.w as f32 / self.size.w as f32,
            coarse.h as f32 / self.size.h as f32,
        );
        for (i, o) in out.iter_mut().enumerate() {
            *o = self
                .coarse
                .sample(((x + i as u32) as f32 + 0.5) * fx, (y as f32 + 0.5) * fy);
        }
    }
}

impl MaskRows for MaskValues<'_> {
    fn size(&self) -> Size {
        self.size
    }

    fn span(&self, x: u32, y: u32, out: &mut [f32]) {
        let start = y as usize * self.size.w as usize + x as usize;
        out.copy_from_slice(&self.values[start..start + out.len()]);
    }
}

struct Bits {
    words: Vec<u64>,
    w: usize,
}

impl Bits {
    const WORD: usize = 64;

    fn new(w: usize, h: usize) -> Self {
        Self {
            words: vec![0; (w * h).div_ceil(Self::WORD)],
            w,
        }
    }

    fn set(&mut self, x: usize, y: usize) {
        let i = y * self.w + x;
        self.words[i / Self::WORD] |= 1 << (i % Self::WORD);
    }

    fn get(&self, x: usize, y: usize) -> bool {
        let i = y * self.w + x;
        self.words[i / Self::WORD] & (1 << (i % Self::WORD)) != 0
    }

    fn add(&mut self, more: &Bits) {
        assert_eq!(self.w, more.w, "bits of one mask");
        for (word, extra) in self.words.iter_mut().zip(&more.words) {
            *word |= extra;
        }
    }
}

#[derive(Clone, Copy, Debug)]
struct Area {
    x: usize,
    y: usize,
    w: usize,
    h: usize,
}

impl Area {
    fn spanning(x0: usize, y0: usize, x1: usize, y1: usize) -> Self {
        Self {
            x: x0,
            y: y0,
            w: x1 - x0,
            h: y1 - y0,
        }
    }

    fn contains(&self, x: usize, y: usize) -> bool {
        x >= self.x && y >= self.y && x < self.x + self.w && y < self.y + self.h
    }

    fn index(&self, x: usize, y: usize) -> usize {
        (y - self.y) * self.w + (x - self.x)
    }
}

struct Classified {
    hard: Bits,
    unsure: Bits,
    w: usize,
    h: usize,
}

impl Classified {
    fn of(mask: &dyn MaskRows) -> Self {
        let size = mask.size();
        let (w, h) = (size.w as usize, size.h as usize);
        let (mut hard, mut unsure_subject) = (Bits::new(w, h), Bits::new(w, h));
        let mut unsure = Bits::new(w, h);
        let mut unsure_subject_px = 0;
        let mut row = vec![0.0f32; w];
        for y in 0..h {
            mask.span(0, y as u32, &mut row);
            for (x, &v) in row.iter().enumerate() {
                match (v >= HARD_AT, is_unsure(v)) {
                    (true, true) => {
                        hard.set(x, y);
                        unsure_subject.set(x, y);
                        unsure_subject_px += 1;
                    }
                    (true, false) => hard.set(x, y),
                    (false, true) => unsure.set(x, y),
                    (false, false) => {}
                }
            }
        }
        if bands_unsure_subject(unsure_subject_px, size) {
            unsure.add(&unsure_subject);
        }
        Self { hard, unsure, w, h }
    }

    fn seeds_the_band(&self, x: usize, y: usize) -> bool {
        if self.unsure.get(x, y) {
            return true;
        }
        let (mut any, mut all) = (false, true);
        for yy in y.saturating_sub(1)..(y + 2).min(self.h) {
            for xx in x.saturating_sub(1)..(x + 2).min(self.w) {
                let b = self.hard.get(xx, yy);
                any |= b;
                all &= b;
            }
        }
        any && !all
    }

    fn sure(&self, x: usize, y: usize) -> u8 {
        if self.hard.get(x, y) { FG } else { BG }
    }
}

struct Band {
    area: Area,
    trimap: Vec<u8>,
}

impl Band {
    fn around_the_seeds(c: &Classified, r: usize) -> Option<Self> {
        let (mut x0, mut y0, mut x1, mut y1) = (usize::MAX, usize::MAX, 0, 0);
        let mut seeded = Bits::new(c.w, c.h);
        for y in 0..c.h {
            for x in 0..c.w {
                if c.seeds_the_band(x, y) {
                    seeded.set(x, y);
                    (x0, y0, x1, y1) = (x0.min(x), y0.min(y), x1.max(x + 1), y1.max(y + 1));
                }
            }
        }
        if x0 == usize::MAX {
            return None;
        }
        let area = Area::spanning(
            x0.saturating_sub(r),
            y0.saturating_sub(r),
            (x1 + r).min(c.w),
            (y1 + r).min(c.h),
        );
        let mut seeds = vec![false; area.w * area.h];
        for y in y0..y1 {
            for x in x0..x1 {
                seeds[area.index(x, y)] = seeded.get(x, y);
            }
        }
        drop(seeded);
        let unknown = dilate_ellipse(&seeds, Size::new(area.w as u32, area.h as u32), r as u32);
        drop(seeds);
        let mut trimap = Vec::with_capacity(area.w * area.h);
        for y in area.y..area.y + area.h {
            for x in area.x..area.x + area.w {
                trimap.push(if unknown[area.index(x, y)] {
                    UNKNOWN
                } else {
                    c.sure(x, y)
                });
            }
        }
        Some(Self { area, trimap })
    }

    fn at(&self, c: &Classified, x: usize, y: usize) -> u8 {
        if self.area.contains(x, y) {
            self.trimap[self.area.index(x, y)]
        } else {
            c.sure(x, y)
        }
    }

    fn holds_unknown_in(&self, tile: Area) -> bool {
        let (x0, y0) = (tile.x.max(self.area.x), tile.y.max(self.area.y));
        let (x1, y1) = (
            (tile.x + tile.w).min(self.area.x + self.area.w),
            (tile.y + tile.h).min(self.area.y + self.area.h),
        );
        (y0..y1).any(|y| (x0..x1).any(|x| self.trimap[self.area.index(x, y)] == UNKNOWN))
    }
}

const NOT_REACHED: u16 = u16::MAX;
const INF: f64 = 1e20;

struct ColumnDistances {
    rows: Area,
    rows_to_a_site: Option<Vec<u16>>,
}

impl ColumnDistances {
    fn to(kind: u8, c: &Classified, band: &Band, rows: Area) -> Self {
        let (w, h) = (c.w, c.h);
        assert!(
            h < NOT_REACHED as usize,
            "a column distance fits a u16 below the not-reached marker"
        );
        let rows = Area {
            x: 0,
            y: rows.y,
            w,
            h: rows.h,
        };
        let rows_end = rows.y + rows.h;
        let mut plane = vec![NOT_REACHED; w * rows.h];
        let mut any_site = false;
        let mut nearest_site_y = vec![None::<usize>; w];
        for y in 0..rows_end {
            for (x, last) in nearest_site_y.iter_mut().enumerate() {
                if band.at(c, x, y) == kind {
                    *last = Some(y);
                    any_site = true;
                }
                if let (Some(site), true) = (*last, y >= rows.y) {
                    plane[rows.index(x, y)] = (y - site) as u16;
                }
            }
        }
        nearest_site_y.fill(None);
        for y in (rows.y..h).rev() {
            for (x, next) in nearest_site_y.iter_mut().enumerate() {
                if band.at(c, x, y) == kind {
                    *next = Some(y);
                    any_site = true;
                }
                if let (Some(site), true) = (*next, y < rows_end) {
                    let below = &mut plane[rows.index(x, y)];
                    *below = (*below).min((site - y) as u16);
                }
            }
        }
        Self {
            rows,
            rows_to_a_site: any_site.then_some(plane),
        }
    }

    fn row_distances(&self, y: usize, columns: Area, scratch: &mut RowScratch, out: &mut [f32]) {
        let Some(plane) = &self.rows_to_a_site else {
            out.fill(NO_SITE);
            return;
        };
        let w = self.rows.w;
        for x in 0..w {
            scratch.f[x] = match plane[self.rows.index(x, y)] {
                NOT_REACHED => INF,
                dy => f64::from(dy) * f64::from(dy),
            };
        }
        felzenszwalb_huttenlocher_1d(&scratch.f, &mut scratch.d, &mut scratch.v, &mut scratch.z);
        for (i, o) in out.iter_mut().enumerate() {
            *o = scratch.d[columns.x + i].sqrt() as f32;
        }
    }

    fn rows_distances(&self, first_row: usize, columns: Area, out: &mut [f32]) {
        let per_worker = rows_per_worker(out.len() / columns.w);
        std::thread::scope(|scope| {
            for (chunk, out) in out.chunks_mut(per_worker * columns.w).enumerate() {
                scope.spawn(move || {
                    let mut scratch = RowScratch::of(self.rows.w);
                    for (j, out) in out.chunks_mut(columns.w).enumerate() {
                        self.row_distances(
                            first_row + chunk * per_worker + j,
                            columns,
                            &mut scratch,
                            out,
                        );
                    }
                });
            }
        });
    }
}

struct RowScratch {
    f: Vec<f64>,
    d: Vec<f64>,
    v: Vec<usize>,
    z: Vec<f64>,
}

impl RowScratch {
    fn of(w: usize) -> Self {
        Self {
            f: vec![0.0; w],
            d: vec![0.0; w],
            v: vec![0; w],
            z: vec![0.0; w + 1],
        }
    }
}

pub fn matte(
    mask: &dyn MaskRows,
    tile: u32,
    mut run: impl FnMut(Tile<'_>) -> Result<Vec<f32>, String>,
) -> Result<Vec<f32>, String> {
    let size = mask.size();
    if size.w < tile || size.h < tile {
        return Err(refused_as_smaller_than_the_tile(size, tile));
    }
    let c = Classified::of(mask);
    let (w, h) = (c.w, c.h);
    let Some(band) = Band::around_the_seeds(&c, band_radius(size) as usize) else {
        return Ok((0..h)
            .flat_map(|y| (0..w).map(move |x| (y, x)))
            .map(|(y, x)| sure_value(c.sure(x, y)))
            .collect());
    };
    let (t, m) = (tile as usize, margin(tile));
    let tiles: Vec<Area> = (tile_grid(size.h, tile, m).into_iter())
        .flat_map(|y| {
            tile_grid(size.w, tile, m).into_iter().map(move |x| Area {
                x: x as usize,
                y: y as usize,
                w: t,
                h: t,
            })
        })
        .filter(|a| band.holds_unknown_in(*a))
        .collect();
    let covered = tiles.iter().fold(None, |acc: Option<Area>, a| {
        Some(match acc {
            None => *a,
            Some(b) => Area::spanning(
                b.x.min(a.x),
                b.y.min(a.y),
                (b.x + b.w).max(a.x + a.w),
                (b.y + b.h).max(a.y + a.h),
            ),
        })
    });
    let mut out: Vec<f32> = vec![0.0; w * h];
    if let Some(covered) = covered {
        let to_bg = ColumnDistances::to(BG, &c, &band, covered);
        let to_fg = ColumnDistances::to(FG, &c, &band, covered);
        let mut band_rows: Option<(usize, Vec<f32>)> = None;
        let mut crop = vec![0.0f32; 2 * t * t];
        let mut coarse = vec![0.0f32; t * t];
        let blended: Vec<BlendedTile> = tiles
            .iter()
            .map(|a| BlendedTile::at(*a, tile, m, size))
            .collect();
        for BlendedTile {
            area: a,
            down: wy,
            across: wx,
        } in &blended
        {
            if band_rows.as_ref().is_none_or(|(y, _)| *y != a.y) {
                let mut rows = band_rows
                    .take()
                    .map(|(_, r)| r)
                    .unwrap_or_else(|| vec![0.0; 2 * t * covered.w]);
                let (bg, fg) = rows.split_at_mut(t * covered.w);
                to_bg.rows_distances(a.y, covered, bg);
                to_fg.rows_distances(a.y, covered, fg);
                band_rows = Some((a.y, rows));
            }
            let rows = &band_rows.as_ref().expect("filled for this tile's rows").1;
            for kind in 0..2 {
                for j in 0..t {
                    let src = kind * t * covered.w + j * covered.w + (a.x - covered.x);
                    crop[kind * t * t + j * t..kind * t * t + (j + 1) * t]
                        .copy_from_slice(&rows[src..src + t]);
                }
            }
            for j in 0..t {
                mask.span(
                    a.x as u32,
                    (a.y + j) as u32,
                    &mut coarse[j * t..(j + 1) * t],
                );
            }
            let alpha = run(Tile {
                x: a.x as u32,
                y: a.y as u32,
                size: tile,
                dist: &crop,
                coarse: &coarse,
            })?;
            if alpha.len() != t * t {
                return Err(format!(
                    "the matting model returned {} values for a {tile} px tile",
                    alpha.len()
                ));
            }
            for j in 0..t {
                for i in 0..t {
                    let k = wy[j] * wx[i];
                    out[(a.y + j) * w + a.x + i] += alpha[j * t + i] * k;
                }
            }
        }
        drop((to_bg, to_fg, band_rows));
        let mut tiles_on_this_row: Vec<&BlendedTile> = Vec::with_capacity(blended.len());
        let in_band = |y: usize| y >= band.area.y && y < band.area.y + band.area.h;
        for y in 0..h {
            let row = &mut out[y * w..(y + 1) * w];
            if !in_band(y) {
                for (x, o) in row.iter_mut().enumerate() {
                    *o = sure_value(c.sure(x, y));
                }
                continue;
            }
            tiles_on_this_row.clear();
            tiles_on_this_row
                .extend((blended.iter()).filter(|b| y >= b.area.y && y < b.area.y + t));
            for (x, o) in row.iter_mut().enumerate() {
                *o = match band.at(&c, x, y) {
                    UNKNOWN => {
                        (*o / blend_weight_at(&tiles_on_this_row, x, y).max(1e-6)).clamp(0.0, 1.0)
                    }
                    sure => sure_value(sure),
                };
            }
        }
    } else {
        for y in 0..h {
            for x in 0..w {
                out[y * w + x] = sure_value(band.at(&c, x, y));
            }
        }
    }
    Ok(out)
}

struct BlendedTile {
    area: Area,
    down: Vec<f32>,
    across: Vec<f32>,
}

impl BlendedTile {
    fn at(area: Area, tile: u32, m: u32, size: Size) -> Self {
        let t = tile as usize;
        Self {
            area,
            down: ramp(tile, m, area.y > 0, area.y + t < size.h as usize),
            across: ramp(tile, m, area.x > 0, area.x + t < size.w as usize),
        }
    }
}

fn blend_weight_at(tiles_on_the_row: &[&BlendedTile], x: usize, y: usize) -> f32 {
    let mut sum = 0.0f32;
    for b in tiles_on_the_row
        .iter()
        .filter(|b| x >= b.area.x && x < b.area.x + b.area.w)
    {
        sum += b.down[y - b.area.y] * b.across[x - b.area.x];
    }
    sum
}

fn sure_value(kind: u8) -> f32 {
    if kind == FG { 1.0 } else { 0.0 }
}
