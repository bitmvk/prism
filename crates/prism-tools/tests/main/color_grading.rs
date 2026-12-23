use crate::common;

use common::*;
use prism_core::param_path;
use prism_core::params::{OptionKey, WheelVal};
use prism_core::tool::Caller;
use prism_core::{
    BitDepth, EditRecord, Engine, InstanceId, OutputTarget, ParamValue, Params, RenderScale, Size,
    StackEntry, ToolId,
};

const TOOL: &str = "bitmvk.color_grading";
const WHEELS: [&str; 4] = ["shadows", "midtones", "highlights", "global"];
const ZONES: [&str; 3] = ["shadows", "midtones", "highlights"];
const BORDERS: [&str; 2] = ["shadow", "highlight"];

fn set_both_borders(p: &mut Params, setting: &str, value: f32) {
    for border in BORDERS {
        p.set(&format!("{border}_{setting}"), value);
    }
}

fn hsv_ramp(hue: f32) -> [f32; 3] {
    let sector = hue.rem_euclid(360.0) / 60.0;
    let x = 1.0 - (sector % 2.0 - 1.0).abs();
    match sector as u32 {
        0 => [1.0, x, 0.0],
        1 => [x, 1.0, 0.0],
        2 => [0.0, 1.0, x],
        3 => [0.0, x, 1.0],
        4 => [x, 0.0, 1.0],
        _ => [1.0, 0.0, x],
    }
}

fn expected_tint_angle(hue: f32) -> f32 {
    const STEPS: i32 = 300;
    let mut sum = [0.0f64; 3];
    let mut total = 0.0f64;
    for i in -STEPS..=STEPS {
        let offset = i as f32 / STEPS as f32;
        let weight = 1.0 - offset.abs() as f64;
        let rgb = hsv_ramp(hue + offset * 15.0);
        for c in 0..3 {
            sum[c] += weight * rgb[c] as f64;
        }
        total += weight;
    }
    let [_, a, b] = oklab(sum.map(|v| srgb_decode((v / total) as f32)));
    b.atan2(a).to_degrees()
}

const MIDDLE_GREY: f32 = 0.18;
const ZONE_EDGE_STOPS: f32 = 1.5;
const SOFTNESS_STOPS: f32 = 0.8;

fn tint_chroma(lightness: f32) -> f32 {
    let x = lightness / MIDDLE_GREY.cbrt();
    0.1 * x / (0.5 + 0.5 * x * x).sqrt()
}

struct Grey {
    eng: Engine,
    rec: Photo,
    base: [f32; 3],
}

impl Grey {
    fn new(name: &str) -> Self {
        let eng = engine();
        let mut rec = flat_record(&eng, name, 0.2);
        rec.edit(eng.registry(), |rec| {
            rec.set_output(OutputTarget {
                bit_depth: BitDepth::U16,
                ..OutputTarget::default()
            })
        });
        let base = Self::lab(&eng, &rec);
        Self { eng, rec, base }
    }

    fn lab(eng: &Engine, rec: &EditRecord) -> [f32; 3] {
        let p = px(&render(eng, rec), W / 2, H / 2);
        oklab([p[0], p[1], p[2]].map(srgb_decode))
    }

    fn shift(&self) -> (f32, f32) {
        let [_, a, b] = Self::lab(&self.eng, &self.rec);
        let (da, db) = (a - self.base[1], b - self.base[2]);
        (db.atan2(da).to_degrees(), da.hypot(db))
    }

    fn weight(&self, wheel: &str) -> f32 {
        let stops = 3.0 * (self.base[0] / MIDDLE_GREY.cbrt()).log2();
        let shadows = 1.0 / (1.0 + ((stops + ZONE_EDGE_STOPS) / SOFTNESS_STOPS).exp());
        let highlights = 1.0 / (1.0 + ((ZONE_EDGE_STOPS - stops) / SOFTNESS_STOPS).exp());
        match wheel {
            "shadows" => shadows,
            "highlights" => highlights,
            "global" => 1.0,
            _ => 1.0 - shadows - highlights,
        }
    }

    fn grade(&mut self, wheel: &str, hue: f32, sat: f32) -> InstanceId {
        self.rec
            .edit(self.eng.registry(), |rec| rec.set_stack(Vec::new()));
        push(&self.eng, &mut self.rec, TOOL, |p| {
            p.set(wheel, WheelVal { hue, sat, lum: 0.0 })
        })
    }
}

#[test]
fn tint_direction_follows_the_wheel_hue() {
    let mut grey = Grey::new("grading-hsv");
    for step in 0..72 {
        let hue = step as f32 * 5.0;
        for wheel in WHEELS {
            for sat in [0.6, 0.3] {
                grey.grade(wheel, hue, sat);
                let (direction, length) = grey.shift();
                let off = hue_difference(direction, expected_tint_angle(hue));
                assert!(
                    off.abs() < 0.1,
                    "{wheel} at HSV {hue}° sat {sat} tints toward {direction:.2}°, {off:.2}° off"
                );
                let want = grey.weight(wheel) * sat * tint_chroma(grey.base[0]);
                assert!(
                    (length - want).abs() < 5e-4,
                    "{wheel} at HSV {hue}° sat {sat} moved {length}, expected {want}"
                );
            }
        }
    }
}

#[test]
fn the_global_wheel_tints_every_tone_the_same_way_at_any_balance() {
    for (name, level) in [("dark", 0.04f32), ("mid", 0.2), ("bright", 0.65)] {
        let eng = engine();
        let mut rec = flat_record(&eng, &format!("grading-global-{name}"), level);
        rec.edit(eng.registry(), |rec| {
            rec.set_output(OutputTarget {
                bit_depth: BitDepth::U16,
                ..OutputTarget::default()
            })
        });
        let base = Grey::lab(&eng, &rec);
        for balance in [-80.0f32, 0.0, 80.0] {
            rec.edit(eng.registry(), |rec| rec.set_stack(Vec::new()));
            push(&eng, &mut rec, TOOL, |p| {
                p.set(
                    "global",
                    WheelVal {
                        hue: 40.0,
                        sat: 0.6,
                        lum: 0.0,
                    },
                );
                set_both_borders(p, "balance", balance);
            });
            let after = Grey::lab(&eng, &rec);
            let (da, db) = (after[1] - base[1], after[2] - base[2]);
            let direction = db.atan2(da).to_degrees();
            let length = da.hypot(db);
            assert!(
                hue_difference(direction, expected_tint_angle(40.0)).abs() < 0.2,
                "{name} balance {balance}: {direction:.2}°"
            );
            assert!(
                (length - 0.6 * tint_chroma(base[0])).abs() < 1e-3,
                "{name} balance {balance}: shift {length} at lightness {}",
                base[0]
            );
        }
    }
}

fn current_version(eng: &Engine) -> u32 {
    eng.registry().tool(&ToolId::new(TOOL)).unwrap().version
}

#[test]
fn v1_edits_keep_their_tint_direction() {
    let mut grey = Grey::new("grading-v1");
    let hues = (0..72).map(|step| step as f32 * 5.0).chain([
        28.9, 28.966, 29.0, 263.9, 264.0, 264.06, 264.1, 359.99, -30.0, 400.0,
    ]);
    for (i, old) in hues.enumerate() {
        let wheel = ZONES[i % ZONES.len()];
        let id = grey.grade(wheel, old, 0.8);
        assert_eq!(grey.rec.stack()[0].id(), id, "the graded instance");
        grey.rec.edit_as_an_older_app_saved_it(|rec| {
            let inst = rec.find_mut(id).unwrap();
            *inst = inst.as_saved_at_version(1, |params| {
                params.remove(&prism_core::ParamPath::key("global"));
            });
        });
        grey.rec.rec = reopen(&grey.eng, &grey.rec);
        let StackEntry::Tool(inst) = &grey.rec.stack()[0] else {
            panic!("the graded instance");
        };
        assert_eq!(inst.tool_version(), current_version(&grey.eng));
        assert_eq!(
            inst.params().at_as::<WheelVal>(param_path!("global")),
            Some(WheelVal::default())
        );
        let new: WheelVal = inst
            .params()
            .at_as(&prism_core::ParamPath::key(wheel))
            .unwrap();
        assert!(
            (0.0..360.0).contains(&new.hue),
            "{old}° became {}°",
            new.hue
        );
        assert_eq!((new.sat, new.lum), (0.8, 0.0));
        let (direction, _) = grey.shift();
        let off = hue_difference(direction, old);
        assert!(
            off.abs() < 0.1,
            "v1 {old}° became {}°, tints toward {direction:.2}°, {off:.2}° off",
            new.hue
        );
    }
}

#[test]
fn v2_edits_upgrade_with_default_global_and_free_wheels() {
    let mut grey = Grey::new("grading-v2");
    let def = grey
        .eng
        .registry()
        .tool(&ToolId::new(TOOL))
        .unwrap()
        .clone();
    let v2_wheel = WheelVal {
        hue: 210.0,
        sat: 0.7,
        lum: 0.1,
    };
    grey.grade("midtones", v2_wheel.hue, v2_wheel.sat);
    let graded = grey.rec.stack()[0].id();
    grey.rec.edit_as_an_older_app_saved_it(|rec| {
        let inst = rec.find_mut(graded).expect("the graded instance");
        *inst = inst.as_saved_at_version(2, |params| {
            params.set("midtones", v2_wheel);
            params.remove(&prism_core::ParamPath::key("global"));
        });
    });
    grey.rec.rec = reopen(&grey.eng, &grey.rec);
    let StackEntry::Tool(inst) = &grey.rec.stack()[0] else {
        panic!("the graded instance");
    };
    assert_eq!(inst.tool_version(), current_version(&grey.eng));
    assert_eq!(
        inst.params().at_as::<WheelVal>(param_path!("midtones")),
        Some(v2_wheel),
        "v2 HSV hue must not be re-migrated"
    );
    assert_eq!(
        inst.params().at_as::<WheelVal>(param_path!("global")),
        Some(WheelVal::default())
    );
    assert_eq!(
        inst.params().at(param_path!("harmony")),
        Some(&harmony("free"))
    );
    assert!(grey.eng.validate(&grey.rec).is_empty());

    let mut untouched = grey.rec.instance(&def);
    untouched = untouched.as_saved_at_version(2, |params| {
        params.remove(&prism_core::ParamPath::key("global"));
    });
    grey.rec
        .edit_as_an_older_app_saved_it(|rec| rec.set_stack(vec![StackEntry::Tool(untouched)]));
    grey.rec.rec = reopen(&grey.eng, &grey.rec);
    let StackEntry::Tool(inst) = &grey.rec.stack()[0] else {
        panic!("the graded instance");
    };
    assert_eq!(inst.tool_version(), current_version(&grey.eng));
    assert!(inst.is_identity(&def).unwrap());
}

#[test]
fn upgrading_leaves_wheels_without_a_tint_alone() {
    let eng = engine();
    let mut rec = flat_record(&eng, "grading-untouched", 0.2);
    let def = eng.registry().tool(&ToolId::new(TOOL)).unwrap().clone();
    let mut inst = rec.instance(&def);
    inst = inst.as_saved_at_version(1, |params| {
        params.remove(&prism_core::ParamPath::key("global"));
    });
    let luminance_only = WheelVal {
        hue: 0.0,
        sat: 0.0,
        lum: 0.3,
    };
    inst.params_checked_on_drop(eng.registry())
        .set("midtones", luminance_only);
    rec.edit_as_an_older_app_saved_it(|rec| {
        rec.push(prism_core::Place::Stack, StackEntry::Tool(inst))
    });
    rec.rec = reopen(&eng, &rec);
    let StackEntry::Tool(inst) = &rec.stack()[0] else {
        panic!("the graded instance");
    };
    assert_eq!(inst.tool_version(), current_version(&eng));
    assert_eq!(
        inst.params().at_as::<WheelVal>(param_path!("midtones")),
        Some(luminance_only)
    );
    assert_eq!(
        inst.params().at_as::<WheelVal>(param_path!("shadows")),
        Some(WheelVal::default())
    );
    assert_eq!(
        inst.params().at_as::<WheelVal>(param_path!("global")),
        Some(WheelVal::default())
    );

    let graded = inst.id();
    rec.edit_as_an_older_app_saved_it(|rec| {
        let inst = rec.find_mut(graded).unwrap();
        *inst = inst.as_saved_at_version(1, |params| {
            *params = def.default_params();
            params.remove(&prism_core::ParamPath::key("global"));
        });
    });
    rec.rec = reopen(&eng, &rec);
    let StackEntry::Tool(inst) = &rec.stack()[0] else {
        panic!("the graded instance");
    };
    assert!(inst.is_identity(&def).unwrap());
}

const DARKEST_STOPS: f32 = -12.0;
const BRIGHTEST_STOPS: f32 = 5.0;
const STEPS_PER_STOP: f32 = 8.0;
const RAMP_STEPS: u32 = ((BRIGHTEST_STOPS - DARKEST_STOPS) * STEPS_PER_STOP) as u32;
const RAMP_COLORS: [[f32; 3]; 4] = [
    [1.0, 1.0, 1.0],
    [0.04, 0.01, 0.9],
    [1.0, 0.5, 0.1],
    [0.1, 0.8, 0.1],
];

fn stops_at(step: u32) -> f32 {
    DARKEST_STOPS + step as f32 / STEPS_PER_STOP
}

fn luminance_ramps(step: u32, row: u32) -> [f32; 3] {
    let color = RAMP_COLORS[row as usize];
    let light = MIDDLE_GREY * stops_at(step).exp2() / wide_luminance(color);
    color.map(|v| v * light)
}

fn graded_ramps(eng: &Engine, set: impl FnOnce(&mut Params)) -> Vec<[f32; 3]> {
    let size = Size::new(RAMP_STEPS, RAMP_COLORS.len() as u32);
    wide_pixels_through(eng, TOOL, size, luminance_ramps, set)
}

fn full_strength_luminances() -> impl Iterator<Item = [f32; 3]> {
    let ends = [-1.0, 0.0, 1.0];
    ends.into_iter().flat_map(move |shadows| {
        ends.into_iter().flat_map(move |midtones| {
            ends.into_iter()
                .map(move |highlights| [shadows, midtones, highlights])
        })
    })
}

fn set_zones(p: &mut Params, tints: [(f32, f32); 3], luminances: [f32; 3]) {
    for ((wheel, (hue, sat)), lum) in ZONES.into_iter().zip(tints).zip(luminances) {
        p.set(wheel, WheelVal { hue, sat, lum });
    }
}

#[track_caller]
fn assert_brighter_stays_brighter(ramps: &[[f32; 3]], what: &str) {
    for (color, row) in ramps.chunks(RAMP_STEPS as usize).enumerate() {
        for (step, pair) in row.windows(2).enumerate() {
            let [darker, brighter] = [pair[0], pair[1]].map(wide_luminance);
            assert!(
                brighter > darker,
                "{what}: colour {color} falls from {darker} to {brighter} at {} stops",
                stops_at(step as u32)
            );
        }
    }
}

#[test]
fn no_full_strength_zone_luminances_make_a_brighter_tone_darker_than_a_darker_one() {
    let eng = engine();
    let blendings = [
        [0.0f32; 2],
        [50.0; 2],
        [100.0; 2],
        [0.0, 100.0],
        [100.0, 0.0],
    ];
    for blending in blendings {
        for balance in [[0.0f32; 2], [-100.0, 100.0], [100.0, -100.0]] {
            for luminances in full_strength_luminances() {
                let ramps = graded_ramps(&eng, |p| {
                    set_zones(p, [(0.0, 0.0); 3], luminances);
                    for (i, border) in BORDERS.into_iter().enumerate() {
                        p.set(&format!("{border}_blending"), blending[i]);
                        p.set(&format!("{border}_balance"), balance[i]);
                    }
                });
                let what = format!("{luminances:?} blending {blending:?} balance {balance:?}");
                assert_brighter_stays_brighter(&ramps, &what);
            }
        }
    }
}

#[test]
fn full_tints_with_full_zone_luminances_keep_tones_in_order() {
    let eng = engine();
    let tints = [(240.0, 1.0), (30.0, 1.0), (180.0, 1.0)];
    for luminances in full_strength_luminances() {
        let ramps = graded_ramps(&eng, |p| set_zones(p, tints, luminances));
        assert_brighter_stays_brighter(&ramps, &format!("tinted {luminances:?}"));
    }
}

#[test]
fn black_stays_black_under_every_full_shadow_tint() {
    let eng = engine();
    for hue in (0..360).step_by(15) {
        let blacks = wide_colors_through(&eng, TOOL, &[[0.0; 3], [1e-5; 3], [1e-4; 3]], |p| {
            set_zones(p, [(hue as f32, 1.0), (0.0, 0.0), (0.0, 0.0)], [0.0; 3]);
        });
        assert_eq!(blacks[0], [0.0; 3], "black at hue {hue}");
        let shown = |rgb: [f32; 3]| rgb.map(|v| (srgb_encode(v) * 255.0).round());
        assert_eq!(shown(blacks[1]), [0.0; 3], "near black at hue {hue}");
        assert!(
            shown(blacks[2]).iter().all(|&code| code <= 1.0),
            "a third of an 8-bit code at hue {hue}: {:?}",
            blacks[2]
        );
        let tint_per_light = |rgb: [f32; 3], light: f32| rgb.map(|v| v / light);
        assert_near(
            tint_per_light(blacks[1], 1e-5),
            tint_per_light(blacks[2], 1e-4),
            0.02,
            "a tint fades to black with the light it colours",
        );
    }
}

#[test]
fn wheel_luminance_is_an_exposure_of_equal_stops_both_ways() {
    let eng = engine();
    let skin = [0.36, 0.23, 0.15];
    for wheel in WHEELS {
        let [up, down] = [1.0f32, -1.0].map(|lum| {
            let exposed = wide_colors_through(&eng, TOOL, &[skin], |p| {
                p.set(
                    wheel,
                    WheelVal {
                        lum,
                        ..WheelVal::default()
                    },
                )
            })[0];
            let gain = exposed[0] / skin[0];
            assert_near(exposed, skin.map(|v| v * gain), 1e-4, wheel);
            gain.log2()
        });
        assert!((up + down).abs() < 1e-3, "{wheel}: {up} up, {down} down");
        assert!((0.0..=1.2501).contains(&up), "{wheel}: {up} stops");
    }
}

#[test]
fn the_midtones_wheel_is_strongest_at_middle_grey() {
    let eng = engine();
    let ramps = graded_ramps(&eng, |p| {
        set_zones(p, [(0.0, 0.0); 3], [0.0, 1.0, 0.0]);
    });
    let gain =
        |step: u32| wide_luminance(ramps[step as usize]) / wide_luminance(luminance_ramps(step, 0));
    let strongest = (0..RAMP_STEPS)
        .max_by(|&a, &b| gain(a).total_cmp(&gain(b)))
        .unwrap();
    assert!(
        stops_at(strongest).abs() <= 1.0 / STEPS_PER_STOP,
        "strongest {} stops from middle grey",
        stops_at(strongest)
    );
}

#[test]
fn blending_spreads_a_zone_over_its_neighbours() {
    let eng = engine();
    let middle_grey_brightened_by_shadows = [0.0f32, 50.0, 100.0].map(|blending| {
        let grey = wide_colors_through(&eng, TOOL, &[[MIDDLE_GREY; 3]], |p| {
            set_zones(p, [(0.0, 0.0); 3], [1.0, 0.0, 0.0]);
            set_both_borders(p, "blending", blending);
        });
        grey[0][0] / MIDDLE_GREY
    });
    let [narrow, default, wide] = middle_grey_brightened_by_shadows;
    assert!(
        narrow < default && default < wide,
        "{middle_grey_brightened_by_shadows:?}"
    );
}

#[test]
fn moving_one_border_leaves_the_tones_around_the_other_alone() {
    let eng = engine();
    let brightened = |zone: usize, balances: [f32; 2]| {
        let mut luminances = [0.0; 3];
        luminances[zone] = 1.0;
        graded_ramps(&eng, |p| {
            set_zones(p, [(0.0, 0.0); 3], luminances);
            for (border, balance) in BORDERS.into_iter().zip(balances) {
                p.set(&format!("{border}_balance"), balance);
            }
        })
    };
    const SHADOWS: usize = 0;
    const HIGHLIGHTS: usize = 2;
    let light = |ramps: &[[f32; 3]]| -> f32 {
        ramps[..RAMP_STEPS as usize]
            .iter()
            .map(|&rgb| wide_luminance(rgb).log2())
            .sum()
    };
    for (zone, own, other) in [
        (SHADOWS, [100.0, 0.0], [0.0, -100.0]),
        (HIGHLIGHTS, [0.0, -100.0], [100.0, 0.0]),
    ] {
        let still = light(&brightened(zone, [0.0; 2]));
        let reached_further = light(&brightened(zone, own)) - still;
        let disturbed = light(&brightened(zone, other)) - still;
        assert!(reached_further > 1.0, "{}: {reached_further}", ZONES[zone]);
        assert!(
            disturbed.abs() < reached_further * 0.05,
            "{}: {disturbed}",
            ZONES[zone]
        );
    }
}

#[test]
fn v4_edits_give_both_borders_the_balance_and_blending_they_shared() {
    let grey = Grey::new("grading-v4");
    let old = Params::default()
        .with("harmony", harmony("free"))
        .with("balance", 30.0f32)
        .with("blending", 80.0f32);
    let def = (grey.eng.registry().tool(&ToolId::new(TOOL)).unwrap()).clone();
    let new = value(def.callbacks.migrate(4, old));
    for border in BORDERS {
        let setting = |key: &str| {
            let path = prism_core::ParamPath::key(&format!("{border}_{key}"));
            new.at_as::<f32>(&path)
        };
        assert_eq!(setting("balance"), Some(-60.0), "{border}");
        assert_eq!(setting("blending"), Some(80.0), "{border}");
    }
}

#[test]
fn a_tint_takes_no_color_below_zero_and_no_wide_color_further_out() {
    let eng = engine();
    let mut colors = random_wide_colors(11, 400);
    let in_gamut = colors.len();
    colors.extend([[-0.05, 0.3, 0.2], [0.4, -0.02, 0.1], [0.1, 0.12, -0.03]]);
    for hue in (0..360).step_by(45) {
        let tint = (hue as f32, 1.0);
        let graded = rec2020_colors_through(&eng, TOOL, &colors, |p| {
            set_zones(p, [tint; 3], [0.0; 3]);
            p.set(
                "global",
                WheelVal {
                    hue: tint.0,
                    sat: tint.1,
                    lum: 0.0,
                },
            );
        });
        for (before, after) in colors[..in_gamut].iter().zip(&graded) {
            assert!(lowest(*after) >= -1e-5, "{before:?} became {after:?}");
        }
        for (before, after) in colors[in_gamut..].iter().zip(&graded[in_gamut..]) {
            let furthest = 1.5 * lowest(*before);
            assert!(lowest(*after) >= furthest, "{before:?} became {after:?}");
        }
    }
}

#[test]
fn a_slight_tint_moves_an_out_of_gamut_color_only_slightly() {
    let eng = engine();
    let wide = rec2020_to_wide([-0.05, 0.3, 0.2]);
    let graded = wide_colors_through(&eng, TOOL, &[wide], |p| {
        set_zones(p, [(60.0, 0.001); 3], [0.0; 3]);
    });
    assert_near(graded[0], wide, 5e-3, "an out-of-gamut colour");
}

#[test]
fn graded_tiles_match_the_whole() {
    assert_tiles_render_like_the_whole(Size::new(96, 64), 32, RenderScale::SOURCE, |eng| {
        let size = Size::new(96, 64);
        let mut rec = wide_gamut_record(eng, "grading-tiles", size, uv_ramp(size));
        push(eng, &mut rec, TOOL, |p| {
            set_zones(
                p,
                [(240.0, 1.0), (30.0, 0.5), (60.0, 1.0)],
                [1.0, -0.5, -1.0],
            );
            set_both_borders(p, "blending", 80.0);
        });
        rec
    });
}

fn harmony(key: &str) -> ParamValue {
    ParamValue::Enum(OptionKey::new(key))
}

struct Wheels {
    def: std::sync::Arc<prism_core::ToolDef>,
    params: Params,
}

impl Wheels {
    fn set_to(hues: [f32; 3]) -> Self {
        let def = builtin_variant(TOOL);
        let mut params = def.default_params();
        for (zone, hue) in ZONES.into_iter().zip(hues) {
            params.set(zone, tint(hue, 0.5));
        }
        params.set("global", tint(77.0, 0.3));
        let def = std::sync::Arc::new(def);
        Self { def, params }
    }

    fn choose(&mut self, key: &str, value: ParamValue) {
        let path = prism_core::ParamPath::key(key);
        self.def
            .apply_param(
                Caller::Gesture,
                &mut self.params,
                &hook_ctx(1.0),
                &path,
                value,
            )
            .unwrap();
    }

    fn hues(&self) -> [f32; 3] {
        ZONES.map(|zone| self.wheel(zone).hue)
    }

    fn wheel(&self, key: &str) -> WheelVal {
        let path = prism_core::ParamPath::key(key);
        self.params.at_as(&path).unwrap()
    }
}

fn tint(hue: f32, sat: f32) -> WheelVal {
    WheelVal { hue, sat, lum: 0.1 }
}

#[test]
fn a_harmony_sets_shadows_and_midtones_from_highlights_and_turns_them_with_it() {
    for (key, shadows, midtones) in [
        ("monochromatic", 0.0, 0.0),
        ("analogous", -60.0, -30.0),
        ("complementary", 180.0, 0.0),
        ("split_complementary", 210.0, 150.0),
        ("triadic", 240.0, 120.0),
    ] {
        let mut wheels = Wheels::set_to([10.0, 100.0, 40.0]);
        let from = |highlights: f32| {
            [highlights + shadows, highlights + midtones, highlights].map(|h| h.rem_euclid(360.0))
        };
        wheels.choose("harmony", harmony(key));
        assert_eq!(wheels.hues(), from(40.0), "{key}");
        wheels.choose("highlights", ParamValue::Wheel(tint(350.0, 0.9)));
        assert_eq!(wheels.hues(), from(350.0), "{key}");
        for zone in ["shadows", "midtones"] {
            let wheel = wheels.wheel(zone);
            assert_eq!((wheel.sat, wheel.lum), (0.5, 0.1), "{key}: {zone}");
        }
        assert_eq!(wheels.wheel("global"), tint(77.0, 0.3), "{key}");
    }
}

#[test]
fn keeping_my_angles_moves_nothing_until_highlights_turns_and_then_turns_all_alike() {
    let mut wheels = Wheels::set_to([10.0, 100.0, 340.0]);
    wheels.choose("harmony", harmony("keep_angles"));
    assert_eq!(wheels.hues(), [10.0, 100.0, 340.0]);
    wheels.choose("highlights", ParamValue::Wheel(tint(5.0, 0.5)));
    assert_eq!(wheels.hues(), [35.0, 125.0, 5.0]);
}

#[test]
fn in_a_harmony_shadows_and_midtones_change_in_saturation_and_never_in_angle() {
    for key in ["keep_angles", "triadic"] {
        let mut wheels = Wheels::set_to([10.0, 100.0, 40.0]);
        wheels.choose("harmony", harmony(key));
        let before = wheels.hues();
        for zone in ["shadows", "midtones"] {
            wheels.choose(zone, ParamValue::Wheel(tint(222.0, 0.8)));
            assert_eq!(wheels.wheel(zone).sat, 0.8);
        }
        assert_eq!(wheels.hues(), before, "{key}");
    }
}

#[test]
fn free_wheels_move_alone() {
    let mut wheels = Wheels::set_to([10.0, 100.0, 40.0]);
    wheels.choose("highlights", ParamValue::Wheel(tint(200.0, 0.5)));
    wheels.choose("shadows", ParamValue::Wheel(tint(222.0, 0.5)));
    assert_eq!(wheels.hues(), [222.0, 100.0, 200.0]);
}
