use crate::common;
use common::*;
use prism_core::color::{Cct, Chromaticity, Primaries, bradford, cct_to_xy, rgb_matrix};
use prism_core::edit::{EditRecord, InstanceId, StackEntry};
use prism_core::geom::Mat3;
use prism_core::param_path;
use prism_core::params::{ParamPath, ParamValue};
use prism_core::tool::Caller;
use prism_core::{CameraCalibration, Engine, MeasuredIlluminant, Pt, Size, ToolId};

const WB: &str = "bitmvk.white_balance";
const AS_SHOT: &str = "as_shot";
const CUSTOM: &str = "custom";

fn mode(key: &str) -> ParamValue {
    ParamValue::Enum(key.into())
}

fn scene(eng: &Engine, name: &str, as_shot: Option<Cct>) -> Photo {
    let data = pattern_u8()
        .iter()
        .map(|p| [0, 1, 2].map(|c| srgb_decode(p[c] as f32 / 255.0)))
        .map(|c| [c[0], c[1], c[2], 1.0])
        .collect();
    source(eng, name, data, as_shot)
}

fn flat(eng: &Engine, name: &str, rgb: [f32; 3], as_shot: Option<Cct>) -> Photo {
    let data = vec![[rgb[0], rgb[1], rgb[2], 1.0]; (W * H) as usize];
    source(eng, name, data, as_shot)
}

fn source(eng: &Engine, name: &str, data: Vec<[f32; 4]>, as_shot: Option<Cct>) -> Photo {
    let mut img = rgba_texels_source(name, Size::new(W, H), data);
    img.as_shot = as_shot;
    add_photo(eng, img)
}

fn set(eng: &Engine, rec: &mut EditRecord, id: InstanceId, key: &str, v: ParamValue) {
    eng.set_param(Caller::Plan, rec, id, &ParamPath::parse(key).unwrap(), v)
        .unwrap_or_else(|e| panic!("set {key}: {e}"));
}

fn after(eng: &Engine, rec: &EditRecord, id: InstanceId) -> [f32; 3] {
    let p = sample_working(eng, rec, Stage::After(id), Pt::new(0.5, 0.3)).unwrap();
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

#[test]
fn as_shot_and_custom_at_the_as_shot_values_render_the_photo_unchanged() {
    let eng = engine_whose_renders_repeat_bit_for_bit();
    let far = Cct {
        kelvin: 61000.0,
        tint: -240.0,
    }
    .clamped();
    assert_eq!((far.kelvin, far.tint), (50000.0, -150.0));
    for (name, white) in [("wb-base", DAYLIGHT), ("wb-base-far", far)] {
        let base = render(&eng, &scene(&eng, name, Some(white)));

        let mut rec = scene(&eng, name, Some(white));
        let id = push(&eng, &mut rec, WB, |_| {});
        assert_eq!(
            render(&eng, &rec).data,
            base.data,
            "{name}: As Shot is a no-op"
        );

        set(&eng, &mut rec, id, "mode", mode(CUSTOM));
        let p = rec.find(id).unwrap().params();
        assert_eq!(
            p.at_as::<f32>(param_path!("temperature")),
            Some(white.kelvin as f32)
        );
        assert_eq!(p.at_as::<f32>(param_path!("tint")), Some(white.tint as f32));
        assert_eq!(
            render(&eng, &rec).data,
            base.data,
            "{name}: Custom at the as-shot white"
        );
    }

    let base = render(&eng, &scene(&eng, "wb-base", Some(DAYLIGHT)));
    let mut rec = scene(&eng, "wb-base", Some(DAYLIGHT));
    let id = push(&eng, &mut rec, WB, |_| {});
    set(&eng, &mut rec, id, "temperature", ParamValue::Float(5210.5));
    let d = max_diff(&render(&eng, &rec), &base);
    assert!(d < 2e-3, "Custom next to the as-shot white differs by {d}");
}

fn gray_under(light: Cct, as_shot: Cct) -> [f32; 3] {
    let xyz = light.xy().to_xyz().map(|v| v * 0.3);
    let developed = bradford(as_shot.xy(), Chromaticity::D65).apply(xyz);
    let to_709 = Primaries::REC709.to_xyz().inverse().unwrap();
    to_709.apply(developed).map(|v| v as f32)
}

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
        rec.find(id).unwrap().params().clone()
    };
    assert_eq!(
        custom.at_as::<prism_core::params::OptionKey>(param_path!("mode")),
        Some(CUSTOM.into())
    );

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
        rec.edit(eng.registry(), |rec| {
            *rec.find_mut(id)
                .unwrap()
                .params_checked_on_drop(eng.registry()) = custom.clone()
        });
        let out = after(&eng, &rec, id);
        assert!(spread(out) < 2e-3, "{name}: {out:?} is not neutral");
    }
}

#[test]
fn mode_and_values_stay_linked() {
    let eng = engine();
    let mut rec = flat(&eng, "wb-link", [0.3; 3], Some(DAYLIGHT));
    let id = push(&eng, &mut rec, WB, |_| {});
    let params = |rec: &EditRecord| rec.find(id).unwrap().params().clone();

    set(&eng, &mut rec, id, "temperature", ParamValue::Float(4000.0));
    let p = params(&rec);
    assert_eq!(p.at(param_path!("mode")), Some(&mode(CUSTOM)));
    assert_eq!(p.at_as::<f32>(param_path!("temperature")), Some(4000.0));
    assert_eq!(
        p.at_as::<f32>(param_path!("tint")),
        Some(12.0),
        "Tint keeps its as-shot value"
    );

    set(&eng, &mut rec, id, "mode", mode(AS_SHOT));
    assert_eq!(
        params(&rec),
        defaults(&eng),
        "As Shot is the identity default"
    );

    let mut jpeg = flat(&eng, "wb-link-jpeg", [0.3; 3], None);
    let id = push(&eng, &mut jpeg, WB, |_| {});
    set(&eng, &mut jpeg, id, "tint", ParamValue::Float(20.0));
    let p = jpeg.find(id).unwrap().params().clone();
    assert_eq!(p.at(param_path!("mode")), Some(&mode(CUSTOM)));
    assert_eq!(p.at_as::<f32>(param_path!("temperature")), Some(6500.0));
    assert_eq!(p.at_as::<f32>(param_path!("tint")), Some(20.0));
    set(&eng, &mut jpeg, id, "mode", mode(AS_SHOT));
    set(&eng, &mut jpeg, id, "mode", mode(CUSTOM));
    let p = jpeg.find(id).unwrap().params().clone();
    assert_eq!(
        (
            p.at_as::<f32>(param_path!("temperature")),
            p.at_as::<f32>(param_path!("tint"))
        ),
        (Some(6500.0), Some(0.0))
    );
}

fn v1_render(
    working: prism_core::color::WorkingSpace,
    rgb: [f32; 3],
    kelvin: f32,
    tint: f32,
) -> [f64; 3] {
    let v1 = bradford(
        cct_to_xy(kelvin.into(), tint.into()),
        cct_to_xy(6500.0, 0.0),
    );
    let to_working = rgb_matrix(&Primaries::REC709, &working.primaries);
    let from_xyz = working.to_xyz().inverse().unwrap();
    from_xyz
        .mul(&v1)
        .mul(&working.to_xyz())
        .mul(&to_working)
        .apply(rgb.map(f64::from))
}

fn upgraded(
    eng: &Engine,
    name: &str,
    rgb: [f32; 3],
    as_shot: Option<Cct>,
    v1: (f32, f32),
) -> (Photo, InstanceId) {
    let def = eng.registry().tool(&ToolId::new(WB)).unwrap().clone();
    let mut rec = flat(eng, name, rgb, as_shot);
    let inst = rec.instance(&def).as_saved_at_version(1, |params| {
        *params = prism_core::Params::default()
            .with("temperature", v1.0)
            .with("tint", v1.1);
    });
    let id = inst.id();
    rec.edit_as_an_older_app_saved_it(|rec| {
        rec.push(prism_core::Place::Stack, StackEntry::Tool(inst))
    });
    rec.rec = reopen(eng, &rec);
    (rec, id)
}

fn chosen_white(eng: &Engine, rec: &EditRecord, id: InstanceId) -> (ParamValue, f32, f32) {
    let p = rec.find(id).unwrap().params();
    assert!(eng.validate(rec).is_empty());
    (
        p.at(param_path!("mode")).unwrap().clone(),
        p.at_as(param_path!("temperature")).unwrap(),
        p.at_as(param_path!("tint")).unwrap(),
    )
}

#[test]
fn a_light_sets_its_own_white_and_moving_a_slider_makes_it_custom() {
    let eng = engine();
    let mut rec = scene(&eng, "wb-lights", Some(DAYLIGHT));
    let id = push(&eng, &mut rec, WB, |_| {});
    for (light, temperature, tint) in [
        ("daylight", 5500.0, 10.0),
        ("cloudy", 6500.0, 10.0),
        ("shade", 7500.0, 10.0),
        ("tungsten", 2850.0, 0.0),
        ("fluorescent", 3800.0, 21.0),
        ("led", 4000.0, 10.0),
        ("flash", 5500.0, 0.0),
    ] {
        set(&eng, &mut rec, id, "mode", mode(light));
        assert_eq!(
            chosen_white(&eng, &rec, id),
            (mode(light), temperature, tint)
        );
    }
    set(&eng, &mut rec, id, "tint", ParamValue::Float(4.0));
    let custom = (mode(CUSTOM), 5500.0, 4.0);
    assert_eq!(chosen_white(&eng, &rec, id), custom);
    set(&eng, &mut rec, id, "mode", mode("shade"));
    set(&eng, &mut rec, id, "mode", mode(CUSTOM));
    assert_eq!(
        chosen_white(&eng, &rec, id),
        (mode(CUSTOM), 7500.0, 10.0),
        "Custom goes on from the light"
    );
}

#[test]
fn without_an_as_shot_white_a_light_warms_or_cools_as_far_as_it_is_from_daylight() {
    let eng = engine();
    let grey = [0.3; 3];
    let warmth = |light: &str| {
        let mut rec = flat(&eng, "wb-lights-relative", grey, None);
        let id = push(&eng, &mut rec, WB, |_| {});
        set(&eng, &mut rec, id, "mode", mode(light));
        let [r, _, b] = after(&eng, &rec, id);
        r / b
    };
    assert!((warmth("daylight") - 1.0).abs() < 2e-3);
    let coldest_first = [
        "tungsten",
        "fluorescent",
        "led",
        "daylight",
        "cloudy",
        "shade",
    ];
    let warmths = coldest_first.map(warmth);
    assert!(warmths.is_sorted(), "{warmths:?}");
}

#[test]
fn v1_records_upgrade_to_custom_with_the_same_render() {
    let eng = engine();
    let rgb = [0.42f32, 0.3, 0.18];
    for (temperature, tint) in [(4600.0f32, 24.0f32), (6500.0, 0.0), (6500.0, -30.0)] {
        let name = format!("wb-v1-{temperature}-{tint}");
        let (rec, id) = upgraded(&eng, &name, rgb, None, (temperature, tint));
        let p = rec.find(id).unwrap().params().clone();
        if (temperature, tint) == (6500.0, 0.0) {
            assert_eq!(p, defaults(&eng));
            continue;
        }
        assert_eq!(p.at(param_path!("mode")), Some(&mode(CUSTOM)));
        assert_eq!(
            p.at_as::<f32>(param_path!("temperature")),
            Some(temperature)
        );
        let lr = p.at_as::<f32>(param_path!("tint")).unwrap();
        assert!((lr - tint * -0.3).abs() < 1e-5, "{tint} → {lr}");

        let want = v1_render(rec.working(), rgb, temperature, tint);
        let got = after(&eng, &rec, id);
        for c in 0..3 {
            assert!(
                (f64::from(got[c]) - want[c]).abs() < 2e-4,
                "{temperature} K / {tint}: {got:?} vs v1 {want:?}"
            );
        }
    }
}

#[test]
fn v1_raw_records_shift_on_upgrade() {
    let eng = engine();
    let rgb = [0.42f32, 0.3, 0.18];
    let (rec, id) = upgraded(&eng, "wb-v1-raw", rgb, Some(DAYLIGHT), (4600.0, 24.0));
    let want = v1_render(rec.working(), rgb, 4600.0, 24.0);
    let got = after(&eng, &rec, id);
    let d = (0..3)
        .map(|c| (f64::from(got[c]) - want[c]).abs())
        .fold(0.0, f64::max);
    assert!(d > 0.01, "expected a shift from the v1 render, got {d}");
}

#[test]
fn the_as_shot_values_return_to_as_shot_when_the_white_is_not_a_short_decimal() {
    let eng = engine();
    let long_decimal = Cct {
        kelvin: 5003.46,
        tint: 3.27,
    };
    let mut rec = flat(&eng, "wb-long-decimal", [0.3; 3], Some(long_decimal));
    let id = push(&eng, &mut rec, WB, |_| {});
    let params = |rec: &EditRecord| rec.find(id).unwrap().params().clone();
    let (as_shot_temperature, as_shot_tint) =
        (long_decimal.kelvin as f32, long_decimal.tint as f32);

    set(
        &eng,
        &mut rec,
        id,
        "temperature",
        ParamValue::Float(as_shot_temperature),
    );
    assert_eq!(
        params(&rec),
        defaults(&eng),
        "writing the as-shot Temp in As Shot keeps As Shot"
    );

    set(&eng, &mut rec, id, "mode", mode(CUSTOM));
    set(&eng, &mut rec, id, "temperature", ParamValue::Float(4000.0));
    set(&eng, &mut rec, id, "tint", ParamValue::Float(20.0));
    set(
        &eng,
        &mut rec,
        id,
        "temperature",
        ParamValue::Float(as_shot_temperature),
    );
    assert_eq!(
        params(&rec).at(param_path!("mode")),
        Some(&mode(CUSTOM)),
        "Tint still differs"
    );
    set(&eng, &mut rec, id, "tint", ParamValue::Float(as_shot_tint));
    assert_eq!(
        params(&rec),
        defaults(&eng),
        "both back at the as-shot white is As Shot"
    );
}

#[test]
fn white_balance_ranges_match_the_as_shot_clamp() {
    let def = common::builtin_variant(WB);
    let range = |key: &str| match def.params.iter().find(|p| p.key == key).map(|p| &p.kind) {
        Some(prism_core::params::ParamKind::Float { min, max, .. }) => {
            (f64::from(*min), f64::from(*max))
        }
        other => panic!("{key}: {other:?}"),
    };
    assert_eq!(range("temperature"), Cct::KELVIN_RANGE);
    assert_eq!(range("tint"), Cct::TINT_RANGE);
    let d = def.default_params();
    assert_eq!(
        (
            d.at_as::<f32>(param_path!("temperature")),
            d.at_as::<f32>(param_path!("tint"))
        ),
        (
            Some(Cct::NEUTRAL.kelvin as f32),
            Some(Cct::NEUTRAL.tint as f32)
        )
    );
}

#[test]
fn a_v2_white_balance_is_left_alone_and_a_change_to_nothing_it_links_writes_nothing() {
    let def = common::builtin_variant(WB);
    let v2 = def
        .default_params()
        .with("mode", mode(CUSTOM))
        .with("temperature", 4100.0f32)
        .with("tint", -7.0f32);
    assert_eq!(value(def.callbacks.migrate(2, v2.clone())), v2);
    let mut shot = hook_ctx(1.0);
    shot.as_shot = Some(DAYLIGHT);
    let unrelated = prism_core::ParamPath::key("nothing");
    assert!(
        value(
            def.callbacks
                .on_change(Caller::Plan, &v2, &shot, &unrelated, None)
        )
        .is_empty()
    );
    let custom_elsewhere = v2.clone().with("temperature", 3900.0f32);
    let writes = value(def.callbacks.on_change(
        Caller::Plan,
        &custom_elsewhere,
        &shot,
        param_path!("temperature"),
        Some(&ParamValue::Float(4100.0)),
    ));
    let mut after = custom_elsewhere.clone();
    def.params.apply_writes(&mut after, &writes).unwrap();
    assert_eq!(
        after, custom_elsewhere,
        "a custom white away from the as-shot one stays as set"
    );
}

fn dual_illuminant_camera() -> [MeasuredIlluminant; 2] {
    let measured = |kelvin, color_matrix| MeasuredIlluminant {
        kelvin,
        color_matrix: Mat3(color_matrix),
        forward_matrix: None,
        individual_calibration: Mat3::IDENTITY,
    };
    [
        measured(
            2856.0,
            [[1.0, -0.4, 0.0], [-0.5, 1.3, 0.2], [-0.05, 0.25, 0.5]],
        ),
        measured(
            6504.0,
            [[0.9, -0.3, -0.1], [-0.4, 1.2, 0.2], [0.0, 0.2, 0.6]],
        ),
    ]
}

fn grey_card_under_tungsten_shot_at_daylight(name: &str) -> prism_core::io::SourceImage {
    let [tungsten, daylight] = dual_illuminant_camera();
    let on_sensor = |camera: &MeasuredIlluminant, white: Chromaticity| {
        camera.color_matrix.apply(white.to_xyz())
    };
    let card = on_sensor(&tungsten, cct_to_xy(tungsten.kelvin, 0.0)).map(|v| 0.3 * v as f32);
    let daylight_white = on_sensor(&daylight, Chromaticity::D65);
    let cfa = prism_core::io::Cfa::bayer("RGGB");
    let mut source = with_camera_white_balance(
        mosaic_of_rgb(name, Size::new(32, 24), cfa, |_, _| card),
        daylight_white.map(|v| 1.0 / v as f32),
    );
    let prism_core::io::SourcePixels::Mosaic(mosaic) = &mut source.pixels else {
        panic!("a mosaic source holds a mosaic");
    };
    mosaic.cam_to_xyz = (daylight.color_matrix.inverse().unwrap()).mul(&Mat3::diag(daylight_white));
    source.as_shot = Cct::from_xy(Chromaticity::D65);
    source
}

#[test]
fn custom_white_balance_develops_a_raw_with_the_matrices_of_the_chosen_light() {
    let eng = engine();
    let cast_at_tungsten = |name: &str, camera: Option<CameraCalibration>| {
        let mut source = grey_card_under_tungsten_shot_at_daylight(name);
        source.camera = camera.map(std::sync::Arc::new);
        let mut rec = add_photo(&eng, source);
        let id = push(&eng, &mut rec, WB, |_| {});
        set(&eng, &mut rec, id, "mode", mode(CUSTOM));
        set(&eng, &mut rec, id, "temperature", ParamValue::Float(2856.0));
        set(&eng, &mut rec, id, "tint", ParamValue::Float(0.0));
        let [r, g, b] = after(&eng, &rec, id);
        (r / g - 1.0).abs().max((b / g - 1.0).abs())
    };
    let camera = CameraCalibration::from_measurements(&dual_illuminant_camera()).unwrap();
    let calibrated = cast_at_tungsten("wb-calibrated", Some(camera));
    let uncalibrated = cast_at_tungsten("wb-uncalibrated", None);
    assert!(calibrated < 2e-3, "{calibrated}");
    assert!(uncalibrated > 10.0 * calibrated, "{uncalibrated}");
}
