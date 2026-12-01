//! The colour-grading tool's hue convention, measured through the engine: a wheel's `hue` is an
//! HSV hue, the tint follows the OKLab hue of the colour wheel's saturated colour there, and v1
//! edits (which stored the OKLab hue itself) keep their look when upgraded.

mod common;

use common::*;
use prism_core::params::WheelVal;
use prism_core::{BitDepth, EditRecord, Engine, InstanceId, OutputTarget, StackEntry, ToolId};

const TOOL: &str = "builtin.color_grading";
const WHEELS: [&str; 4] = ["shadows", "midtones", "highlights", "global"];
const V1_WHEELS: [&str; 3] = ["shadows", "midtones", "highlights"];

/// OKLab of a linear sRGB colour (Björn Ottosson's matrices).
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

/// The fully saturated sRGB colour at an HSV hue.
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

/// The OKLab hue, in degrees, that a wheel hue should tint toward: that of the HSV ramp averaged
/// over ±15° with triangular weights. Computed numerically from that definition, as a check on
/// the shader's closed form.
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

/// Signed shortest turn from `b` to `a`, in degrees.
fn hue_difference(a: f32, b: f32) -> f32 {
    (a - b + 180.0).rem_euclid(360.0) - 180.0
}

/// A mid-dark grey photo rendered to 16-bit sRGB, with an ungraded render to compare against.
struct Grey {
    eng: Engine,
    rec: EditRecord,
    base: [f32; 3],
}

impl Grey {
    fn new(name: &str) -> Self {
        let eng = engine();
        let mut rec = flat_record(&eng, name, 0.2);
        rec.output = OutputTarget {
            bit_depth: BitDepth::U16,
            ..OutputTarget::default()
        };
        let base = Self::lab(&eng, &rec);
        Self { eng, rec, base }
    }

    fn lab(eng: &Engine, rec: &EditRecord) -> [f32; 3] {
        let p = px(&render(eng, rec), W / 2, H / 2);
        oklab([p[0], p[1], p[2]].map(srgb_decode))
    }

    /// How far the current stack moves the grey in OKLab a/b: (direction in degrees, length).
    fn shift(&self) -> (f32, f32) {
        let [_, a, b] = Self::lab(&self.eng, &self.rec);
        let (da, db) = (a - self.base[1], b - self.base[2]);
        (db.atan2(da).to_degrees(), da.hypot(db))
    }

    /// The tone weight the shader gives each wheel on this grey at zero balance.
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

    /// Replaces the stack with one colour-grading instance that has a single wheel set.
    fn grade(&mut self, wheel: &str, hue: f32, sat: f32) -> InstanceId {
        self.rec.stack.clear();
        push(&self.eng, &mut self.rec, TOOL, |p| {
            p.set(wheel, WheelVal { hue, sat, lum: 0.0 })
        })
    }
}

#[test]
fn tint_direction_follows_the_wheel_hue() {
    let mut grey = Grey::new("grading-hsv");
    // Every 5°, which includes the six primaries and secondaries, on all three wheels.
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
    // Global tints dark shadows and bright highlights by the same OKLab chroma shift
    // regardless of the balance slider.
    for (name, level) in [("dark", 0.04f32), ("mid", 0.2), ("bright", 0.65)] {
        let eng = engine();
        let mut rec = flat_record(&eng, &format!("grading-global-{name}"), level);
        rec.output = OutputTarget {
            bit_depth: BitDepth::U16,
            ..OutputTarget::default()
        };
        let base = Grey::lab(&eng, &rec);
        for balance in [-80.0f32, 0.0, 80.0] {
            rec.stack.clear();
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
    // v1 applied `hue` as the OKLab angle itself. The extra angles are around red (where the
    // search wraps) and pure blue (where the angle barely moves with the hue), and values outside
    // 0..360.
    let hues = (0..72).map(|step| step as f32 * 5.0).chain([
        28.9, 28.966, 29.0, 263.9, 264.0, 264.06, 264.1, 359.99, -30.0, 400.0,
    ]);
    for (i, old) in hues.enumerate() {
        let wheel = V1_WHEELS[i % V1_WHEELS.len()];
        let id = grey.grade(wheel, old, 0.8);
        let StackEntry::Tool(inst) = &mut grey.rec.stack[0] else {
            panic!("the graded instance");
        };
        assert_eq!(inst.id, id);
        inst.tool_version = 1;
        // Simulate a real v1 record (no `global` param saved yet).
        inst.params.0.remove("global");
        grey.eng.upgrade(&mut grey.rec);
        let StackEntry::Tool(inst) = &grey.rec.stack[0] else {
            panic!("the graded instance");
        };
        assert_eq!(inst.tool_version, 3);
        assert_eq!(
            inst.params.get::<WheelVal>("global"),
            Some(WheelVal::default())
        );
        let new: WheelVal = inst.params.get(wheel).unwrap();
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
    let StackEntry::Tool(inst) = &mut grey.rec.stack[0] else {
        panic!("the graded instance");
    };
    inst.params.set("midtones", v2_wheel);
    inst.params.0.remove("global");
    inst.tool_version = 2;
    grey.eng.upgrade(&mut grey.rec);
    let StackEntry::Tool(inst) = &grey.rec.stack[0] else {
        panic!("the graded instance");
    };
    assert_eq!(inst.tool_version, 3);
    assert_eq!(
        inst.params.get::<WheelVal>("midtones"),
        Some(v2_wheel),
        "v2 HSV hue must not be re-migrated"
    );
    assert_eq!(
        inst.params.get::<WheelVal>("global"),
        Some(WheelVal::default())
    );
    assert!(grey.eng.validate(&grey.rec).is_empty());

    // An untouched v2 instance (no `global` key) upgrades cleanly to an identity v3 instance.
    let mut untouched = grey.rec.instance(&def);
    untouched.tool_version = 2;
    untouched.params.0.remove("global");
    grey.rec.stack = vec![StackEntry::Tool(untouched)];
    grey.eng.upgrade(&mut grey.rec);
    let StackEntry::Tool(inst) = &grey.rec.stack[0] else {
        panic!("the graded instance");
    };
    assert_eq!(inst.tool_version, 3);
    assert!(inst.is_identity(&def));
}

#[test]
fn upgrading_leaves_wheels_without_a_tint_alone() {
    let eng = engine();
    let mut rec = flat_record(&eng, "grading-untouched", 0.2);
    let def = eng.registry().tool(&ToolId::new(TOOL)).unwrap().clone();
    let mut inst = rec.instance(&def);
    inst.tool_version = 1;
    inst.params.0.remove("global");
    let luminance_only = WheelVal {
        hue: 0.0,
        sat: 0.0,
        lum: 0.3,
    };
    inst.params.set("midtones", luminance_only);
    rec.stack.push(StackEntry::Tool(inst));
    eng.upgrade(&mut rec);
    let StackEntry::Tool(inst) = &mut rec.stack[0] else {
        panic!("the graded instance");
    };
    assert_eq!(inst.tool_version, 3);
    assert_eq!(
        inst.params.get::<WheelVal>("midtones"),
        Some(luminance_only)
    );
    assert_eq!(
        inst.params.get::<WheelVal>("shadows"),
        Some(WheelVal::default())
    );
    assert_eq!(
        inst.params.get::<WheelVal>("global"),
        Some(WheelVal::default())
    );

    // A wholly untouched v1 instance is still a no-op after the upgrade.
    inst.tool_version = 1;
    inst.params = def.default_params();
    inst.params.0.remove("global");
    eng.upgrade(&mut rec);
    let StackEntry::Tool(inst) = &rec.stack[0] else {
        panic!("the graded instance");
    };
    assert!(inst.is_identity(&def));
}
