use prism_core::params::ParamUnit;

pub(crate) const WHOLE_NUMBER_RANGE_MIN_SPAN: f32 = 10.0;

pub(crate) const MAX_TYPED_DECIMALS: usize = 4;

const GRAINS_ABOVE_NOISE: f32 = 2.0;

const DRAG_POSITIONS_PER_RANGE_MIN: f64 = 50.0;

#[derive(Clone, Copy, Debug, PartialEq)]
enum Sign {
    OnlyWhenNegative,
    Always,
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub(crate) struct ValueFormat {
    unit: ParamUnit,
    shown_per_stored: f32,
    decimals: usize,
    sign: Sign,
}

pub(crate) fn is_whole_step(step: f32) -> bool {
    step >= 1.0 && step.fract() == 0.0
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub(crate) enum TrackSpacing {
    Even,
    InverseSquareRoot,
}

impl TrackSpacing {
    pub(crate) fn position_of(self, value: f32) -> f32 {
        match self {
            Self::Even => value,
            Self::InverseSquareRoot => -value.sqrt().recip(),
        }
    }

    pub(crate) fn value_at(self, position: f32) -> f32 {
        match self {
            Self::Even => position,
            Self::InverseSquareRoot => (position * position).recip(),
        }
    }
}

fn is_whole_range(range: (f32, f32)) -> bool {
    range.1 - range.0 >= WHOLE_NUMBER_RANGE_MIN_SPAN
        && range.0.fract() == 0.0
        && range.1.fract() == 0.0
}

impl ValueFormat {
    pub(crate) fn of(unit: ParamUnit, range: (f32, f32), step: f32) -> Self {
        let whole = is_whole_step(step) || is_whole_range(range);
        let decimals = match unit {
            ParamUnit::Stops => 2,
            ParamUnit::Kelvin | ParamUnit::Percent => 0,
            ParamUnit::Degrees | ParamUnit::SourcePixels => 1,
            ParamUnit::Plain
            | ParamUnit::Strength
            | ParamUnit::LongEdgeFraction
            | ParamUnit::FrameFraction => {
                if whole {
                    0
                } else {
                    2
                }
            }
        };
        let sign = match unit {
            ParamUnit::Stops => Sign::Always,
            _ => Sign::OnlyWhenNegative,
        };
        Self {
            unit,
            shown_per_stored: 1.0,
            decimals,
            sign,
        }
    }

    pub(crate) const WHOLE_PERCENT_OF_ONE: Self = Self::percent_of_one(0);

    pub(crate) const TENTH_PERCENT_OF_ONE: Self = Self::percent_of_one(1);

    pub(crate) const WHOLE_DEGREES: Self = Self {
        unit: ParamUnit::Degrees,
        shown_per_stored: 1.0,
        decimals: 0,
        sign: Sign::OnlyWhenNegative,
    };

    const fn percent_of_one(decimals: usize) -> Self {
        Self {
            unit: ParamUnit::Percent,
            shown_per_stored: 100.0,
            decimals,
            sign: Sign::OnlyWhenNegative,
        }
    }

    pub(crate) fn track_spacing(self, (lo, _): (f32, f32)) -> TrackSpacing {
        match self.unit {
            ParamUnit::Kelvin if lo > 0.0 => TrackSpacing::InverseSquareRoot,
            _ => TrackSpacing::Even,
        }
    }

    pub(crate) fn label(self, stored: f32) -> String {
        format!("{}{}", self.entry(stored), self.suffix())
    }

    pub(crate) fn short_label(self, stored: f32) -> String {
        let number = self.signed(self.rounded(stored, self.decimals));
        format!("{number}{}", self.suffix())
    }

    pub(crate) fn entry(self, stored: f32) -> String {
        self.signed(self.rounded(stored, self.decimals_set_on_purpose(stored)))
    }

    fn decimals_set_on_purpose(self, stored: f32) -> usize {
        let shown = stored * self.shown_per_stored;
        let noise = shown.abs() * f32::EPSILON;
        (self.decimals..=MAX_TYPED_DECIMALS)
            .take_while(|&decimals| 10f32.powi(-(decimals as i32)) >= GRAINS_ABOVE_NOISE * noise)
            .find(|&decimals| {
                let written = self.rounded(stored, decimals).parse();
                written.is_ok_and(|written| self.stored(written) == stored)
            })
            .unwrap_or(self.decimals)
    }

    pub(crate) const fn always_signed(self) -> Self {
        Self {
            sign: Sign::Always,
            ..self
        }
    }

    pub(crate) fn exact_entry(self, stored: f32) -> String {
        let rounded = self.rounded(stored, MAX_TYPED_DECIMALS);
        let trimmed = match rounded.contains('.') {
            true => rounded.trim_end_matches('0').trim_end_matches('.'),
            false => &rounded,
        };
        self.signed(trimmed.to_string())
    }

    pub(crate) fn to_typed_precision(shown: f32) -> f32 {
        let scale = 10f64.powi(MAX_TYPED_DECIMALS as i32);
        ((f64::from(shown) * scale).round() / scale) as f32
    }

    pub(crate) fn as_a_drag_sets_it(self, stored: f32, range: (f32, f32)) -> f32 {
        if stored <= range.0 || stored >= range.1 {
            return stored.clamp(range.0, range.1);
        }
        let shown_span = f64::from(range.1 - range.0) * f64::from(self.shown_per_stored);
        let grains_per_shown = (self.decimals..=MAX_TYPED_DECIMALS)
            .map(|decimals| 10f64.powi(decimals as i32))
            .find(|grains| shown_span * grains >= DRAG_POSITIONS_PER_RANGE_MIN);
        let Some(grains_per_shown) = grains_per_shown else {
            return stored;
        };
        let grains_per_stored = grains_per_shown * f64::from(self.shown_per_stored);
        let solid = (f64::from(stored) * grains_per_stored).round() / grains_per_stored;
        (solid as f32).clamp(range.0, range.1)
    }

    fn rounded(self, stored: f32, decimals: usize) -> String {
        let rounded = format!("{:.*}", decimals, stored * self.shown_per_stored);
        let rounds_to_zero = rounded
            .trim_start_matches('-')
            .chars()
            .all(|c| c == '0' || c == '.');
        match rounds_to_zero {
            true => format!("{:.*}", decimals, 0.0),
            false => rounded,
        }
    }

    fn signed(self, number: String) -> String {
        match self.sign {
            Sign::Always if !number.starts_with('-') => format!("+{number}"),
            _ => number,
        }
    }

    pub(crate) fn range_text(self, range: (f32, f32)) -> String {
        format!("{} to {}", self.entry(range.0), self.label(range.1))
    }

    pub(crate) fn between_text(self, lo: f32, hi: f32) -> String {
        format!("Must be between {} and {}", self.entry(lo), self.label(hi))
    }

    pub(crate) fn shown(self, stored: f32) -> f32 {
        self.entry(stored)
            .parse()
            .unwrap_or(stored * self.shown_per_stored)
    }

    pub(crate) fn stored(self, shown: f32) -> f32 {
        shown / self.shown_per_stored
    }

    pub(crate) fn parse(self, typed: &str) -> Option<f32> {
        let t = typed.trim().to_lowercase().replace('\u{2212}', "-");
        let suffix = self.suffix().trim().to_lowercase();
        let t = t.strip_suffix(suffix.as_str()).unwrap_or(&t).trim();
        let t = if self.decimals > 0 && !t.contains('.') {
            t.replacen(',', ".", 1)
        } else {
            t.to_string()
        };
        t.parse().ok().filter(|x: &f32| x.is_finite())
    }

    fn suffix(self) -> &'static str {
        match self.unit {
            ParamUnit::Stops => " EV",
            ParamUnit::Kelvin => " K",
            ParamUnit::Degrees => "°",
            ParamUnit::Percent => "%",
            ParamUnit::SourcePixels => " px",
            ParamUnit::Plain
            | ParamUnit::Strength
            | ParamUnit::LongEdgeFraction
            | ParamUnit::FrameFraction => "",
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const EVERY_UNIT: [ParamUnit; 9] = [
        ParamUnit::Plain,
        ParamUnit::Strength,
        ParamUnit::Stops,
        ParamUnit::Kelvin,
        ParamUnit::Degrees,
        ParamUnit::Percent,
        ParamUnit::SourcePixels,
        ParamUnit::LongEdgeFraction,
        ParamUnit::FrameFraction,
    ];

    const WHOLE_RANGE: (f32, f32) = (-100.0, 100.0);
    const FRACTIONAL_RANGE: (f32, f32) = (0.0, 1.0);

    fn expected_label(unit: ParamUnit, whole_range: bool) -> &'static str {
        match (unit, whole_range) {
            (
                ParamUnit::Plain
                | ParamUnit::Strength
                | ParamUnit::LongEdgeFraction
                | ParamUnit::FrameFraction,
                true,
            ) => "-22",
            (
                ParamUnit::Plain
                | ParamUnit::Strength
                | ParamUnit::LongEdgeFraction
                | ParamUnit::FrameFraction,
                false,
            ) => "-22.35",
            (ParamUnit::Stops, _) => "-22.35 EV",
            (ParamUnit::Kelvin, _) => "-22 K",
            (ParamUnit::Degrees, _) => "-22.4°",
            (ParamUnit::Percent, _) => "-22%",
            (ParamUnit::SourcePixels, _) => "-22.4 px",
        }
    }

    #[test]
    fn the_entry_text_is_the_label_without_its_unit_and_both_parse_back_for_every_unit() {
        let value = -22.351_237;
        for unit in EVERY_UNIT {
            for (range, whole) in [(WHOLE_RANGE, true), (FRACTIONAL_RANGE, false)] {
                let f = ValueFormat::of(unit, range, 0.0);
                let label = f.label(value);
                let entry = f.entry(value);
                assert_eq!(label, expected_label(unit, whole), "{unit:?} {range:?}");
                assert_eq!(
                    label,
                    format!("{entry}{}", f.suffix()),
                    "{unit:?} {range:?}"
                );
                let shown = f.shown(value);
                assert_eq!(
                    f.parse(&label),
                    Some(shown),
                    "{unit:?} {range:?} label {label:?}"
                );
                assert_eq!(
                    f.parse(&entry),
                    Some(shown),
                    "{unit:?} {range:?} entry {entry:?}"
                );
            }
        }
    }

    #[test]
    fn exposure_always_shows_its_sign_and_accepts_typing_without_it() {
        let ev = ValueFormat::of(ParamUnit::Stops, (-5.0, 5.0), 0.0);
        assert_eq!(ev.label(0.35), "+0.35 EV");
        assert_eq!(ev.entry(0.35), "+0.35");
        assert_eq!(
            ev.entry(-0.001_013),
            "+0.00",
            "a value that rounds to zero is not negative"
        );
        assert_eq!(ev.parse("0.35"), Some(0.35));
        assert_eq!(ev.parse("+0.35 ev"), Some(0.35));
        assert_eq!(ev.parse("\u{2212}1,5"), Some(-1.5));
    }

    #[test]
    fn a_whole_step_or_a_wide_whole_range_shows_no_decimals() {
        assert_eq!(
            ValueFormat::of(ParamUnit::Plain, (0.0, 3.0), 1.0).label(2.0),
            "2"
        );
        assert_eq!(
            ValueFormat::of(ParamUnit::Plain, (1.0, 64.0), 0.0).label(4.0),
            "4"
        );
        assert_eq!(
            ValueFormat::of(ParamUnit::Plain, (0.5, 10.0), 0.0).label(1.5),
            "1.50"
        );
        assert_eq!(
            ValueFormat::of(ParamUnit::Plain, (0.0, 9.0), 0.0).label(1.0),
            "1.00",
            "a span under the threshold keeps decimals"
        );
        assert_eq!(
            ValueFormat::of(ParamUnit::Plain, (-100.0, 100.0), 0.0).entry(-0.400_013),
            "0"
        );
    }

    #[test]
    fn a_fraction_shown_as_percent_scales_both_ways() {
        assert_eq!(ValueFormat::WHOLE_PERCENT_OF_ONE.label(0.42), "42%");
        assert_eq!(ValueFormat::TENTH_PERCENT_OF_ONE.label(0.4242), "42.4%");
        let typed = ValueFormat::WHOLE_PERCENT_OF_ONE.parse("40%").unwrap();
        assert_eq!(ValueFormat::WHOLE_PERCENT_OF_ONE.stored(typed), 0.4);
    }

    #[test]
    fn the_exact_entry_keeps_up_to_four_decimals_without_trailing_zeros() {
        let plain = ValueFormat::of(ParamUnit::Plain, FRACTIONAL_RANGE, 0.0);
        assert_eq!(
            plain.label(0.123456),
            "0.12",
            "the label keeps its own decimals"
        );
        assert_eq!(plain.exact_entry(0.123456), "0.1235");
        assert_eq!(plain.exact_entry(0.5), "0.5");
        assert_eq!(plain.exact_entry(1.0), "1");
        assert_eq!(plain.exact_entry(-0.00001), "0");
        let ev = ValueFormat::of(ParamUnit::Stops, (-5.0, 5.0), 0.0);
        assert_eq!(ev.exact_entry(1.504), "+1.504");
        assert_eq!(ev.exact_entry(0.0), "+0");
        assert_eq!(
            ValueFormat::WHOLE_PERCENT_OF_ONE.exact_entry(0.123456),
            "12.3456"
        );
    }

    #[test]
    fn a_label_shows_every_decimal_of_a_typed_value_and_shortens_a_computed_one() {
        let ev = ValueFormat::of(ParamUnit::Stops, (-5.0, 5.0), 0.0);
        assert_eq!(ev.label(1.2346), "+1.2346 EV");
        assert_eq!(ev.label(1.234), "+1.234 EV");
        assert_eq!(ev.label(1.2), "+1.20 EV");
        assert_eq!(
            ev.label(1.250_41),
            "+1.25 EV",
            "five decimals can't be typed"
        );
        let whole = ValueFormat::of(ParamUnit::Plain, WHOLE_RANGE, 0.0);
        assert_eq!(whole.label(-50.1234), "-50.1234");
        assert_eq!(whole.label(12.5), "12.5");
        let hue = ValueFormat::of(ParamUnit::Degrees, (0.0, 360.0), 0.0);
        assert_eq!(hue.label(359.1234), "359.1234°");
        let kelvin = ValueFormat::of(ParamUnit::Kelvin, (2000.0, 50000.0), 0.0);
        assert_eq!(kelvin.label(5012.5), "5012.5 K");
        assert_eq!(kelvin.label(5012.345_7), "5012 K");
        let percent = ValueFormat::WHOLE_PERCENT_OF_ONE;
        assert_eq!(percent.label(percent.stored(42.3512)), "42.3512%");
        assert_eq!(percent.short_label(percent.stored(42.3512)), "42%");
    }

    #[test]
    fn every_value_typed_in_hundredths_of_a_stop_or_finer_is_shown_as_typed() {
        let ev = ValueFormat::of(ParamUnit::Stops, (-5.0, 5.0), 0.0);
        for typed in (1..50_000).step_by(7).filter(|typed| typed % 10 != 0) {
            let typed = format!("{:.4}", f64::from(typed) / 10_000.0);
            let stored = ev.stored(ValueFormat::to_typed_precision(typed.parse().unwrap()));
            assert_eq!(ev.entry(stored), format!("+{typed}"));
        }
    }

    #[test]
    fn a_drag_sets_the_value_its_label_shows() {
        let dragged = |unit, range, stored| {
            let f = ValueFormat::of(unit, range, 0.0);
            let set = f.as_a_drag_sets_it(stored, range);
            assert_eq!(f.label(set), f.label(stored));
            f.exact_entry(set)
        };
        assert_eq!(dragged(ParamUnit::Stops, (-5.0, 5.0), 1.25041), "+1.25");
        assert_eq!(dragged(ParamUnit::Plain, WHOLE_RANGE, -22.351_237), "-22");
        assert_eq!(
            dragged(ParamUnit::Degrees, (0.0, 360.0), 212.432_17),
            "212.4"
        );
        let percent = ValueFormat::WHOLE_PERCENT_OF_ONE;
        assert_eq!(percent.as_a_drag_sets_it(0.4242, (0.0, 1.0)), 0.42);
    }

    #[test]
    fn a_drag_over_a_range_too_narrow_for_the_labels_decimals_keeps_finer_ones() {
        let range = (0.0, 0.05);
        let f = ValueFormat::of(ParamUnit::LongEdgeFraction, range, 0.0);
        assert_eq!(f.as_a_drag_sets_it(0.012_34, range), 0.012);
    }

    #[test]
    fn a_drag_past_a_fractional_end_of_the_range_sets_that_end() {
        let range = (0.125, 2.126);
        let f = ValueFormat::of(ParamUnit::Plain, range, 0.0);
        assert_eq!(f.as_a_drag_sets_it(0.1, range), 0.125);
        assert_eq!(f.as_a_drag_sets_it(2.2, range), 2.126);
    }

    #[test]
    fn typed_values_round_to_four_decimals() {
        assert_eq!(ValueFormat::to_typed_precision(0.123456), 0.1235);
        assert_eq!(ValueFormat::to_typed_precision(-1.00004), -1.0);
        assert_eq!(ValueFormat::to_typed_precision(4800.0), 4800.0);
    }

    #[test]
    fn a_whole_number_keeps_a_comma_as_a_thousands_mark_so_it_does_not_parse() {
        let kelvin = ValueFormat::of(ParamUnit::Kelvin, (2000.0, 50000.0), 0.0);
        assert_eq!(kelvin.parse("6,500"), None);
        assert_eq!(kelvin.parse("4800 K"), Some(4800.0));
    }

    #[test]
    fn a_kelvin_track_centres_daylight_and_gives_a_quarter_to_each_of_warm_and_cool_light() {
        const WARMEST: f32 = 2000.0;
        const COOLEST: f32 = 50000.0;
        let spacing = ValueFormat::of(ParamUnit::Kelvin, (WARMEST, COOLEST), 0.0)
            .track_spacing((WARMEST, COOLEST));
        let along = |kelvin: f32| {
            (spacing.position_of(kelvin) - spacing.position_of(WARMEST))
                / (spacing.position_of(COOLEST) - spacing.position_of(WARMEST))
        };
        for (kelvin, fraction) in [
            (3100.0, 0.25),
            (5560.0, 0.5),
            (6500.0, 0.56),
            (12500.0, 0.75),
        ] {
            assert!(
                (along(kelvin) - fraction).abs() < 0.005,
                "{kelvin} K sits at {}",
                along(kelvin)
            );
        }
        for kelvin in [WARMEST, 3200.0, 6500.0, COOLEST] {
            let back = spacing.value_at(spacing.position_of(kelvin));
            assert!(
                (back - kelvin).abs() < kelvin * 1e-5,
                "{kelvin} K came back {back}"
            );
        }
    }
}
