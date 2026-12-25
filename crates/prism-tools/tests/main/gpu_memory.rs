use crate::common;
use common::*;
use prism_core::RenderScale;
use prism_core::edit::{EditRecord, StackEntry};
use prism_core::gpu::ENCODER_RETAINS_AT_MOST;
use prism_core::params::{RangeVal, Stroke, StrokePoint};
use prism_core::render::{Cancel, Encoded, NEVER_STALE, Render, Working};
use prism_core::{Combine, Engine, ExportDepth, ExportSize, Pt, RenderRequest, Size};
use std::sync::atomic::{AtomicBool, Ordering};

const MIB: u64 = 1 << 20;
const CACHE_TOTAL: u64 = 16 * MIB;
const RGBA32F_BYTES: u64 = 16;
const SHARPENS_IN_A_LONG_STACK: usize = 12;
const TEXTURES_ONE_SHARPEN_PASS_BINDS: u64 = 4;

fn gradient(eng: &Engine, name: &str, size: Size) -> Photo {
    add_photo(eng, rgb_source(name, size, uv_ramp(size)))
}

fn small_cache_engine(max_tile: u32) -> Engine {
    let eng = engine();
    eng.set_cache_budget(CACHE_TOTAL);
    eng.set_max_tile(max_tile);
    eng
}

fn long_sharpen_stack(eng: &Engine, rec: &mut EditRecord) {
    for _ in 0..SHARPENS_IN_A_LONG_STACK {
        push(eng, rec, "bitmvk.sharpen", |p| {
            p.set("amount", 50.0f32);
            p.set("radius", 2.0f32);
        });
    }
}

fn tile_texture(side: u32) -> u64 {
    side as u64 * side as u64 * RGBA32F_BYTES
}

fn peak_while(eng: &Engine, render: impl FnOnce()) -> u64 {
    eng.restart_texture_peak();
    let before = eng.debug_stats().textures.live_bytes;
    render();
    eng.debug_stats().textures.peak_bytes - before
}

fn assert_within(peak: u64, largest_single_step: u64, what: &str) {
    let bound = CACHE_TOTAL + ENCODER_RETAINS_AT_MOST + largest_single_step;
    assert!(
        peak <= bound,
        "{what}: textures peaked at {} MiB, over the cache total + what one encoder may retain + one step ({} MiB)",
        peak / MIB,
        bound / MIB
    );
}

#[test]
fn a_proxy_build_over_many_develop_tiles_keeps_one_tiles_upload_alive() {
    const MAX_TILE: u32 = 512;
    let eng = small_cache_engine(MAX_TILE);
    let rec = gradient(&eng, "memory-proxy", Size::new(4096, 3072));
    let view = RenderRequest::full(RenderScale::new(0.05)).develop_at(RenderScale::new(0.1));
    let peak = peak_while(&eng, || {
        eng.render(
            &rec,
            &Render::preview(view, prism_core::render::NEVER_STALE),
            Encoded,
        )
        .unwrap();
    });
    assert!(
        eng.debug_stats().proxy_builds == 1,
        "the preview went through a proxy"
    );
    assert_within(peak, 2 * tile_texture(MAX_TILE), "a proxy build");
}

#[test]
fn a_many_tile_export_of_a_long_stack_releases_each_steps_textures() {
    const MAX_TILE: u32 = 1280;
    let eng = small_cache_engine(MAX_TILE);
    let mut rec = gradient(&eng, "memory-export", Size::new(2048, 1536));
    long_sharpen_stack(&eng, &mut rec);
    let peak = peak_while(&eng, || {
        eng.export_image(&rec, ExportDepth::Sixteen, ExportSize::Original, None)
            .unwrap();
    });
    assert!(
        eng.debug_stats().gpu.submits > 4,
        "the export ran over several tiles"
    );
    assert_within(
        peak,
        TEXTURES_ONE_SHARPEN_PASS_BINDS * tile_texture(MAX_TILE),
        "a tiled export",
    );
}

#[test]
fn a_long_stack_at_the_largest_tile_releases_each_steps_textures() {
    const MAX_TILE: u32 = 1024;
    let eng = small_cache_engine(MAX_TILE);
    let mut rec = gradient(&eng, "memory-stack", Size::new(MAX_TILE, MAX_TILE));
    long_sharpen_stack(&eng, &mut rec);
    let peak = peak_while(&eng, || {
        eng.render(
            &rec,
            &Render::final_render(RenderRequest::full(RenderScale::SOURCE)),
            Working,
        )
        .unwrap();
    });
    assert_within(
        peak,
        TEXTURES_ONE_SHARPEN_PASS_BINDS * tile_texture(MAX_TILE),
        "a long stack",
    );
}

fn tone_in_a_luminance_range(eng: &Engine, rec: &mut EditRecord, lo: f32, hi: f32) {
    let range = inst(eng, rec, "bitmvk.mask.luminance", |p| {
        let feather = 0.05;
        p.set("range", RangeVal { lo, hi, feather })
    });
    let tone = inst(eng, rec, "bitmvk.tone", |p| {
        set_field(p, "tone", "exposure", 0.5f32)
    });
    let layers = vec![layer(range, Combine::Add)];
    let masked = masked(rec, "range", layers, vec![StackEntry::Tool(tone)]);
    rec.edit(eng.registry(), |rec| {
        rec.push(prism_core::Place::Stack, StackEntry::Masked(masked))
    });
}

#[test]
fn released_textures_leave_the_card_before_many_more_are_released() {
    const MAX_TILE: u32 = 512;
    const PHOTO: Size = Size::new(2048, 1536);
    const SUBMITS_WHOSE_TEXTURES_MAY_STAY: u64 = 2;
    let whole_photo_texture = PHOTO.w as u64 * PHOTO.h as u64 * RGBA32F_BYTES;
    let eng = small_cache_engine(MAX_TILE);
    let mut rec = gradient(&eng, "memory-released", PHOTO);
    push(&eng, &mut rec, "bitmvk.noise_reduction", |p| {
        p.set("luminance", 40.0f32)
    });
    tone_in_a_luminance_range(&eng, &mut rec, 0.2, 0.5);
    tone_in_a_luminance_range(&eng, &mut rec, 0.4, 0.9);
    let view = RenderRequest::full(RenderScale::SOURCE);
    let preview = Render::preview(view, prism_core::render::NEVER_STALE);
    let shown = || drop(eng.render(&rec, &preview, Working).unwrap());
    let exported =
        || drop((eng.export_image(&rec, ExportDepth::Eight, ExportSize::Original, None)).unwrap());
    for (what, render) in [("a preview", &shown as &dyn Fn()), ("an export", &exported)] {
        eng.clear_caches();
        eng.gpu().wait().unwrap();
        eng.restart_texture_peak();
        render();
        let textures = eng.debug_stats().textures;
        let bound = textures.peak_bytes + SUBMITS_WHOSE_TEXTURES_MAY_STAY * whole_photo_texture;
        assert!(
            textures.peak_bytes_on_the_card <= bound,
            "{what}: {} MiB were on the card, though no more than {} MiB were ever in use",
            textures.peak_bytes_on_the_card / MIB,
            textures.peak_bytes / MIB
        );
    }
}

#[test]
fn a_long_dab_stroke_returns_its_chunks_as_it_goes() {
    const SIDE: u32 = 1024;
    const DAB_RADIUS: f32 = 0.3;
    const NEAR_CORNER: f32 = 0.2;
    const R32F_BYTES: u64 = 4;
    let bound_step = 2 * tile_texture(SIDE);
    let bound = CACHE_TOTAL + ENCODER_RETAINS_AT_MOST + bound_step;
    let chunk_side_at_least = ((NEAR_CORNER + DAB_RADIUS) * SIDE as f32) as u64;
    let chunk_bytes_at_least = chunk_side_at_least * chunk_side_at_least * R32F_BYTES;
    let dabs_far_apart = (2 * bound).div_ceil(chunk_bytes_at_least) as usize;
    let eng = small_cache_engine(SIDE);
    let mut rec = gradient(&eng, "memory-dabs", Size::new(SIDE, SIDE));
    let corners = [
        Pt::new(NEAR_CORNER, NEAR_CORNER),
        Pt::new(1.0 - NEAR_CORNER, 1.0 - NEAR_CORNER),
    ];
    assert!(
        corners[0].dist(corners[1]) > DAB_RADIUS,
        "each dab is its own chunk, so a stroke that kept its chunks would hold twice the bound"
    );
    let strokes: Vec<Stroke> = (0..dabs_far_apart)
        .map(|k| Stroke {
            points: vec![StrokePoint {
                at: corners[k % 2],
                pressure: 1.0,
            }],
            radius: DAB_RADIUS,
            hardness: 0.5,
            flow: 1.0,
            erase: false,
        })
        .collect();
    let brush = inst(&eng, &mut rec, "bitmvk.mask.brush", |p| {
        p.set("strokes", strokes)
    });
    let inside = inst(&eng, &mut rec, "bitmvk.tone", |p| {
        set_field(p, "tone", "exposure", 0.5f32)
    });
    let ms = masked(
        &mut rec,
        "dabs",
        vec![layer(brush, Combine::Add)],
        vec![StackEntry::Tool(inside)],
    );
    rec.edit(eng.registry(), |rec| {
        rec.push(prism_core::Place::Stack, StackEntry::Masked(ms))
    });
    let peak = peak_while(&eng, || {
        eng.render(
            &rec,
            &Render::final_render(RenderRequest::full(RenderScale::SOURCE)),
            Working,
        )
        .unwrap();
    });
    assert_within(peak, bound_step, "a long stroke");
}

#[test]
fn four_threads_of_tiled_final_renders_peak_like_one_render() {
    const MAX_TILE: u32 = 128;
    const THREADS: usize = 4;
    const SHARPENS: usize = 2;
    let record = |eng: &Engine, name: &str| {
        let mut rec = gradient(eng, name, Size::new(512, 384));
        for _ in 0..SHARPENS {
            push(eng, &mut rec, "bitmvk.sharpen", |p| {
                p.set("amount", 50.0f32)
            });
        }
        rec
    };
    let tiled_final_render = |eng: &Engine, rec: &EditRecord| {
        let (_, stats) = eng
            .render(
                rec,
                &Render::final_render(RenderRequest::full(RenderScale::SOURCE)),
                Working,
            )
            .unwrap();
        assert!(stats.tiles > 4, "the render is tiled: {stats:?}");
    };
    let alone = small_cache_engine(MAX_TILE);
    let rec = record(&alone, "memory-alone");
    let one = peak_while(&alone, || tiled_final_render(&alone, &rec));
    let together = small_cache_engine(MAX_TILE);
    let rec = record(&together, "memory-together");
    let four = peak_while(&together, || {
        std::thread::scope(|scope| {
            for _ in 0..THREADS {
                scope.spawn(|| tiled_final_render(&together, &rec));
            }
        });
    });
    let margin = TEXTURES_ONE_SHARPEN_PASS_BINDS * tile_texture(MAX_TILE);
    assert!(
        four <= one + margin,
        "four threads peaked at {} MiB, one render alone at {} MiB",
        four / MIB,
        one / MIB
    );
}

#[test]
fn an_interactive_render_between_a_background_renders_tiles_peaks_within_both_renders_peaks() {
    const MAX_TILE: u32 = 128;
    const SHARPENS: usize = 2;
    let record = |eng: &Engine, name: &str| {
        let mut rec = gradient(eng, name, Size::new(1024, 768));
        for _ in 0..SHARPENS {
            push(eng, &mut rec, "bitmvk.sharpen", |p| {
                p.set("amount", 50.0f32)
            });
        }
        rec
    };
    let background = |eng: &Engine, rec: &EditRecord, between_its_tiles: Cancel<'_>| {
        let (_, stats) = eng
            .render(
                rec,
                &Render::final_render(RenderRequest::full(RenderScale::SOURCE))
                    .cancel_when(between_its_tiles),
                Working,
            )
            .unwrap();
        assert!(stats.tiles > 4, "the background render is tiled: {stats:?}");
    };
    let interactive = |eng: &Engine, rec: &EditRecord| {
        let preview = Render::preview(RenderRequest::full(RenderScale::new(0.5)), NEVER_STALE);
        eng.render(rec, &preview, Working).unwrap();
    };
    let alone = small_cache_engine(MAX_TILE);
    let rec = record(&alone, "memory-background-alone");
    let background_alone = peak_while(&alone, || background(&alone, &rec, NEVER_STALE));
    let alone = small_cache_engine(MAX_TILE);
    let rec = record(&alone, "memory-interactive-alone");
    let interactive_alone = peak_while(&alone, || interactive(&alone, &rec));

    let both = &small_cache_engine(MAX_TILE);
    let rec = &record(both, "memory-interleaved");
    let background_done = &AtomicBool::new(false);
    let tiles_before = both.debug_stats().tiles_run;
    let mut finished_before_the_background = false;
    let peak = peak_while(both, || {
        std::thread::scope(|scope| {
            let (a_tile_ran, start_the_interactive) = std::sync::mpsc::channel();
            let asked = std::sync::Once::new();
            let let_the_interactive_in_after_the_first_tile = move || {
                if both.debug_stats().tiles_run > tiles_before {
                    asked.call_once(|| {
                        a_tile_ran.send(()).unwrap();
                        wait_until_an_interactive_render_waits(both);
                    });
                }
                false
            };
            scope.spawn(move || {
                background(both, rec, &let_the_interactive_in_after_the_first_tile);
                background_done.store(true, Ordering::SeqCst);
            });
            start_the_interactive.recv().unwrap();
            interactive(both, rec);
            finished_before_the_background = !background_done.load(Ordering::SeqCst);
        });
    });
    assert!(
        finished_before_the_background,
        "the interactive render ran between the background render's tiles"
    );
    assert!(
        peak <= background_alone + interactive_alone,
        "interleaved renders peaked at {} MiB; the background alone at {} MiB and the interactive alone at {} MiB",
        peak / MIB,
        background_alone / MIB,
        interactive_alone / MIB
    );
}
