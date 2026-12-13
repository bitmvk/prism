use crate::common;
use common::*;
use prism_core::RenderScale;
use prism_core::edit::EditRecord;
use prism_core::render::{Encoded, Render, Rgb8, Rgb16};
use prism_core::{BitDepth, Engine, RenderRequest, Size};

const SIDE: Size = Size::new(200, 150);
const TILE: u32 = 128;

fn toned_gradient(eng: &Engine, name: &str, depth: BitDepth, dither: bool) -> Photo {
    let ramp = uv_ramp(SIDE);
    let past_white = move |x, y| {
        let [u, v, mid] = ramp(x, y);
        [u * 1.2, v, mid]
    };
    let mut rec = add_photo(eng, rgb_source(name, SIDE, past_white));
    push(eng, &mut rec, "builtin.tone", |p| {
        set_field(p, "tone", "exposure", 0.3f32)
    });
    let output = prism_core::OutputTarget {
        bit_depth: depth,
        ..rec.output().clone()
    };
    rec.edit(eng.registry(), |r| r.set_output(output));
    let output = prism_core::OutputTarget {
        dither,
        ..rec.output().clone()
    };
    rec.edit(eng.registry(), |r| r.set_output(output));
    rec
}

fn float_codes(eng: &Engine, rec: &EditRecord, max_code: f32) -> Vec<f32> {
    let (px, _) = eng
        .render(
            rec,
            &Render::preview(
                RenderRequest::full(RenderScale::SOURCE),
                prism_core::render::NEVER_STALE,
            ),
            Encoded,
        )
        .unwrap();
    px.data
        .iter()
        .flat_map(|p| [p[0], p[1], p[2]])
        .map(|v| (v.clamp(0.0, 1.0) * max_code).round())
        .collect()
}

#[test]
fn eight_bit_codes_read_from_the_gpu_equal_the_float_encode_rounded() {
    let eng = engine();
    eng.set_max_tile(TILE);
    for dither in [false, true] {
        let rec = toned_gradient(&eng, &format!("int8-{dither}"), BitDepth::U8, dither);
        let ((size, codes), _) = eng
            .render(
                &rec,
                &Render::preview(
                    RenderRequest::full(RenderScale::SOURCE),
                    prism_core::render::NEVER_STALE,
                ),
                Rgb8,
            )
            .unwrap();
        assert_eq!(size, SIDE);
        let want = float_codes(&eng, &rec, u8::MAX as f32);
        let got: Vec<f32> = codes.iter().map(|&c| c as f32).collect();
        assert_eq!(got, want, "dither {dither}");
    }
}

#[test]
fn sixteen_bit_codes_read_from_the_gpu_equal_the_float_encode_rounded() {
    let eng = engine();
    eng.set_max_tile(TILE);
    let rec = toned_gradient(&eng, "int16", BitDepth::U16, false);
    let ((size, codes), _) = eng
        .render(
            &rec,
            &Render::preview(
                RenderRequest::full(RenderScale::SOURCE),
                prism_core::render::NEVER_STALE,
            ),
            Rgb16,
        )
        .unwrap();
    assert_eq!(size, SIDE);
    let want = float_codes(&eng, &rec, u16::MAX as f32);
    let got: Vec<f32> = codes.iter().map(|&c| c as f32).collect();
    assert_eq!(got, want);
}

#[test]
fn a_pixel_that_is_not_a_number_writes_code_zero() {
    const NAN_SIDE: Size = Size::new(16, 16);
    let eng = engine();
    let mut rec = add_photo(&eng, flat_source("int-nan", NAN_SIDE, [f32::NAN; 3]));
    let full = Render::preview(
        RenderRequest::full(RenderScale::SOURCE),
        prism_core::render::NEVER_STALE,
    );
    let output = prism_core::OutputTarget {
        bit_depth: BitDepth::U8,
        ..rec.output().clone()
    };
    rec.edit(eng.registry(), |r| r.set_output(output));
    let ((_, eight), _) = eng.render(&rec, &full, Rgb8).unwrap();
    assert!(eight.iter().all(|&c| c == 0), "8-bit: {:?}", &eight[..6]);
    let output = prism_core::OutputTarget {
        bit_depth: BitDepth::U16,
        ..rec.output().clone()
    };
    rec.edit(eng.registry(), |r| r.set_output(output));
    let ((_, sixteen), _) = eng.render(&rec, &full, Rgb16).unwrap();
    assert!(
        sixteen.iter().all(|&c| c == 0),
        "16-bit: {:?}",
        &sixteen[..6]
    );
}
