//! Edge refinement by matting (FBA Matting, `docs/research/ai-mask-models.md` section 9):
//! the CPU side of it. A coarse mask becomes a trimap (sure foreground, sure background,
//! an unknown band along the outline); the matting model predicts alpha in the band from
//! the photo and the trimap's distance maps, one fixed-size tile at a time; the tiles are
//! blended and set into the trimap's 0 / 1.
//!
//! Everything here follows the study's reference script (`models/export/fba_litert.py` on
//! the `fba` branch: `trimap`, `distances`, `tile_grid`, `tiles`, `ramp`, `run_tiled`,
//! `finish`), so the app's alpha matches the study's numbers. The model itself is the
//! caller's ([`matte`] takes a function running one tile).

use prism_core::geom::Size;

/// A trimap pixel: sure background, unknown (the band the model refines), sure foreground.
pub const BG: u8 = 0;
pub const UNKNOWN: u8 = 1;
pub const FG: u8 = 2;

/// A mask value counted as foreground (`hard` in the study's recipe).
const HARD_AT: f32 = 0.5;
/// Mask values strictly between these are unsure: the band grows around them.
const UNSURE: (f32, f32) = (0.02, 0.98);
/// Distance written where the photo has no sure pixel of a kind (the study's value; the
/// model clamps distances at 512 px, where its Gaussians are 0).
const NO_SITE: f32 = 1e4;

/// The tile sizes matting files come in.
pub const TILES: [u32; 2] = [512, 1024];

/// Unknown-band radius at an image of `size`: 16 px at a 2000 px long edge (the owner's
/// CPU trial), in proportion to the long edge, at least 2.
pub fn band_radius(size: Size) -> u32 {
    ((16.0 * size.w.max(size.h) as f64 / 2000.0).round_ties_even() as u32).max(2)
}

/// Context a tile of `tile` px keeps around the part of it that is used (study 9.3): 64 px
/// at 512, 128 at 1024.
pub fn margin(tile: u32) -> u32 {
    tile / 8
}

/// The tile size for an image of `size`, from the sizes `available`: 1024 when both sides
/// are at least 1024, else 512. A tile is never larger than the image (padding hurts
/// badly, study 9.3), so `None` when no available size fits.
pub fn tile_for(size: Size, available: &[u32]) -> Option<u32> {
    let short = size.w.min(size.h);
    let mut sizes: Vec<u32> = available.iter().copied().filter(|t| *t <= short).collect();
    sizes.sort_unstable();
    sizes.last().copied()
}

/// The trimap of `mask` (0..1, `size` px, row-major) with band radius `r` (the study's
/// recipe, at the mask's resolution):
/// - `hard = mask ≥ 0.5`, `unsure = 0.02 < mask < 0.98`;
/// - `jump`: pixels where a 3 × 3 dilate of `hard` differs from a 3 × 3 erode;
/// - `unknown = dilate(jump | (unsure & !hard), ellipse of radius r)`;
/// - the rest is [`FG`] where hard, else [`BG`].
///
/// Morphology matches OpenCV's: pixels outside the image take no part, and the ellipse is
/// `cv2.getStructuringElement(MORPH_ELLIPSE, (2r + 1, 2r + 1))`.
pub fn trimap(mask: &[f32], size: Size, r: u32) -> Vec<u8> {
    let (w, h) = (size.w as usize, size.h as usize);
    assert_eq!(mask.len(), w * h, "mask size");
    let hard: Vec<bool> = mask.iter().map(|v| *v >= HARD_AT).collect();
    // seed = jump | (unsure & !hard). With a binary `hard`, the 3 × 3 dilate and erode
    // differ exactly where the neighbourhood (inside the image) holds both values.
    let mut seed = vec![false; w * h];
    for y in 0..h {
        for x in 0..w {
            let i = y * w + x;
            let v = mask[i];
            if !hard[i] && v > UNSURE.0 && v < UNSURE.1 {
                seed[i] = true;
                continue;
            }
            let (mut any, mut all) = (false, true);
            for yy in y.saturating_sub(1)..(y + 2).min(h) {
                for xx in x.saturating_sub(1)..(x + 2).min(w) {
                    let b = hard[yy * w + xx];
                    any |= b;
                    all &= b;
                }
            }
            seed[i] = any && !all;
        }
    }
    let unknown = dilate_ellipse(&seed, size, r);
    (0..w * h)
        .map(|i| match (unknown[i], hard[i]) {
            (true, _) => UNKNOWN,
            (false, true) => FG,
            (false, false) => BG,
        })
        .collect()
}

/// Half-widths of OpenCV's ellipse of radius `r`, per row offset `-r..=r`:
/// `round(sqrt(r² - dy²))`.
fn ellipse_rows(r: u32) -> Vec<usize> {
    let r = r as i64;
    (-r..=r)
        .map(|dy| (((r * r - dy * dy) as f64).sqrt()).round_ties_even() as usize)
        .collect()
}

/// `seed` dilated by the ellipse of radius `r`: true where a seed pixel lies within the
/// ellipse centred on it. Uses per-row prefix counts, so each pixel costs `2r + 1` lookups.
fn dilate_ellipse(seed: &[bool], size: Size, r: u32) -> Vec<bool> {
    let (w, h) = (size.w as usize, size.h as usize);
    let rows = ellipse_rows(r);
    let r = r as usize;
    // prefix[y][x] = seed pixels in row y before x.
    let mut prefix = vec![0u32; h * (w + 1)];
    let mut row_any = vec![false; h];
    for y in 0..h {
        let p = &mut prefix[y * (w + 1)..(y + 1) * (w + 1)];
        for x in 0..w {
            p[x + 1] = p[x] + seed[y * w + x] as u32;
        }
        row_any[y] = p[w] > 0;
    }
    let mut out = vec![false; w * h];
    for y in 0..h {
        let ys = y.saturating_sub(r)..(y + r + 1).min(h);
        if !ys.clone().any(|yy| row_any[yy]) {
            continue;
        }
        for x in 0..w {
            out[y * w + x] = ys.clone().any(|yy| {
                let half = rows[yy + r - y];
                let p = &prefix[yy * (w + 1)..];
                p[(x + half + 1).min(w)] > p[x.saturating_sub(half)]
            });
        }
    }
    out
}

/// Exact Euclidean distance, in px, from each pixel to the nearest `site` (0 on one), by
/// Felzenszwalb and Huttenlocher's separable transform: linear in the pixel count. Without
/// any site, every distance is [`NO_SITE`].
pub fn edt(site: &[bool], size: Size) -> Vec<f32> {
    let (w, h) = (size.w as usize, size.h as usize);
    assert_eq!(site.len(), w * h, "site map size");
    if !site.iter().any(|s| *s) {
        return vec![NO_SITE; w * h];
    }
    const INF: f64 = 1e20;
    let n = w.max(h);
    let (mut f, mut d) = (vec![0.0f64; n], vec![0.0f64; n]);
    let (mut v, mut z) = (vec![0usize; n], vec![0.0f64; n + 1]);
    // Columns, then rows over the columns' squared distances.
    let mut sq = vec![0.0f64; w * h];
    for x in 0..w {
        for y in 0..h {
            f[y] = if site[y * w + x] { 0.0 } else { INF };
        }
        dt_1d(&f[..h], &mut d[..h], &mut v, &mut z);
        for y in 0..h {
            sq[y * w + x] = d[y];
        }
    }
    let mut out = vec![0.0f32; w * h];
    for y in 0..h {
        f[..w].copy_from_slice(&sq[y * w..(y + 1) * w]);
        dt_1d(&f[..w], &mut d[..w], &mut v, &mut z);
        for x in 0..w {
            out[y * w + x] = d[x].sqrt() as f32;
        }
    }
    out
}

/// One axis of [`edt`]: `d[q] = min_p (q - p)² + f[p]`, by the lower envelope of the
/// parabolas rooted at each `p` (`v` their roots, `z` the boundaries between them).
fn dt_1d(f: &[f64], d: &mut [f64], v: &mut [usize], z: &mut [f64]) {
    let n = f.len();
    let mut k = 0usize;
    v[0] = 0;
    z[0] = f64::NEG_INFINITY;
    z[1] = f64::INFINITY;
    for q in 1..n {
        let qf = q as f64;
        loop {
            let p = v[k] as f64;
            let s = ((f[q] + qf * qf) - (f[v[k]] + p * p)) / (2.0 * qf - 2.0 * p);
            if s <= z[k] {
                // z[0] is -inf, so k never goes below 0 here.
                k -= 1;
                continue;
            }
            k += 1;
            v[k] = q;
            z[k] = s;
            z[k + 1] = f64::INFINITY;
            break;
        }
    }
    k = 0;
    for (q, out) in d.iter_mut().enumerate().take(n) {
        while z[k + 1] < q as f64 {
            k += 1;
        }
        let dq = q as f64 - v[k] as f64;
        *out = dq * dq + f[v[k]];
    }
}

/// The model's `dist` input over the whole image, `[2, H, W]`: channel 0 the distance to
/// the nearest sure-background pixel, channel 1 to the nearest sure-foreground one. Over
/// the whole image, not per tile: per tile, values near the tile edges would change.
pub fn distances(trimap: &[u8], size: Size) -> Vec<f32> {
    let mut out = edt(&trimap.iter().map(|t| *t == BG).collect::<Vec<_>>(), size);
    out.extend(edt(
        &trimap.iter().map(|t| *t == FG).collect::<Vec<_>>(),
        size,
    ));
    out
}

/// Tile starts along an axis `length` px long: the first at 0, the last at `length - t`,
/// spaced at most `t - 2m` apart (evenly, rounded as Python's `round`).
pub fn tile_grid(length: u32, t: u32, m: u32) -> Vec<u32> {
    if length <= t {
        return vec![0];
    }
    let span = (length - t) as f64;
    let n = (span / (t - 2 * m) as f64).ceil() as u32 + 1;
    (0..n)
        .map(|i| (i as f64 * span / (n - 1) as f64).round_ties_even() as u32)
        .collect()
}

/// Top-left corners `(x, y)` of the `t` × `t` tiles holding unknown pixels, row by row.
/// The image must be at least `t` px on both sides.
pub fn tiles(trimap: &[u8], size: Size, t: u32, m: u32) -> Vec<(u32, u32)> {
    let w = size.w as usize;
    let mut out = Vec::new();
    for y in tile_grid(size.h, t, m) {
        for x in tile_grid(size.w, t, m) {
            let any = (y..y + t).any(|yy| {
                let row = yy as usize * w;
                trimap[row + x as usize..row + (x + t) as usize].contains(&UNKNOWN)
            });
            if any {
                out.push((x, y));
            }
        }
    }
    out
}

/// Blend weight along a tile axis `n` px long with margin `m`: 0 on the outer `m / 2` px
/// (pure context), rising linearly to 1 over the next `m / 2`. Sides on the image's border
/// (`lo` / `hi` false) are not ramped.
pub fn ramp(n: u32, m: u32, lo: bool, hi: bool) -> Vec<f32> {
    let h = m as f32 / 2.0;
    (0..n)
        .map(|d| {
            let mut w = 1.0f32;
            if lo {
                w = w.min(((d as f32 - h + 1.0) / h).clamp(0.0, 1.0));
            }
            if hi {
                w = w.min((((n - 1 - d) as f32 - h + 1.0) / h).clamp(0.0, 1.0));
            }
            w
        })
        .collect()
}

/// One tile for the matting model: its top-left corner and size in the image, and its
/// crop of [`distances`] (`[2, t, t]`). The caller crops the photo itself.
pub struct Tile<'a> {
    pub x: u32,
    pub y: u32,
    pub size: u32,
    pub dist: &'a [f32],
}

/// Refines `coarse` (0..1, `size` px) by matting with `tile` px tiles: builds the trimap
/// and distance maps, runs `run` on each tile holding band pixels (it returns the tile's
/// alpha, `tile × tile` values), blends the tiles ([`ramp`]) and returns alpha: the blend
/// in the band, 0 or 1 outside it. `size` must be at least `tile` on both sides.
pub fn matte(
    coarse: &[f32],
    size: Size,
    tile: u32,
    mut run: impl FnMut(Tile<'_>) -> Result<Vec<f32>, String>,
) -> Result<Vec<f32>, String> {
    let tri = trimap(coarse, size, band_radius(size));
    let dist = distances(&tri, size);
    matte_with(&tri, &dist, size, tile, &mut run)
}

/// [`matte`] from a ready trimap and its [`distances`] (the performance test fixes them).
pub fn matte_with(
    tri: &[u8],
    dist: &[f32],
    size: Size,
    tile: u32,
    run: &mut dyn FnMut(Tile<'_>) -> Result<Vec<f32>, String>,
) -> Result<Vec<f32>, String> {
    let (w, h) = (size.w as usize, size.h as usize);
    if size.w < tile || size.h < tile {
        return Err(format!(
            "a {}×{} image is smaller than a {tile} px matting tile",
            size.w, size.h
        ));
    }
    let m = margin(tile);
    let t = tile as usize;
    let mut acc = vec![0.0f32; w * h];
    let mut wsum = vec![0.0f32; w * h];
    let mut crop = vec![0.0f32; 2 * t * t];
    for (x, y) in tiles(tri, size, tile, m) {
        let (x0, y0) = (x as usize, y as usize);
        for c in 0..2 {
            for j in 0..t {
                let src = c * w * h + (y0 + j) * w + x0;
                crop[c * t * t + j * t..c * t * t + (j + 1) * t]
                    .copy_from_slice(&dist[src..src + t]);
            }
        }
        let alpha = run(Tile {
            x,
            y,
            size: tile,
            dist: &crop,
        })?;
        if alpha.len() != t * t {
            return Err(format!(
                "the matting model returned {} values for a {tile} px tile",
                alpha.len()
            ));
        }
        let wy = ramp(tile, m, y > 0, y + tile < size.h);
        let wx = ramp(tile, m, x > 0, x + tile < size.w);
        for j in 0..t {
            for i in 0..t {
                let k = wy[j] * wx[i];
                let o = (y0 + j) * w + x0 + i;
                acc[o] += alpha[j * t + i] * k;
                wsum[o] += k;
            }
        }
    }
    Ok(compose(tri, &acc, &wsum))
}

/// A coarse-mask value [`guard`] counts as sure subject.
const GUARD_SURE: f32 = 0.9;
/// The share of a tile's sure-subject pixels that may come back below 0.5 before
/// [`guard`] steps in. Hair tiles drop at most about 3% (the gaps between strands); a
/// tile the model misread drops 40% or more.
const GUARD_DROP: f32 = 0.05;
/// Coarse values over which a guarded tile's floor rises from 0 to 1.
const GUARD_RAMP: (f32, f32) = (0.7, 0.9);

/// Checks one tile's `alpha` from a matting file that reads no trimap (MODNet) against
/// the `coarse` mask's values on the tile (same size). Such a file sees only the tile, so
/// a tile holding part of a body without a face can come back as background in large
/// patches. When more than [`GUARD_DROP`] of the pixels the coarse mask is sure are
/// subject come back below 0.5, the tile's alpha is floored by the coarse mask (0 below
/// 0.7, rising to 1 at 0.9), so it keeps the model's strands outside the coarse
/// subject and the coarse mask's subject inside it. Tiles that pass are left as they are.
pub fn guard(alpha: &mut [f32], coarse: &[f32]) {
    let (mut sure, mut dropped) = (0usize, 0usize);
    for (a, c) in alpha.iter().zip(coarse) {
        if *c >= GUARD_SURE {
            sure += 1;
            dropped += usize::from(*a < HARD_AT);
        }
    }
    if dropped as f32 <= GUARD_DROP * sure as f32 {
        return;
    }
    let (lo, hi) = GUARD_RAMP;
    for (a, c) in alpha.iter_mut().zip(coarse) {
        *a = a.max(((c - lo) / (hi - lo)).clamp(0.0, 1.0));
    }
}

/// Final alpha: the blended tiles (`acc / wsum`) on unknown pixels, 0 / 1 on sure ones.
fn compose(tri: &[u8], acc: &[f32], wsum: &[f32]) -> Vec<f32> {
    (0..tri.len())
        .map(|i| match tri[i] {
            UNKNOWN => (acc[i] / wsum[i].max(1e-6)).clamp(0.0, 1.0),
            FG => 1.0,
            _ => 0.0,
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn brute_edt(site: &[bool], size: Size) -> Vec<f32> {
        let (w, h) = (size.w as i64, size.h as i64);
        (0..h * w)
            .map(|i| {
                let (x, y) = (i % w, i / w);
                (0..h * w)
                    .filter(|j| site[*j as usize])
                    .map(|j| (((j % w - x).pow(2) + (j / w - y).pow(2)) as f32).sqrt())
                    .fold(f32::INFINITY, f32::min)
            })
            .collect()
    }

    #[test]
    fn edt_matches_brute_force() {
        let size = Size::new(37, 23);
        // A pseudo-random scatter of sites, plus a dense blob.
        let mut seed = 12345u32;
        let site: Vec<bool> = (0..37 * 23)
            .map(|i| {
                seed = seed.wrapping_mul(1_103_515_245).wrapping_add(12345);
                (seed >> 16).is_multiple_of(97) || (i % 37 > 25 && i / 37 > 15)
            })
            .collect();
        let got = edt(&site, size);
        let want = brute_edt(&site, size);
        for (g, w) in got.iter().zip(&want) {
            assert!((g - w).abs() < 1e-4, "{g} vs {w}");
        }
        // A single site: distances are exact radii.
        let mut one = vec![false; 37 * 23];
        one[0] = true;
        assert_eq!(edt(&one, size)[3 * 37 + 4], 5.0);
        assert!(edt(&[false; 6], Size::new(3, 2)).iter().all(|d| *d == NO_SITE));
    }

    #[test]
    fn ellipse_is_opencvs() {
        // cv2.getStructuringElement(cv2.MORPH_ELLIPSE, (7, 7)) row widths: 1, 5, 5, 7, ...
        assert_eq!(ellipse_rows(3), [0, 2, 3, 3, 3, 2, 0]);
        assert_eq!(ellipse_rows(2), [0, 2, 2, 2, 0]);
        let r16 = [0, 6, 8, 9, 11, 12, 12, 13, 14, 14, 15, 15, 15, 16, 16, 16, 16];
        assert_eq!(ellipse_rows(16)[..17], r16);
    }

    #[test]
    fn trimap_bands_the_outline() {
        // A hard-edged square, x and y in 10..30 of a 40×40 mask; band radius 3.
        let size = Size::new(40, 40);
        let mask: Vec<f32> = (0..1600)
            .map(|i| {
                let (x, y) = (i % 40, i / 40);
                ((10..30).contains(&x) && (10..30).contains(&y)) as u32 as f32
            })
            .collect();
        let t = trimap(&mask, size, 3);
        let at = |x: usize, y: usize| t[y * 40 + x];
        assert_eq!(at(20, 20), FG);
        assert_eq!(at(2, 2), BG);
        // The jump is the 2 px across the edge (x 9 and 10); the band reaches 3 px beyond.
        assert_eq!(at(9, 20), UNKNOWN);
        assert_eq!(at(10, 20), UNKNOWN);
        assert_eq!(at(6, 20), UNKNOWN);
        assert_eq!(at(5, 20), BG);
        assert_eq!(at(13, 20), UNKNOWN);
        assert_eq!(at(14, 20), FG);
        // A soft value outside the subject seeds the band too; one inside does not.
        let mut soft = vec![0.0f32; 1600];
        soft[20 * 40 + 20] = 0.3;
        let t = trimap(&soft, size, 2);
        assert_eq!(t[20 * 40 + 22], UNKNOWN);
        assert_eq!(t[20 * 40 + 23], BG);
        let mut solid = vec![1.0f32; 1600];
        solid[20 * 40 + 20] = 0.7;
        assert!(trimap(&solid, size, 2).iter().all(|v| *v == FG));
    }

    #[test]
    fn band_radius_scales_with_the_long_edge() {
        assert_eq!(band_radius(Size::new(2000, 1333)), 16);
        assert_eq!(band_radius(Size::new(1500, 3072)), 25);
        assert_eq!(band_radius(Size::new(100, 80)), 2);
    }

    #[test]
    fn tile_plan_follows_the_study() {
        // fba_litert.tile_grid(2000, 512, 64) and (1333, 1024, 128).
        assert_eq!(tile_grid(2000, 512, 64), [0, 372, 744, 1116, 1488]);
        assert_eq!(tile_grid(1333, 1024, 128), [0, 309]);
        assert_eq!(tile_grid(512, 512, 64), [0]);
        // Neighbours overlap by at least 2m.
        for (len, t) in [(2000, 512), (3072, 1024), (777, 512)] {
            let g = tile_grid(len, t, margin(t));
            assert_eq!(*g.last().unwrap(), len - t);
            assert!(g.windows(2).all(|p| p[1] - p[0] <= t - 2 * margin(t)));
        }
        assert_eq!(tile_for(Size::new(2000, 1333), &[512, 1024]), Some(1024));
        assert_eq!(tile_for(Size::new(2000, 900), &[512, 1024]), Some(512));
        assert_eq!(tile_for(Size::new(2000, 900), &[1024]), None);
        assert_eq!(tile_for(Size::new(2000, 1333), &[512]), Some(512));
        assert_eq!(tile_for(Size::new(500, 1333), &[512, 1024]), None);
    }

    #[test]
    fn tiles_skip_those_without_band_pixels() {
        let size = Size::new(1000, 600);
        let mut tri = vec![BG; 1000 * 600];
        tri[300 * 1000 + 10] = UNKNOWN; // Only the left column of tiles.
        let got = tiles(&tri, size, 512, 64);
        assert_eq!(got, [(0, 0), (0, 88)]);
    }

    #[test]
    fn ramp_is_zero_then_rises_over_half_the_margin() {
        let w = ramp(16, 8, true, true);
        assert_eq!(&w[..8], &[0.0, 0.0, 0.0, 0.0, 0.25, 0.5, 0.75, 1.0]);
        assert_eq!(&w[8..], &[1.0, 0.75, 0.5, 0.25, 0.0, 0.0, 0.0, 0.0]);
        assert!(ramp(16, 8, false, false).iter().all(|v| *v == 1.0));
    }

    #[test]
    fn overlapping_tiles_blend_to_the_same_constant_and_sure_pixels_stay_0_or_1() {
        // A vertical edge at x = 600 of a 1200×512 image: only the middle tile of three
        // (x 344..856) holds its band (r = 10 px).
        let size = Size::new(1200, 512);
        let coarse: Vec<f32> = (0..1200 * 512)
            .map(|i| ((i % 1200) < 600) as u32 as f32)
            .collect();
        let mut seen = Vec::new();
        let alpha = matte(&coarse, size, 512, |t| {
            seen.push((t.x, t.y));
            assert_eq!(t.dist.len(), 2 * 512 * 512);
            Ok(vec![0.4; 512 * 512])
        })
        .unwrap();
        assert_eq!(seen, [(344, 0)]);
        let tri = trimap(&coarse, size, band_radius(size));
        for (i, a) in alpha.iter().enumerate() {
            match tri[i] {
                UNKNOWN => assert!((a - 0.4).abs() < 1e-5, "{a}"),
                FG => assert_eq!(*a, 1.0),
                _ => assert_eq!(*a, 0.0),
            }
        }
    }

    #[test]
    fn the_blend_weights_each_tile_by_its_ramps() {
        // Two tiles across 600 px (512 px tiles, margin 64): x 0..512 and 88..600. In
        // their overlap, tile A's right ramp falls as tile B's left ramp rises.
        let size = Size::new(600, 512);
        let tri = vec![UNKNOWN; 600 * 512];
        let dist = vec![0.0; 2 * 600 * 512];
        let mut run = |t: Tile<'_>| Ok(vec![if t.x == 0 { 0.0 } else { 1.0 }; 512 * 512]);
        let alpha = matte_with(&tri, &dist, size, 512, &mut run).unwrap();
        let wa = ramp(512, 64, false, true);
        let wb = ramp(512, 64, true, false);
        for x in [100usize, 130, 200, 450, 480] {
            let (a, b) = (wa[x], wb[x - 88]);
            let want = b / (a + b);
            assert!((alpha[300 * 600 + x] - want).abs() < 1e-6, "x {x}");
        }
        assert_eq!(alpha[0], 0.0);
        assert_eq!(alpha[599], 1.0);
    }

    #[test]
    fn matte_refuses_an_image_smaller_than_the_tile() {
        let r = matte(&[0.0; 100 * 600], Size::new(100, 600), 512, |_| Ok(vec![]));
        assert!(r.is_err());
    }

    /// [`guard`] leaves a tile whose sure-subject pixels mostly stay subject, and floors a
    /// tile that drops them by the coarse mask.
    #[test]
    fn guard_floors_only_a_misread_tile() {
        let coarse = [1.0, 1.0, 1.0, 0.5, 0.0];
        let mut fine = [1.0, 1.0, 1.0, 0.1, 0.6];
        guard(&mut fine, &coarse);
        assert_eq!(fine, [1.0, 1.0, 1.0, 0.1, 0.6]);
        let mut misread = [0.0, 0.0, 1.0, 0.1, 0.6];
        guard(&mut misread, &coarse);
        assert_eq!(misread, [1.0, 1.0, 1.0, 0.1, 0.6]);
    }
}
