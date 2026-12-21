use crate::common;
use crate::picture_quality::*;
use common::*;
use prism_core::engine::Engine;
use prism_core::io::{Cfa, SourceImage};
use prism_core::render::{NEVER_STALE, Render, Working};
use prism_core::{RenderRequest, RenderScale, Size, ToolId};

const LMMSE: &str = "bitmvk.demosaic.lmmse";
const MHC: &str = "bitmvk.demosaic.mhc";
const PATTERNS: [&str; 4] = ["RGGB", "GRBG", "GBRG", "BGGR"];

fn working_pixels(eng: &Engine, source: SourceImage, demosaic: Option<&str>) -> Vec<[f32; 3]> {
    let mut rec = add_photo(eng, source);
    if let Some(tool) = demosaic {
        eng.set_demosaic(&mut rec, &ToolId::new(tool)).unwrap();
    }
    let request = Render::preview(RenderRequest::full(RenderScale::SOURCE), NEVER_STALE);
    let (rendered, _) = eng.render(&rec, &request, Working).unwrap();
    rendered.data.iter().map(|p| [p[0], p[1], p[2]]).collect()
}

fn clipping_linear_mhc(mosaic: &[f32], size: Size, cfa: &Cfa) -> Vec<[f32; 3]> {
    let at = |x: i32, y: i32| {
        let (x, y) = (x.clamp(0, size.w as i32 - 1), y.clamp(0, size.h as i32 - 1));
        mosaic[(y as u32 * size.w + x as u32) as usize].max(0.0)
    };
    (0..size.h as i32)
        .flat_map(|y| (0..size.w as i32).map(move |x| (x, y)))
        .map(|(x, y)| {
            let here = at(x, y);
            let pair = |dx: i32, dy: i32| at(x - dx, y - dy) + at(x + dx, y + dy);
            let diagonal = pair(1, 1) + pair(1, -1);
            let along = |dx: i32, dy: i32| {
                (5.0 * here + 4.0 * pair(dx, dy) - pair(2 * dx, 2 * dy) - diagonal
                    + 0.5 * pair(2 * dy, 2 * dx))
                    / 8.0
            };
            let far = pair(2, 0) + pair(0, 2);
            let mut rgb = [here; 3];
            match cfa.color_at(x as u32, y as u32) as usize {
                1 => {
                    let in_row = cfa.color_at(x as u32 + 1, y as u32) as usize;
                    rgb[in_row] = along(1, 0);
                    rgb[2 - in_row] = along(0, 1);
                }
                own => {
                    rgb[1] = (4.0 * here + 2.0 * (pair(1, 0) + pair(0, 1)) - far) / 8.0;
                    rgb[2 - own] = (6.0 * here + 2.0 * diagonal - 1.5 * far) / 8.0;
                }
            }
            rgb.map(|v| v.max(0.0))
        })
        .collect()
}

#[test]
fn lmmse_beats_linear_mhc_at_every_noise_level() {
    const SMALLEST_GAIN_DB: f32 = 1.0;
    let eng = engine();
    let size = Size::new(256, 192);
    let scene = detailed_scene(size);
    let cfa = Cfa::bayer("RGGB");
    let truth = working_pixels(&eng, rgb_source("truth", size, &scene), None);
    for (name, noise) in [
        ("clean", (0.0, 0.0)),
        ("base-iso", (1e-4, 1e-3)),
        ("high-iso", (4e-3, 8e-3)),
    ] {
        let mosaic = noisy_mosaic(&scene, size, &cfa, noise);
        let of = |tool: &str| {
            let photo = format!("{name}-{tool}");
            let source = mosaic_texels_source(&photo, size, cfa.clone(), mosaic.clone());
            psnr_db(&working_pixels(&eng, source, Some(tool)), &truth)
        };
        let old = clipping_linear_mhc(&mosaic, size, &cfa);
        let old_source = rgb_source(&format!("{name}-old"), size, |x, y| {
            old[(y * size.w + x) as usize]
        });
        let old = psnr_db(&working_pixels(&eng, old_source, None), &truth);
        let (lmmse, mhc) = (of(LMMSE), of(MHC));
        eprintln!("{name}: lmmse {lmmse:.2} dB, mhc {mhc:.2} dB, old linear mhc {old:.2} dB");
        assert!(lmmse > old + SMALLEST_GAIN_DB, "{name}: {lmmse} vs {old}");
    }
}

#[test]
fn a_flat_color_stays_flat_up_to_every_border() {
    let eng = engine();
    let size = Size::new(24, 18);
    let colour = [0.6, 0.25, 0.1];
    let want = working_pixels(&eng, flat_source("flat-truth", size, colour), None)[0];
    for pattern in PATTERNS {
        for tool in [LMMSE, MHC] {
            let source = mosaic_of_rgb(
                &format!("flat-{pattern}-{tool}"),
                size,
                Cfa::bayer(pattern),
                |_, _| colour,
            );
            for (i, got) in working_pixels(&eng, source, Some(tool)).iter().enumerate() {
                let off = (0..3).map(|c| (got[c] - want[c]).abs()).fold(0.0, f32::max);
                assert!(
                    off < 2e-3,
                    "{tool} {pattern} pixel {i}: {got:?} vs {want:?}"
                );
            }
        }
    }
}

#[test]
fn photos_smaller_than_the_filters_demosaic_without_losing_their_color() {
    let eng = engine();
    for (w, h) in [(2, 2), (3, 2), (2, 5), (4, 3), (7, 7), (1, 1), (1, 6)] {
        let size = Size::new(w, h);
        let want = working_pixels(
            &eng,
            flat_source(&format!("small-truth-{w}x{h}"), size, [0.5, 0.3, 0.2]),
            None,
        )[0];
        for tool in [LMMSE, MHC] {
            let name = format!("small-{w}x{h}-{tool}");
            let source = mosaic_of_rgb(&name, size, Cfa::bayer("RGGB"), |_, _| [0.5, 0.3, 0.2]);
            for got in working_pixels(&eng, source, Some(tool)) {
                assert!(got.iter().all(|v| v.is_finite()), "{name}: {got:?}");
                let has_every_color = w > 1 && h > 1;
                let off = (0..3).map(|c| (got[c] - want[c]).abs()).fold(0.0, f32::max);
                assert!(
                    !has_every_color || off < 2e-3,
                    "{name}: {got:?} vs {want:?}"
                );
            }
        }
    }
}

#[test]
fn zero_mean_read_noise_stays_neutral_and_signed() {
    let eng = engine();
    let size = Size::new(256, 256);
    let cfa = Cfa::bayer("RGGB");
    let read = 0.01;
    let dark = noisy_mosaic(|_, _| [0.0; 3], size, &cfa, (0.0, read));
    for tool in [LMMSE, MHC] {
        let source = with_camera_white_balance(
            mosaic_texels_source(&format!("dark-{tool}"), size, cfa.clone(), dark.clone()),
            [2.0, 1.0, 1.6],
        );
        let pixels = working_pixels(&eng, source, Some(tool));
        assert!(pixels.iter().any(|p| p[1] < -read * 0.5), "{tool}");
        for c in 0..3 {
            let mean = pixels.iter().map(|p| p[c]).sum::<f32>() / pixels.len() as f32;
            assert!(mean.abs() < read * 0.05, "{tool} channel {c}: {mean}");
        }
    }
}

#[test]
fn interpolating_square_roots_keeps_the_light_of_shadows_buried_in_noise() {
    let eng = engine();
    let size = Size::new(256, 256);
    let cfa = Cfa::bayer("RGGB");
    let read = 0.01;
    for (signal_over_noise, largest_loss) in [(0.5, 0.05), (1.0, 0.05), (3.0, 0.02), (10.0, 0.01)] {
        let level = read * signal_over_noise;
        let mosaic = noisy_mosaic(|_, _| [level; 3], size, &cfa, (0.0, read));
        let name = format!("shadow-{signal_over_noise}");
        let source = mosaic_texels_source(&name, size, cfa.clone(), mosaic);
        let pixels = working_pixels(&eng, source, Some(LMMSE));
        let kept = pixels.iter().map(|p| p[1]).sum::<f32>() / pixels.len() as f32 / level;
        eprintln!("signal {signal_over_noise}x read noise keeps {kept:.3} of its light");
        assert!(
            (1.0 - largest_loss..1.02).contains(&kept),
            "{signal_over_noise}: {kept}"
        );
    }
}

#[test]
fn a_demosaic_averaged_as_it_runs_equals_one_averaged_after_writing_every_source_texel() {
    const SMALLEST_TILES: u32 = 160;
    if gpu().device.adapter_info().device_type == wgpu::DeviceType::Cpu {
        eprintln!("a software adapter never averages a demosaic as it runs; skipping");
        return;
    }
    let size = Size::new(400, 272);
    let scene = detailed_scene(size);
    for pattern in PATTERNS {
        let cfa = Cfa::bayer(pattern);
        let mosaic = noisy_mosaic(&scene, size, &cfa, (1e-4, 1e-3));
        for demosaic in [LMMSE, MHC] {
            for max_tile in [size.w, SMALLEST_TILES] {
                for scale in [0.5, 0.31, 0.12].map(RenderScale::new) {
                    let shrunk = |keeps_its_passes: bool| {
                        let eng = engine();
                        eng.set_max_tile(max_tile);
                        eng.set_proxy_enabled(false);
                        let source =
                            mosaic_texels_source("shrunk", size, cfa.clone(), mosaic.clone());
                        let source = with_camera_white_balance(source, [2.13, 1.0, 1.57]);
                        let mut rec = add_photo(&eng, source);
                        eng.set_demosaic(&mut rec, &ToolId::new(demosaic)).unwrap();
                        let view = RenderRequest::full(scale);
                        let render = match keeps_its_passes {
                            true => {
                                let dragged = rec.raw().unwrap().demosaic.id();
                                Render::live_preview(view, dragged, NEVER_STALE)
                            }
                            false => Render::preview(view, NEVER_STALE),
                        };
                        let (rendered, stats) = eng.render(&rec, &render, Working).unwrap();
                        (rendered.data, stats.dispatches)
                    };
                    let (averaged_after, separate_dispatches) = shrunk(true);
                    let (averaged_as_it_runs, dispatches) = shrunk(false);
                    let case = format!("{demosaic} {pattern} at {scale:?} in tiles of {max_tile}");
                    assert!(
                        dispatches < separate_dispatches,
                        "{case}: {dispatches} against {separate_dispatches}"
                    );
                    assert!(averaged_as_it_runs == averaged_after, "{case}");
                }
            }
        }
    }
}

#[test]
fn a_demosaic_shrunk_far_writes_every_source_texel_on_the_whole_gpu_first() {
    let size = Size::new(400, 272);
    let cfa = Cfa::bayer(PATTERNS[0]);
    let mosaic = noisy_mosaic(detailed_scene(size), size, &cfa, (1e-4, 1e-3));
    let eng = engine();
    eng.set_proxy_enabled(false);
    let rec = add_photo(&eng, mosaic_texels_source("far", size, cfa, mosaic));
    let view = RenderRequest::full(RenderScale::new(0.05));
    let dragged = rec.raw().unwrap().demosaic.id();
    let dispatches_of = |render: Render| {
        eng.clear_caches();
        let (_, stats) = eng.render(&rec, &render, Working).unwrap();
        stats.dispatches
    };
    assert_eq!(
        dispatches_of(Render::preview(view, NEVER_STALE)),
        dispatches_of(Render::live_preview(view, dragged, NEVER_STALE))
    );
}
