use crate::common;
use common::*;
use prism_core::RenderScale;
use prism_core::edit::StackEntry;
use prism_core::param_path;
use prism_core::params::Curve;
use prism_core::render::{Encoded, Render};
use prism_core::{Engine, Params, Primaries, Pt, RenderRequest, Size, ToolId};

fn color_record(eng: &Engine, name: &str, rgb: [f32; 3]) -> Photo {
    let data = vec![[rgb[0], rgb[1], rgb[2], 1.0]; (W * H) as usize];
    let mut rec = add_photo(eng, rgba_texels_source(name, Size::new(W, H), data));
    rec.edit(eng.registry(), |rec| {
        rec.set_working(prism_core::WorkingSpace {
            primaries: Primaries::REC709,
        })
    });
    rec
}

fn run(eng: &Engine, name: &str, rgb: [f32; 3], curves: &[(&str, Curve)]) -> ([f32; 3], [f32; 3]) {
    let mut rec = color_record(eng, name, rgb);
    let curves = curves.to_vec();
    let id = push(eng, &mut rec, "builtin.tone_curve", |p| {
        for (k, c) in &curves {
            p.set(k, c.clone());
        }
    });
    let at = Pt::new(0.5, 0.5);
    let before = sample_working(eng, &rec, Stage::Before(id), at).unwrap();
    let after = sample_working(eng, &rec, Stage::After(id), at).unwrap();
    (
        [before[0], before[1], before[2]],
        [after[0], after[1], after[2]],
    )
}

fn curve(points: &[(f32, f32)]) -> Curve {
    Curve {
        points: points.iter().map(|&(x, y)| Pt::new(x, y)).collect(),
    }
}

fn red_dip(y: f32) -> Curve {
    curve(&[(0.0, 0.5), (0.04, y), (0.1, y), (0.16, 0.5), (1.0, 0.5)])
}

#[test]
fn luminance_curve_moves_l_and_leaves_a_and_b_alone() {
    let eng = engine();
    let c = curve(&[(0.0, 0.0), (0.5, 0.62), (1.0, 1.0)]);
    let (before, after) = run(
        &eng,
        "tc-lum",
        [0.42, 0.16, 0.09],
        &[("luminance", c.clone())],
    );

    let lab_in = oklab(before);
    let lab_out = oklab(after);
    let want = c.eval(lab_in[0], false);
    assert!(
        (lab_out[0] - want).abs() < 3e-3,
        "L {} vs curve at {} = {want}",
        lab_out[0],
        lab_in[0]
    );
    assert!(
        (lab_out[1] - lab_in[1]).abs() < 3e-3 && (lab_out[2] - lab_in[2]).abs() < 3e-3,
        "Luminance must keep a/b: {:?} → {:?}",
        &lab_in[1..],
        &lab_out[1..]
    );
}

#[test]
fn hue_vs_sat_lowers_only_the_red_band() {
    let eng = engine();
    let c = red_dip(0.3);
    for (name, rgb, want) in [
        ("tc-hs-red", [0.70, 0.05, 0.05], 0.6),
        ("tc-hs-green", [0.05, 0.60, 0.05], 1.0),
        ("tc-hs-blue", [0.05, 0.05, 0.70], 1.0),
    ] {
        let (before, after) = run(&eng, name, rgb, &[("hue_sat", c.clone())]);
        let ratio = oklch(after)[1] / oklch(before)[1].max(1e-6);
        assert!(
            (ratio - want).abs() < 0.03,
            "{name}: chroma ratio {ratio} vs {want} (hue {})",
            oklch(before)[2]
        );
    }
}

#[test]
fn hue_vs_hue_shifts_by_the_curve_and_wraps_at_the_seam() {
    let eng = engine();

    let flat = Curve::flat(0.75);
    let (before, after) = run(
        &eng,
        "tc-hh-shift",
        from_oklch([0.6, 0.12, 40.0]),
        &[("hue_hue", flat)],
    );
    let shift = (oklch(after)[2] - oklch(before)[2]).rem_euclid(360.0);
    assert!((shift - 90.0).abs() < 1.0, "shift {shift}°");

    let seam = curve(&[(0.02, 0.55), (0.5, 0.6), (0.98, 0.55)]);
    let mut shifts = Vec::new();
    for (name, hue) in [("tc-hh-a", 358.0f32), ("tc-hh-b", 2.0)] {
        let (before, after) = run(
            &eng,
            name,
            from_oklch([0.6, 0.12, hue]),
            &[("hue_hue", seam.clone())],
        );
        shifts.push((oklch(after)[2] - oklch(before)[2]).rem_euclid(360.0));
    }
    assert!(
        (shifts[0] - shifts[1]).abs() < 0.5,
        "seam shifts differ: {shifts:?}"
    );
    assert!((shifts[0] - 18.0).abs() < 0.5, "shift {shifts:?}");
}

#[test]
fn periodic_curves_are_continuous_and_flat_neutral() {
    let c = curve(&[(0.0, 0.5), (0.25, 0.7), (0.75, 0.3), (1.0, 0.5)]);
    assert!((c.eval(0.0, true) - c.eval(1.0, true)).abs() < 1e-6);
    assert!(
        (c.eval(0.001, true) - c.eval(0.999, true)).abs() < 0.01,
        "seam: {} vs {}",
        c.eval(0.001, true),
        c.eval(0.999, true)
    );
    for x in [0.1, 0.4, 0.9] {
        assert!((c.eval(x, true) - c.eval(x + 1.0, true)).abs() < 1e-5);
    }

    let flat = Curve::flat(0.5);
    for x in [0.0, 0.25, 0.5, 0.75, 1.0] {
        assert_eq!(flat.eval(x, true), 0.5);
    }
}

#[test]
fn hue_vs_lum_darkens_only_matching_hues_and_spares_neutrals() {
    let eng = engine();
    let c = red_dip(0.3);

    let cases = [
        ("tc-hl-red", [0.70, 0.05, 0.05], 0.6),
        ("tc-hl-green", [0.05, 0.60, 0.05], 1.0),
        ("tc-hl-grey", [0.4, 0.4, 0.4], 1.0),
    ];
    for (name, rgb, want) in cases {
        let (before, after) = run(&eng, name, rgb, &[("hue_lum", c.clone())]);
        let ratio = oklab(after)[0] / oklab(before)[0].max(1e-6);
        assert!(
            (ratio - want).abs() < 0.03,
            "{name}: L ratio {ratio} vs {want}"
        );
    }
}

#[test]
fn lum_sat_scales_chroma_by_luminance() {
    let eng = engine();
    let c = curve(&[
        (0.0, 0.5),
        (0.35, 0.5),
        (0.5, 0.75),
        (0.65, 0.5),
        (1.0, 0.5),
    ]);
    for (name, rgb, want) in [
        ("tc-ls-mid", from_oklch([0.5, 0.1, 40.0]), 1.5),
        ("tc-ls-dark", from_oklch([0.2, 0.05, 40.0]), 1.0),
    ] {
        let (before, after) = run(&eng, name, rgb, &[("lum_sat", c.clone())]);
        let ratio = oklch(after)[1] / oklch(before)[1].max(1e-6);
        assert!(
            (ratio - want).abs() < 0.04,
            "{name}: chroma ratio {ratio} vs {want}"
        );
    }
}

#[test]
fn all_curves_compose_and_tiled_equals_untiled() {
    let eng = engine();
    let curves = [
        ("master", curve(&[(0.0, 0.0), (0.5, 0.55), (1.0, 1.0)])),
        ("red", curve(&[(0.0, 0.0), (0.5, 0.45), (1.0, 1.0)])),
        ("green", curve(&[(0.0, 0.0), (0.3, 0.35), (1.0, 1.0)])),
        ("blue", Curve::identity()),
        ("luminance", curve(&[(0.0, 0.0), (0.5, 0.58), (1.0, 1.0)])),
        ("lum_sat", curve(&[(0.0, 0.5), (0.5, 0.62), (1.0, 0.5)])),
        ("hue_hue", curve(&[(0.02, 0.55), (0.5, 0.45), (0.98, 0.55)])),
        ("hue_sat", curve(&[(0.0, 0.6), (0.5, 0.4), (1.0, 0.6)])),
        ("hue_lum", curve(&[(0.0, 0.55), (0.5, 0.45), (1.0, 0.55)])),
    ];
    let make = |name: &str| {
        let mut rec = pattern_record(&eng, name);
        let curves = curves.to_vec();
        push(&eng, &mut rec, "builtin.tone_curve", |p| {
            for (k, c) in &curves {
                p.set(k, c.clone());
            }
        });
        rec
    };

    eng.set_max_tile(64);
    let whole = make("tc-all-whole");
    let (a, s1) = eng
        .render(
            &whole,
            &Render::preview(
                RenderRequest::full(RenderScale::SOURCE),
                prism_core::render::NEVER_STALE,
            ),
            Encoded,
        )
        .unwrap();
    assert_eq!(s1.tiles, 1);

    eng.set_max_tile(32);
    let tiled = make("tc-all-tiled");
    let (b, s2) = eng
        .render(
            &tiled,
            &Render::preview(
                RenderRequest::full(RenderScale::SOURCE),
                prism_core::render::NEVER_STALE,
            ),
            Encoded,
        )
        .unwrap();
    assert!(s2.tiles > 1, "{s2:?}");
    let d = max_diff(&a, &b);
    assert!(d < 1e-6, "tiled differs by {d}");
}

#[test]
fn black_and_neutral_grey_stay_finite_and_neutral_through_a_tone_curve() {
    let eng = engine();
    let c = curve(&[(0.0, 0.0), (0.5, 0.72), (1.0, 0.9)]);
    for (name, rgb) in [
        ("tc-neutral-black", [0.0, 0.0, 0.0]),
        ("tc-neutral-dark", [0.18, 0.18, 0.18]),
        ("tc-neutral-mid", [0.5, 0.5, 0.5]),
    ] {
        let (before, after) = run(&eng, name, rgb, &[("master", c.clone())]);
        assert!(
            after.iter().all(|v| v.is_finite()),
            "{name}: non-finite output {after:?}"
        );
        assert!(
            (after[0] - after[1]).abs() < 2e-4 && (after[1] - after[2]).abs() < 2e-4,
            "{name}: neutral input became tinted {before:?} -> {after:?}"
        );
        if rgb == [0.0, 0.0, 0.0] {
            assert!(
                after.iter().all(|v| v.abs() < 1e-6),
                "{name}: black must stay black: {after:?}"
            );
        }
    }
}

#[test]
fn v1_records_get_the_new_curves_on_upgrade() {
    let eng = engine();
    let mut rec = pattern_record(&eng, "tc-upgrade");
    let def = eng
        .registry()
        .tool(&ToolId::new("builtin.tone_curve"))
        .unwrap()
        .clone();
    let mut inst = rec.instance(&def);
    let mut params = Params::default();
    for key in ["master", "red", "green", "blue"] {
        params.set(key, Curve::identity());
    }
    *inst.params_checked_on_drop(eng.registry()) = params;
    inst = inst.as_saved_at_version(1, |_| ());
    let id = inst.id();
    rec.edit_as_an_older_app_saved_it(|rec| {
        rec.push(prism_core::Place::Stack, StackEntry::Tool(inst))
    });

    rec.rec = reopen(&eng, &rec);
    let p = rec.find(id).unwrap().params();
    assert_eq!(
        p.at_as::<Curve>(param_path!("luminance")).unwrap(),
        Curve::identity(),
        "point curve gets the identity diagonal"
    );
    for key in ["lum_sat", "hue_hue", "hue_sat", "hue_lum"] {
        assert_eq!(
            p.at_as::<Curve>(&prism_core::ParamPath::key(key)).unwrap(),
            Curve::flat(0.5),
            "{key} gets the neutral flat curve"
        );
    }
}

#[test]
fn an_adopted_v1_entry_gets_the_new_curves() {
    let eng = engine();
    let mut rec = pattern_record(&eng, "tc-adopt");
    let def = eng
        .registry()
        .tool(&ToolId::new("builtin.tone_curve"))
        .unwrap()
        .clone();
    let mut inst = rec.instance(&def);
    let mut params = Params::default();
    for key in ["master", "red", "green", "blue"] {
        params.set(key, Curve::identity());
    }
    *inst.params_checked_on_drop(eng.registry()) = params;
    inst = inst.as_saved_at_version(1, |_| ());

    let id = rec.edit(eng.registry(), |rec| {
        let adopted = rec.adopt(StackEntry::Tool(inst));
        let id = adopted.id();
        rec.push(prism_core::Place::Stack, adopted);
        id
    });
    let adopted = rec.find(id).unwrap();
    assert_eq!(
        adopted.tool_version(),
        def.version,
        "adopting upgrades the instance"
    );
    assert_eq!(
        adopted
            .params()
            .at_as::<Curve>(param_path!("luminance"))
            .unwrap(),
        Curve::identity(),
        "the adopted v1 entry gets the identity point curve"
    );
}

#[test]
fn a_v1_tone_curve_gains_a_luminance_curve_that_changes_nothing_and_flat_vs_curves() {
    let def = common::builtin_variant("builtin.tone_curve");
    let migrate = |from: u32, p: Params| value(def.callbacks.migrate(from, p));
    let lifted = Curve {
        points: vec![Pt::new(0.0, 0.1), Pt::new(1.0, 1.0)],
    };
    let v1 = Params::default()
        .with("master", lifted.clone())
        .with("red", Curve::identity());
    let p = migrate(1, v1);
    assert_eq!(
        p.at_as::<Curve>(param_path!("master")),
        Some(lifted.clone()),
        "a v1 curve is kept"
    );
    assert_eq!(
        p.at_as::<Curve>(param_path!("luminance")),
        Some(Curve::identity())
    );
    for vs in ["lum_sat", "hue_hue", "hue_sat", "hue_lum"] {
        assert_eq!(
            p.at_as::<Curve>(&prism_core::ParamPath::key(vs)),
            Some(Curve::flat(0.5)),
            "{vs} is flat at no change"
        );
    }
    assert_eq!(
        migrate(1, p.clone()),
        p,
        "migrating twice equals migrating once"
    );

    let already = Params::default().with("hue_sat", lifted.clone());
    assert_eq!(
        migrate(1, already).at_as::<Curve>(param_path!("hue_sat")),
        Some(lifted.clone()),
        "a vs curve a v1 edit had is kept"
    );
    let v2 = def.default_params().with("hue_sat", lifted);
    assert_eq!(migrate(2, v2.clone()), v2, "a v2 tone curve is left alone");
}
