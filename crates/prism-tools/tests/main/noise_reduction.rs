use crate::common;
use crate::picture_quality::*;
use common::*;
use prism_core::edit::{InstanceId, StackEntry};
use prism_core::engine::Engine;
use prism_core::io::{Cfa, SourceImage};
use prism_core::render::{NEVER_STALE, Render, Working};
use prism_core::testing::{Gaussian, with_sensor_noise};
use prism_core::{NoiseModel, RenderRequest, RenderScale, Size, ToolId};

const NOISE_REDUCTION: &str = "bitmvk.noise_reduction";
const RAW_NOISE_REDUCTION: &str = "bitmvk.raw.noise_reduction";
const BASE_ISO: (f32, f32) = (1e-4, 1e-3);
const HIGH_ISO: (f32, f32) = (4e-3, 8e-3);
const DEFAULT_RAW_STRENGTH: f32 = 20.0;

#[derive(Clone, Copy)]
struct Strength {
    luminance: f32,
    color: f32,
}

const OFF: Strength = Strength {
    luminance: 0.0,
    color: 0.0,
};
const MODERATE: Strength = Strength {
    luminance: 40.0,
    color: 60.0,
};
const FULL: Strength = Strength {
    luminance: 100.0,
    color: 100.0,
};

#[derive(Clone, Copy)]
enum RawStage {
    Untouched,
    Denoised(f32),
}

fn sensor_noise((shot, read): (f32, f32)) -> NoiseModel {
    NoiseModel {
        shot_gain: [shot; 3],
        read_variance: [read * read; 3],
    }
}

fn photo_with_raw_stage(eng: &Engine, source: SourceImage, raw: RawStage) -> Photo {
    let mut rec = add_photo(eng, source);
    if let RawStage::Denoised(strength) = raw {
        let def = eng
            .registry()
            .tool(&ToolId::new(RAW_NOISE_REDUCTION))
            .expect("the raw noise reduction is built in")
            .clone();
        let mut inst = rec.instance(&def);
        inst.params_checked_on_drop(eng.registry())
            .set("strength", strength);
        rec.edit(eng.registry(), |rec| {
            rec.raw_mut()
                .expect("a mosaic photo is developed")
                .tools
                .insert(0, inst)
        });
    }
    rec
}

fn push_stack_denoise(eng: &Engine, rec: &mut Photo, strength: Strength) -> InstanceId {
    push(eng, rec, NOISE_REDUCTION, |p| {
        p.set("luminance", strength.luminance);
        p.set("color", strength.color);
    })
}

fn rendered_at(eng: &Engine, rec: &Photo, scale: RenderScale) -> Vec<[f32; 3]> {
    let request = Render::preview(RenderRequest::full(scale), NEVER_STALE);
    let (rendered, _) = eng.render(rec, &request, Working).unwrap();
    rendered.data.iter().map(|p| [p[0], p[1], p[2]]).collect()
}

fn denoised_at(
    eng: &Engine,
    source: SourceImage,
    raw: RawStage,
    strength: Strength,
    scale: RenderScale,
) -> Vec<[f32; 3]> {
    let mut rec = photo_with_raw_stage(eng, source, raw);
    push_stack_denoise(eng, &mut rec, strength);
    rendered_at(eng, &rec, scale)
}

fn denoised(eng: &Engine, source: SourceImage, strength: Strength) -> Vec<[f32; 3]> {
    denoised_at(
        eng,
        source,
        RawStage::Untouched,
        strength,
        RenderScale::SOURCE,
    )
}

fn raw_denoised(eng: &Engine, source: SourceImage, raw: RawStage) -> Vec<[f32; 3]> {
    denoised_at(eng, source, raw, OFF, RenderScale::SOURCE)
}

fn noisy_rgb(
    scene: impl Fn(u32, u32) -> [f32; 3],
    size: Size,
    (shot, read): (f32, f32),
) -> Vec<[f32; 4]> {
    let mut random = Gaussian::seeded(5);
    (0..size.h)
        .flat_map(|y| (0..size.w).map(move |x| (x, y)))
        .map(|(x, y)| {
            let [r, g, b] =
                scene(x, y).map(|v| v + random.draw() * (shot * v + read * read).sqrt());
            [r, g, b, 1.0]
        })
        .collect()
}

type Scene = fn(Size) -> Box<dyn Fn(u32, u32) -> [f32; 3]>;

fn natural(size: Size) -> Box<dyn Fn(u32, u32) -> [f32; 3]> {
    Box::new(edges_and_gradients_scene(size))
}

fn fine_rings(size: Size) -> Box<dyn Fn(u32, u32) -> [f32; 3]> {
    Box::new(detailed_scene(size))
}

fn noisy_picture_of(scene: Scene, name: &str, size: Size, noise: (f32, f32)) -> SourceImage {
    rgba_texels_source(name, size, noisy_rgb(scene(size), size, noise))
}

fn noisy_picture(name: &str, size: Size, noise: (f32, f32)) -> SourceImage {
    noisy_picture_of(natural, name, size, noise)
}

fn x_trans() -> Cfa {
    Cfa::new(
        6,
        6,
        vec![
            1, 1, 0, 1, 1, 2, 1, 1, 2, 1, 1, 0, 2, 0, 1, 0, 2, 1, 1, 1, 2, 1, 1, 0, 1, 1, 0, 1, 1,
            2, 0, 2, 1, 2, 0, 1,
        ],
    )
}

fn noisy_mosaic_of(
    scene: Scene,
    name: &str,
    size: Size,
    cfa: Cfa,
    noise: (f32, f32),
) -> SourceImage {
    let mosaic = noisy_mosaic(scene(size), size, &cfa, noise);
    with_sensor_noise(
        mosaic_texels_source(name, size, cfa, mosaic),
        sensor_noise(noise),
    )
}

fn noisy_raw_of(scene: Scene, name: &str, size: Size, noise: (f32, f32)) -> SourceImage {
    noisy_mosaic_of(scene, name, size, Cfa::bayer("RGGB"), noise)
}

fn noisy_raw(name: &str, size: Size, noise: (f32, f32)) -> SourceImage {
    noisy_raw_of(natural, name, size, noise)
}

fn clean_raw_of(scene: Scene, name: &str, size: Size) -> SourceImage {
    mosaic_of_rgb(name, size, Cfa::bayer("RGGB"), scene(size))
}

fn mean_of_channel(pixels: &[[f32; 3]], c: usize) -> f32 {
    pixels.iter().map(|p| p[c]).sum::<f32>() / pixels.len() as f32
}

fn deviation_of_channel(pixels: &[[f32; 3]], c: usize) -> f32 {
    let mean = mean_of_channel(pixels, c);
    let squares: f32 = pixels.iter().map(|p| (p[c] - mean).powi(2)).sum();
    (squares / pixels.len() as f32).sqrt()
}

fn bits_differing(a: &[[f32; 3]], b: &[[f32; 3]]) -> usize {
    (a.iter().zip(b))
        .filter(|(a, b)| a.map(f32::to_bits) != b.map(f32::to_bits))
        .count()
}

fn renders_in_tiles_like_the_whole(render: impl Fn(&Engine) -> Vec<[f32; 3]>, what: &str) {
    let with_tiles = |largest: Option<u32>| {
        let eng = engine();
        if let Some(side) = largest {
            eng.set_max_tile(side);
        }
        eng.set_proxy_enabled(false);
        render(&eng)
    };
    let whole = with_tiles(None);
    for side in [128, 173] {
        let tiled = with_tiles(Some(side));
        assert_eq!(
            bits_differing(&whole, &tiled),
            0,
            "{what} in {side} px tiles"
        );
    }
}

fn shrunk_by_two(pixels: &[[f32; 3]], size: Size) -> Vec<[f32; 3]> {
    let (w, h) = (size.w as usize, size.h as usize);
    (0..(w / 2) * (h / 2))
        .map(|i| {
            let (x, y) = (i % (w / 2) * 2, i / (w / 2) * 2);
            std::array::from_fn(|c| {
                let of = |dx: usize, dy: usize| pixels[(y + dy) * w + x + dx][c];
                (of(0, 0) + of(1, 0) + of(0, 1) + of(1, 1)) / 4.0
            })
        })
        .collect()
}

fn develops_run(eng: &Engine) -> u64 {
    let stats = eng.debug_stats();
    stats.proxy_builds + stats.direct_develops
}

#[test]
fn raw_denoising_before_demosaic_cleans_high_iso_raws_and_keeps_base_iso_detail() {
    let eng = engine();
    let size = Size::new(384, 288);
    for (scene, label, noise, least_gain_db) in [
        (natural as Scene, "natural high-iso", HIGH_ISO, 5.0),
        (natural, "natural base-iso", BASE_ISO, 5.0),
        (fine_rings, "fine rings high-iso", HIGH_ISO, 0.0),
        (fine_rings, "fine rings base-iso", BASE_ISO, 0.0),
    ] {
        let truth = raw_denoised(
            &eng,
            clean_raw_of(scene, &format!("raw-nr-truth-{label}"), size),
            RawStage::Untouched,
        );
        let raw = || noisy_raw_of(scene, &format!("raw-nr-{label}"), size, noise);
        let before = psnr_db(&raw_denoised(&eng, raw(), RawStage::Untouched), &truth);
        let after = psnr_db(
            &raw_denoised(&eng, raw(), RawStage::Denoised(DEFAULT_RAW_STRENGTH)),
            &truth,
        );
        let most = psnr_db(
            &raw_denoised(&eng, raw(), RawStage::Denoised(100.0)),
            &truth,
        );
        eprintln!("{label}: {before:.2} dB, {after:.2} at the default, {most:.2} at full");
        assert!(
            after > before + least_gain_db,
            "{label}: {after} after {before}"
        );
    }
}

#[test]
fn raw_denoising_cleans_an_x_trans_mosaic_through_its_same_color_sites() {
    let eng = engine();
    let size = Size::new(192, 144);
    let truth = raw_denoised(
        &eng,
        mosaic_of_rgb("raw-nr-x-trans-truth", size, x_trans(), natural(size)),
        RawStage::Untouched,
    );
    let raw = || noisy_mosaic_of(natural, "raw-nr-x-trans", size, x_trans(), HIGH_ISO);
    let before = psnr_db(&raw_denoised(&eng, raw(), RawStage::Untouched), &truth);
    let after = psnr_db(
        &raw_denoised(&eng, raw(), RawStage::Denoised(DEFAULT_RAW_STRENGTH)),
        &truth,
    );
    eprintln!("x-trans high-iso: {before:.2} dB, {after:.2} at the default");
    assert!(after > before + 2.0, "x-trans: {after} after {before}");
}

#[test]
fn raw_denoising_quiets_signed_read_noise_in_the_dark_without_a_magenta_cast() {
    let eng = engine();
    let size = Size::new(256, 256);
    let cfa = Cfa::bayer("RGGB");
    let read = 0.01;
    for shot in [0.0, 4e-3] {
        let dark = noisy_mosaic(|_, _| [0.0; 3], size, &cfa, (0.0, read));
        let source = with_sensor_noise(
            with_camera_white_balance(
                mosaic_texels_source(&format!("raw-nr-dark-{shot}"), size, cfa.clone(), dark),
                [2.0, 1.0, 1.6],
            ),
            sensor_noise((shot, read)),
        );
        let noisy = raw_denoised(&eng, source.clone(), RawStage::Untouched);
        let clean = raw_denoised(&eng, source, RawStage::Denoised(100.0));
        assert!(
            clean.iter().any(|p| p[1] < 0.0),
            "noise below black is kept signed"
        );
        for c in 0..3 {
            let mean = mean_of_channel(&clean, c);
            let (was, is) = (
                deviation_of_channel(&noisy, c),
                deviation_of_channel(&clean, c),
            );
            eprintln!("shot {shot} channel {c}: mean {mean:.6}, deviation {was:.5} to {is:.5}");
            assert!(mean.abs() < read * 0.1, "shot {shot} channel {c}: {mean}");
            assert!(is < was * 0.4, "shot {shot} channel {c}: {is} of {was}");
        }
    }
}

#[test]
fn raw_denoising_without_read_noise_stays_finite_and_keeps_the_light() {
    let eng = engine();
    let size = Size::new(192, 192);
    let cfa = Cfa::bayer("RGGB");
    let shot_only = NoiseModel {
        shot_gain: [4e-3; 3],
        read_variance: [0.0; 3],
    };
    for level in [0.0, 0.002, 0.05] {
        let mut random = Gaussian::seeded(9);
        let mosaic = (0..size.w * size.h)
            .map(|_| level + random.draw() * (shot_only.shot_gain[0] * level).sqrt())
            .collect();
        let source = with_sensor_noise(
            mosaic_texels_source(&format!("raw-nr-shot-{level}"), size, cfa.clone(), mosaic),
            shot_only,
        );
        let noisy = raw_denoised(&eng, source.clone(), RawStage::Untouched);
        let clean = raw_denoised(&eng, source, RawStage::Denoised(100.0));
        assert!(
            clean.iter().flatten().all(|v| v.is_finite()),
            "{level}: every pixel stays finite"
        );
        for c in 0..3 {
            let (was, is) = (mean_of_channel(&noisy, c), mean_of_channel(&clean, c));
            eprintln!("level {level} channel {c}: mean {was:.6} to {is:.6}");
            assert!(
                (is - was).abs() <= level * 0.05 + 1e-6,
                "{level} {c}: {is} of {was}"
            );
        }
    }
}

#[test]
fn zero_raw_strength_develops_the_mosaic_untouched() {
    let eng = engine();
    let size = Size::new(96, 80);
    let source = || noisy_raw("raw-nr-zero", size, HIGH_ISO);
    let without = raw_denoised(&eng, source(), RawStage::Untouched);
    let at_zero = raw_denoised(&eng, source(), RawStage::Denoised(0.0));
    assert_eq!(bits_differing(&without, &at_zero), 0);
}

#[test]
fn raw_denoising_tiles_bit_for_bit_like_the_whole_photo() {
    let size = Size::new(331, 277);
    renders_in_tiles_like_the_whole(
        |eng| {
            let source = noisy_raw("raw-nr-tiled", size, HIGH_ISO);
            raw_denoised(eng, source, RawStage::Denoised(DEFAULT_RAW_STRENGTH))
        },
        "raw",
    );
}

#[test]
fn stack_edits_reuse_the_raw_denoised_development() {
    let eng = engine();
    let size = Size::new(192, 160);
    let mut rec = photo_with_raw_stage(
        &eng,
        noisy_raw("raw-nr-cached", size, HIGH_ISO),
        RawStage::Denoised(DEFAULT_RAW_STRENGTH),
    );
    let tone = push(&eng, &mut rec, "bitmvk.tone", |p| {
        set_field(p, "tone", "exposure", 0.2f32)
    });
    rendered_at(&eng, &rec, RenderScale::SOURCE);
    let developed_once = develops_run(&eng);
    for exposure in [0.5f32, -0.3] {
        rec.edit(eng.registry(), |rec| {
            set_field(
                &mut rec
                    .find_mut(tone)
                    .unwrap()
                    .params_checked_on_drop(eng.registry()),
                "tone",
                "exposure",
                exposure,
            )
        });
        rendered_at(&eng, &rec, RenderScale::SOURCE);
        assert_eq!(
            develops_run(&eng),
            developed_once,
            "exposure {exposure} re-ran the raw stage"
        );
    }
    let raw_tool = rec.raw().unwrap().tools[0].id();
    rec.edit(eng.registry(), |rec| {
        rec.find_mut(raw_tool)
            .unwrap()
            .params_checked_on_drop(eng.registry())
            .set("strength", 80.0f32)
    });
    rendered_at(&eng, &rec, RenderScale::SOURCE);
    assert!(
        develops_run(&eng) > developed_once,
        "a raw edit develops again"
    );
}

#[test]
fn binned_previews_of_a_raw_denoised_raw_are_as_quiet_as_its_shrunk_full_size_render() {
    let eng = engine();
    let size = Size::new(512, 384);
    let cfa = Cfa::bayer("RGGB");
    let mosaic = noisy_mosaic(|_, _| [0.2; 3], size, &cfa, HIGH_ISO);
    let source = with_sensor_noise(
        mosaic_texels_source("raw-nr-binned", size, cfa, mosaic),
        sensor_noise(HIGH_ISO),
    );
    let rec = photo_with_raw_stage(&eng, source, RawStage::Denoised(DEFAULT_RAW_STRENGTH));
    let half = RenderScale::new(0.5);
    let binned = {
        let request = RenderRequest::full(half).develop_at(half).binned();
        let (rendered, _) = eng
            .render(&rec, &Render::preview(request, NEVER_STALE), Working)
            .unwrap();
        rendered
            .data
            .iter()
            .map(|p| [p[0], p[1], p[2]])
            .collect::<Vec<_>>()
    };
    let shrunk = shrunk_by_two(&rendered_at(&eng, &rec, RenderScale::SOURCE), size);
    assert_eq!(binned.len(), shrunk.len());
    for c in 0..3 {
        let mean = mean_of_channel(&binned, c) / mean_of_channel(&shrunk, c);
        let ratio = deviation_of_channel(&binned, c) / deviation_of_channel(&shrunk, c);
        eprintln!("channel {c}: binned over shrunk mean {mean:.4}, deviation {ratio:.3}");
        assert!((0.98..1.02).contains(&mean), "channel {c} mean {mean}");
        assert!((0.5..2.0).contains(&ratio), "channel {c} deviation {ratio}");
    }
}

#[test]
fn stack_denoising_raises_the_psnr_of_raws_and_pictures_without_a_sensor_profile() {
    let eng = engine();
    let size = Size::new(384, 288);
    let truth = denoised(&eng, rgb_source("nr-truth", size, natural(size)), OFF);
    let raw_truth = denoised(&eng, clean_raw_of(natural, "nr-raw-truth", size), OFF);
    for (name, noise, least_gain_db) in [("base-iso", BASE_ISO, 1.0), ("high-iso", HIGH_ISO, 2.0)] {
        for (kind, source, truth) in [
            (
                "raw",
                noisy_raw(&format!("nr-raw-{name}"), size, noise),
                &raw_truth,
            ),
            (
                "picture",
                noisy_picture(&format!("nr-rgb-{name}"), size, noise),
                &truth,
            ),
        ] {
            let before = psnr_db(&denoised(&eng, source.clone(), OFF), truth);
            let after = psnr_db(&denoised(&eng, source.clone(), MODERATE), truth);
            let most = psnr_db(&denoised(&eng, source, FULL), truth);
            eprintln!("{name} {kind}: {before:.2} dB, {after:.2} moderate, {most:.2} full");
            assert!(
                after > before + least_gain_db,
                "{name} {kind}: {after} after {before}"
            );
        }
    }
}

#[test]
fn stack_denoising_barely_touches_a_clean_detailed_picture_or_the_color_of_fine_rings() {
    let eng = engine();
    let size = Size::new(384, 288);
    let clean = || rgb_source("nr-clean", size, fine_rings(size));
    let truth = denoised(&eng, clean(), OFF);
    let moderate = psnr_db(&denoised(&eng, clean(), MODERATE), &truth);
    eprintln!("a clean picture denoised moderately stays at {moderate:.2} dB");
    assert!(moderate > 45.0, "{moderate}");
    let base_iso_rings = || noisy_picture_of(fine_rings, "nr-base-rings", size, BASE_ISO);
    let color_only = Strength {
        luminance: 0.0,
        color: MODERATE.color,
    };
    let before = psnr_db(&denoised(&eng, base_iso_rings(), OFF), &truth);
    let after = psnr_db(&denoised(&eng, base_iso_rings(), color_only), &truth);
    eprintln!("base-iso fine rings: {before:.2} dB, {after:.2} with color noise reduction");
    assert!(after > before - 0.05, "{after} of {before}");
}

#[test]
fn stack_denoising_after_exposure_cleans_as_well_as_before_it() {
    let eng = engine();
    let size = Size::new(256, 192);
    let brightened = |denoise_first: bool, strength: Strength| {
        let mut rec = add_photo(&eng, noisy_picture("nr-exposed", size, HIGH_ISO));
        if denoise_first {
            push_stack_denoise(&eng, &mut rec, strength);
        }
        push(&eng, &mut rec, "bitmvk.tone", |p| {
            set_field(p, "tone", "exposure", 1.0f32)
        });
        if !denoise_first {
            push_stack_denoise(&eng, &mut rec, strength);
        }
        rendered_at(&eng, &rec, RenderScale::SOURCE)
    };
    let truth = {
        let mut rec = add_photo(&eng, rgb_source("nr-exposed-truth", size, natural(size)));
        push(&eng, &mut rec, "bitmvk.tone", |p| {
            set_field(p, "tone", "exposure", 1.0f32)
        });
        rendered_at(&eng, &rec, RenderScale::SOURCE)
    };
    let noisy = psnr_db(&brightened(false, OFF), &truth);
    let before = psnr_db(&brightened(true, MODERATE), &truth);
    let after = psnr_db(&brightened(false, MODERATE), &truth);
    eprintln!("noisy {noisy:.2} dB, denoised before exposure {before:.2}, after {after:.2}");
    assert!(after > noisy + 1.5, "{after} of {noisy}");
    assert!(
        after > before - 0.5,
        "{after} after exposure, {before} before"
    );
}

#[test]
fn stack_denoising_inside_a_mask_cleans_only_the_masked_side() {
    let eng = engine();
    let size = Size::new(256, 192);
    let source = || noisy_picture("nr-masked", size, HIGH_ISO);
    let untouched = denoised(&eng, source(), OFF);
    let mut rec = add_photo(&eng, source());
    let right_half = everything_right_of(&eng, &mut rec, 0.5);
    let def = eng
        .registry()
        .tool(&ToolId::new(NOISE_REDUCTION))
        .unwrap()
        .clone();
    let mut inside = rec.instance(&def);
    {
        let mut p = inside.params_checked_on_drop(eng.registry());
        p.set("luminance", FULL.luminance);
        p.set("color", FULL.color);
    }
    push_inside_a_mask(&eng, &mut rec, right_half, vec![StackEntry::Tool(inside)]);
    let masked = rendered_at(&eng, &rec, RenderScale::SOURCE);
    let w = size.w as usize;
    let side = |pixels: &[[f32; 3]], right: bool| -> Vec<[f32; 3]> {
        pixels
            .iter()
            .enumerate()
            .filter(|(i, _)| {
                let x = i % w;
                if right { x > w / 2 + 8 } else { x < w / 2 - 8 }
            })
            .map(|(_, p)| *p)
            .collect()
    };
    assert_eq!(
        bits_differing(&side(&masked, false), &side(&untouched, false)),
        0,
        "the unmasked side is untouched"
    );
    let truth = side(
        &denoised(
            &eng,
            rgb_source("nr-masked-truth", size, natural(size)),
            OFF,
        ),
        true,
    );
    let (was, is) = (
        psnr_db(&side(&untouched, true), &truth),
        psnr_db(&side(&masked, true), &truth),
    );
    eprintln!("masked side: {was:.2} dB to {is:.2}");
    assert!(is > was + 1.5, "{is} of {was}");
}

#[test]
fn stack_denoising_keeps_the_light_of_flat_shadows_and_midtones() {
    let eng = engine();
    let size = Size::new(192, 192);
    for level in [0.01, 0.05, 0.3] {
        let texels = noisy_rgb(|_, _| [level; 3], size, HIGH_ISO);
        let source = rgba_texels_source(&format!("nr-flat-{level}"), size, texels);
        let noisy = denoised(&eng, source.clone(), OFF);
        let clean = denoised(&eng, source, FULL);
        for c in 0..3 {
            let kept = mean_of_channel(&clean, c) / mean_of_channel(&noisy, c);
            let quieter = deviation_of_channel(&clean, c) / deviation_of_channel(&noisy, c);
            eprintln!("level {level} channel {c} keeps {kept:.4}, deviation {quieter:.3}");
            assert!((0.97..1.03).contains(&kept), "{level} channel {c}: {kept}");
            assert!(quieter < 0.5, "{level} channel {c}: {quieter}");
        }
    }
}

#[test]
fn stack_denoising_tiles_bit_for_bit_like_the_whole_photo() {
    let size = Size::new(331, 277);
    renders_in_tiles_like_the_whole(
        |eng| denoised(eng, noisy_picture("nr-tiled-rgb", size, HIGH_ISO), FULL),
        "picture",
    );
    renders_in_tiles_like_the_whole(
        |eng| denoised(eng, noisy_raw("nr-tiled-raw", size, HIGH_ISO), FULL),
        "raw",
    );
}

#[test]
fn half_size_previews_are_as_quiet_as_a_shrunk_full_size_render() {
    let eng = engine();
    let size = Size::new(512, 512);
    let half = RenderScale::new(0.5);
    let texels = noisy_rgb(|_, _| [0.2; 3], size, HIGH_ISO);
    let source = rgba_texels_source("nr-half", size, texels);
    let preview = denoised_at(&eng, source.clone(), RawStage::Untouched, MODERATE, half);
    let shrunk = shrunk_by_two(&denoised(&eng, source, MODERATE), size);
    let ratio = deviation_of_channel(&preview, 1) / deviation_of_channel(&shrunk, 1);
    eprintln!("preview over shrunk export deviation {ratio:.3}");
    assert!((0.6..1.6).contains(&ratio), "{ratio}");
}

#[test]
fn zero_strength_returns_every_pixel_untouched_whatever_the_detail() {
    let eng = engine();
    let size = Size::new(96, 80);
    let source = noisy_picture("nr-identity", size, HIGH_ISO);
    let untouched = denoised(&eng, source.clone(), OFF);
    let mut rec = add_photo(&eng, source);
    push(&eng, &mut rec, NOISE_REDUCTION, |p| {
        p.set("detail", 90.0f32)
    });
    let rendered = rendered_at(&eng, &rec, RenderScale::SOURCE);
    assert_eq!(bits_differing(&rendered, &untouched), 0);
}

#[test]
fn each_denoiser_reaches_only_as_far_as_its_longest_chain_of_reads_from_the_photo() {
    for (tool, farthest_chain_px) in [(NOISE_REDUCTION, 38), (RAW_NOISE_REDUCTION, 10)] {
        let def = builtin_variant(tool);
        let reach = def
            .reach(
                prism_core::tool::Caller::Plan,
                &def.default_params(),
                &hook_ctx(1.0),
            )
            .unwrap();
        assert_eq!(
            reach,
            prism_core::tool::ReachPx {
                x: farthest_chain_px,
                y: farthest_chain_px
            },
            "{tool}"
        );
    }
}
