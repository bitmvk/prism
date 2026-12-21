use prism_core::geom::Size;

mod banded;
pub use banded::{MaskRows, MaskValues, Upsampled, matte};

pub const BG: u8 = 0;
pub const UNKNOWN: u8 = 1;
pub const FG: u8 = 2;

const HARD_AT: f32 = 0.5;
const UNSURE_STRICTLY_BETWEEN: (f32, f32) = (0.02, 0.98);
const MOST_UNSURE_SUBJECT_SHARE_BANDED: f64 = 0.25;

fn is_unsure(v: f32) -> bool {
    v > UNSURE_STRICTLY_BETWEEN.0 && v < UNSURE_STRICTLY_BETWEEN.1
}

fn bands_unsure_subject(unsure_subject_px: usize, size: Size) -> bool {
    unsure_subject_px as f64 <= MOST_UNSURE_SUBJECT_SHARE_BANDED * (size.w as f64 * size.h as f64)
}
const NO_SITE: f32 = 1e4;

pub fn band_radius(size: Size) -> u32 {
    const BAND_RADIUS_PX_AT_REFERENCE_EDGE: f64 = 16.0;
    const REFERENCE_LONG_EDGE_PX: f64 = 2000.0;
    const MIN_BAND_RADIUS_PX: u32 = 2;
    let long = size.w.max(size.h) as f64;
    ((BAND_RADIUS_PX_AT_REFERENCE_EDGE * long / REFERENCE_LONG_EDGE_PX).round_ties_even() as u32)
        .max(MIN_BAND_RADIUS_PX)
}

pub fn margin(tile: u32) -> u32 {
    tile / 8
}

pub fn tile_for(size: Size, available: &[u32]) -> Option<u32> {
    let short = size.w.min(size.h);
    let fits = |t: &u32| *t <= short;
    let mut sizes: Vec<u32> = (available.iter().copied()).filter(fits).collect();
    sizes.sort_unstable();
    sizes.last().copied()
}

pub fn trimap(mask: &[f32], size: Size, r: u32) -> Vec<u8> {
    let (w, h) = (size.w as usize, size.h as usize);
    assert_eq!(mask.len(), w * h, "mask size");
    let hard: Vec<bool> = mask.iter().map(|v| *v >= HARD_AT).collect();
    let unsure_subject_px = mask
        .iter()
        .filter(|v| **v >= HARD_AT && is_unsure(**v))
        .count();
    let banded_subject = bands_unsure_subject(unsure_subject_px, size);
    let mut seed = vec![false; w * h];
    for y in 0..h {
        for x in 0..w {
            let i = y * w + x;
            let v = mask[i];
            if is_unsure(v) && (banded_subject || !hard[i]) {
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
            let jump = any && !all;
            seed[i] = jump;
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

fn opencv_ellipse_half_widths_per_row(r: u32) -> Vec<usize> {
    let r = r as i64;
    (-r..=r)
        .map(|dy| (((r * r - dy * dy) as f64).sqrt()).round_ties_even() as usize)
        .collect()
}

fn worker_count() -> usize {
    std::thread::available_parallelism().map_or(1, usize::from)
}

fn rows_per_worker(h: usize) -> usize {
    h.div_ceil(worker_count()).max(1)
}

fn dilate_ellipse(seed: &[bool], size: Size, r: u32) -> Vec<bool> {
    let (w, h) = (size.w as usize, size.h as usize);
    let rows = opencv_ellipse_half_widths_per_row(r);
    let r = r as usize;
    let mut prefix = vec![0u32; h * (w + 1)];
    let mut row_any = vec![false; h];
    let band = rows_per_worker(h);
    std::thread::scope(|scope| {
        for ((prefix, row_any), seed) in (prefix.chunks_mut(band * (w + 1)))
            .zip(row_any.chunks_mut(band))
            .zip(seed.chunks(band * w))
        {
            scope.spawn(move || {
                for ((p, any), seed) in (prefix.chunks_mut(w + 1))
                    .zip(row_any.iter_mut())
                    .zip(seed.chunks(w))
                {
                    for x in 0..w {
                        p[x + 1] = p[x] + seed[x] as u32;
                    }
                    *any = p[w] > 0;
                }
            });
        }
    });
    let mut out = vec![false; w * h];
    let (prefix, row_any, rows) = (&prefix, &row_any, &rows);
    std::thread::scope(|scope| {
        for (chunk, out) in out.chunks_mut(band * w).enumerate() {
            scope.spawn(move || {
                for (dy, out) in out.chunks_mut(w).enumerate() {
                    let y = chunk * band + dy;
                    let ys = y.saturating_sub(r)..(y + r + 1).min(h);
                    if !ys.clone().any(|yy| row_any[yy]) {
                        continue;
                    }
                    for (x, o) in out.iter_mut().enumerate() {
                        *o = ys.clone().any(|yy| {
                            let half = rows[yy + r - y];
                            let p = &prefix[yy * (w + 1)..];
                            p[(x + half + 1).min(w)] > p[x.saturating_sub(half)]
                        });
                    }
                }
            });
        }
    });
    out
}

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
    let mut sq = vec![0.0f64; w * h];
    for x in 0..w {
        for y in 0..h {
            f[y] = if site[y * w + x] { 0.0 } else { INF };
        }
        felzenszwalb_huttenlocher_1d(&f[..h], &mut d[..h], &mut v, &mut z);
        for y in 0..h {
            sq[y * w + x] = d[y];
        }
    }
    let mut out = vec![0.0f32; w * h];
    for y in 0..h {
        f[..w].copy_from_slice(&sq[y * w..(y + 1) * w]);
        felzenszwalb_huttenlocher_1d(&f[..w], &mut d[..w], &mut v, &mut z);
        for x in 0..w {
            out[y * w + x] = d[x].sqrt() as f32;
        }
    }
    out
}

fn felzenszwalb_huttenlocher_1d(
    f: &[f64],
    d: &mut [f64],
    parabola_roots: &mut [usize],
    envelope_bounds: &mut [f64],
) {
    let n = f.len();
    let mut k = 0usize;
    parabola_roots[0] = 0;
    envelope_bounds[0] = f64::NEG_INFINITY;
    envelope_bounds[1] = f64::INFINITY;
    for q in 1..n {
        let qf = q as f64;
        loop {
            let p = parabola_roots[k] as f64;
            let s = ((f[q] + qf * qf) - (f[parabola_roots[k]] + p * p)) / (2.0 * qf - 2.0 * p);
            if s <= envelope_bounds[k] {
                debug_assert!(k > 0, "envelope_bounds[0] is -inf, so k never goes below 0");
                k -= 1;
                continue;
            }
            k += 1;
            parabola_roots[k] = q;
            envelope_bounds[k] = s;
            envelope_bounds[k + 1] = f64::INFINITY;
            break;
        }
    }
    k = 0;
    for (q, out) in d.iter_mut().enumerate().take(n) {
        while envelope_bounds[k + 1] < q as f64 {
            k += 1;
        }
        let dq = q as f64 - parabola_roots[k] as f64;
        *out = dq * dq + f[parabola_roots[k]];
    }
}

pub fn distances(trimap: &[u8], size: Size) -> Vec<f32> {
    let mut out = edt(&trimap.iter().map(|t| *t == BG).collect::<Vec<_>>(), size);
    out.extend(edt(
        &trimap.iter().map(|t| *t == FG).collect::<Vec<_>>(),
        size,
    ));
    out
}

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

pub struct Tile<'a> {
    pub x: u32,
    pub y: u32,
    pub size: u32,
    pub dist: &'a [f32],
    pub coarse: &'a [f32],
}

fn refused_as_smaller_than_the_tile(size: Size, tile: u32) -> String {
    format!(
        "a {}×{} image is smaller than a {tile} px matting tile",
        size.w, size.h
    )
}

pub fn matte_with(
    tri: &[u8],
    dist: &[f32],
    coarse: &[f32],
    size: Size,
    tile: u32,
    run: &mut dyn FnMut(Tile<'_>) -> Result<Vec<f32>, String>,
) -> Result<Vec<f32>, String> {
    let (w, h) = (size.w as usize, size.h as usize);
    if size.w < tile || size.h < tile {
        return Err(refused_as_smaller_than_the_tile(size, tile));
    }
    let m = margin(tile);
    let t = tile as usize;
    let mut acc = vec![0.0f32; w * h];
    let mut wsum = vec![0.0f32; w * h];
    let mut crop = vec![0.0f32; 2 * t * t];
    let mut tile_coarse = vec![0.0f32; t * t];
    for (x, y) in tiles(tri, size, tile, m) {
        let (x0, y0) = (x as usize, y as usize);
        for c in 0..2 {
            for j in 0..t {
                let src = c * w * h + (y0 + j) * w + x0;
                crop[c * t * t + j * t..c * t * t + (j + 1) * t]
                    .copy_from_slice(&dist[src..src + t]);
            }
        }
        for j in 0..t {
            let src = (y0 + j) * w + x0;
            tile_coarse[j * t..(j + 1) * t].copy_from_slice(&coarse[src..src + t]);
        }
        let alpha = run(Tile {
            x,
            y,
            size: tile,
            dist: &crop,
            coarse: &tile_coarse,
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

const GUARD_SURE_SUBJECT_AT: f32 = 0.9;
const GUARD_DROP: f32 = 0.05;
const GUARD_RAMP: (f32, f32) = (0.7, 0.9);

pub fn guard(alpha: &mut [f32], coarse: &[f32]) {
    let (mut sure, mut dropped) = (0usize, 0usize);
    for (a, c) in alpha.iter().zip(coarse) {
        if *c >= GUARD_SURE_SUBJECT_AT {
            sure += 1;
            dropped += usize::from(*a < HARD_AT);
        }
    }
    let misread = dropped as f32 > GUARD_DROP * sure as f32;
    if !misread {
        return;
    }
    let (lo, hi) = GUARD_RAMP;
    for (a, c) in alpha.iter_mut().zip(coarse) {
        *a = a.max(((c - lo) / (hi - lo)).clamp(0.0, 1.0));
    }
}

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
        let mut one = vec![false; 37 * 23];
        one[0] = true;
        assert_eq!(
            edt(&one, size)[3 * 37 + 4],
            5.0,
            "a single site's distances are exact radii"
        );
        assert!(
            edt(&[false; 6], Size::new(3, 2))
                .iter()
                .all(|d| *d == NO_SITE)
        );
    }

    #[test]
    fn ellipse_is_opencvs() {
        assert_eq!(
            opencv_ellipse_half_widths_per_row(3),
            [0, 2, 3, 3, 3, 2, 0],
            "cv2.getStructuringElement(MORPH_ELLIPSE, (7, 7)) row widths are 1, 5, 7, 7, 7, 5, 1"
        );
        assert_eq!(opencv_ellipse_half_widths_per_row(2), [0, 2, 2, 2, 0]);
        let r16 = [
            0, 6, 8, 9, 11, 12, 12, 13, 14, 14, 15, 15, 15, 16, 16, 16, 16,
        ];
        assert_eq!(opencv_ellipse_half_widths_per_row(16)[..17], r16);
    }

    #[test]
    fn trimap_bands_the_outline() {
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
        assert_eq!(at(9, 20), UNKNOWN, "the jump is the 2 px across the edge");
        assert_eq!(at(10, 20), UNKNOWN);
        assert_eq!(at(6, 20), UNKNOWN, "the band reaches 3 px beyond the jump");
        assert_eq!(at(5, 20), BG);
        assert_eq!(at(13, 20), UNKNOWN);
        assert_eq!(at(14, 20), FG);
        let mut soft = vec![0.0f32; 1600];
        soft[20 * 40 + 20] = 0.3;
        let t = trimap(&soft, size, 2);
        assert_eq!(t[20 * 40 + 22], UNKNOWN);
        assert_eq!(t[20 * 40 + 23], BG);
    }

    #[test]
    fn an_uncertain_value_on_the_subject_side_is_banded_unless_most_of_the_subject_is_uncertain() {
        let size = Size::new(40, 40);
        let mut solid = vec![1.0f32; 1600];
        solid[20 * 40 + 20] = 0.7;
        let t = trimap(&solid, size, 2);
        assert_eq!(
            t[20 * 40 + 22],
            UNKNOWN,
            "a veil the model scores 0.7 is matted"
        );
        assert_eq!(t[20 * 40 + 23], FG);
        let hazy = vec![0.7f32; 1600];
        assert!(
            trimap(&hazy, size, 2).iter().all(|v| *v == FG),
            "a mask uncertain everywhere is not matted as one band"
        );
    }

    #[test]
    fn band_radius_scales_with_the_long_edge() {
        assert_eq!(band_radius(Size::new(2000, 1333)), 16);
        assert_eq!(band_radius(Size::new(1500, 3072)), 25);
        assert_eq!(band_radius(Size::new(100, 80)), 2);
    }

    #[test]
    fn tile_plan_follows_the_study() {
        assert_eq!(
            tile_grid(2000, 512, 64),
            [0, 372, 744, 1116, 1488],
            "as fba_litert.tile_grid"
        );
        assert_eq!(
            tile_grid(1333, 1024, 128),
            [0, 309],
            "as fba_litert.tile_grid"
        );
        assert_eq!(tile_grid(512, 512, 64), [0]);
        for (len, t) in [(2000, 512), (3072, 1024), (777, 512)] {
            let g = tile_grid(len, t, margin(t));
            assert_eq!(*g.last().unwrap(), len - t);
            assert!(
                g.windows(2).all(|p| p[1] - p[0] <= t - 2 * margin(t)),
                "neighbours overlap by at least 2m"
            );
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
        tri[300 * 1000 + 10] = UNKNOWN;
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
        let size = Size::new(1200, 512);
        let coarse: Vec<f32> = (0..1200 * 512)
            .map(|i| ((i % 1200) < 600) as u32 as f32)
            .collect();
        let mut seen = Vec::new();
        let alpha = matte(
            &MaskValues {
                values: &coarse,
                size,
            },
            512,
            |t| {
                seen.push((t.x, t.y));
                assert_eq!(t.dist.len(), 2 * 512 * 512);
                Ok(vec![0.4; 512 * 512])
            },
        )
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
        let size = Size::new(600, 512);
        let tri = vec![UNKNOWN; 600 * 512];
        let dist = vec![0.0; 2 * 600 * 512];
        let mut run = |t: Tile<'_>| Ok(vec![if t.x == 0 { 0.0 } else { 1.0 }; 512 * 512]);
        let coarse = vec![0.5; 600 * 512];
        let alpha = matte_with(&tri, &dist, &coarse, size, 512, &mut run).unwrap();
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
        let r = matte(
            &MaskValues {
                values: &[0.0; 100 * 600],
                size: Size::new(100, 600),
            },
            512,
            |_| Ok(vec![]),
        );
        assert!(r.is_err());
    }

    fn a_tile_reads_its_distances_and_coarse_mask(t: Tile<'_>) -> Result<Vec<f32>, String> {
        let n = (t.size * t.size) as usize;
        Ok((0..n)
            .map(|k| {
                let (to_bg, to_fg) = (t.dist[k], t.dist[n + k]);
                0.5 * to_bg / (to_bg + to_fg + 1.0) + 0.5 * t.coarse[k]
            })
            .collect())
    }

    fn full_frame(coarse: &[f32], size: Size, tile: u32) -> Vec<f32> {
        let tri = trimap(coarse, size, band_radius(size));
        let dist = distances(&tri, size);
        matte_with(
            &tri,
            &dist,
            coarse,
            size,
            tile,
            &mut a_tile_reads_its_distances_and_coarse_mask,
        )
        .unwrap()
    }

    fn full_height_stripe(size: Size) -> Vec<f32> {
        let (left, right, soft) = (400.0f32, 640.0f32, 8.0f32);
        (0..size.h)
            .flat_map(|_| 0..size.w)
            .map(|x| {
                let inside_by = (x as f32 - left).min(right - x as f32);
                (inside_by / soft + 0.5).clamp(0.0, 1.0)
            })
            .collect()
    }

    fn masks() -> Vec<(&'static str, Size, Vec<f32>)> {
        let soft_disc = |size: Size, cx: f32, cy: f32, r: f32, soft: f32| -> Vec<f32> {
            (0..size.h)
                .flat_map(|y| (0..size.w).map(move |x| (x, y)))
                .map(|(x, y)| {
                    (((r - ((x as f32 - cx).powi(2) + (y as f32 - cy).powi(2)).sqrt()) / soft)
                        + 0.5)
                        .clamp(0.0, 1.0)
                })
                .collect()
        };
        let wide = Size::new(1500, 1100);
        let mut two = soft_disc(wide, 300.0, 300.0, 120.0, 6.0);
        for (a, b) in two
            .iter_mut()
            .zip(soft_disc(wide, 1200.0, 800.0, 200.0, 30.0))
        {
            *a = a.max(b);
        }
        let edge = Size::new(1100, 700);
        vec![
            (
                "a small subject in a large frame",
                Size::new(2000, 1400),
                soft_disc(Size::new(2000, 1400), 900.0, 600.0, 150.0, 4.0),
            ),
            ("two subjects far apart", wide, two),
            (
                "a subject cut by the frame edge",
                edge,
                soft_disc(edge, 1050.0, 650.0, 400.0, 10.0),
            ),
            (
                "a hard-edged half",
                Size::new(1200, 600),
                (0..1200 * 600)
                    .map(|i| ((i % 1200) < 700) as u32 as f32)
                    .collect(),
            ),
            (
                "nothing but subject",
                Size::new(600, 600),
                vec![1.0; 600 * 600],
            ),
            (
                "nothing but background",
                Size::new(600, 600),
                vec![0.0; 600 * 600],
            ),
            ("all unsure", Size::new(600, 520), vec![0.3; 600 * 520]),
            (
                "a full-height stripe whose columns reach no background",
                Size::new(1000, 600),
                full_height_stripe(Size::new(1000, 600)),
            ),
        ]
    }

    #[test]
    fn the_banded_matte_equals_the_full_frame_matte_on_every_mask() {
        const TILES: [u32; 3] = [256, 384, 512];
        for (name, size, coarse) in masks() {
            for tile in TILES {
                let banded = matte(
                    &MaskValues {
                        values: &coarse,
                        size,
                    },
                    tile,
                    a_tile_reads_its_distances_and_coarse_mask,
                )
                .unwrap();
                let whole = full_frame(&coarse, size, tile);
                let first_difference = banded
                    .iter()
                    .zip(&whole)
                    .position(|(a, b)| a.to_bits() != b.to_bits());
                assert_eq!(
                    first_difference,
                    None,
                    "{name} in {tile} px tiles: banded {:?} vs full frame {:?}",
                    first_difference.map(|i| banded[i]),
                    first_difference.map(|i| whole[i])
                );
            }
        }
    }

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
