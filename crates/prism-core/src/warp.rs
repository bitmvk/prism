//! Lens warps ([`LensWarp`]): building them from a file's radial models and choosing the
//! parts (distortion, lateral chromatic aberration) a record turns on.
//!
//! Every source (DNG warp opcodes in [`crate::dng`], Sony and Fujifilm tables in
//! [`crate::makernote`]) describes, per colour plane, the captured radius of each corrected
//! radius. Here that is sampled into [`LensWarp::ratios`], which the develop's resample
//! shader reads (`crate::internal::resample_warp`).

use crate::io::LensWarp;
use crate::tool::LensWarpParts;
use std::sync::Arc;

/// Samples per plane in a built [`LensWarp`] (and in the develop shader's table).
pub(crate) const SAMPLES: usize = 65;

/// Ratios beyond this band are not lens corrections (a parse error, another model).
const RATIO_RANGE: [f32; 2] = [0.5, 2.0];

/// Ratios closer to 1 than this everywhere change no pixel by more than ~0.05 px on a
/// 100 MP frame: such a warp is skipped.
const IDENTITY_EPS: f32 = 5e-6;

/// A warp around `centre` (fractions of the frame) whose plane `p` has captured / corrected
/// radius `ratio(p, r)` at corrected radius `r` (1 = the farthest corner). `None` when it
/// is not a usable correction: non-finite, outside [`RATIO_RANGE`], folding over (the
/// captured radius must grow with the corrected one), or an identity.
pub(crate) fn from_fn(centre: [f32; 2], ratio: impl Fn(usize, f32) -> f64) -> Option<LensWarp> {
    if !centre
        .iter()
        .all(|c| c.is_finite() && (0.0..=1.0).contains(c))
    {
        return None;
    }
    let ratios = [0, 1, 2].map(|p| {
        (0..SAMPLES)
            .map(|i| ratio(p, i as f32 / (SAMPLES - 1) as f32) as f32)
            .collect::<Vec<f32>>()
    });
    let w = LensWarp { centre, ratios };
    (plausible(&w) && !is_identity(&w)).then_some(w)
}

/// [`from_fn`] normalised to fill the frame: every ratio is divided by the largest any plane
/// reaches on the edge of a `size` frame (`s`), so the edge just reaches the captured frame
/// and the corrected image has no blank edges, in any plane. A barrel correction (`s < 1`)
/// shows as much of the capture as fits; a pincushion one (`s > 1`) crops in.
///
/// The maximum is over all three planes, as the public Sony model write-up normalises:
/// green alone would leave red or blue reading past the frame edge (repeated edge texels,
/// a coloured fringe of up to the CA's size) for a crop smaller by only that CA (≈0.1 %).
///
/// The warp is radial and `r · ratio(r)` grows (checked by [`from_fn`]), so a corrected
/// edge point maps inside the frame exactly when its ratio is at most 1, and every interior
/// point maps inside its edge point's ray. The edges' radii are sampled densely and at every
/// table radius: the stored table is linear between those, so its maximum on the edge is
/// at one of them.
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
    let mut s = f64::MIN;
    let mut at = |r: f64| {
        for p in 0..3 {
            s = s.max(ratio(p, r));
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
        for j in 0..SAMPLES {
            let r = j as f64 / (SAMPLES - 1) as f64;
            if (lo..=hi).contains(&r) {
                at(r);
            }
        }
    }
    if !(s.is_finite() && s > 0.0) {
        return None;
    }
    // A hair more, so f32 rounding of the table never puts the edge's farthest point past it.
    let s = s * (1.0 + 1e-6);
    from_fn(centre, |p, r| ratio(p, r as f64) / s)
}

/// Finite ratios within [`RATIO_RANGE`] whose captured radius `r · ratio(r)` increases.
fn plausible(w: &LensWarp) -> bool {
    w.ratios.iter().all(|t| {
        let n = t.len();
        n >= 2
            && t.iter()
                .all(|k| k.is_finite() && (RATIO_RANGE[0]..=RATIO_RANGE[1]).contains(k))
            && (1..n).all(|i| {
                let r = |j: usize| j as f32 / (n - 1) as f32 * t[j];
                r(i) > r(i - 1)
            })
    })
}

fn is_identity(w: &LensWarp) -> bool {
    w.ratios
        .iter()
        .all(|t| t.iter().all(|k| (k - 1.0).abs() < IDENTITY_EPS))
}

/// The part of `w` that `parts` turns on, or `None` when nothing remains:
/// - distortion only: every plane follows green;
/// - chromatic aberration only: red and blue are moved onto green where green was
///   captured, and green stays (`ratio = 1`);
/// - both: `w` itself.
pub(crate) fn select(w: &Arc<LensWarp>, parts: LensWarpParts) -> Option<Arc<LensWarp>> {
    match (parts.distortion, parts.chromatic_aberration) {
        (true, true) => Some(w.clone()),
        (false, false) => None,
        (true, false) => {
            let g = w.ratios[1].clone();
            let out = LensWarp {
                centre: w.centre,
                ratios: [g.clone(), g.clone(), g],
            };
            (!is_identity(&out)).then(|| Arc::new(out))
        }
        (false, true) => {
            // A pixel at radius `y` of the uncorrected frame shows green captured at `y`,
            // i.e. corrected radius `r` with `r · g(r) = y`; red there was captured at
            // `r · red(r)`, so red's ratio is `red(r) / g(r)`.
            let ca = |p: usize, y: f32| -> f64 {
                let r = solve_radius(w, y);
                (w.ratio(p, r) / w.ratio(1, r)) as f64
            };
            let out = LensWarp {
                centre: w.centre,
                ratios: [0, 1, 2].map(|p| {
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
            (plausible(&out) && !is_identity(&out)).then(|| Arc::new(out))
        }
    }
}

/// The corrected radius whose green plane was captured at radius `y` (`r · g(r) = y`,
/// increasing in `r` for a plausible warp). Bisection over `0..2`.
fn solve_radius(w: &LensWarp, y: f32) -> f32 {
    let (mut lo, mut hi) = (0.0f32, 2.0f32);
    for _ in 0..40 {
        let mid = 0.5 * (lo + hi);
        // Past r = 1 the table holds its last value.
        if mid * w.ratio(1, mid) < y {
            lo = mid;
        } else {
            hi = mid;
        }
    }
    0.5 * (lo + hi)
}

/// `ratios` resampled at `n` equally spaced corrected radii (the develop shader's table).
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

    fn warp(dist: f64, ca: f64) -> LensWarp {
        // Pincushion-like distortion and a red/blue spread growing with r².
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
        let w = warp(0.04, 0.0);
        assert!((w.ratio(1, 0.0) - 1.0).abs() < 1e-6);
        assert!((w.ratio(1, 1.0) - 1.04).abs() < 1e-6);
        assert!((w.ratio(1, 0.5) - 1.01).abs() < 1e-4);
        let size = [4.0, 2.0];
        // The centre stays; a corner moves outwards along its diagonal.
        assert_eq!(w.source(1, size, [2.0, 1.0]), [2.0, 1.0]);
        let q = w.source(1, size, [4.0, 2.0]);
        assert!((q[0] - (2.0 + 2.0 * 1.04)).abs() < 1e-5 && (q[1] - (1.0 + 1.04)).abs() < 1e-5);
        // Pushed outside: the corner is blank, the centre is not.
        assert!(!w.covers(size, [4.0, 2.0]));
        assert!(w.covers(size, [2.0, 1.0]));
        assert!((w.max_radius(size) - 5f32.sqrt()).abs() < 1e-6);
    }

    #[test]
    fn implausible_and_identity_warps_are_rejected() {
        assert!(from_fn([0.5, 0.5], |_, _| 1.0).is_none());
        assert!(from_fn([0.5, 0.5], |_, _| f64::NAN).is_none());
        assert!(from_fn([0.5, 0.5], |_, _| 3.0).is_none());
        // Folds over: the captured radius shrinks towards the corner.
        assert!(from_fn([0.5, 0.5], |_, r| 1.0 - 0.9 * r as f64).is_none());
        assert!(from_fn([1.5, 0.5], |_, r| 1.0 + 0.01 * r as f64).is_none());
    }

    #[test]
    fn parts_select_distortion_or_chromatic_aberration() {
        let w = Arc::new(warp(0.04, 0.002));
        let on = |distortion, chromatic_aberration| LensWarpParts {
            distortion,
            chromatic_aberration,
        };
        assert!(Arc::ptr_eq(&select(&w, on(true, true)).unwrap(), &w));
        assert!(select(&w, on(false, false)).is_none());
        let d = select(&w, on(true, false)).unwrap();
        assert_eq!(d.ratios[0], w.ratios[1]);
        assert_eq!(d.ratios[2], w.ratios[1]);
        // CA only: red lands where full correction puts it relative to green.
        let ca = select(&w, on(false, true)).unwrap();
        assert!(ca.ratios[1].iter().all(|k| *k == 1.0));
        let size = [3.0, 2.0];
        let p = [2.9, 1.9];
        let g = w.source(1, size, p);
        let want = w.source(0, size, p);
        let got = ca.source(0, size, g);
        assert!(
            (got[0] - want[0]).abs() < 2e-4 && (got[1] - want[1]).abs() < 2e-4,
            "{got:?} vs {want:?}"
        );
        // A warp without CA has nothing for the CA part.
        let plain = Arc::new(warp(0.04, 0.0));
        assert!(select(&plain, on(false, true)).is_none());
    }

    #[test]
    fn fill_frame_divides_by_the_largest_edge_ratio_of_any_plane() {
        // Pincushion correction off-centre, red spread out: red's corner is the largest.
        let ratio = |p: usize, r: f64| (1.0 + 0.1 * r * r) * [1.002, 1.0, 0.999][p];
        let w = fill_frame([0.45, 0.55], [300.0, 200.0], ratio).unwrap();
        let size = [300.0, 200.0];
        // Every edge pixel centre is covered (the shader's own test), in every plane.
        for i in 0..300 {
            for p in [[i as f32 + 0.5, 0.5], [i as f32 + 0.5, 199.5]] {
                assert!(w.covers(size, p), "{p:?}");
                for plane in [0, 2] {
                    let q = w.source(plane, size, p);
                    assert!(q[0] >= 0.0 && q[0] <= 300.0 && q[1] >= 0.0 && q[1] <= 200.0);
                }
            }
        }
        // …and the farthest corner of the red plane just reaches the frame.
        assert!((w.ratio(0, 1.0) - 1.0).abs() < 1e-4, "{}", w.ratio(0, 1.0));
    }

    #[test]
    fn ratio_past_blue_is_neutral_and_covers_is_exact() {
        let w = warp(0.04, 0.0);
        assert_eq!(w.ratio(3, 0.5), 1.0);
        assert_eq!(w.ratio(usize::MAX, 0.5), 1.0);
        // Positions mapping exactly onto the frame edge are covered; past it, not.
        let id = LensWarp {
            centre: [0.5, 0.5],
            ratios: [vec![1.0, 1.0], vec![1.0, 1.0], vec![1.0, 1.0]],
        };
        assert!(id.covers([10.0, 10.0], [10.0, 10.0]));
        assert!(!id.covers([10.0, 10.0], [10.001, 5.0]));
        assert!(!id.covers([10.0, 10.0], [-0.001, 5.0]));
    }
}
