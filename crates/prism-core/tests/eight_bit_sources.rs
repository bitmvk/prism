use prism_core::color::Primaries;
use prism_core::edit::SourceId;
use prism_core::engine::KeyedEngine;
use prism_core::io::{Rgb8Pixels, SourceImage, SourcePixels};
use prism_core::registry::{DeviceLimits, Registry};
use prism_core::render::{Render, Working};
use prism_core::testing::add_photo;
use prism_core::{Engine, RenderRequest, RenderScale, Size};

const SIZE: Size = Size::new(300, 170);
const PIXELS: usize = (SIZE.w * SIZE.h) as usize;
const TILE_SMALLER_THAN_THE_SOURCE: u32 = 128;

fn engine() -> Engine {
    KeyedEngine::new(
        prism_core::testing::gpu(),
        Registry::new(DeviceLimits::DESKTOP),
    )
    .engine
}

fn source(name: &str, pixels: SourcePixels) -> SourceImage {
    let hash = prism_core::util::hash_bytes(name.as_bytes());
    SourceImage::new(
        SourceId(name.into()),
        hash,
        SIZE,
        Primaries::REC2020,
        pixels,
    )
}

fn gamma_table() -> [f32; 256] {
    std::array::from_fn(|code| (code as f32 / 255.0).powf(2.2))
}

fn codes(channels: usize) -> Vec<u8> {
    (0..PIXELS * channels)
        .map(|i| (i * 37 % 256) as u8)
        .collect()
}

fn linear_texel(pixel: &[u8]) -> [f32; 4] {
    let table = gamma_table();
    let value = |code: u8| table[code as usize];
    let alpha = |code: u8| code as f32 / 255.0;
    match *pixel {
        [v] => [value(v), value(v), value(v), 1.0],
        [v, a] => [value(v), value(v), value(v), alpha(a)],
        [r, g, b] => [value(r), value(g), value(b), 1.0],
        [r, g, b, a] => [value(r), value(g), value(b), alpha(a)],
        _ => unreachable!("an 8-bit pixel has 1 to 4 channels"),
    }
}

fn full_size_pixels(eng: &Engine, img: SourceImage) -> Vec<[f32; 4]> {
    let photo = add_photo(eng, img);
    let full = Render::final_render(RenderRequest::full(RenderScale::SOURCE));
    eng.render(&photo.rec, &full, Working).unwrap().0.data
}

#[test]
fn an_8_bit_source_develops_to_the_pixels_of_its_linear_float_twin() {
    const LARGEST_DIFFERENCE: f32 = 1e-6;
    for channels in 1..=4usize {
        let bytes = codes(channels);
        let twin = bytes.chunks(channels).map(linear_texel).collect();
        let eng = engine();
        for max_tile in [eng.max_tile(), TILE_SMALLER_THAN_THE_SOURCE] {
            eng.set_max_tile(max_tile);
            eng.trim_caches();
            let rgb8 = Rgb8Pixels::new(bytes.clone(), channels as u8, gamma_table());
            let compact = full_size_pixels(&eng, source("compact", SourcePixels::Rgb8(rgb8)));
            let float =
                full_size_pixels(&eng, source("float", SourcePixels::Rgb(Vec::clone(&twin))));
            let largest_difference = (compact.iter().flatten())
                .zip(float.iter().flatten())
                .map(|(a, b)| (a - b).abs())
                .fold(0.0, f32::max);
            assert!(
                compact.len() == PIXELS && largest_difference <= LARGEST_DIFFERENCE,
                "{channels} channels in tiles of {max_tile}: {largest_difference}"
            );
        }
    }
}

fn linear_twin_with_the_alpha_the_gpu_decodes(bytes: &[u8], channels: usize) -> Vec<[f32; 4]> {
    let rgb8 = Rgb8Pixels::new(bytes.to_vec(), channels as u8, gamma_table());
    let decoded = full_size_pixels(&engine(), source("alpha", SourcePixels::Rgb8(rgb8)));
    (bytes.chunks(channels).zip(decoded))
        .map(|(pixel, [.., alpha])| {
            let [r, g, b, _] = linear_texel(pixel);
            [r, g, b, alpha]
        })
        .collect()
}

#[test]
fn an_8_bit_source_averaged_from_its_codes_equals_its_linear_float_twin_bit_for_bit() {
    const TILE_THAT_SPLITS_THE_SOURCE: u32 = 160;
    for channels in 1..=4usize {
        let bytes = codes(channels);
        let twin = linear_twin_with_the_alpha_the_gpu_decodes(&bytes, channels);
        for max_tile in [SIZE.w, TILE_THAT_SPLITS_THE_SOURCE] {
            for scale in [0.5, 0.31, 0.12].map(RenderScale::new) {
                let render = Render::final_render(RenderRequest::full(scale));
                let shrunk = |pixels: SourcePixels| {
                    let eng = engine();
                    eng.set_max_tile(max_tile);
                    let photo = add_photo(&eng, source("shrunk", pixels));
                    eng.render(&photo.rec, &render, Working).unwrap().0.data
                };
                let rgb8 = Rgb8Pixels::new(bytes.clone(), channels as u8, gamma_table());
                assert!(
                    shrunk(SourcePixels::Rgb8(rgb8)) == shrunk(SourcePixels::Rgb(twin.clone())),
                    "{channels} channels at {scale:?} in tiles of {max_tile}"
                );
            }
        }
    }
}

#[test]
fn an_8_bit_source_uploads_one_byte_per_channel() {
    const UNIFORMS_AND_TABLES_AT_MOST: usize = 16 << 10;
    let eng = engine();
    let rgb8 = Rgb8Pixels::new(codes(3), 3, gamma_table());
    let before = eng.debug_stats().gpu.uploaded_payload_bytes;
    full_size_pixels(&eng, source("bytes", SourcePixels::Rgb8(rgb8)));
    let uploaded = (eng.debug_stats().gpu.uploaded_payload_bytes - before) as usize;
    assert!(
        (PIXELS * 4..PIXELS * 4 + UNIFORMS_AND_TABLES_AT_MOST).contains(&uploaded),
        "{PIXELS} pixels uploaded {uploaded} bytes"
    );
}
