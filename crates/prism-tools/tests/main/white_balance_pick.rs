use crate::common;
mod white_balance_reference;

use common::{Rng, hook_ctx, value};
use prism_core::ToolDef;
use prism_core::color::{Cct, Primaries, WorkingSpace, bradford, rgb_matrix};
use prism_core::geom::{Rect, Size};
use prism_core::param_path;
use prism_core::params::{ParamValue, Params};
use prism_core::tool::Caller;
use prism_core::tool::{Ctx, Picked};

const THRESHOLD_SPACE: WorkingSpace = WorkingSpace {
    primaries: Primaries::REC2020,
};

fn white_balance() -> ToolDef {
    common::builtin_variant("bitmvk.white_balance")
}

fn pick_without_as_shot_white(def: &ToolDef, rgb: [f32; 3], raw: bool) -> Picked {
    let ctx = Ctx::new(1.0, Size::new(600, 400), Rect::from_size(1.0, 2.0 / 3.0));
    let xyz = THRESHOLD_SPACE
        .to_xyz_d65()
        .apply(rgb.map(f64::from))
        .map(|v| v as f32);
    def.pick(Caller::Plan, &def.default_params(), &ctx, xyz, raw)
        .defined()
        .unwrap()
        .unwrap()
}

fn light(def: &ToolDef, rgb: [f32; 3]) -> (f32, f32) {
    let picked = pick_without_as_shot_white(def, rgb, true);
    assert!(!picked.writes.is_empty(), "a neutral pick");
    let mut p = def.default_params();
    def.params.apply_writes(&mut p, &picked.writes).unwrap();
    (
        p.at_as::<f32>(param_path!("temperature")).unwrap(),
        p.at_as::<f32>(param_path!("tint")).unwrap(),
    )
}

#[test]
fn the_light_is_found_again_wherever_it_lies() {
    let def = white_balance();
    let working = THRESHOLD_SPACE;
    let neutral = Cct::NEUTRAL.xy();
    for (kelvin, tint) in [
        (3200.0, 0.0),
        (9500.0, 0.0),
        (5000.0, -18.0),
        (7000.0, 24.0),
        (30000.0, 5.0),
    ] {
        let m = (working.to_xyz().inverse().unwrap())
            .mul(&bradford(neutral, Cct { kelvin, tint }.xy()))
            .mul(&working.to_xyz());
        let (t, n) = light(&def, m.apply([0.3; 3]).map(|v| v as f32));
        assert!(
            (f64::from(t) / kelvin - 1.0).abs() < 0.01,
            "{t} for {kelvin}"
        );
        assert!((f64::from(n) - tint).abs() < 0.5, "{n} for {tint}");
    }
    let (t, _) = light(&def, [0.6, 0.2, 0.01]);
    assert!(
        (t - 2000.0).abs() < 1.0,
        "past the sliders, the end of the Temp range: {t}"
    );
    assert_eq!(
        light(&def, [0.5, 0.05, 0.5]).1,
        -150.0,
        "a magenta cast is a magenta light: negative tint, as far as Tint goes"
    );
}

#[test]
fn too_dark_too_bright_and_clipped_colours_are_refused() {
    let def = white_balance();
    let says = |rgb, raw| pick_without_as_shot_white(&def, rgb, raw).message;
    assert_eq!(
        says([0.002, 0.003, 0.001], true).as_deref(),
        Some("Too dark to pick")
    );
    assert_eq!(
        says([0.97, 0.9, 0.9], true).as_deref(),
        Some("Too bright to pick")
    );
    let lin = |v: f32| ((v / 255.0 + 0.055) / 1.055).powf(2.4);
    let rgb = rgb_matrix(&Primaries::REC709, &THRESHOLD_SPACE.primaries)
        .apply([255.0, 200.0, 150.0].map(|v| f64::from(lin(v))))
        .map(|v| v as f32);
    assert!(rgb[0] < 0.95);
    assert_eq!(
        says(rgb, false).as_deref(),
        Some("Too bright to pick"),
        "sRGB (255, 200, 150) has clipped red on a non-raw photo"
    );
    assert_eq!(
        says(rgb, true),
        None,
        "clipping in sRGB counts on a non-raw photo only"
    );
    assert_eq!(
        says([0.3, -0.2, 0.3], true).as_deref(),
        Some("That color can't be made neutral")
    );
    assert!(
        pick_without_as_shot_white(&def, [0.3, -0.2, 0.3], true)
            .writes
            .is_empty()
    );
}

#[test]
fn a_pick_finds_the_light_the_core_colour_reference_finds_within_a_thousandth_mired() {
    use prism_core::color::{Cct, Primaries, rgb_matrix};
    let def = white_balance();
    let pick = |p: &Params, c: &Ctx, xyz: [f32; 3], raw: bool| {
        value(def.pick(Caller::Plan, p, c, xyz, raw))
    };
    assert_eq!(def.pick, Some(param_path!("temperature").clone()));
    let working = THRESHOLD_SPACE;
    let to_xyz = working.to_xyz_d65();
    let to_709 = rgb_matrix(&working.primaries, &Primaries::REC709);
    let mut rng = Rng(12);
    let (mut picked, mut refused, mut edge, mut worst) = (0, 0, 0, (0.0f64, 0.0f32));
    for i in 0..20_000 {
        let mut c = hook_ctx(0.25);
        if !rng.chance(3) {
            c.as_shot = Some(Cct {
                kelvin: rng.uniform_or_edge(2000.0, 50000.0, &[2000.0, 50000.0, 6500.0, 5003.7])
                    as f64,
                tint: rng.uniform_or_edge(-150.0, 150.0, &[0.0, -150.0, 150.0]) as f64,
            });
        }
        let p = def
            .default_params()
            .with(
                "mode",
                ParamValue::Enum(["as_shot", "custom"][rng.below(2)].into()),
            )
            .with(
                "temperature",
                rng.uniform_or_edge(2000.0, 50000.0, &[6500.0]),
            )
            .with("tint", rng.uniform_or_edge(-150.0, 150.0, &[0.0]));
        let grey = rng.uniform_or_edge(0.001, 1.0, &[0.003, 0.0045, 0.9, 0.96]);
        let cast = [0.02, 0.2, 1.0][i % 3];
        let mut rgb = [0; 3].map(|_| grey * (1.0 + rng.uniform(-cast, cast)));
        if rng.chance(40) {
            rgb[rng.below(3)] = rng.uniform(-0.05, 0.0);
        }
        let raw = rng.chance(2);
        let want = white_balance_reference::white_balance_pick(&def, &c, &working, rgb, raw);
        let xyz = to_xyz.apply(rgb.map(f64::from)).map(|v| v as f32);
        let got = pick(&p, &c, xyz, raw);
        let max = rgb.into_iter().fold(f32::MIN, f32::max);
        let max_709 = to_709
            .apply(rgb.map(f64::from))
            .into_iter()
            .fold(f64::MIN, f64::max) as f32;
        let near = |v: f32, t: f32| (v - t).abs() <= 1e-5 * t.max(1.0);
        if near(max, 0.004) || near(max, 0.95) || (!raw && near(max_709, 0.99)) {
            edge += 1;
            continue;
        }
        match want {
            Err(msg) => {
                refused += 1;
                assert!(got.writes.is_empty(), "{rgb:?} raw {raw}: {msg}");
                assert_eq!(got.message.as_deref(), Some(msg), "{rgb:?} raw {raw}");
            }
            Ok((t, n)) => {
                picked += 1;
                assert_eq!(got.message, None, "{rgb:?}");
                let mut q = p.clone();
                def.params
                    .apply_writes(&mut q, &got.writes)
                    .unwrap_or_else(|e| panic!("{rgb:?} raw {raw}: {e}"));
                let (qt, qn) = (
                    q.at_as::<f32>(param_path!("temperature")).unwrap(),
                    q.at_as::<f32>(param_path!("tint")).unwrap(),
                );
                let mired = (1e6 / f64::from(qt) - 1e6 / f64::from(t)).abs();
                worst = (worst.0.max(mired), worst.1.max((qn - n).abs()));
                assert!(
                    mired < 1e-3 && (qn - n).abs() < 1e-3,
                    "{rgb:?} {:?}: {qt} {qn} vs {t} {n}",
                    c.as_shot
                );
                assert_eq!(
                    q.at(param_path!("mode")),
                    p.at(param_path!("mode")),
                    "the mode is on_change's to switch"
                );
            }
        }
    }
    println!(
        "white balance pick: {picked} picked, {refused} refused, {edge} on an edge; worst {worst:?}"
    );
    assert!(picked > 5000 && refused > 1000, "{picked} {refused}");
}
