//! Memory behavior: byte-budgeted caches, source release, decode limits and the
//! low-memory export path.

mod common;
use common::*;
use prism_core::edit::SourceId;
use prism_core::engine::{EngineError, RenderRequest};
use prism_core::io::{IoError, MemorySource, PathSource, SidecarStore, SourceImage, SourcePixels};

fn tmp(name: &str) -> std::path::PathBuf {
    let d = std::env::temp_dir().join(format!("prism-res-{}-{name}", std::process::id()));
    std::fs::create_dir_all(&d).unwrap();
    d
}

/// A larger source so a tiled render produces well over the old 24-entry cache capacity.
fn big_record(eng: &prism_core::Engine, name: &str) -> prism_core::EditRecord {
    const BW: u32 = 256;
    const BH: u32 = 192;
    let data = (0..BH)
        .flat_map(|y| {
            (0..BW).map(move |x| {
                let v = 0.15 + 0.6 * (x as f32 / BW as f32) * (y as f32 / BH as f32);
                [v, v * 0.8, v * 0.6, 1.0]
            })
        })
        .collect();
    eng.add_source(SourceImage {
        id: SourceId(name.into()),
        content_hash: prism_core::util::hash_bytes(name.as_bytes()),
        size: prism_core::Size::new(BW, BH),
        primaries: prism_core::Primaries::REC709,
        pixels: SourcePixels::Rgb(data),
    })
    .unwrap()
}

#[test]
fn tiled_cache_survives_toggling_a_tool_back_and_forth() {
    let eng = engine();
    // 16 px tiles over 256×192 = 192 tiles, so a stack prefix per tile is far beyond
    // the old fixed 24-entry cache. Large RAW previews need the same headroom.
    eng.set_max_tile(20);
    let mut rec = big_record(&eng, "lru-tiles");
    push(&eng, &mut rec, "builtin.exposure", |p| {
        p.set("exposure", 0.3f32)
    });
    push(&eng, &mut rec, "builtin.tone", |p| {
        p.set("contrast", 10.0f32)
    });
    let last = push(&eng, &mut rec, "builtin.white_balance", |p| {
        p.set("temperature", 6500.0f32)
    });

    let (base, s1) = eng.render_pixels(&rec, RenderRequest::full(1.0)).unwrap();
    assert!(s1.tiles >= 12, "{s1:?}");
    let (_, s2) = eng.render_pixels(&rec, RenderRequest::full(1.0)).unwrap();
    assert_eq!((s2.dispatches, s2.cache_hits), (0, s1.tiles));

    rec.find_mut(last)
        .unwrap()
        .params
        .set("temperature", 7000.0f32);
    let (_, s3) = eng.render_pixels(&rec, RenderRequest::full(1.0)).unwrap();
    assert!(s3.dispatches > 0, "changed tool must recompute: {s3:?}");

    rec.find_mut(last)
        .unwrap()
        .params
        .set("temperature", 6500.0f32);
    let (back, s4) = eng.render_pixels(&rec, RenderRequest::full(1.0)).unwrap();
    assert_eq!(
        s4.dispatches, 0,
        "the original tiles should still be cached: {s4:?}"
    );
    assert_eq!(s4.cache_hits, s1.tiles, "{s4:?}");
    assert_eq!(back.data, base.data, "cached result is unchanged");
}

#[test]
fn removing_and_clearing_sources_frees_sources_and_caches() {
    let eng = engine();
    let a = pattern_record(&eng, "release-a");
    let b = flat_record(&eng, "release-b", 0.2);
    assert_eq!(eng.source_count(), 2);
    let _ = render(&eng, &a);
    let uploads_a = eng.upload_bytes();
    let _ = render(&eng, &b);
    let uploads_both = eng.upload_bytes();
    assert!(uploads_a > 0 && uploads_both > uploads_a);
    assert!(eng.cache_bytes() > 0);

    eng.remove_source("release-a");
    assert_eq!(eng.source_count(), 1);
    assert_eq!(eng.cache_bytes(), 0);
    assert!(
        eng.upload_bytes() < uploads_both,
        "release-a's source textures were freed"
    );
    assert!(matches!(
        eng.render_pixels(&a, RenderRequest::full(1.0)),
        Err(EngineError::UnknownSource(_))
    ));
    // The other photo still renders and repopulates the caches.
    let _ = render(&eng, &b);
    assert!(eng.cache_bytes() > 0);
    assert!(eng.upload_bytes() > 0);

    eng.clear_sources();
    assert_eq!(eng.source_count(), 0);
    assert_eq!(eng.cache_bytes(), 0);
    assert_eq!(eng.upload_bytes(), 0);
}

#[test]
fn megapixel_limit_rejects_before_full_decode() {
    let eng = engine();
    let dir = tmp("mp");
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
    assert_eq!((img.size.w, img.size.h), (w, h));

    // Already-decoded sources are checked too.
    let oversized = SourceImage {
        id: SourceId("too-big".into()),
        content_hash: 1,
        size: prism_core::Size::new(3000, 1000),
        primaries: prism_core::Primaries::REC709,
        pixels: SourcePixels::Rgb(Vec::new()),
    };
    assert!(matches!(
        eng.add_source(oversized),
        Err(EngineError::Io(IoError::TooLarge { .. }))
    ));
}

#[test]
fn low_memory_jpeg_export_is_valid_and_does_not_pollute_the_cache() {
    let eng = engine();
    let mut rec = pattern_record(&eng, "export-mem");
    push(&eng, &mut rec, "builtin.exposure", |p| {
        p.set("exposure", 0.3f32)
    });
    let _ = eng.render_pixels(&rec, RenderRequest::full(1.0)).unwrap();
    let cache_before = eng.cache_bytes();
    let upload_before = eng.upload_bytes();
    assert!(cache_before > 0 && upload_before > 0);

    let jpeg = eng.export_jpeg_bytes(&rec, 90).unwrap();
    let decoded = image::load_from_memory(&jpeg).unwrap();
    assert_eq!((decoded.width(), decoded.height()), (W, H));
    assert_eq!(
        eng.cache_bytes(),
        cache_before,
        "one-off export must not evict or add interactive results"
    );
    assert_eq!(eng.upload_bytes(), 0, "export clears source uploads");
    assert!(!eng.is_gpu_lost());

    // RGB8 matches the f32 render modulo quantization.
    let (size, rgb, _) = eng.render_rgb8(&rec, RenderRequest::full(1.0)).unwrap();
    assert_eq!((size.w, size.h), (W, H));
    let (px, _) = eng.render_pixels(&rec, RenderRequest::full(1.0)).unwrap();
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
    let dir = tmp("bytes");
    let path = dir.join("pattern.png");
    let bytes: Vec<u8> = pattern_u8().into_iter().flatten().collect();
    image::save_buffer(&path, &bytes, W, H, image::ExtendedColorType::Rgba8).unwrap();
    let file = std::fs::read(&path).unwrap();
    let src = MemorySource {
        id: SourceId("memory://pattern".into()),
        bytes: std::sync::Arc::from(file),
    };
    let (img, _) = eng.open(&src, &SidecarStore).unwrap();
    assert_eq!((img.size.w, img.size.h), (W, H));
}
