use crate::common;
use common::*;
use prism_core::EngineError;
use prism_core::RenderScale;
use prism_core::edit::SourceId;
use prism_core::engine::RenderRequest;
use prism_core::io::{IoError, MemorySource, PathSource, SidecarStore, SourceImage, SourcePixels};
use prism_core::render::{Encoded, Render, Rgb8};

fn big_record(eng: &prism_core::Engine, name: &str) -> Photo {
    const BW: u32 = 256;
    const BH: u32 = 192;
    let warm_ramp = |x: u32, y: u32| {
        let v = 0.15 + 0.6 * (x as f32 / BW as f32) * (y as f32 / BH as f32);
        [v, v * 0.8, v * 0.6]
    };
    add_photo(
        eng,
        rgb_source(name, prism_core::Size::new(BW, BH), warm_ramp),
    )
}

#[test]
fn tiled_cache_survives_toggling_a_tool_back_and_forth() {
    let eng = engine_whose_renders_repeat_bit_for_bit();
    eng.set_max_tile(20);
    let mut rec = big_record(&eng, "lru-tiles");
    push(&eng, &mut rec, "bitmvk.tone", |p| {
        set_field(p, "tone", "exposure", 0.3f32);
        set_field(p, "tone", "contrast", 10.0f32);
    });
    let last = push(&eng, &mut rec, "bitmvk.vignette", |p| {
        p.set("amount", -30.0f32)
    });

    let (base, s1) = eng
        .render(
            &rec,
            &Render::preview(
                RenderRequest::full(RenderScale::SOURCE),
                prism_core::render::NEVER_STALE,
            ),
            Encoded,
        )
        .unwrap();
    assert!(s1.tiles >= 12, "{s1:?}");
    let (_, s2) = eng
        .render(
            &rec,
            &Render::preview(
                RenderRequest::full(RenderScale::SOURCE),
                prism_core::render::NEVER_STALE,
            ),
            Encoded,
        )
        .unwrap();
    assert_eq!((s2.dispatches, s2.cache_hits), (0, s1.tiles));

    rec.edit(eng.registry(), |rec| {
        rec.find_mut(last)
            .unwrap()
            .params_checked_on_drop(eng.registry())
            .set("amount", -40.0f32)
    });
    let (_, s3) = eng
        .render(
            &rec,
            &Render::preview(
                RenderRequest::full(RenderScale::SOURCE),
                prism_core::render::NEVER_STALE,
            ),
            Encoded,
        )
        .unwrap();
    assert!(s3.dispatches > 0, "changed tool must recompute: {s3:?}");

    rec.edit(eng.registry(), |rec| {
        rec.find_mut(last)
            .unwrap()
            .params_checked_on_drop(eng.registry())
            .set("amount", -30.0f32)
    });
    let (back, s4) = eng
        .render(
            &rec,
            &Render::preview(
                RenderRequest::full(RenderScale::SOURCE),
                prism_core::render::NEVER_STALE,
            ),
            Encoded,
        )
        .unwrap();
    assert_eq!(
        s4.dispatches, 0,
        "the original tiles should still be cached: {s4:?}"
    );
    assert_eq!(s4.cache_hits, s1.tiles, "{s4:?}");
    assert_eq!(back.data, base.data, "cached result is unchanged");
}

#[test]
fn dropping_a_source_frees_only_its_caches() {
    let eng = engine();
    let Photo {
        handle: a_handle,
        rec: a,
    } = pattern_record(&eng, "release-a");
    let b = flat_record(&eng, "release-b", 0.2);
    assert_eq!(eng.source_count(), 2);
    let _ = render(&eng, &a);
    let uploads_a = eng.upload_bytes();
    let _ = render(&eng, &b);
    let uploads_both = eng.upload_bytes();
    assert!(uploads_a > 0 && uploads_both > uploads_a);
    let cached_both = eng.cache_bytes();
    assert!(cached_both > 0);

    drop(a_handle);
    assert_eq!(eng.source_count(), 1);
    assert!(
        eng.cache_bytes() > 0 && eng.cache_bytes() < cached_both,
        "release-a's results were freed and release-b's kept"
    );
    assert!(
        eng.upload_bytes() < uploads_both,
        "release-a's source textures were freed"
    );
    assert!(matches!(
        eng.render(
            &a,
            &Render::preview(
                RenderRequest::full(RenderScale::SOURCE),
                prism_core::render::NEVER_STALE
            ),
            Encoded
        ),
        Err(EngineError::UnknownSource(_))
    ));
    let (_, kept) = eng
        .render(
            &b,
            &Render::preview(
                RenderRequest::full(RenderScale::SOURCE),
                prism_core::render::NEVER_STALE,
            ),
            Encoded,
        )
        .unwrap();
    assert_eq!(
        kept.dispatches, 0,
        "release-b renders from its kept cache: {kept:?}"
    );
    assert!(eng.upload_bytes() > 0);

    drop(b);
    assert_eq!(eng.source_count(), 0);
    assert_eq!(
        eng.upload_bytes(),
        0,
        "release-b's source textures were freed with it"
    );
}

#[test]
fn opening_the_same_photo_twice_shares_it_and_dropping_one_handle_keeps_the_other() {
    let eng = engine_whose_renders_repeat_bit_for_bit();
    let image = || rgb_source("opened-twice", prism_core::Size::new(W, H), pattern_linear);
    let first = add_photo(&eng, image());
    let before = render(&eng, &first);
    let second = add_photo(&eng, image());
    assert_eq!(eng.source_count(), 1, "both handles name one open source");
    let (_, shared) = eng
        .render(
            &second,
            &Render::preview(
                RenderRequest::full(RenderScale::SOURCE),
                prism_core::render::NEVER_STALE,
            ),
            Encoded,
        )
        .unwrap();
    assert_eq!(
        shared.dispatches, 0,
        "the second handle renders from the first one's cache: {shared:?}"
    );
    drop(second);
    assert_eq!(eng.source_count(), 1);
    assert_eq!(
        render(&eng, &first).data,
        before.data,
        "the first handle still renders its photo"
    );
}

#[test]
fn reopening_an_id_with_new_content_replaces_it_and_the_old_handle_leaves_it_open() {
    let eng = engine_whose_renders_repeat_bit_for_bit();
    let old = add_photo(
        &eng,
        flat_source("changed-on-disk", prism_core::Size::new(W, H), [0.2; 3]),
    );
    let _ = render(&eng, &old);
    let new = add_photo(
        &eng,
        flat_source("changed-on-disk", prism_core::Size::new(W, H), [0.6; 3]),
    );
    drop(old);
    assert_eq!(eng.source_count(), 1, "the new content stays open");
    let shown = render(&eng, &new);
    let fresh = engine_whose_renders_repeat_bit_for_bit();
    let expected = render(
        &fresh,
        &add_photo(
            &fresh,
            flat_source("changed-on-disk", prism_core::Size::new(W, H), [0.6; 3]),
        ),
    );
    assert_eq!(
        shown.data, expected.data,
        "renders show the new content, not the old one's cache"
    );
}

#[test]
fn megapixel_limit_rejects_before_full_decode() {
    let eng = engine();
    let dir = temp_dir("mp");
    let path = dir.join("big.png");
    let (w, h) = (1200u32, 1000u32);
    let bytes = vec![128u8; (w * h * 4) as usize];
    image::save_buffer(&path, &bytes, w, h, image::ExtendedColorType::Rgba8).unwrap();

    eng.set_max_megapixels(1);
    let err = eng
        .open(&PathSource(path.clone()), &SidecarStore)
        .unwrap_err();
    match &err {
        EngineError::Io(IoError::TooLarge {
            width,
            height,
            max_megapixels,
        }) => {
            assert_eq!((*width, *height, *max_megapixels), (w, h, 1));
        }
        other => panic!("expected TooLarge, got {other:?}"),
    }
    assert!(err.to_string().contains("MP decode limit"), "{err}");
    assert_eq!(eng.source_count(), 0, "nothing was registered");

    eng.set_max_megapixels(2);
    let (img, _) = eng.open(&PathSource(path), &SidecarStore).unwrap();
    assert_eq!((img.image().size.w, img.image().size.h), (w, h));

    let oversized = SourceImage::new(
        SourceId("too-big".into()),
        1,
        prism_core::Size::new(3000, 1000),
        prism_core::Primaries::REC709,
        SourcePixels::Rgb(Vec::new()),
    );
    assert!(matches!(
        eng.add_source(oversized),
        Err(EngineError::Io(IoError::TooLarge { .. }))
    ));
}

#[test]
fn low_memory_jpeg_export_is_valid_and_does_not_pollute_the_cache() {
    let eng = engine();
    let mut rec = pattern_record(&eng, "export-mem");
    push(&eng, &mut rec, "bitmvk.tone", |p| {
        set_field(p, "tone", "exposure", 0.3f32)
    });
    let _ = eng
        .render(
            &rec,
            &Render::preview(
                RenderRequest::full(RenderScale::SOURCE),
                prism_core::render::NEVER_STALE,
            ),
            Encoded,
        )
        .unwrap();
    let cache_before = eng.cache_bytes();
    let upload_before = eng.upload_bytes();
    assert!(cache_before > 0 && upload_before > 0);

    let jpeg = export_bytes(&eng, &rec, prism_core::ExportFormat::Jpeg { quality: 90 });
    let decoded = image::load_from_memory(&jpeg).unwrap();
    assert_eq!((decoded.width(), decoded.height()), (W, H));
    assert_eq!(
        eng.cache_bytes(),
        cache_before,
        "one-off export must not evict or add interactive results"
    );
    assert_eq!(eng.upload_bytes(), 0, "export clears source uploads");
    assert!(!eng.is_gpu_lost());

    let ((size, rgb), _) = eng
        .render(
            &rec,
            &Render::final_render(RenderRequest::full(RenderScale::SOURCE)),
            Rgb8,
        )
        .unwrap();
    assert_eq!((size.w, size.h), (W, H));
    let (px, _) = eng
        .render(
            &rec,
            &Render::preview(
                RenderRequest::full(RenderScale::SOURCE),
                prism_core::render::NEVER_STALE,
            ),
            Encoded,
        )
        .unwrap();
    for (i, p) in px.data.iter().enumerate() {
        for c in 0..3 {
            let want = (p[c].clamp(0.0, 1.0) * 255.0).round() as u8;
            assert_eq!(rgb[i * 3 + c], want, "pixel {i} channel {c}");
        }
    }
}

#[test]
fn opening_from_memory_bytes_matches_path_decoding() {
    let eng = engine();
    let dir = temp_dir("bytes");
    let path = dir.join("pattern.png");
    let bytes: Vec<u8> = pattern_u8().into_iter().flatten().collect();
    image::save_buffer(&path, &bytes, W, H, image::ExtendedColorType::Rgba8).unwrap();
    let file = std::fs::read(&path).unwrap();
    let src = MemorySource {
        id: SourceId("memory://pattern".into()),
        bytes: std::sync::Arc::new(file),
    };
    let (img, _) = eng.open(&src, &SidecarStore).unwrap();
    assert_eq!((img.image().size.w, img.image().size.h), (W, H));
}

#[test]
fn renders_on_many_threads_stay_exact_while_sources_tool_data_and_caches_churn() {
    const RENDER_THREADS: usize = 4;
    const ROUNDS: usize = 6;
    const TIGHT_BUDGET: u64 = 1 << 20;
    const ROOMY_BUDGET: u64 = 1 << 30;
    let prism_core::engine::KeyedEngine {
        engine: eng,
        host_data: key,
    } = prism_core::engine::KeyedEngine::new(
        gpu_whose_driver_never_swaps_a_running_shader(),
        registry(),
    );
    eng.set_max_tile(64);
    let mut rec = big_record(&eng, "churn-kept");
    push(&eng, &mut rec, "bitmvk.tone", |p| {
        set_field(p, "tone", "exposure", 0.3f32);
    });
    push(&eng, &mut rec, "bitmvk.vignette", |p| {
        p.set("amount", -30.0f32)
    });
    let request = Render::final_render(RenderRequest::full(RenderScale::SOURCE));
    let (want, _) = eng.render(&rec, &request, Rgb8).unwrap();
    std::thread::scope(|threads| {
        for _ in 0..RENDER_THREADS {
            threads.spawn(|| {
                for round in 0..ROUNDS {
                    let (got, _) = eng.render(&rec, &request, Rgb8).unwrap();
                    assert!(
                        got == want,
                        "round {round} rendered other pixels than the quiet render"
                    );
                }
            });
        }
        threads.spawn(|| {
            for round in 0..ROUNDS {
                let other = big_record(&eng, "churn-dropped");
                eng.render(&other, &request, Rgb8).unwrap();
                drop(other);
                prism_tools::lensfun::set_lens_profiles(&eng, &key, Vec::new());
                eng.set_cache_budget(if round % 2 == 0 {
                    TIGHT_BUDGET
                } else {
                    ROOMY_BUDGET
                });
                eng.clear_caches();
            }
        });
    });
    assert_eq!(eng.source_count(), 1, "only the kept photo stays open");
}
