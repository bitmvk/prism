use prism_core::io::GainMap;
use prism_core::tool::{CpuImage, Ctx, FrameProbe, LensWarpParts, ProbeCtx, ProbeValue};
use prism_core::{ParamValue, Params};
use std::f32::consts::{PI, TAU};
use std::sync::Arc;

const PROBE_MODE_NONE: f32 = 0.0;
const PROBE_MODE_RADIAL_K_IN_XYZ: f32 = 1.0;
const PROBE_MODE_GAIN_GRIDS_IN_DATA: f32 = 2.0;

#[derive(Clone, Debug, PartialEq)]
pub enum Source {
    Camera,
    LensProfile { lens: String, imported: bool },
    Estimated,
    Unavailable,
}

impl std::fmt::Display for Source {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Source::Camera => f.write_str("Camera data"),
            Source::LensProfile { lens, imported } => {
                write!(f, "Lens profile: {lens}")?;
                if *imported {
                    f.write_str(" (imported)")?;
                }
                Ok(())
            }
            Source::Estimated => f.write_str("Estimated"),
            Source::Unavailable => f.write_str("Unavailable"),
        }
    }
}

pub fn source(ctx: &Ctx, mosaic: bool, probe: Option<&ProbeValue>) -> Source {
    if !mosaic {
        return Source::Unavailable;
    }
    if ctx.shading.as_deref().and_then(encode_gain_map).is_some() {
        return Source::Camera;
    }
    if let Some(p) = lens_profile(ctx) {
        return Source::LensProfile {
            lens: p.lens,
            imported: p.imported,
        };
    }
    match probe {
        Some(v) if v.stat[3] == PROBE_MODE_NONE => Source::Unavailable,
        _ => Source::Estimated,
    }
}

pub fn correction(ctx: &Ctx, input: &CpuImage) -> ProbeValue {
    if let Some(data) = ctx.shading.as_deref().and_then(encode_gain_map) {
        return ProbeValue {
            stat: [0.0, 0.0, 0.0, PROBE_MODE_GAIN_GRIDS_IN_DATA],
            data,
        };
    }
    let radial = lens_profile(ctx).map(|p| p.k_r1_at_photo_corners).or_else(|| estimate(input));
    match radial {
        Some([k1, k2, k3]) => [k1, k2, k3, PROBE_MODE_RADIAL_K_IN_XYZ].into(),
        None => ProbeValue::default(),
    }
}

fn lens_profile(ctx: &Ctx) -> Option<crate::lensfun::Profile> {
    let info = ctx.lens.as_deref()?;
    crate::lensfun::profile(info, crate::lensfun::user_profiles(ctx))
        .filter(|p| gains_in_range_else_unused_rather_than_clamped(p.k_r1_at_photo_corners))
}

fn switch(p: &Params, key: &str) -> bool {
    p.get::<bool>(key).unwrap_or(true)
}

pub(crate) fn frame_probe() -> FrameProbe {
    FrameProbe {
        needed: Arc::new(|p: &Params, ctx: &Ctx| {
            let develop_only_for_an_estimate_as_shading_and_profiles_are_metadata =
                switch(p, "vignetting");
            develop_only_for_an_estimate_as_shading_and_profiles_are_metadata
                && ctx.shading.as_deref().and_then(encode_gain_map).is_none()
                && lens_profile(ctx).is_none()
        }),
        compute: Arc::new(|params: &Params, p: &ProbeCtx| {
            if switch(params, "vignetting") {
                correction(&p.ctx, &p.input)
            } else {
                ProbeValue::default()
            }
        }),
    }
}

pub fn lens_warp_parts(p: &Params) -> LensWarpParts {
    LensWarpParts {
        distortion: switch(p, "distortion"),
        chromatic_aberration: switch(p, "chromatic_aberration"),
    }
}

pub fn pixels_unchanged(p: &Params) -> bool {
    !switch(p, "vignetting")
}

pub(crate) fn migrate(from: u32, mut p: Params) -> Params {
    let v1_keeps_vignetting_only_so_old_crops_and_masks_do_not_move = from < 2;
    if v1_keeps_vignetting_only_so_old_crops_and_masks_do_not_move {
        p.0.insert("vignetting".into(), ParamValue::Bool(true));
        p.0.insert("distortion".into(), ParamValue::Bool(false));
        p.0.insert("chromatic_aberration".into(), ParamValue::Bool(false));
    }
    p
}

pub const GAIN_RANGE: [f32; 2] = [0.25, 8.0];

fn gains_in_range_else_unused_rather_than_clamped(k: [f32; 3]) -> bool {
    (0..=64).all(|i| {
        let c = falloff_at(k, i as f32 / 64.0);
        c > 0.0 && (GAIN_RANGE[0]..=GAIN_RANGE[1]).contains(&(1.0 / c))
    })
}

const GRID_HEADER_COLUMNS_ROWS_ORIGIN_UV_SPACING_UV_GAINS_OFFSET: usize = 7;
const GRID_HEADER: usize = GRID_HEADER_COLUMNS_ROWS_ORIGIN_UV_SPACING_UV_GAINS_OFFSET;
const PERIOD_HEADER_W_H: usize = 2;

pub fn encode_gain_map(g: &GainMap) -> Option<Vec<f32>> {
    let [pw, ph] = g.period;
    let cells = (pw * ph) as usize;
    if cells == 0 || g.grids.len() != cells {
        return None;
    }
    let mut out = vec![pw as f32, ph as f32];
    let mut offset = PERIOD_HEADER_W_H + GRID_HEADER * cells;
    for grid in &g.grids {
        let [nx, ny] = grid.points;
        if nx == 0 || ny == 0 || grid.gains.len() != (nx * ny) as usize {
            return None;
        }
        out.extend([
            nx as f32,
            ny as f32,
            grid.origin[0],
            grid.origin[1],
            grid.spacing[0],
            grid.spacing[1],
            offset as f32,
        ]);
        offset += grid.gains.len();
    }
    for grid in &g.grids {
        if !grid
            .gains
            .iter()
            .all(|v| (GAIN_RANGE[0]..=GAIN_RANGE[1]).contains(v))
        {
            return None;
        }
        out.extend(&grid.gains);
    }
    (out.len() <= ProbeValue::MAX_DATA).then_some(out)
}

pub fn falloff_at(k: [f32; 3], r: f32) -> f32 {
    let r2 = r * r;
    1.0 + r2 * (k[0] + r2 * (k[1] + r2 * k[2]))
}

fn fit(samples: &[(f32, f32, f32)], terms: usize) -> Option<[f32; 3]> {
    let mut a = [[0.0f64; 3]; 3];
    let mut b = [0.0f64; 3];
    for &(r, c, w) in samples {
        let r2 = (r * r) as f64;
        let basis = [r2, r2 * r2, r2 * r2 * r2];
        for i in 0..terms {
            b[i] += w as f64 * basis[i] * (c as f64 - 1.0);
            for j in 0..terms {
                a[i][j] += w as f64 * basis[i] * basis[j];
            }
        }
    }
    for col in 0..terms {
        let piv = (col..terms).max_by(|&i, &j| a[i][col].abs().total_cmp(&a[j][col].abs()))?;
        if a[piv][col].abs() < 1e-12 {
            return None;
        }
        a.swap(col, piv);
        b.swap(col, piv);
        for row in 0..terms {
            if row != col {
                let f = a[row][col] / a[col][col];
                let pivot_row = a[col];
                for (v, p) in a[row].iter_mut().zip(pivot_row).take(terms) {
                    *v -= f * p;
                }
                b[row] -= f * b[col];
            }
        }
    }
    let mut k = [0.0f32; 3];
    for i in 0..terms {
        k[i] = (b[i] / a[i][i]) as f32;
    }
    k.iter().all(|v| v.is_finite()).then_some(k)
}

fn only_brightens_towards_edges_by_at_most_1_over_floor(k: [f32; 3], floor: f32) -> bool {
    let mut prev = 1.0f32 + 1e-3;
    (0..=20).all(|i| {
        let c = falloff_at(k, i as f32 / 20.0);
        let ok = c <= prev + 1e-3 && c >= floor;
        prev = c;
        ok
    })
}

const MAX_ESTIMATE_GAIN_1_EV: f32 = 2.0;

pub fn estimate(img: &CpuImage) -> Option<[f32; 3]> {
    let (w, h) = (img.size.w as usize, img.size.h as usize);
    if w < 16 || h < 16 || img.data.len() < w * h {
        return None;
    }
    let log_luminance_with_black_and_clipped_as_nan: Vec<f32> = img.data[..w * h]
        .iter()
        .map(|p| {
            let y = 0.2126 * p[0] + 0.7152 * p[1] + 0.0722 * p[2];
            let max = p[0].max(p[1]).max(p[2]);
            if y > 1e-3 && max < 0.98 {
                y.ln()
            } else {
                f32::NAN
            }
        })
        .collect();
    let lum = log_luminance_with_black_and_clipped_as_nan;
    let at = |x: usize, y: usize| lum[y * w + x];
    let mut smooth = vec![f32::NAN; w * h];
    for y in 1..h - 1 {
        for x in 1..w - 1 {
            let mut s = 0.0;
            for dy in 0..3 {
                for dx in 0..3 {
                    s += at(x + dx - 1, y + dy - 1);
                }
            }
            smooth[y * w + x] = s / 9.0;
        }
    }
    const RINGS: usize = 8;
    const SECTORS: usize = 16;
    let (fw, fh) = (w as f32, h as f32);
    let half_diag = 0.5 * (fw * fw + fh * fh).sqrt();
    let mut cells: Vec<Vec<f32>> = vec![Vec::new(); RINGS * SECTORS];
    let radius_band_every_direction_reaches = (0.2, fw.min(fh) * 0.5 / half_diag);
    let band = radius_band_every_direction_reaches;
    let mut slopes_horizontal_vertical_diagonal: [Vec<f32>; 3] = Default::default();
    let s = |x: usize, y: usize| smooth[y * w + x];
    for y in 2..h - 2 {
        for x in 2..w - 2 {
            let (gx, gy) = (
                (s(x + 1, y) - s(x - 1, y)) * 0.5,
                (s(x, y + 1) - s(x, y - 1)) * 0.5,
            );
            if !(gx.is_finite() && gy.is_finite()) {
                continue;
            }
            let (dx, dy) = (x as f32 + 0.5 - fw * 0.5, y as f32 + 0.5 - fh * 0.5);
            let d = (dx * dx + dy * dy).sqrt();
            let r = d / half_diag;
            if r < 0.08 {
                continue;
            }
 let radial_log_brightness_slope_per_unit_r = (gx * dx + gy * dy) / d * half_diag;
            let radial = radial_log_brightness_slope_per_unit_r;
            let ring = ((r * RINGS as f32) as usize).min(RINGS - 1);
            let angle = dy.atan2(dx) + PI;
            let sector = ((angle / TAU * SECTORS as f32) as usize).min(SECTORS - 1);
            cells[ring * SECTORS + sector].push(radial);
            if r >= band.0 && r <= band.1 {
                let (ax, ay) = (dx.abs(), dy.abs());
                let dir = if ay < ax * 0.414 {
                    0
                } else if ax < ay * 0.414 {
                    1
                } else {
                    2
                };
                slopes_horizontal_vertical_diagonal[dir].push(radial);
            }
        }
    }
    let mut slopes: Vec<Option<f32>> = vec![None; RINGS];
    let innermost_ring_is_too_close_to_the_centre_for_a_direction = Some(0.0);
    slopes[0] = innermost_ring_is_too_close_to_the_centre_for_a_direction;
    for ring in 1..RINGS {
        let mut v: Vec<f32> = cells[ring * SECTORS..(ring + 1) * SECTORS]
            .iter_mut()
            .filter(|c| c.len() >= 6)
            .map(|c| median(c))
            .collect();
        if v.len() < SECTORS / 2 {
            continue;
        }
        let m = median(&mut v);
        let mut dev: Vec<f32> = v.iter().map(|x| (x - m).abs()).collect();
        let spread = median(&mut dev);
        let median_of_sector_medians_shrunk_by_their_spread_so_one_sided_scenes_cancel =
            m.signum() * (m.abs() - 0.25 * spread).max(0.0);
        slopes[ring] = Some(median_of_sector_medians_shrunk_by_their_spread_so_one_sided_scenes_cancel);
    }
    if slopes.iter().flatten().count() < 4 || slopes_horizontal_vertical_diagonal.iter().any(|d| d.len() < 30) {
        return None;
    }
    let falls = slopes_horizontal_vertical_diagonal.map(|mut d| (-median(&mut d)).max(0.0));
    let strongest = falls.iter().copied().fold(0.0f32, f32::max);
    if strongest <= 0.0 {
        return None;
    }
    let weakest = falls.iter().copied().fold(f32::MAX, f32::min);
    let isotropy_as_a_lens_darkens_every_direction_alike_unlike_a_lit_wall =
        ((weakest / strongest - 0.4) / 0.3).clamp(0.0, 1.0);
    let confidence = isotropy_as_a_lens_darkens_every_direction_alike_unlike_a_lit_wall;
    let mut samples = Vec::new();
    let mut log_c = 0.0f32;
    let mut last = 0.0f32;
    for (ring, slope) in slopes.iter().enumerate() {
        let rings_without_data_keep_the_last_slope = slope.unwrap_or(last);
        last = rings_without_data_keep_the_last_slope;
        let lens_falloff_never_brightens_outwards = last.min(0.0);
        log_c += confidence * lens_falloff_never_brightens_outwards / RINGS as f32;
        samples.push(((ring + 1) as f32 / RINGS as f32, log_c.exp(), 1.0));
    }
    samples.push((0.0, 1.0, 1.0));
    let corner = samples[RINGS - 1].1;
    if corner > 0.97 {
        return None;
    }
    let k = fit(&samples, 2)?;
    if !only_brightens_towards_edges_by_at_most_1_over_floor(k, 1.0 / MAX_ESTIMATE_GAIN_1_EV) {
        let r2_alone_as_the_polynomial_cannot_follow_this_monotonically = fit(&samples, 1)?;
        let k1 = r2_alone_as_the_polynomial_cannot_follow_this_monotonically;
        let k1 = [k1[0].max(1.0 / MAX_ESTIMATE_GAIN_1_EV - 1.0), 0.0, 0.0];
        return only_brightens_towards_edges_by_at_most_1_over_floor(k1, 1.0 / MAX_ESTIMATE_GAIN_1_EV - 1e-3).then_some(k1);
    }
    Some(k)
}

fn median(v: &mut [f32]) -> f32 {
    v.sort_by(f32::total_cmp);
    let n = v.len();
    if n % 2 == 1 {
        v[n / 2]
    } else {
        0.5 * (v[n / 2 - 1] + v[n / 2])
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn radius(x: f32, y: f32, w: f32, h: f32) -> f32 {
        let (dx, dy) = (x - w * 0.5, y - h * 0.5);
        (dx * dx + dy * dy).sqrt() / (0.5 * (w * w + h * h).sqrt())
    }
    use prism_core::Size;
    use prism_core::geom::Rect;
    use prism_core::io::{GainGrid, LensInfo};

    fn ctx(w: u32, h: u32) -> Ctx {
        Ctx::new(
            1.0,
            Size::new(w, h),
            Rect::from_size(1.0, h as f32 / w as f32),
        )
    }

    fn scene(x: f32, y: f32) -> f32 {
        let hash = |i: i32, j: i32| {
            let h = (i.wrapping_mul(73_856_093) ^ j.wrapping_mul(19_349_663)) as u32;
            let h = h.wrapping_mul(2_654_435_761);
            (h >> 8) as f32 / (1 << 24) as f32
        };
        let (u, v) = (x * 0.9 + y * 0.25, y * 0.95 - x * 0.2);
        let cell = 0.6;
        let (fi, fj) = (u / cell, v / cell);
        let (i, j) = (fi.floor() as i32, fj.floor() as i32);
        let soft = |t: f32| (t.fract() * 2.0 - 1.0).abs().powf(0.15);
        let level = (hash(i, j) * 3.0 - 1.5) * soft(fi).min(soft(fj));
        let texture = 0.03 * ((x * 40.0).sin() + (y * 47.0).cos());
        0.18 * (level + texture).exp2()
    }

    fn image(w: u32, h: u32, f: impl Fn(f32, f32) -> f32) -> CpuImage {
        let data = (0..h)
            .flat_map(|y| (0..w).map(move |x| (x, y)))
            .map(|(x, y)| {
                let v = f(x as f32 + 0.5, y as f32 + 0.5);
                [v, v, v, 1.0]
            })
            .collect();
        CpuImage {
            size: Size::new(w, h),
            data,
        }
    }

    fn corner_gain(k: Option<[f32; 3]>) -> f32 {
        k.map_or(1.0, |k| 1.0 / falloff_at(k, 1.0))
    }

    #[test]
    fn radial_falloffs_must_stay_within_the_gain_range() {
        let ok = gains_in_range_else_unused_rather_than_clamped;
        assert!(ok([-0.5, 0.0, 0.0]), "2× at the corners");
        assert!(!ok([-0.9, 0.0, 0.0]), "10×");
        assert!(!ok([4.0, 0.0, 0.0]), "darkens to 1/5");
        assert!(!ok([-1.2, 0.0, 0.0]), "negative falloff");
    }

    #[test]
    fn fit_recovers_polynomial_coefficients() {
        let k = [-0.5f32, 0.2, -0.05];
        let samples: Vec<_> = (0..=20)
            .map(|i| {
                let r = i as f32 / 20.0;
                (r, falloff_at(k, r), 1.0)
            })
            .collect();
        let got = fit(&samples, 3).unwrap();
        for i in 0..3 {
            assert!((got[i] - k[i]).abs() < 1e-3, "{got:?}");
        }
    }

    #[test]
    fn gain_maps_encode_their_grids_and_reject_unusable_ones() {
        let grid = |g: f32| GainGrid {
            points: [2, 1],
            origin: [0.25, 0.5],
            spacing: [0.5, 1.0],
            gains: vec![g, 2.0 * g],
        };
        let gm = GainMap {
            period: [2, 1],
            grids: vec![grid(1.0), grid(1.5)],
        };
        let data = encode_gain_map(&gm).unwrap();
        let first_gains = PERIOD_HEADER_W_H + 2 * GRID_HEADER;
        assert_eq!(
            data,
            [
                vec![2.0, 1.0],
                vec![2.0, 1.0, 0.25, 0.5, 0.5, 1.0, first_gains as f32],
                vec![2.0, 1.0, 0.25, 0.5, 0.5, 1.0, (first_gains + 2) as f32],
                vec![1.0, 2.0, 1.5, 3.0],
            ]
            .concat()
        );
        for v in [f32::NAN, 9.0, 0.2, 0.0] {
            let mut bad = gm.clone();
            bad.grids[1].gains[0] = v;
            assert_eq!(
                encode_gain_map(&bad),
                None,
                "gains outside GAIN_RANGE reject the map rather than being clamped: {v}"
            );
        }
        let mut bad = gm.clone();
        bad.grids.pop();
        assert_eq!(encode_gain_map(&bad), None);
        let mut big = gm;
        big.grids[0] = GainGrid {
            points: [300, 300],
            origin: [0.0, 0.0],
            spacing: [1.0 / 299.0, 1.0 / 299.0],
            gains: vec![1.0; 90_000],
        };
        assert_eq!(encode_gain_map(&big), None, "over ProbeValue::MAX_DATA");
    }

    #[test]
    fn estimate_finds_synthetic_vignetting() {
        let (w, h) = (128u32, 85u32);
        for k1 in [-0.3f32, -0.5] {
            let k = [k1, 0.0, 0.0];
            let img = image(w, h, |x, y| {
                scene(x / 40.0, y / 40.0) * falloff_at(k, radius(x, y, w as f32, h as f32))
            });
            let got = corner_gain(estimate(&img));
            let want = 1.0 / (1.0 + k1);
            assert!(
                got > 1.0 + 0.6 * (want - 1.0) && got < want * 1.1,
                "k1 {k1}: corner gain {got}, true {want}"
            );
        }
    }

    #[test]
    fn estimate_leaves_unvignetted_scenes_nearly_alone() {
        let (w, h) = (128u32, 85u32);
        let img = image(w, h, |x, y| scene(x / 40.0, y / 40.0));
        let g = corner_gain(estimate(&img));
        assert!(g < 1.05, "plain texture: {g}");
    }

    #[test]
    fn estimate_stays_weak_on_scene_gradients() {
        let (w, h) = (128u32, 85u32);
        type Gradient = Box<dyn Fn(f32, f32) -> f32>;
        let cases: [(&str, Gradient); 3] = [
            ("brighter top", Box::new(|_, y| (-1.5 * y / 85.0).exp())),
            ("brighter bottom", Box::new(|_, y| (1.5 * y / 85.0).exp())),
            (
                "horizon band",
                Box::new(|_, y| (-3.0 * ((y / 85.0) - 0.5).powi(2) * 4.0).exp()),
            ),
        ];
        for (name, grad) in cases {
            let img = image(w, h, |x, y| 0.5 * scene(x / 40.0, y / 40.0) * grad(x, y));
            let g = corner_gain(estimate(&img));
            assert!(g < 1.12, "{name}: corner gain {g}");
        }
    }

    #[test]
    fn estimate_never_overcorrects_vignetting_under_a_sky() {
        let (w, h) = (128u32, 85u32);
        let k = [-0.4f32, 0.0, 0.0];
        for dir in [-1.5f32, 1.5] {
            let img = image(w, h, |x, y| {
                let r = radius(x, y, w as f32, h as f32);
                0.5 * scene(x / 40.0, y / 40.0) * (dir * y / 85.0).exp() * falloff_at(k, r)
            });
            let g = corner_gain(estimate(&img));
            assert!(g <= 1.1 / (1.0 + k[0]), "sky {dir}: {g}");
        }
    }

    #[test]
    fn estimates_are_bounded() {
        let (w, h) = (128u32, 85u32);
        let img = image(w, h, |x, y| {
            let r = radius(x, y, w as f32, h as f32);
            scene(x / 40.0, y / 40.0) * (1.0 - 0.85 * r * r)
        });
        let g = corner_gain(estimate(&img));
        assert!(g <= MAX_ESTIMATE_GAIN_1_EV + 1e-3 && g > 1.3, "{g}");
    }

    #[test]
    fn sources_follow_priority_and_status_text() {
        let mut c = ctx(6000, 4000);
        assert_eq!(source(&c, false, None), Source::Unavailable);
        assert_eq!(source(&c, true, None), Source::Estimated);
        let none = ProbeValue::default();
        assert_eq!(source(&c, true, Some(&none)), Source::Unavailable);
        let some = ProbeValue::from([-0.3, 0.0, 0.0, 1.0]);
        assert_eq!(source(&c, true, Some(&some)), Source::Estimated);
        c.lens = Some(Arc::new(LensInfo {
            camera_make: "Sony".into(),
            camera_model: "NEX-7".into(),
            lens_make: "Sony".into(),
            lens_model: "E 16mm F2.8".into(),
            focal_length: Some(16.0),
            f_number: Some(2.8),
            crop_factor: None,
        }));
        let s = source(&c, true, Some(&none));
        assert_eq!(s.to_string(), "Lens profile: Sony E 16mm f/2.8");
        c.shading = Some(Arc::new(GainMap {
            period: [1, 1],
            grids: vec![GainGrid {
                points: [3, 1],
                origin: [0.0, 0.5],
                spacing: [0.5, 1.0],
                gains: vec![1.5, 1.0, 1.5],
            }],
        }));
        assert_eq!(source(&c, true, None).to_string(), "Camera data");
        assert_eq!(Source::Estimated.to_string(), "Estimated");
        assert_eq!(Source::Unavailable.to_string(), "Unavailable");
    }
}
