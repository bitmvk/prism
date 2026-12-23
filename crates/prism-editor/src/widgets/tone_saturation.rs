use super::*;

const IDEAL_SHARES: [(&str, f32); 3] = [("shadows", 1.0), ("midtones", 0.4), ("highlights", 0.7)];

pub(super) fn ideal_share_of(tone: &ParamPath) -> f32 {
    (IDEAL_SHARES.iter())
        .find(|(key, _)| tone.top_key() == *key)
        .map_or(1.0, |(_, share)| *share)
}

fn wheels_in(params: &Params, tones: &[ParamPath]) -> Option<Vec<WheelVal>> {
    tones.iter().map(|tone| params.at_as(tone)).collect()
}

fn strongest(wheels: &[WheelVal]) -> f32 {
    wheels.iter().map(|w| w.sat).fold(0.0, f32::max)
}

fn shares(tones: &[ParamPath], wheels: &[WheelVal]) -> Vec<f32> {
    match strongest(wheels) {
        0.0 => tones.iter().map(ideal_share_of).collect(),
        most => wheels.iter().map(|w| w.sat / most).collect(),
    }
}

pub(crate) fn saturation_of_every_tone(
    s: &State,
    id: InstanceId,
    tones: &[ParamPath],
) -> Option<f32> {
    let wheels = wheels_in(s.find_instance(id)?.params(), tones)?;
    Some(strongest(&wheels))
}

pub(crate) fn set_saturation_of_every_tone(
    s: &mut State,
    id: InstanceId,
    tones: &[ParamPath],
    saturation: f32,
    progress: Progress,
) {
    let Some(now) = (s.find_instance(id)).and_then(|i| wheels_in(i.params(), tones)) else {
        return;
    };
    let before_the_drag = (s.session.doc.history().before_the_gesture())
        .and_then(|rec| wheels_in(rec.find(id)?.params(), tones));
    let shares = shares(tones, before_the_drag.as_ref().unwrap_or(&now));
    let choices = (tones.iter().zip(now).zip(shares))
        .map(|((tone, wheel), share)| {
            let sat = saturation * share;
            (tone.clone(), ParamValue::Wheel(WheelVal { sat, ..wheel }))
        })
        .collect();
    crate::choose(s, id, choices, progress);
}

#[cfg(test)]
mod tests {
    use super::*;

    fn tones() -> [ParamPath; 3] {
        ["shadows", "midtones", "highlights"].map(ParamPath::key)
    }

    fn wheels(sats: [f32; 3]) -> [WheelVal; 3] {
        sats.map(|sat| WheelVal {
            sat,
            ..WheelVal::default()
        })
    }

    #[test]
    fn untinted_tones_start_with_most_color_in_the_shadows_and_least_in_the_midtones() {
        assert_eq!(shares(&tones(), &wheels([0.0; 3])), [1.0, 0.4, 0.7]);
    }

    #[test]
    fn tinted_tones_keep_the_shares_they_were_given() {
        assert_eq!(shares(&tones(), &wheels([0.2, 0.0, 0.4])), [0.5, 0.0, 1.0]);
    }
}
