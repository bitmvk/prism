use crate::color::{Cct, Chromaticity, WorkingSpace, XYZ_TO_BRADFORD_CONES, bradford, cct_to_xy};
use crate::geom::Mat3;
use std::sync::{Arc, LazyLock};

pub(crate) const CALIBRATION_KNOTS: usize = 3;
const MIREDS_PER_RECIPROCAL_KELVIN: f64 = 1e6;
const D50: Chromaticity = Chromaticity::D50;
const D65: Chromaticity = Chromaticity::D65;

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct MeasuredIlluminant {
    pub kelvin: f64,
    pub color_matrix: Mat3,
    pub forward_matrix: Option<Mat3>,
    pub individual_calibration: Mat3,
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub(crate) struct Knot {
    pub mired: f64,
    pub xyz_to_camera: Mat3,
    pub balanced_camera_to_d50: Mat3,
}

pub(crate) struct DevelopingMatrices {
    pub mired: [f32; CALIBRATION_KNOTS],
    pub xyz_to_camera: [Mat3; CALIBRATION_KNOTS],
    pub balanced_camera_to_working: [Mat3; CALIBRATION_KNOTS],
    pub as_shot_working_to_camera: Mat3,
}

#[derive(Clone, Debug, PartialEq)]
pub struct CameraCalibration {
    knots_from_warm_to_cool: [Knot; CALIBRATION_KNOTS],
}

fn mired(kelvin: f64) -> f64 {
    MIREDS_PER_RECIPROCAL_KELVIN / kelvin
}

fn cie_daylight_or_planckian(kelvin: f64) -> Chromaticity {
    const DAYLIGHT_FROM_KELVIN: f64 = 4000.0;
    const DAYLIGHT_FORMULA_CHANGES_AT_KELVIN: f64 = 7000.0;
    if kelvin < DAYLIGHT_FROM_KELVIN {
        return cct_to_xy(kelvin, 0.0);
    }
    let t = 1e3 / kelvin;
    let x = if kelvin <= DAYLIGHT_FORMULA_CHANGES_AT_KELVIN {
        0.244_063 + 0.099_11 * t + 2.967_8 * t * t - 4.607_0 * t * t * t
    } else {
        0.237_040 + 0.247_48 * t + 1.901_8 * t * t - 2.006_4 * t * t * t
    };
    Chromaticity::new(x, -3.0 * x * x + 2.870 * x - 0.275)
}

fn xyz_to_working(working: &WorkingSpace, xyz_white: Chromaticity) -> Mat3 {
    working
        .to_xyz()
        .inverse()
        .expect("a working space's primaries span XYZ")
        .mul(&bradford(xyz_white, working.primaries.white()))
}

fn all_positive(v: [f64; 3]) -> bool {
    v.iter().all(|c| c.is_finite() && *c > 0.0)
}

fn reciprocal(v: [f64; 3]) -> [f64; 3] {
    v.map(|c| 1.0 / c)
}

fn weighted(a: &Mat3, b: &Mat3, share_of_b: f64) -> Mat3 {
    Mat3(std::array::from_fn(|r| {
        std::array::from_fn(|c| a.0[r][c] + (b.0[r][c] - a.0[r][c]) * share_of_b)
    }))
}

fn forward_matrix_rendering_white_as_d50(forward: &Mat3) -> Option<Mat3> {
    let white = forward.apply([1.0; 3]);
    if !all_positive(white) {
        return None;
    }
    let d50 = D50.to_xyz();
    let per_row = std::array::from_fn(|r| d50[r] / white[r]);
    Some(Mat3::diag(per_row).mul(forward))
}

fn every_mix_is_invertible(a: &Knot, b: &Knot) -> bool {
    const SHARES_TRIED: u32 = 16;
    const LEAST_DETERMINANT_KEPT: f64 = 0.05;
    let matrices: [fn(&Knot) -> Mat3; 2] = [|k| k.xyz_to_camera, |k| k.balanced_camera_to_d50];
    matrices.iter().all(|matrix| {
        let (from, to) = (matrix(a), matrix(b));
        let smaller = from.det().abs().min(to.det().abs());
        (0..=SHARES_TRIED).all(|i| {
            let mix = weighted(&from, &to, f64::from(i) / f64::from(SHARES_TRIED));
            mix.det() * from.det().signum() > smaller * LEAST_DETERMINANT_KEPT
        })
    })
}

impl Knot {
    fn of(measured: &MeasuredIlluminant) -> Option<Self> {
        let illuminant = cie_daylight_or_planckian(measured.kelvin);
        let individual = &measured.individual_calibration;
        let xyz_to_camera = individual.mul(&measured.color_matrix);
        let white_in_camera = xyz_to_camera.apply(illuminant.to_xyz());
        if !all_positive(white_in_camera) {
            return None;
        }
        let from_forward_matrix = || -> Option<Mat3> {
            let forward = forward_matrix_rendering_white_as_d50(&measured.forward_matrix?)?;
            let camera_to_reference = individual.inverse()?;
            let white_in_reference = camera_to_reference.apply(white_in_camera);
            all_positive(white_in_reference).then(|| {
                forward
                    .mul(&Mat3::diag(reciprocal(white_in_reference)))
                    .mul(&camera_to_reference)
                    .mul(&Mat3::diag(white_in_camera))
            })
        };
        let from_color_matrix = || -> Option<Mat3> {
            Some(
                bradford(illuminant, D50)
                    .mul(&xyz_to_camera.inverse()?)
                    .mul(&Mat3::diag(white_in_camera)),
            )
        };
        let balanced_camera_to_d50 = from_forward_matrix().or_else(from_color_matrix)?;
        balanced_camera_to_d50.inverse()?;
        Some(Self {
            mired: mired(measured.kelvin),
            xyz_to_camera,
            balanced_camera_to_d50,
        })
    }
}

impl CameraCalibration {
    pub fn from_measurements(measured: &[MeasuredIlluminant]) -> Option<Self> {
        let mut knots: Vec<Knot> = measured.iter().filter_map(Knot::of).collect();
        knots.sort_by(|a, b| b.mired.total_cmp(&a.mired));
        knots.dedup_by(|a, b| a.mired == b.mired);
        match knots
            .windows(2)
            .all(|pair| every_mix_is_invertible(&pair[0], &pair[1]))
        {
            true => Self::from_sorted(&knots),
            false => Self::from_sorted(knots.last_chunk::<1>()?),
        }
    }

    fn from_sorted(knots: &[Knot]) -> Option<Self> {
        let cooler_copy = |knot: &Knot| Knot {
            mired: knot.mired - 1.0,
            ..*knot
        };
        let knots_from_warm_to_cool = match knots {
            [] => return None,
            [only] => {
                let second = cooler_copy(only);
                [*only, second, cooler_copy(&second)]
            }
            [warm, cool] => [*warm, *cool, cooler_copy(cool)],
            [warm, between @ .., cool] => [*warm, between[between.len() / 2], *cool],
        };
        Some(Self {
            knots_from_warm_to_cool,
        })
    }

    pub fn of_source(camera: Option<&Arc<Self>>) -> Arc<Self> {
        static WITHOUT_A_CAMERA: LazyLock<Arc<CameraCalibration>> =
            LazyLock::new(|| Arc::new(CameraCalibration::bradford_cones()));
        camera.unwrap_or(&WITHOUT_A_CAMERA).clone()
    }

    fn bradford_cones() -> Self {
        let balanced_cones_to_d50 = XYZ_TO_BRADFORD_CONES
            .inverse()
            .expect("the Bradford matrix is invertible")
            .mul(&Mat3::diag(XYZ_TO_BRADFORD_CONES.apply(D50.to_xyz())));
        let knot = Knot {
            mired: mired(Cct::NEUTRAL.kelvin),
            xyz_to_camera: XYZ_TO_BRADFORD_CONES,
            balanced_camera_to_d50: balanced_cones_to_d50,
        };
        Self::from_sorted(&[knot]).expect("one knot makes a calibration")
    }

    #[cfg(test)]
    fn knots(&self) -> &[Knot; CALIBRATION_KNOTS] {
        &self.knots_from_warm_to_cool
    }

    fn at(&self, kelvin: f64, matrix: impl Fn(&Knot) -> Mat3) -> Mat3 {
        let [warm, middle, cool] = &self.knots_from_warm_to_cool;
        let wanted = mired(kelvin);
        let share = |from: &Knot, to: &Knot| {
            ((wanted - from.mired) / (to.mired - from.mired)).clamp(0.0, 1.0)
        };
        weighted(
            &weighted(&matrix(warm), &matrix(middle), share(warm, middle)),
            &matrix(cool),
            share(middle, cool),
        )
    }

    fn xyz_to_camera_at(&self, kelvin: f64) -> Mat3 {
        self.at(kelvin, |k| k.xyz_to_camera)
    }

    pub(crate) fn balanced_camera_to_xyz_d65(&self, kelvin: f64) -> Mat3 {
        bradford(D50, D65).mul(&self.at(kelvin, |k| k.balanced_camera_to_d50))
    }

    fn white_in_camera(&self, light: Cct) -> [f64; 3] {
        self.xyz_to_camera_at(light.kelvin)
            .apply(light.xy().to_xyz())
    }

    pub(crate) fn white_of(&self, neutral: [f64; 3]) -> Option<Chromaticity> {
        const FIRST_GUESS_KELVIN: f64 = 5000.0;
        const SETTLED_WITHIN_KELVIN: f64 = 0.5;
        const MAX_ROUNDS: usize = 30;
        let seen_at = |kelvin: f64| -> Option<Chromaticity> {
            let xyz = self.xyz_to_camera_at(kelvin).inverse()?.apply(neutral);
            let sum: f64 = xyz.iter().sum();
            all_positive(xyz).then(|| Chromaticity::new(xyz[0] / sum, xyz[1] / sum))
        };
        let mut kelvin = FIRST_GUESS_KELVIN;
        let mut white = seen_at(kelvin)?;
        for _ in 0..MAX_ROUNDS {
            let next = Cct::from_xy(white)?.kelvin;
            let settled = (next - kelvin).abs() < SETTLED_WITHIN_KELVIN;
            kelvin = next;
            white = seen_at(kelvin)?;
            if settled {
                break;
            }
        }
        Some(white)
    }

    pub(crate) fn developed_xyz_d65_to_camera(&self, developed_under: Cct) -> Mat3 {
        let camera_to_developed = self.balanced_camera_to_xyz_d65(developed_under.kelvin);
        Mat3::diag(self.white_in_camera(developed_under)).mul(
            &camera_to_developed
                .inverse()
                .expect("from_measurements keeps only matrices whose mixes are invertible"),
        )
    }

    pub(crate) fn developing_into(
        &self,
        working: &WorkingSpace,
        developed_under: Cct,
    ) -> DevelopingMatrices {
        let d50_to_working = xyz_to_working(working, D50);
        let d65_to_working = xyz_to_working(working, D65);
        DevelopingMatrices {
            mired: self.knots_from_warm_to_cool.map(|k| k.mired as f32),
            xyz_to_camera: self.knots_from_warm_to_cool.map(|k| k.xyz_to_camera),
            balanced_camera_to_working: self
                .knots_from_warm_to_cool
                .map(|k| d50_to_working.mul(&k.balanced_camera_to_d50)),
            as_shot_working_to_camera: self.developed_xyz_d65_to_camera(developed_under).mul(
                &d65_to_working
                    .inverse()
                    .expect("a working space's primaries span XYZ"),
            ),
        }
    }

    pub fn light_that_neutralises(
        &self,
        developed_under: Cct,
        developed_xyz_d65: [f64; 3],
    ) -> Option<Chromaticity> {
        let seen_by_camera = self
            .developed_xyz_d65_to_camera(developed_under)
            .apply(developed_xyz_d65);
        self.white_of(seen_by_camera)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::color::Primaries;

    const WARM: Mat3 = Mat3([
        [0.95, -0.35, -0.10],
        [-0.45, 1.30, 0.17],
        [-0.06, 0.20, 0.62],
    ]);
    const COOL: Mat3 = Mat3([
        [0.80, -0.25, -0.09],
        [-0.50, 1.35, 0.16],
        [-0.12, 0.25, 0.66],
    ]);

    fn measured(kelvin: f64, color_matrix: Mat3) -> MeasuredIlluminant {
        MeasuredIlluminant {
            kelvin,
            color_matrix,
            forward_matrix: None,
            individual_calibration: Mat3::IDENTITY,
        }
    }

    fn assert_close(a: [f64; 3], b: [f64; 3], within: f64, what: &str) {
        for (x, y) in a.iter().zip(b) {
            assert!((x - y).abs() < within, "{what}: {a:?} vs {b:?}");
        }
    }

    #[test]
    fn a_balanced_white_renders_as_d65_at_every_temperature() {
        let calibration =
            CameraCalibration::from_measurements(&[measured(2856.0, WARM), measured(6504.0, COOL)])
                .unwrap();
        for kelvin in [2000.0, 2856.0, 3600.0, 5000.0, 6504.0, 20000.0] {
            let white = calibration
                .balanced_camera_to_xyz_d65(kelvin)
                .apply([1.0; 3]);
            assert_close(white, D65.to_xyz(), 1e-6, &format!("{kelvin} K"));
        }
    }

    #[test]
    fn measurements_in_any_order_make_the_same_calibration() {
        let (warm, cool) = (measured(2856.0, WARM), measured(6504.0, COOL));
        assert_eq!(
            CameraCalibration::from_measurements(&[warm, cool]),
            CameraCalibration::from_measurements(&[cool, warm])
        );
    }

    #[test]
    fn a_single_daylight_matrix_develops_daylight_colours_exactly() {
        let calibration = CameraCalibration::from_measurements(&[measured(6504.0, COOL)]).unwrap();
        let patch_xyz = Primaries::REC709.to_xyz().apply([0.4, 0.2, 0.1]);
        let white = COOL.apply(D65.to_xyz());
        let seen = COOL.apply(patch_xyz);
        let balanced = std::array::from_fn(|c| seen[c] / white[c]);
        let developed = calibration
            .balanced_camera_to_xyz_d65(6504.0)
            .apply(balanced);
        assert_close(developed, patch_xyz, 1e-3, "daylight patch");
    }

    #[test]
    fn the_light_of_a_neutral_is_the_light_it_was_seen_under() {
        let calibration =
            CameraCalibration::from_measurements(&[measured(2856.0, WARM), measured(6504.0, COOL)])
                .unwrap();
        for light in [
            (2900.0, 10.0),
            (4200.0, -20.0),
            (6000.0, 0.0),
            (9000.0, 15.0),
        ] {
            let light = Cct {
                kelvin: light.0,
                tint: light.1,
            };
            let xy = calibration
                .white_of(calibration.white_in_camera(light))
                .unwrap();
            assert!((xy.x - light.xy().x).abs() < 2e-4, "{light:?}: {xy:?}");
            assert!((xy.y - light.xy().y).abs() < 2e-4, "{light:?}: {xy:?}");
        }
    }

    #[test]
    fn a_forward_matrix_wins_over_the_color_matrix() {
        let forward = Mat3([
            [0.60, 0.25, 0.1142],
            [0.25, 0.80, -0.05],
            [0.02, -0.10, 0.9049],
        ]);
        let mut with_forward = measured(6504.0, COOL);
        with_forward.forward_matrix = Some(forward);
        let calibration = CameraCalibration::from_measurements(&[with_forward]).unwrap();
        let red = [1.0, 0.0, 0.0];
        let got = calibration.knots()[0].balanced_camera_to_d50.apply(red);
        assert_close(got, forward.apply(red), 1e-3, "red primary");
    }

    #[test]
    fn unusable_measurements_make_no_calibration() {
        assert_eq!(CameraCalibration::from_measurements(&[]), None);
        let singular = measured(6504.0, Mat3([[0.0; 3]; 3]));
        assert_eq!(CameraCalibration::from_measurements(&[singular]), None);
    }

    #[test]
    fn matrices_whose_mix_is_singular_leave_only_the_coolest() {
        let mirrored = Mat3([COOL.0[1], COOL.0[0], COOL.0[2]]);
        let calibration = CameraCalibration::from_measurements(&[
            measured(2856.0, mirrored),
            measured(6504.0, COOL),
        ])
        .unwrap();
        assert_eq!(calibration.knots()[0].xyz_to_camera, COOL);
    }
}
