use crate::common;

use common::*;
use prism_core::param_path;
use prism_core::params::WheelVal;
use prism_core::{BitDepth, EditRecord, Engine, InstanceId, OutputTarget, StackEntry, ToolId};

const TOOL: &str = "builtin.color_grading";
const WHEELS: [&str; 4] = ["shadows", "midtones", "highlights", "global"];
const V1_WHEELS: [&str; 3] = ["shadows", "midtones", "highlights"];

fn oklab([r, g, b]: [f32; 3]) -> [f32; 3] {
    let l = (0.412_221_46 * r + 0.536_332_55 * g + 0.051_445_995 * b).cbrt();
    let m = (0.211_903_5 * r + 0.680_699_5 * g + 0.107_396_96 * b).cbrt();
    let s = (0.088_302_46 * r + 0.281_718_85 * g + 0.629_978_7 * b).cbrt();
    [
        0.210_454_26 * l + 0.793_617_8 * m - 0.004_072_047 * s,
        1.977_998_5 * l - 2.428_592_2 * m + 0.450_593_7 * s,
        0.025_904_037 * l + 0.782_771_77 * m - 0.808_675_77 * s,
    ]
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

fn hue_difference(a: f32, b: f32) -> f32 {
    (a - b + 180.0).rem_euclid(360.0) - 180.0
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
        let t = self.base[0];
        let (shadows, highlights) = ((1.0 - t) * (1.0 - t), t * t);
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
            for sat in [1.0, 0.5] {
                grey.grade(wheel, hue, sat);
                let (direction, length) = grey.shift();
                let off = hue_difference(direction, expected_tint_angle(hue));
                assert!(
                    off.abs() < 0.1,
                    "{wheel} at HSV {hue}° sat {sat} tints toward {direction:.2}°, {off:.2}° off"
                );
                let want = grey.weight(wheel) * sat * 0.1;
                assert!(
                    (length - want).abs() < 5e-4,
                    "{wheel} at HSV {hue}° sat {sat} moved {length}, expected {want}"
                );
            }
        }
    }
}

#[test]
fn global_wheel_applies_equally_across_all_tones() {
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
                p.set("balance", balance);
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
                (length - 0.06).abs() < 1e-3,
                "{name} balance {balance}: shift {length} != 0.06"
            );
        }
    }
}

#[test]
fn v1_edits_keep_their_tint_direction() {
    let mut grey = Grey::new("grading-v1");
    let hues = (0..72).map(|step| step as f32 * 5.0).chain([
        28.9, 28.966, 29.0, 263.9, 264.0, 264.06, 264.1, 359.99, -30.0, 400.0,
    ]);
    for (i, old) in hues.enumerate() {
        let wheel = V1_WHEELS[i % V1_WHEELS.len()];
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
        assert_eq!(inst.tool_version(), 3);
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
            "v1 {old}° → v3 {}° tints toward {direction:.2}°, {off:.2}° off",
            new.hue
        );
    }
}

#[test]
fn v2_edits_upgrade_to_v3_with_default_global() {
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
    assert_eq!(inst.tool_version(), 3);
    assert_eq!(
        inst.params().at_as::<WheelVal>(param_path!("midtones")),
        Some(v2_wheel),
        "v2 HSV hue must not be re-migrated"
    );
    assert_eq!(
        inst.params().at_as::<WheelVal>(param_path!("global")),
        Some(WheelVal::default())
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
    assert_eq!(inst.tool_version(), 3);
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
    assert_eq!(inst.tool_version(), 3);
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
