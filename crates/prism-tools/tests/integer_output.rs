mod common;
use prism_core::RenderScale;
use common::*;
use prism_core::edit::{EditRecord, SourceId};
use prism_core::io::{SourceImage, SourcePixels};
use prism_core::render::{Encoded, Render, Rgb8, Rgb16};
use prism_core::{BitDepth, Engine, Primaries, RenderRequest, Size};

const SIDE: Size = Size::new(200, 150);
const TILE: u32 = 128;

fn toned_gradient(eng: &Engine, name: &str, depth: BitDepth, dither: bool) -> EditRecord {
    let px = (0..SIDE.h)
        .flat_map(|y| (0..SIDE.w).map(move |x| (x, y)))
        .map(|(x, y)| {
            let (u, v) = (x as f32 / SIDE.w as f32, y as f32 / SIDE.h as f32);
            [u * 1.2, v, 0.5 * (u + v), 1.0]
        })
        .collect();
    let mut rec = eng
        .add_source(SourceImage::new(
            SourceId(name.into()),
            prism_core::util::hash_bytes(name.as_bytes()),
            SIDE,
            Primaries::REC709,
            SourcePixels::Rgb(px),
        ))
        .unwrap();
    push(eng, &mut rec, "builtin.tone", |p| set_field(p, "tone", "exposure", 0.3f32));
    rec.output.bit_depth = depth;
    rec.output.dither = dither;
    rec
}

fn float_codes(eng: &Engine, rec: &EditRecord, max_code: f32) -> Vec<f32> {
    let (px, _) = eng.render(rec, &Render::preview(RenderRequest::full(RenderScale::SOURCE)), Encoded).unwrap();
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
        let ((size, codes), _) = eng.render(&rec, &Render::preview(RenderRequest::full(RenderScale::SOURCE)), Rgb8).unwrap();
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
    let ((size, codes), _) = eng.render(&rec, &Render::preview(RenderRequest::full(RenderScale::SOURCE)), Rgb16).unwrap();
    assert_eq!(size, SIDE);
    let want = float_codes(&eng, &rec, u16::MAX as f32);
    let got: Vec<f32> = codes.iter().map(|&c| c as f32).collect();
    assert_eq!(got, want);
}

#[test]
fn a_pixel_that_is_not_a_number_writes_code_zero() {
    const NAN_SIDE: Size = Size::new(16, 16);
    let eng = engine();
    let mut rec = eng
        .add_source(SourceImage::new(
            SourceId("int-nan".into()),
            prism_core::util::hash_bytes(b"int-nan"),
            NAN_SIDE,
            Primaries::REC709,
            SourcePixels::Rgb(vec![[f32::NAN, f32::NAN, f32::NAN, 1.0]; (NAN_SIDE.w * NAN_SIDE.h) as usize]),
        ))
        .unwrap();
    let full = Render::preview(RenderRequest::full(RenderScale::SOURCE));
    rec.output.bit_depth = BitDepth::U8;
    let ((_, eight), _) = eng.render(&rec, &full, Rgb8).unwrap();
    assert!(eight.iter().all(|&c| c == 0), "8-bit: {:?}", &eight[..6]);
    rec.output.bit_depth = BitDepth::U16;
    let ((_, sixteen), _) = eng.render(&rec, &full, Rgb16).unwrap();
    assert!(sixteen.iter().all(|&c| c == 0), "16-bit: {:?}", &sixteen[..6]);
}
