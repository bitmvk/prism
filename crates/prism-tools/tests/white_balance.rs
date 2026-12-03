//! White Balance's As Shot and Custom modes against a source's as-shot white
//! (`SourceImage::as_shot`, which the raw decoder fills; set by hand here).

mod common;
use common::*;
use prism_core::color::{Cct, Chromaticity, Primaries, bradford, rgb_matrix};
use prism_core::edit::{EditRecord, InstanceId, SourceId, StackEntry};
use prism_core::engine::ProbePoint;
use prism_core::io::{SourceImage, SourcePixels};
use prism_core::params::{ParamPath, ParamValue};
use prism_core::{Engine, Pt, Size, ToolId};

const WB: &str = "builtin.white_balance";
const AS_SHOT: ParamValue = ParamValue::Enum(0);
const CUSTOM: ParamValue = ParamValue::Enum(1);

/// The test pattern (linear Rec.709) as a source whose develop balanced for `as_shot`.
fn scene(eng: &Engine, name: &str, as_shot: Option<Cct>) -> EditRecord {
    let data = pattern_u8()
        .iter()
        .map(|p| [0, 1, 2].map(|c| srgb_decode(p[c] as f32 / 255.0)))
        .map(|c| [c[0], c[1], c[2], 1.0])
        .collect();
    source(eng, name, data, as_shot)
}

/// A source of one linear Rec.709 color.
fn flat(eng: &Engine, name: &str, rgb: [f32; 3], as_shot: Option<Cct>) -> EditRecord {
    let data = vec![[rgb[0], rgb[1], rgb[2], 1.0]; (W * H) as usize];
    source(eng, name, data, as_shot)
}

fn source(eng: &Engine, name: &str, data: Vec<[f32; 4]>, as_shot: Option<Cct>) -> EditRecord {
    let mut img = SourceImage::new(
        SourceId(name.into()),
        prism_core::util::hash_bytes(name.as_bytes()),
        Size::new(W, H),
        Primaries::REC709,
        SourcePixels::Rgb(data),
    );
    img.as_shot = as_shot;
    eng.add_source(img).unwrap()
}

/// Writes one value through the engine, which runs White Balance's `on_change`.
fn set(eng: &Engine, rec: &mut EditRecord, id: InstanceId, key: &str, v: ParamValue) {
    eng.set_param(rec, id, &ParamPath::parse(key), v)
        .unwrap_or_else(|e| panic!("set {key}: {e}"));
}

fn after(eng: &Engine, rec: &EditRecord, id: InstanceId) -> [f32; 3] {
    let p = eng
        .probe(rec, ProbePoint::After(id), Pt::new(0.5, 0.3))
        .unwrap()
        .rgba;
    [p[0], p[1], p[2]]
}

fn defaults(eng: &Engine) -> prism_core::Params {
    eng.registry()
        .tool(&ToolId::new(WB))
        .unwrap()
        .default_params()
}

const DAYLIGHT: Cct = Cct {
    kelvin: 5210.0,
    tint: 12.0,
};

/// As Shot changes nothing, and Custom at the as-shot Temp and Tint renders the same.
#[test]
fn as_shot_and_custom_at_the_as_shot_values_render_the_photo_unchanged() {
    let eng = engine();
    let base = render(&eng, &scene(&eng, "wb-base", Some(DAYLIGHT)));

    let mut rec = scene(&eng, "wb-base", Some(DAYLIGHT));
    let id = push(&eng, &mut rec, WB, |_| {});
    assert_eq!(render(&eng, &rec).data, base.data, "As Shot is a no-op");

    // Choosing Custom starts from the as-shot values.
    set(&eng, &mut rec, id, "mode", CUSTOM);
    let p = &rec.find(id).unwrap().params;
    assert_eq!(p.get::<f32>("temperature"), Some(5210.0));
    assert_eq!(p.get::<f32>("tint"), Some(12.0));
    assert_eq!(
        render(&eng, &rec).data,
        base.data,
        "Custom at the as-shot white"
    );

    // Off the exact values the adaptation runs, and from the as-shot white to itself it is
    // still the identity.
    set(&eng, &mut rec, id, "temperature", ParamValue::Float(5210.5));
    let d = max_diff(&render(&eng, &rec), &base);
    assert!(d < 2e-3, "Custom next to the as-shot white differs by {d}");
}

/// A gray surface under scene light `light`, as a develop balanced for `as_shot` delivers it:
/// Bradford from the as-shot white to D65 (the develop's working white), in linear Rec.709.
fn gray_under(light: Cct, as_shot: Cct) -> [f32; 3] {
    let xyz = light.xy().to_xyz().map(|v| v * 0.3);
    let developed = bradford(as_shot.xy(), Chromaticity::D65).apply(xyz);
    let to_709 = Primaries::REC709.to_xyz().inverse().unwrap();
    to_709.apply(developed).map(|v| v as f32)
}

/// Custom names the scene light absolutely: copied onto photos shot with different as-shot
/// whites, it neutralizes the same light in each. As Shot copied anywhere changes nothing.
#[test]
fn custom_is_the_same_scene_light_on_every_photo() {
    let eng = engine();
    let light = Cct {
        kelvin: 4300.0,
        tint: 15.0,
    };
    let custom = {
        let mut rec = flat(&eng, "wb-copy-src", [0.3; 3], Some(DAYLIGHT));
        let id = push(&eng, &mut rec, WB, |_| {});
        set(&eng, &mut rec, id, "temperature", ParamValue::Float(4300.0));
        set(&eng, &mut rec, id, "tint", ParamValue::Float(15.0));
        rec.find(id).unwrap().params.clone()
    };
    assert_eq!(custom.get::<usize>("mode"), Some(1));

    let tungsten = Cct {
        kelvin: 3100.0,
        tint: -4.0,
    };
    for (name, as_shot) in [("wb-copy-day", DAYLIGHT), ("wb-copy-tungsten", tungsten)] {
        let surface = gray_under(light, as_shot);
        let mut rec = flat(&eng, name, surface, Some(as_shot));
        let id = push(&eng, &mut rec, WB, |_| {});
        let before = after(&eng, &rec, id);
        let spread = |c: [f32; 3]| {
            let (lo, hi) = (
                c.iter().copied().fold(f32::MAX, f32::min),
                c[0].max(c[1]).max(c[2]),
            );
            hi / lo - 1.0
        };
        assert!(
            spread(before) > 0.05,
            "{name}: the surface starts tinted {before:?}"
        );
        // Pasted: the same params on another photo.
        rec.find_mut(id).unwrap().params = custom.clone();
        let out = after(&eng, &rec, id);
        assert!(spread(out) < 2e-3, "{name}: {out:?} is not neutral");
    }
}

/// White Balance's linked values: As Shot never stores photo values, Custom starts from
/// them, and a slider moved in As Shot switches to Custom from what the panel showed.
#[test]
fn mode_and_values_stay_linked() {
    let eng = engine();
    let mut rec = flat(&eng, "wb-link", [0.3; 3], Some(DAYLIGHT));
    let id = push(&eng, &mut rec, WB, |_| {});
    let ctx = eng.tool_ctx(&rec, id).unwrap();
    let params = |rec: &EditRecord| rec.find(id).unwrap().params.clone();

    // The panel shows the as-shot values in As Shot, stored values in Custom.
    let shown = prism_tools::white_balance_shown(&params(&rec), &ctx);
    assert_eq!(shown.get::<f32>("temperature"), Some(5210.0));
    assert_eq!(shown.get::<f32>("tint"), Some(12.0));

    set(&eng, &mut rec, id, "temperature", ParamValue::Float(4000.0));
    let p = params(&rec);
    assert_eq!(p.value("mode"), Some(&CUSTOM));
    assert_eq!(p.get::<f32>("temperature"), Some(4000.0));
    assert_eq!(
        p.get::<f32>("tint"),
        Some(12.0),
        "Tint keeps its as-shot value"
    );
    assert_eq!(prism_tools::white_balance_shown(&p, &ctx), p);

    set(&eng, &mut rec, id, "mode", AS_SHOT);
    assert_eq!(
        params(&rec),
        defaults(&eng),
        "As Shot is the identity default"
    );

    // Without an as-shot white (JPEG, PNG…) the neutral 6500 K / 0 stands in for it.
    let mut jpeg = flat(&eng, "wb-link-jpeg", [0.3; 3], None);
    let id = push(&eng, &mut jpeg, WB, |_| {});
    set(&eng, &mut jpeg, id, "tint", ParamValue::Float(20.0));
    let p = jpeg.find(id).unwrap().params.clone();
    assert_eq!(p.value("mode"), Some(&CUSTOM));
    assert_eq!(p.get::<f32>("temperature"), Some(6500.0));
    let ctx = eng.tool_ctx(&jpeg, id).unwrap();
    assert_eq!(prism_tools::white_balance_as_shot(&ctx), (6500.0, 0.0));
}

/// v1 Temp and Tint were relative (6500 K / 0 = no change): a changed v1 instance becomes
/// Custom with the same values and, on a file without an as-shot white, the same pixels
/// (v1's math, Bradford from the scene light to the locus at 6500 K, computed here on the
/// CPU). An unchanged one becomes the As Shot default.
#[test]
fn v1_records_upgrade_to_custom_with_the_same_render() {
    let eng = engine();
    let def = eng.registry().tool(&ToolId::new(WB)).unwrap().clone();
    let rgb = [0.42f32, 0.3, 0.18];
    for (temperature, tint) in [(4600.0f32, 24.0f32), (6500.0, 0.0), (6500.0, -30.0)] {
        let mut rec = flat(&eng, &format!("wb-v1-{temperature}-{tint}"), rgb, None);
        let mut inst = rec.instance(&def);
        inst.params = prism_core::Params::default()
            .with("temperature", temperature)
            .with("tint", tint);
        inst.tool_version = 1;
        let id = inst.id;
        rec.stack.push(StackEntry::Tool(inst));
        eng.upgrade(&mut rec);

        let p = rec.find(id).unwrap().params.clone();
        if (temperature, tint) == (6500.0, 0.0) {
            assert_eq!(p, defaults(&eng));
            continue;
        }
        assert_eq!(p.value("mode"), Some(&CUSTOM));
        assert_eq!(p.get::<f32>("temperature"), Some(temperature));
        assert_eq!(p.get::<f32>("tint"), Some(tint));

        let working = rec.working;
        let v1 = bradford(
            Cct {
                kelvin: temperature.into(),
                tint: tint.into(),
            }
            .xy(),
            Cct::NEUTRAL.xy(),
        );
        let to_working = rgb_matrix(&Primaries::REC709, &working.primaries);
        let from_xyz = working.to_xyz().inverse().unwrap();
        let want = from_xyz
            .mul(&v1)
            .mul(&working.to_xyz())
            .mul(&to_working)
            .apply(rgb.map(f64::from));
        let got = after(&eng, &rec, id);
        for c in 0..3 {
            assert!(
                (f64::from(got[c]) - want[c]).abs() < 2e-4,
                "{temperature} K / {tint}: {got:?} vs v1 {want:?}"
            );
        }
    }
}
