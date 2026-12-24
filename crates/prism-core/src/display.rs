use crate::color::{
    HLG_REFERENCE_SCREEN_NITS, OutputTarget, PQ_SIGNAL_ONE_NITS, Primaries, SDR_WHITE_NITS,
    TransferFn, WorkingSpace, rgb_matrix,
};
use crate::geom::Mat3;

const MID_GREY: f64 = 0.18;
const CONTRAST_AT_MID_GREY: f64 = 1.2;
const SIGMOID_CEILING: f64 = 1.4;
const NEUTRAL_MIXED_INTO_EACH_CHANNEL: f64 = 0.2;

pub(crate) struct SceneCurve {
    pub(crate) ceiling: f64,
    pub(crate) power: f64,
    pub(crate) half_ceiling_power: f64,
    pub(crate) diffuse_white: f64,
    pub(crate) slope_at_diffuse_white: f64,
}

impl SceneCurve {
    pub(crate) fn keeping_mid_grey() -> Self {
        let ceiling = SIGMOID_CEILING;
        let power = CONTRAST_AT_MID_GREY / (1.0 - MID_GREY / ceiling);
        let half_ceiling_power = MID_GREY.powf(power) * (ceiling / MID_GREY - 1.0);
        let diffuse_white = ceiling / (half_ceiling_power + 1.0);
        Self {
            ceiling,
            power,
            half_ceiling_power,
            diffuse_white,
            slope_at_diffuse_white: power * diffuse_white * (1.0 - diffuse_white / ceiling),
        }
    }
}

pub(crate) struct SceneRendering {
    pub(crate) working_to_inset: Mat3,
    pub(crate) inset_to_output: Mat3,
    pub(crate) curve: SceneCurve,
}

impl SceneRendering {
    pub(crate) fn between(working: &WorkingSpace, output: &Primaries) -> Self {
        let curve_primaries = Primaries::REC2020;
        let inset = toward_neutral(NEUTRAL_MIXED_INTO_EACH_CHANNEL);
        let outset = inset
            .inverse()
            .expect("mixing in part of the neutral keeps three channels apart");
        Self {
            working_to_inset: inset.mul(&rgb_matrix(&working.primaries, &curve_primaries)),
            inset_to_output: rgb_matrix(&curve_primaries, output).mul(&outset),
            curve: SceneCurve::keeping_mid_grey(),
        }
    }
}

fn toward_neutral(amount: f64) -> Mat3 {
    let share_of_every_channel = amount / 3.0;
    let mut m = Mat3::diag([1.0 - amount; 3]);
    for v in m.0.iter_mut().flatten() {
        *v += share_of_every_channel;
    }
    m
}

pub(crate) struct DisplayRange {
    pub(crate) signal_per_working_one: f64,
    pub(crate) peak_in_working: f64,
}

impl DisplayRange {
    pub(crate) fn of(output: &OutputTarget) -> Self {
        match output.space.transfer {
            TransferFn::Pq => {
                let peak = output
                    .peak_nits
                    .map(f64::from)
                    .filter(|n| n.is_finite() && *n > 0.0)
                    .unwrap_or(PQ_SIGNAL_ONE_NITS)
                    .min(PQ_SIGNAL_ONE_NITS);
                Self {
                    signal_per_working_one: SDR_WHITE_NITS / PQ_SIGNAL_ONE_NITS,
                    peak_in_working: peak / SDR_WHITE_NITS,
                }
            }
            TransferFn::Hlg => Self {
                signal_per_working_one: SDR_WHITE_NITS / HLG_REFERENCE_SCREEN_NITS,
                peak_in_working: HLG_REFERENCE_SCREEN_NITS / SDR_WHITE_NITS,
            },
            TransferFn::Linear => Self {
                signal_per_working_one: 1.0,
                peak_in_working: output
                    .peak_nits
                    .map_or(1.0, |nits| f64::from(nits) / SDR_WHITE_NITS),
            },
            _ => Self {
                signal_per_working_one: 1.0,
                peak_in_working: 1.0,
            },
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn neutrals_of_every_working_space_stay_neutral_through_the_scene_rendering() {
        for primaries in [
            Primaries::DAVINCI_WIDE_GAMUT,
            Primaries::REC2020,
            Primaries::PROPHOTO,
            Primaries::ACES_AP1,
        ] {
            let scene = SceneRendering::between(&WorkingSpace { primaries }, &Primaries::REC709);
            for matrix in [scene.working_to_inset, scene.inset_to_output] {
                for v in matrix.apply([MID_GREY; 3]) {
                    assert!((v - MID_GREY).abs() < 1e-12, "{primaries:?}: {v}");
                }
            }
        }
    }

    #[test]
    fn the_scene_curve_keeps_mid_grey_with_its_contrast_there() {
        let c = SceneCurve::keeping_mid_grey();
        let at = |x: f64| c.ceiling * x.powf(c.power) / (c.half_ceiling_power + x.powf(c.power));
        assert!((at(MID_GREY) - MID_GREY).abs() < 1e-12);
        assert!((at(1.0) - c.diffuse_white).abs() < 1e-12);
        let step = 1e-6f64;
        let contrast = (at(MID_GREY * (1.0 + step)) / MID_GREY).ln() / step.ln_1p();
        assert!((contrast - CONTRAST_AT_MID_GREY).abs() < 1e-4, "{contrast}");
        let slope = (at(1.0 + step) - at(1.0 - step)) / (2.0 * step);
        assert!(
            (slope - c.slope_at_diffuse_white).abs() < 1e-6,
            "{slope} at diffuse white"
        );
    }
}
