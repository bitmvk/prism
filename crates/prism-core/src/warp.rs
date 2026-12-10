use crate::io::LensWarp;
use crate::tool::LensWarpParts;
use std::sync::Arc;

pub(crate) const SAMPLES: usize = 65;

const LENS_CORRECTION_RATIO_RANGE: [f32; 2] = [0.5, 2.0];

const IDENTITY_EPS_UNDER_0_05_PX_ON_100_MP: f32 = 5e-6;

pub(crate) fn from_fn(
    centre_frame_fraction: [f32; 2],
    captured_over_corrected_radius: impl Fn(usize, f32) -> f64,
) -> Option<LensWarp> {
    let centre = centre_frame_fraction;
    let ratio = captured_over_corrected_radius;
    if !centre
        .iter()
        .all(|c| c.is_finite() && (0.0..=1.0).contains(c))
    {
        return None;
    }
    let ratios = [0, 1, 2].map(|p| {
        (0..SAMPLES)
            .map(|i| {
                let corrected_radius_1_at_farthest_corner = i as f32 / (SAMPLES - 1) as f32;
                ratio(p, corrected_radius_1_at_farthest_corner) as f32
            })
            .collect::<Vec<f32>>()
    });
    let w = LensWarp {
        centre,
        captured_over_corrected_radius: ratios,
    };
    (plausible_lens_correction(&w) && !is_identity(&w)).then_some(w)
}

pub(crate) fn fill_frame(
    centre: [f32; 2],
    size: [f64; 2],
    ratio: impl Fn(usize, f64) -> f64,
) -> Option<LensWarp> {
    let [w, h] = size;
    if !(w > 0.0 && h > 0.0) {
        return None;
    }
    let c = [centre[0] as f64 * w, centre[1] as f64 * h];
    let corners = [[0.0, 0.0], [w, 0.0], [w, h], [0.0, h]];
    let dist = |p: [f64; 2]| (p[0] - c[0]).hypot(p[1] - c[1]);
    let r_max = corners.iter().map(|&p| dist(p)).fold(0.0, f64::max);
    if r_max.is_nan() || r_max <= 0.0 {
        return None;
    }
    const STEPS: usize = 256;
    let mut largest_edge_ratio_of_any_plane_so_none_reads_past_the_edge = f64::MIN;
    let mut at = |r: f64| {
        for p in 0..3 {
            largest_edge_ratio_of_any_plane_so_none_reads_past_the_edge =
                largest_edge_ratio_of_any_plane_so_none_reads_past_the_edge.max(ratio(p, r));
        }
    };
    for e in 0..4 {
        let (a, b) = (corners[e], corners[(e + 1) % 4]);
        let ab = [b[0] - a[0], b[1] - a[1]];
        let t = (((c[0] - a[0]) * ab[0] + (c[1] - a[1]) * ab[1]) / (ab[0] * ab[0] + ab[1] * ab[1]))
            .clamp(0.0, 1.0);
        let lo = dist([a[0] + t * ab[0], a[1] + t * ab[1]]) / r_max;
        let hi = dist(a).max(dist(b)) / r_max;
        for i in 0..=STEPS {
            at(lo + (hi - lo) * i as f64 / STEPS as f64);
        }
        let table_is_linear_between_its_radii_so_its_edge_maximum_is_at_one = 0..SAMPLES;
        for j in table_is_linear_between_its_radii_so_its_edge_maximum_is_at_one {
            let r = j as f64 / (SAMPLES - 1) as f64;
            if (lo..=hi).contains(&r) {
                at(r);
            }
        }
    }
    let s = largest_edge_ratio_of_any_plane_so_none_reads_past_the_edge;
    if !(s.is_finite() && s > 0.0) {
        return None;
    }
    const MARGIN_SO_F32_TABLE_ROUNDING_KEEPS_THE_EDGE_INSIDE: f64 = 1.0 + 1e-6;
    let s = s * MARGIN_SO_F32_TABLE_ROUNDING_KEEPS_THE_EDGE_INSIDE;
    from_fn(centre, |p, r| ratio(p, r as f64) / s)
}

fn plausible_lens_correction(w: &LensWarp) -> bool {
    w.captured_over_corrected_radius.iter().all(|t| {
        let n = t.len();
        let [lo, hi] = LENS_CORRECTION_RATIO_RANGE;
        let captured_radius_grows_so_the_warp_does_not_fold_over = (1..n).all(|i| {
            let captured_radius = |j: usize| j as f32 / (n - 1) as f32 * t[j];
            captured_radius(i) > captured_radius(i - 1)
        });
        n >= 2
            && t.iter().all(|k| k.is_finite() && (lo..=hi).contains(k))
            && captured_radius_grows_so_the_warp_does_not_fold_over
    })
}

fn is_identity(w: &LensWarp) -> bool {
    w.captured_over_corrected_radius
        .iter()
        .all(|t| t.iter().all(|k| (k - 1.0).abs() < IDENTITY_EPS_UNDER_0_05_PX_ON_100_MP))
}

pub(crate) fn select(w: &Arc<LensWarp>, parts: LensWarpParts) -> Option<Arc<LensWarp>> {
    match (parts.distortion, parts.chromatic_aberration) {
        (true, true) => Some(w.clone()),
        (false, false) => None,
        (true, false) => {
            let every_plane_follows_green = w.captured_over_corrected_radius[1].clone();
            let g = every_plane_follows_green;
            let out = LensWarp {
                centre: w.centre,
                captured_over_corrected_radius: [g.clone(), g.clone(), g],
            };
            (!is_identity(&out)).then(|| Arc::new(out))
        }
        (false, true) => {
            let plane_over_green_at_uncorrected_radius = |p: usize, y: f32| -> f64 {
                let r = corrected_radius_where_green_was_captured_at(w, y);
                (w.ratio(p, r) / w.ratio(1, r)) as f64
            };
            let ca = plane_over_green_at_uncorrected_radius;
            let out = LensWarp {
                centre: w.centre,
                captured_over_corrected_radius: [0, 1, 2].map(|p| {
                    (0..SAMPLES)
                        .map(|i| {
                            if p == 1 {
                                1.0
                            } else {
                                ca(p, i as f32 / (SAMPLES - 1) as f32) as f32
                            }
                        })
                        .collect()
                }),
            };
            (plausible_lens_correction(&out) && !is_identity(&out)).then(|| Arc::new(out))
        }
    }
}

fn corrected_radius_where_green_was_captured_at(w: &LensWarp, y: f32) -> f32 {
    let (mut lo, mut hi) = (0.0f32, 2.0f32);
    for _ in 0..40 {
        let mid = 0.5 * (lo + hi);
        if mid * w.ratio(1, mid) < y {
            lo = mid;
        } else {
            hi = mid;
        }
    }
    0.5 * (lo + hi)
}

pub(crate) fn table(w: &LensWarp, n: usize) -> Vec<[f32; 3]> {
    (0..n)
        .map(|i| {
            let r = i as f32 / (n - 1) as f32;
            [0, 1, 2].map(|p| w.ratio(p, r))
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn pincushion_with_red_blue_spread_growing_with_r2(dist: f64, ca: f64) -> LensWarp {
        from_fn([0.5, 0.5], |p, r| {
            let r2 = (r * r) as f64;
            let g = 1.0 + dist * r2;
            match p {
                0 => g * (1.0 + ca * r2),
                1 => g,
                _ => g * (1.0 - ca * r2),
            }
        })
        .unwrap()
    }

    #[test]
    fn ratios_interpolate_and_map_positions_radially() {
        let w = pincushion_with_red_blue_spread_growing_with_r2(0.04, 0.0);
        assert!((w.ratio(1, 0.0) - 1.0).abs() < 1e-6);
        assert!((w.ratio(1, 1.0) - 1.04).abs() < 1e-6);
        assert!((w.ratio(1, 0.5) - 1.01).abs() < 1e-4);
        let size = [4.0, 2.0];
        assert_eq!(w.source(1, size, [2.0, 1.0]), [2.0, 1.0], "the centre stays");
        let q = w.source(1, size, [4.0, 2.0]);
        assert!(
            (q[0] - (2.0 + 2.0 * 1.04)).abs() < 1e-5 && (q[1] - (1.0 + 1.04)).abs() < 1e-5,
            "a corner moves outwards along its diagonal"
        );
        assert!(!w.covers(size, [4.0, 2.0]), "the pushed-out corner is blank");
        assert!(w.covers(size, [2.0, 1.0]));
        assert!((w.max_radius(size) - 5f32.sqrt()).abs() < 1e-6);
    }

    #[test]
    fn implausible_and_identity_warps_are_rejected() {
        assert!(from_fn([0.5, 0.5], |_, _| 1.0).is_none());
        assert!(from_fn([0.5, 0.5], |_, _| f64::NAN).is_none());
        assert!(from_fn([0.5, 0.5], |_, _| 3.0).is_none());
        assert!(
            from_fn([0.5, 0.5], |_, r| 1.0 - 0.9 * r as f64).is_none(),
            "folds over: the captured radius shrinks towards the corner"
        );
        assert!(from_fn([1.5, 0.5], |_, r| 1.0 + 0.01 * r as f64).is_none());
    }

    #[test]
    fn parts_select_distortion_or_chromatic_aberration() {
        let w = Arc::new(pincushion_with_red_blue_spread_growing_with_r2(0.04, 0.002));
        let on = |distortion, chromatic_aberration| LensWarpParts {
            distortion,
            chromatic_aberration,
        };
        assert!(Arc::ptr_eq(&select(&w, on(true, true)).unwrap(), &w));
        assert!(select(&w, on(false, false)).is_none());
        let d = select(&w, on(true, false)).unwrap();
        assert_eq!(d.captured_over_corrected_radius[0], w.captured_over_corrected_radius[1]);
        assert_eq!(d.captured_over_corrected_radius[2], w.captured_over_corrected_radius[1]);
        let ca = select(&w, on(false, true)).unwrap();
        assert!(ca.captured_over_corrected_radius[1].iter().all(|k| *k == 1.0));
        let size = [3.0, 2.0];
        let p = [2.9, 1.9];
        let g = w.source(1, size, p);
        let want = w.source(0, size, p);
        let got = ca.source(0, size, g);
        assert!(
            (got[0] - want[0]).abs() < 2e-4 && (got[1] - want[1]).abs() < 2e-4,
            "CA only puts red where full correction puts it relative to green: {got:?} vs {want:?}"
        );
        let plain = Arc::new(pincushion_with_red_blue_spread_growing_with_r2(0.04, 0.0));
        assert!(
            select(&plain, on(false, true)).is_none(),
            "a warp without CA has nothing for the CA part"
        );
    }

    #[test]
    fn fill_frame_divides_by_the_largest_edge_ratio_of_any_plane() {
        let off_centre_pincushion_with_red_largest_at_the_corner = |p: usize, r: f64| (1.0 + 0.1 * r * r) * [1.002, 1.0, 0.999][p];
        let w = fill_frame(
            [0.45, 0.55],
            [300.0, 200.0],
            off_centre_pincushion_with_red_largest_at_the_corner,
        )
        .unwrap();
        let size = [300.0, 200.0];
        for i in 0..300 {
            for p in [[i as f32 + 0.5, 0.5], [i as f32 + 0.5, 199.5]] {
                assert!(w.covers(size, p), "every edge pixel centre is covered: {p:?}");
                for plane in [0, 2] {
                    let q = w.source(plane, size, p);
                    assert!(q[0] >= 0.0 && q[0] <= 300.0 && q[1] >= 0.0 && q[1] <= 200.0);
                }
            }
        }
        assert!(
            (w.ratio(0, 1.0) - 1.0).abs() < 1e-4,
            "the farthest corner of the red plane just reaches the frame: {}",
            w.ratio(0, 1.0)
        );
    }

    #[test]
    fn ratio_past_blue_is_neutral_and_covers_is_exact() {
        let w = pincushion_with_red_blue_spread_growing_with_r2(0.04, 0.0);
        assert_eq!(w.ratio(3, 0.5), 1.0);
        assert_eq!(w.ratio(usize::MAX, 0.5), 1.0);
        let id = LensWarp {
            centre: [0.5, 0.5],
            captured_over_corrected_radius: [vec![1.0, 1.0], vec![1.0, 1.0], vec![1.0, 1.0]],
        };
        assert!(
            id.covers([10.0, 10.0], [10.0, 10.0]),
            "a position mapping exactly onto the frame edge is covered"
        );
        assert!(!id.covers([10.0, 10.0], [10.001, 5.0]));
        assert!(!id.covers([10.0, 10.0], [-0.001, 5.0]));
    }
}
