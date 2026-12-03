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
}
