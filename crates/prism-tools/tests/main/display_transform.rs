use crate::common;
use common::*;
use prism_core::color::{Primaries, SDR_WHITE_NITS, TransferFn, WorkingSpace};
use prism_core::edit::EditRecord;
use prism_core::geom::Mat3;
use prism_core::io::Cfa;
use prism_core::{BitDepth, Blend, ColorSpace, Engine, OutputTarget, ParamValue, Pt, Size};

const SIDE: Size = Size::new(16, 16);
const MIDDLE: Pt = Pt { x: 0.5, y: 0.5 };
const MID_GREY: f32 = 0.18;
const HLG_SIGNAL_OF_DIFFUSE_WHITE: f64 = 0.75;
const HLG_REFERENCE_SCREEN_GAMMA: f64 = 1.2;
const PQ_PEAK_NITS: f64 = 10_000.0;
const HDR_DISPLAY_NITS: f32 = 1000.0;
const HUE_NOISE_BELOW_CHROMA: f32 = 0.03;

const SUNSET_ORANGE: [f32; 3] = [0.384, 0.144, 0.024];
const THREE_STOPS: f32 = 8.0;
const HUE_SKEW_OF_CLIPPING_IT_THREE_STOPS_UP: f32 = 38.0;

fn float_output(eng: &Engine, rec: &mut EditRecord, space: &str, peak_nits: Option<f32>) {
    rec.edit(eng.registry(), |rec| {
        rec.set_output(OutputTarget {
            space: ColorSpace::builtin(space).unwrap(),
            bit_depth: BitDepth::F16,
            dither: false,
            peak_nits,
        })
    });
}

fn flat_raw(eng: &Engine, name: &str, scene: [f32; 3]) -> Photo {
    let source = prism_core::testing::mosaic_of_rgb(name, SIDE, Cfa::bayer("RGGB"), |_, _| scene);
    add_photo(eng, source)
}

fn encoded(eng: &Engine, rec: &EditRecord) -> [f32; 3] {
    let [r, g, b, _] = sample_encoded(eng, rec, MIDDLE).unwrap();
    [r, g, b]
}

fn linear_srgb(eng: &Engine, rec: &mut EditRecord) -> [f32; 3] {
    float_output(eng, rec, "linear-srgb", None);
    encoded(eng, rec)
}

fn hue_between(a: [f32; 3], b: [f32; 3]) -> f32 {
    let turn = (oklch(a)[2] - oklch(b)[2]).rem_euclid(360.0);
    turn.min(360.0 - turn)
}

fn exposed(scene: [f32; 3], times: f32) -> [f32; 3] {
    scene.map(|v| v * times)
}

fn row_through_srgb(name: &str, from: &Primaries, colors: &[[f32; 3]]) -> Vec<[f32; 3]> {
    let eng = engine();
    let size = Size::new(colors.len() as u32, 1);
    let mut source = rgb_source(name, size, |x, _| colors[x as usize]);
    source.primaries = *from;
    let mut rec = add_photo(&eng, source);
    float_output(&eng, &mut rec, "linear-srgb", None);
    let out = render(&eng, &rec).data;
    out.iter().map(|&[r, g, b, _]| [r, g, b]).collect()
}

fn srgb_light(from: &Primaries, color: [f32; 3]) -> [f32; 3] {
    prism_core::color::rgb_matrix(from, &Primaries::REC709)
        .apply(color.map(f64::from))
        .map(|v| v as f32)
}

#[test]
fn a_sunset_orange_three_stops_up_keeps_its_hue_instead_of_turning_yellow() {
    let pushed = exposed(SUNSET_ORANGE, THREE_STOPS);
    let clipped = pushed.map(|v| v.min(1.0));
    assert!(hue_between(clipped, SUNSET_ORANGE) > HUE_SKEW_OF_CLIPPING_IT_THREE_STOPS_UP);
    let eng = engine();
    let mut raw = flat_raw(&eng, "raw-orange", pushed);
    let mut photo = add_photo(&eng, flat_source("display-orange", SIDE, pushed));
    for (light, most_skew, rec) in [("raw", 12.0, &mut raw), ("display", 1.0, &mut photo)] {
        let shown = linear_srgb(&eng, rec);
        let skew = hue_between(shown, SUNSET_ORANGE);
        assert!(skew < most_skew, "{light}: {shown:?} skews {skew} degrees");
        let [_, chroma, _] = oklch(shown);
        assert!(
            chroma > HUE_NOISE_BELOW_CHROMA,
            "{light}: {shown:?} is grey"
        );
    }
}

#[test]
fn saturated_wide_gamut_colors_enter_srgb_without_hue_jumps() {
    const STEPS_PER_EDGE: usize = 64;
    const WIDEST_STEP: f32 = 0.12;
    let corners: [[f32; 3]; 6] = [
        [1.0, 0.0, 0.0],
        [1.0, 1.0, 0.0],
        [0.0, 1.0, 0.0],
        [0.0, 1.0, 1.0],
        [0.0, 0.0, 1.0],
        [1.0, 0.0, 1.0],
    ];
    let around: Vec<[f32; 3]> = (0..corners.len() * STEPS_PER_EDGE)
        .map(|i| {
            let (from, to) = (
                corners[i / STEPS_PER_EDGE],
                corners[(i / STEPS_PER_EDGE + 1) % corners.len()],
            );
            let t = (i % STEPS_PER_EDGE) as f32 / STEPS_PER_EDGE as f32;
            [0, 1, 2].map(|c| from[c] + t * (to[c] - from[c]))
        })
        .collect();
    for (name, primaries, most_skew) in [
        ("p3", Primaries::DISPLAY_P3, 3.0),
        ("rec2020", Primaries::REC2020, 18.0),
    ] {
        let shown = row_through_srgb(name, &primaries, &around);
        for (i, (&color, &out)) in around.iter().zip(&shown).enumerate() {
            assert!(
                out.iter().all(|v| (0.0..=1.0).contains(v)),
                "{name} {color:?}: {out:?}"
            );
            let skew = hue_between(out, srgb_light(&primaries, color));
            assert!(skew < most_skew, "{name} {color:?}: {skew} degrees");
            let (here, next) = (oklab(out), oklab(shown[(i + 1) % shown.len()]));
            let step = (0..3).map(|c| (here[c] - next[c]).powi(2)).sum::<f32>();
            assert!(step.sqrt() < WIDEST_STEP, "{name} {color:?}: {step}");
        }
    }
}

#[test]
fn colors_an_srgb_photo_already_holds_pass_through_unchanged() {
    let levels = [0.0f32, 0.002, 0.18, 0.5, 0.9, 1.0];
    let colors: Vec<[f32; 3]> = (levels.iter())
        .flat_map(|&r| levels.iter().map(move |&g| (r, g)))
        .flat_map(|(r, g)| levels.iter().map(move |&b| [r, g, b]))
        .collect();
    let shown = row_through_srgb("in-gamut", &Primaries::REC709, &colors);
    for (color, out) in colors.iter().zip(&shown) {
        for c in 0..3 {
            let codes_apart = (srgb_encode(out[c]) - srgb_encode(color[c])).abs() * 255.0;
            assert!(codes_apart < 0.1, "{color:?} became {out:?}");
        }
    }
}

#[test]
fn raw_greys_stay_neutral_and_mid_grey_stays_put() {
    let eng = engine();
    let mut darker = 0.0;
    for grey in [0.001, 0.02, MID_GREY, 0.5, 1.0, 4.0, 16.0] {
        let mut rec = flat_raw(&eng, &format!("raw-grey-{grey}"), [grey; 3]);
        let [r, g, b] = linear_srgb(&eng, &mut rec);
        assert!((r - g).abs() < 2e-4 && (b - g).abs() < 2e-4, "{r} {g} {b}");
        assert!(g > darker && g <= 1.0, "{grey} shows as {g} after {darker}");
        darker = g;
        if grey == MID_GREY {
            assert!((g - MID_GREY).abs() < 1e-3, "{g}");
        }
    }
}

#[test]
fn a_raw_shows_the_same_mid_grey_and_diffuse_white_in_sdr_and_hdr() {
    let eng = engine();
    let shown = |scene: f32| {
        let mut rec = flat_raw(&eng, &format!("raw-hdr-{scene}"), [scene; 3]);
        let [_, sdr, _] = linear_srgb(&eng, &mut rec);
        float_output(&eng, &mut rec, "rec2020-pq", Some(HDR_DISPLAY_NITS));
        let [_, pq, _] = encoded(&eng, &rec);
        let pq = TransferFn::Pq.decode(pq as f64) * PQ_PEAK_NITS / SDR_WHITE_NITS;
        float_output(&eng, &mut rec, "rec2020-hlg", None);
        let [_, hlg, _] = encoded(&eng, &rec);
        let hlg = (TransferFn::Hlg.decode(hlg as f64)
            / TransferFn::Hlg.decode(HLG_SIGNAL_OF_DIFFUSE_WHITE))
        .powf(HLG_REFERENCE_SCREEN_GAMMA);
        [sdr as f64, pq, hlg]
    };
    for scene in [0.05, MID_GREY, 0.6, 1.0] {
        let [sdr, pq, hlg] = shown(scene);
        assert!((pq / sdr - 1.0).abs() < 5e-3, "{scene}: PQ {pq}, SDR {sdr}");
        assert!(
            (hlg / sdr - 1.0).abs() < 5e-3,
            "{scene}: HLG {hlg}, SDR {sdr}"
        );
    }
    let [sdr, pq, hlg] = shown(8.0);
    assert!(sdr < 1.0 && pq > 1.5 && hlg > 1.5, "{sdr} {pq} {hlg}");
    assert!(pq <= HDR_DISPLAY_NITS as f64 / SDR_WHITE_NITS, "{pq}");
}

#[test]
fn a_raw_looks_the_same_in_every_working_space() {
    let eng = engine();
    for (name, scene) in [
        ("orange", exposed(SUNSET_ORANGE, THREE_STOPS)),
        ("teal", [0.05, 0.3, 0.35]),
        ("grey", [MID_GREY; 3]),
    ] {
        let mut rec = flat_raw(&eng, &format!("raw-working-{name}"), scene);
        let default = linear_srgb(&eng, &mut rec);
        for primaries in [Primaries::PROPHOTO, Primaries::ACES_AP1] {
            rec.edit(eng.registry(), |rec| {
                rec.set_working(WorkingSpace { primaries })
            });
            let other = linear_srgb(&eng, &mut rec);
            for c in 0..3 {
                assert!(
                    (other[c] - default[c]).abs() < 2e-3,
                    "{name} in {primaries:?}: {other:?}, not {default:?}"
                );
            }
        }
    }
}

#[test]
fn light_that_is_not_finite_shows_as_a_displayable_color() {
    let eng = engine();
    let infinite = flat_source("infinite", SIDE, [f32::INFINITY; 3]);
    let mut rec = add_photo(&eng, infinite);
    assert_eq!(linear_srgb(&eng, &mut rec), [1.0; 3]);
}

fn mixed_with_blend(eng: &Engine, name: &str, rows: [[f64; 3]; 3], blend: Blend) -> [f32; 4] {
    const LED_BLUE: [f32; 3] = [0.02, 0.05, 0.9];
    let mut rec = add_photo(eng, flat_source(name, SIDE, LED_BLUE));
    let id = push(eng, &mut rec, "bitmvk.channel_mixer", |p| {
        p.set("matrix", ParamValue::Matrix3(Mat3(rows)));
        p.set("keep_neutrals", false);
        p.set("limit_to_gamut", false);
    });
    rec.edit(eng.registry(), |rec| {
        rec.find_mut(id).unwrap().set_blend(blend)
    });
    sample_working(eng, &rec, Stage::After(id), MIDDLE).unwrap()
}

#[test]
fn blending_a_color_whose_luminance_is_not_positive_stays_near_the_photo() {
    const BRIGHTEST_SANE_CHANNEL: f32 = 6.0;
    let eng = engine();
    let mixes = [
        (
            "negative",
            [[-0.5, 0.0, -0.5], [0.0, -0.5, -0.5], [0.0, 0.0, 1.0]],
        ),
        (
            "cancelling",
            [[1.0, 0.0, 0.0], [0.0, 1.0, -0.12], [0.0, 0.0, 1.0]],
        ),
        ("black", [[0.0; 3]; 3]),
    ];
    for (name, rows) in mixes {
        for blend in [Blend::Color, Blend::Luminosity] {
            let out = mixed_with_blend(&eng, &format!("{name}-{blend:?}"), rows, blend);
            assert!(
                out.iter().all(|v| v.abs() < BRIGHTEST_SANE_CHANNEL),
                "{name} {blend:?}: {out:?}"
            );
        }
    }
}

#[test]
fn the_color_blend_keeps_the_photos_luminance() {
    let eng = engine();
    let swap_red_and_blue = [[0.0, 0.0, 1.0], [0.0, 1.0, 0.0], [1.0, 0.0, 0.0]];
    let before = mixed_with_blend(&eng, "color-before", Mat3::IDENTITY.0, Blend::Normal);
    let after = mixed_with_blend(&eng, "color-after", swap_red_and_blue, Blend::Color);
    let luma = |px: [f32; 4]| {
        let y = WorkingSpace::default().to_xyz().0[1];
        (0..3).map(|c| y[c] as f32 * px[c]).sum::<f32>()
    };
    assert!((luma(after) / luma(before) - 1.0).abs() < 1e-3);
    assert!(
        after[0] > after[2],
        "the colour is the mixed one: {after:?}"
    );
}

#[test]
fn an_hdr_screen_shows_highlights_past_white_and_leaves_the_rest_as_the_sdr_picture() {
    let eng = engine();
    let display = |scene: f32, output: OutputTarget| {
        let mut rec = add_photo(&eng, flat_source("hdr-screen", SIDE, [scene; 3]));
        rec.edit(eng.registry(), |rec| rec.set_output(output));
        let shown = prism_core::render::Render::export(prism_core::RenderRequest::full(
            prism_core::RenderScale::SOURCE,
        ));
        let (texture, _) = eng
            .render(&rec, &shown, prism_core::render::Display)
            .unwrap();
        texture
    };
    let hdr = OutputTarget::of_an_hdr_screen(prism_core::TimesSdrWhite::new(3.0));
    let red = |scene: f32| {
        let texture = display(scene, hdr.clone());
        assert_eq!(texture.format(), prism_core::engine::HDR_DISPLAY_FORMAT);
        let texels = prism_core::gpu::read_texture_raw(eng.gpu(), &texture).unwrap();
        half::f16::from_le_bytes([texels[0], texels[1]]).to_f32()
    };
    for (scene, shown) in [(MID_GREY, MID_GREY), (1.0, 1.0), (2.0, 2.0), (9.0, 3.0)] {
        assert!((red(scene) - shown).abs() < 0.01, "{scene}: {}", red(scene));
    }
    let bright = display(2.0, hdr.clone());
    let sampled = eng.display_sampled_every(&bright, 1);
    let codes = prism_core::gpu::read_texture_raw(eng.gpu(), &sampled).unwrap();
    assert_eq!(codes[..4], [u8::MAX; 4], "past white is the last SDR code");
    let grey = eng.display_sampled_every(&display(MID_GREY, hdr), 1);
    let sdr = display(MID_GREY, OutputTarget::default());
    let code = |tex| prism_core::gpu::read_texture_raw(eng.gpu(), tex).unwrap()[0];
    assert!(code(&grey).abs_diff(code(&sdr)) <= 1);
}
