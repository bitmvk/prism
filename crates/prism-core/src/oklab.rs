use crate::color::{Primaries, TransferFn};
use crate::geom::Mat3;
use std::sync::LazyLock;

const XYZ_TO_OKLAB_LMS: Mat3 = Mat3([
    [0.8189330101, 0.3618667424, -0.1288597137],
    [0.0329845436, 0.9293118715, 0.0361456387],
    [0.0482003018, 0.2643662691, 0.6338517070],
]);

const COMPRESSED_LMS_TO_OKLAB: Mat3 = Mat3([
    [0.2104542553, 0.7936177850, -0.0040720468],
    [1.9779984951, -2.4285922050, 0.4505937099],
    [0.0259040371, 0.7827717662, -0.8086757660],
]);

const OKLAB_TO_COMPRESSED_LMS: Mat3 = Mat3([
    [1.0, 0.3963377774, 0.2158037573],
    [1.0, -0.1055613458, -0.0638541728],
    [1.0, -0.0894841775, -1.2914855480],
]);

static REC709_LMS: LazyLock<OklabLms> = LazyLock::new(|| OklabLms::of(&Primaries::REC709));

#[derive(Clone, Copy, Debug)]
pub(crate) struct OklabLms {
    pub(crate) from_rgb: Mat3,
    pub(crate) to_rgb: Mat3,
}

impl OklabLms {
    pub(crate) fn of(primaries: &Primaries) -> Self {
        let cone_responses = XYZ_TO_OKLAB_LMS.mul(&primaries.to_xyz_d65());
        let from_rgb = Mat3(cone_responses.0.map(|row| {
            let response_to_white: f64 = row.iter().sum();
            row.map(|v| v / response_to_white)
        }));
        let to_rgb = from_rgb
            .inverse()
            .expect("primaries that span XYZ span its cone responses");
        Self { from_rgb, to_rgb }
    }

    pub(crate) fn oklab_of(&self, rgb: [f64; 3]) -> [f64; 3] {
        COMPRESSED_LMS_TO_OKLAB.apply(self.from_rgb.apply(rgb).map(f64::cbrt))
    }

    pub(crate) fn rgb_of(&self, oklab: [f64; 3]) -> [f64; 3] {
        self.to_rgb
            .apply(OKLAB_TO_COMPRESSED_LMS.apply(oklab).map(|v| v * v * v))
    }
}

macro_rules! saturated_srgb_at_wheel_hue_computed_in {
    ($float:ty, $visibility:vis fn $name:ident) => {
        $visibility fn $name(hue_degrees: $float) -> [$float; 3] {
            const DEGREES_PER_WHEEL_TURN: $float = 360.0;
            const DEGREES_PER_SECTOR: $float = 60.0;
            const PRIMARY_PEAKS_DEGREES: [$float; 3] = [0.0, 120.0, 240.0];
            const CORNERS_ROUNDED_OVER_SECTORS: $float = 0.25;
            const ROUNDED_CORNER_SCALE: $float = 24.0;
            PRIMARY_PEAKS_DEGREES.map(|peak| {
                let half_turn = DEGREES_PER_WHEEL_TURN / 2.0;
                let turned = (hue_degrees - peak + half_turn).rem_euclid(DEGREES_PER_WHEEL_TURN);
                let sectors_from_peak = (turned - half_turn).abs() / DEGREES_PER_SECTOR;
                let rounding_near = |corner: $float| {
                    let sectors_from_corner = (sectors_from_peak - corner).abs();
                    (1.0 - sectors_from_corner / CORNERS_ROUNDED_OVER_SECTORS)
                        .max(0.0)
                        .powi(3)
                };
                let ramp = (2.0 - sectors_from_peak).clamp(0.0, 1.0);
                ramp + (rounding_near(2.0) - rounding_near(1.0)) / ROUNDED_CORNER_SCALE
            })
        }
    };
}

saturated_srgb_at_wheel_hue_computed_in!(f32, pub fn saturated_srgb_at_wheel_hue);
saturated_srgb_at_wheel_hue_computed_in!(f64, fn saturated_srgb_at_wheel_hue_f64);

pub fn oklab_radians_of_wheel_hue(hue_degrees: f32) -> f32 {
    let [a, b] = oklab_tint_of_wheel(hue_degrees, 1.0);
    b.atan2(a).rem_euclid(std::f32::consts::TAU)
}

pub(crate) fn oklab_tint_of_wheel(hue_degrees: f32, saturation: f32) -> [f32; 2] {
    if saturation == 0.0 {
        return [0.0; 2];
    }
    let light = saturated_srgb_at_wheel_hue_f64(f64::from(hue_degrees))
        .map(|encoded| TransferFn::Srgb.decode(encoded));
    let [_, a, b] = REC709_LMS.oklab_of(light);
    let scale = f64::from(saturation) / a.hypot(b);
    [(a * scale) as f32, (b * scale) as f32]
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn neutrals_of_every_working_space_have_no_oklab_chroma_and_come_back_neutral() {
        for primaries in [
            Primaries::DAVINCI_WIDE_GAMUT,
            Primaries::REC2020,
            Primaries::PROPHOTO,
            Primaries::ACES_AP1,
        ] {
            let lms = OklabLms::of(&primaries);
            for grey in [0.001, 0.18, 1.0, 8.0] {
                let [lightness, a, b] = lms.oklab_of([grey; 3]);
                assert!((lightness - grey.cbrt()).abs() < 1e-7, "{lightness}");
                assert!(a.abs() < 1e-7 && b.abs() < 1e-7, "{primaries:?}: {a} {b}");
                for v in lms.rgb_of([grey.cbrt(), 0.0, 0.0]) {
                    assert!((v - grey).abs() < 1e-12 * grey.max(1.0), "{v} from {grey}");
                }
            }
        }
    }

    #[test]
    fn the_colour_a_wheel_shows_is_the_one_its_tint_is_made_from() {
        const TENTHS_OF_A_DEGREE_PER_TURN: i32 = 3600;
        for tenth in -TENTHS_OF_A_DEGREE_PER_TURN..=2 * TENTHS_OF_A_DEGREE_PER_TURN {
            let hue = tenth as f32 / 10.0;
            let shown = saturated_srgb_at_wheel_hue(hue).map(f64::from);
            let tinted = saturated_srgb_at_wheel_hue_f64(f64::from(hue));
            for (shown, tinted) in shown.into_iter().zip(tinted) {
                assert!(
                    (shown - tinted).abs() < 2e-6,
                    "{hue}: {shown}, not {tinted}"
                );
            }
        }
        assert_eq!(saturated_srgb_at_wheel_hue(30.0), [1.0, 0.5, 0.0]);
    }

    #[test]
    fn a_wheel_tint_is_as_long_as_its_saturation_and_turns_with_its_hue() {
        let mut previous = oklab_tint_of_wheel(0.0, 1.0);
        for hue in 1..=360 {
            let tint = oklab_tint_of_wheel(hue as f32, 1.0);
            assert!((tint[0].hypot(tint[1]) - 1.0).abs() < 1e-6, "{tint:?}");
            let turned_by = previous[0] * tint[1] - previous[1] * tint[0];
            assert!(turned_by > 0.0, "the tint turns back at {hue} degrees");
            previous = tint;
        }
        let [a, b] = oklab_tint_of_wheel(40.0, 0.25);
        assert!((a.hypot(b) - 0.25).abs() < 1e-6);
        assert_eq!(oklab_tint_of_wheel(200.0, 0.0), [0.0; 2]);
    }
}
