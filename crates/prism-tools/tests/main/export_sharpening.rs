use crate::common::*;
use prism_core::export::ExportDepth;
use prism_core::testing::Gaussian;
use prism_core::{
    Engine, ExportFormat, ExportPixels, ExportSize, OutputTarget, SharpenAmount, SharpenMedium,
    Sharpening, Size,
};

const SIZE: Size = Size { w: 320, h: 200 };
const STRONGEST: Sharpening = Sharpening {
    medium: SharpenMedium::MattePaper,
    amount: SharpenAmount::High,
};

fn exported(
    eng: &Engine,
    rec: &Photo,
    depth: ExportDepth,
    size: ExportSize,
    sharpening: Option<Sharpening>,
) -> Vec<u16> {
    let format = match depth {
        ExportDepth::Eight => ExportFormat::Png8,
        ExportDepth::Sixteen => ExportFormat::Png16,
    };
    let img = eng
        .export_image(rec, format.depth(), size, sharpening)
        .unwrap();
    match img.pixels {
        ExportPixels::Rgb8(codes) => codes.into_iter().map(u16::from).collect(),
        ExportPixels::Rgb16(codes) => codes,
    }
}

fn detailed_photo(eng: &Engine) -> Photo {
    wide_gamut_record(
        eng,
        "export-sharpening",
        SIZE,
        crate::picture_quality::detailed_scene(SIZE),
    )
}

#[test]
fn a_sharpened_export_is_the_same_in_tiles_as_whole() {
    for depth in [ExportDepth::Eight, ExportDepth::Sixteen] {
        for size in [ExportSize::Original, ExportSize::LongEdge(200)] {
            let exported_in_tiles_up_to = |tile: Option<u32>| {
                let eng = engine_whose_renders_repeat_bit_for_bit();
                if let Some(tile) = tile {
                    eng.set_max_tile(tile);
                }
                let mut rec = detailed_photo(&eng);
                let dithered = OutputTarget {
                    dither: true,
                    ..rec.output().clone()
                };
                rec.edit(eng.registry(), |rec| rec.set_output(dithered));
                exported(&eng, &rec, depth, size, Some(STRONGEST))
            };
            let (whole, tiled) = (
                exported_in_tiles_up_to(None),
                exported_in_tiles_up_to(Some(96)),
            );
            assert!(whole == tiled, "{depth:?} at {size:?}");
        }
    }
}

#[test]
fn output_sharpening_looks_like_the_sharpen_tool_at_the_mediums_radius() {
    const MATTE_PAPER_RADIUS: f32 = 1.1;
    const MATTE_PAPER_HIGH_AMOUNT: f32 = 135.0;
    const LARGEST_CODE_DIFFERENCE: u16 = 3;
    let eng = engine();
    let plain = detailed_photo(&eng);
    let mut by_the_tool = detailed_photo(&eng);
    push(&eng, &mut by_the_tool, "bitmvk.sharpen", |p| {
        p.set("amount", MATTE_PAPER_HIGH_AMOUNT);
        p.set("radius", MATTE_PAPER_RADIUS);
    });
    let sixteen_bit = |rec: &Photo, sharpening| {
        exported(
            &eng,
            rec,
            ExportDepth::Sixteen,
            ExportSize::Original,
            sharpening,
        )
    };
    let on_export = sixteen_bit(&plain, Some(STRONGEST));
    let by_the_tool = sixteen_bit(&by_the_tool, None);
    let difference = |a: &[u16], b: &[u16]| a.iter().zip(b).map(|(a, b)| a.abs_diff(*b)).max();
    assert!(difference(&on_export, &by_the_tool) <= Some(LARGEST_CODE_DIFFERENCE));
    assert!(difference(&on_export, &sixteen_bit(&plain, None)) > Some(1000));
}

#[test]
fn output_sharpening_lifts_edges_without_crushing_shadows_or_growing_noise() {
    const DARK: f32 = 0.05;
    const BRIGHT: f32 = 0.8;
    const NOISE: f32 = 0.002;
    const LARGEST_HALO_EV: f32 = 0.3;
    let eng = engine();
    let mut random = Gaussian::seeded(21);
    let noise: Vec<f32> = (0..SIZE.w * SIZE.h)
        .map(|_| NOISE * random.draw())
        .collect();
    let rec = wide_gamut_record(&eng, "export-edge", SIZE, |x, y| {
        let light = if x < SIZE.w / 2 { DARK } else { BRIGHT };
        [light + noise[(y * SIZE.w + x) as usize] * (light / 0.18).sqrt(); 3]
    });
    let light_of = |sharpening| -> Vec<f32> {
        exported(
            &eng,
            &rec,
            ExportDepth::Sixteen,
            ExportSize::Original,
            sharpening,
        )
        .as_chunks::<3>()
        .0
        .iter()
        .map(|rgb| srgb_decode(rgb[1] as f32 / u16::MAX as f32))
        .collect()
    };
    let (plain, sharp) = (light_of(None), light_of(Some(STRONGEST)));
    let column_mean = |light: &[f32], x: u32| {
        (0..SIZE.h)
            .map(|y| light[(y * SIZE.w + x) as usize])
            .sum::<f32>()
            / SIZE.h as f32
    };
    let edge = SIZE.w / 2;
    let halo = |x: u32| (column_mean(&sharp, x) / column_mean(&plain, x)).log2();
    assert!(
        (-LARGEST_HALO_EV..-0.03).contains(&halo(edge - 1)),
        "{}",
        halo(edge - 1)
    );
    assert!(
        (0.03..LARGEST_HALO_EV).contains(&halo(edge)),
        "{}",
        halo(edge)
    );
    let grain = |light: &[f32], from: u32| {
        let area = || (0..SIZE.h).flat_map(|y| (from..from + 80).map(move |x| y * SIZE.w + x));
        let mean = area().map(|at| light[at as usize]).sum::<f32>() / area().count() as f32;
        let energy: f32 = area().map(|at| (light[at as usize] - mean).powi(2)).sum();
        (energy / area().count() as f32).sqrt()
    };
    for from in [20, edge + 40] {
        let gain = grain(&sharp, from) / grain(&plain, from);
        assert!((gain - 1.0).abs() < 0.05, "grain ×{gain} from x {from}");
    }
}

#[test]
fn a_sharpened_8_bit_export_dithers_a_gradient_instead_of_banding_it() {
    let eng = engine_whose_renders_repeat_bit_for_bit();
    let mut rec = wide_gamut_record(&eng, "export-gradient", SIZE, |x, _| {
        [0.2 + 0.004 * x as f32 / SIZE.w as f32; 3]
    });
    let dithered = OutputTarget {
        dither: true,
        ..rec.output().clone()
    };
    rec.edit(eng.registry(), |rec| rec.set_output(dithered));
    let codes = |sharpening| {
        exported(
            &eng,
            &rec,
            ExportDepth::Eight,
            ExportSize::Original,
            sharpening,
        )
    };
    let sharpened = codes(Some(STRONGEST));
    assert!(
        sharpened == codes(None),
        "a smooth gradient and its dither are not sharpened"
    );
    let green: std::collections::BTreeSet<u16> =
        sharpened.iter().skip(1).step_by(3).copied().collect();
    let (darkest, brightest) = (green.first().unwrap(), green.last().unwrap());
    assert!(
        (1..=3).contains(&(brightest - darkest)),
        "the dither stays within neighbouring codes: {green:?}"
    );
}
