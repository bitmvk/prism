use crate::common;
use common::*;
use prism_core::Issue;
use prism_core::RenderScale;
use prism_core::edit::{SourceId, StackEntry};
use prism_core::engine::ExportFormat;
use prism_core::io::{CatalogStore, EditStore, PathSource, SidecarStore};
use prism_core::param_path;
use prism_core::params::{ParamKind, ParamSpec, ParamValue};
use prism_core::render::{Display, Encoded, Render};
use prism_core::tool::Caller;
use prism_core::tool::*;
use prism_core::{
    BitDepth, ColorSpace, Combine, DeviceLimits, OutputTarget, Primaries, Pt, Rect, RegisterError,
    Registry, RenderRequest, Size, TransferFn, TransferTable,
};
use std::sync::Arc;

fn errors(issues: &[Issue]) -> usize {
    issues
        .iter()
        .filter(|i| matches!(i, Issue::Error { .. }))
        .count()
}

#[test]
fn validation_rules() {
    let eng = engine();
    let mut rec = pattern_record(&eng, "val");
    push(&eng, &mut rec, "bitmvk.mask.radial", |_| {});
    push_as_saved(&eng, &mut rec, "bitmvk.tone", |p| p.set("bogus", 1.0f32));
    assert_eq!(errors(&eng.validate(&rec)), 2, "{:?}", eng.validate(&rec));

    let mut rec = pattern_record(&eng, "val");
    let geom = inst(&eng, &mut rec, "bitmvk.geometry", |_| {});
    let src = inst(&eng, &mut rec, "bitmvk.mask.radial", |_| {});
    let ms = masked(
        &mut rec,
        "m",
        vec![layer(src, Combine::Add)],
        vec![StackEntry::Tool(geom)],
    );
    rec.edit(eng.registry(), |rec| {
        rec.push(prism_core::Place::Stack, StackEntry::Masked(ms))
    });
    assert_eq!(errors(&eng.validate(&rec)), 1);
    assert!(
        eng.render(
            &rec,
            &Render::preview(
                RenderRequest::full(RenderScale::SOURCE),
                prism_core::render::NEVER_STALE
            ),
            Encoded
        )
        .is_err()
    );

    let mut rec = pattern_record(&eng, "val");
    push(&eng, &mut rec, "bitmvk.vignette", |p| {
        p.set("amount", -20.0f32)
    });
    push(&eng, &mut rec, "bitmvk.geometry", |_| {});
    let issues = eng.validate(&rec);
    assert_eq!(errors(&issues), 0);
    assert!(
        issues.iter().any(|i| matches!(i, Issue::Advisory { .. })),
        "{issues:?}"
    );
    assert!(
        eng.render(
            &rec,
            &Render::preview(
                RenderRequest::full(RenderScale::SOURCE),
                prism_core::render::NEVER_STALE
            ),
            Encoded
        )
        .is_ok(),
        "advisories never block"
    );
}

#[test]
fn validation_ignores_tools_that_will_not_run() {
    let eng = engine();
    let mut rec = pattern_record(&eng, "val-skipped");
    push(&eng, &mut rec, "bitmvk.vignette", |p| {
        p.set("amount", -20.0f32)
    });
    let geometry = push(&eng, &mut rec, "bitmvk.geometry", |_| {});
    let source = rec.source().id.clone();
    eng.set_gpu_skips([(source.clone(), geometry)]);
    let issues = eng.validate(&rec);
    assert!(
        issues.is_empty(),
        "a skipped geometry is no sibling the vignette must follow: {issues:?}"
    );

    let bad = push_as_saved(&eng, &mut rec, "bitmvk.grain", |p| {
        p.set("no_such_param", 1.0f32)
    });
    assert_eq!(
        errors(&eng.validate(&rec)),
        1,
        "the unknown param is an error while grain runs"
    );
    eng.set_gpu_skips([(source.clone(), geometry), (source, bad)]);
    assert_eq!(
        errors(&eng.validate(&rec)),
        0,
        "a GPU-skipped tool is not validated"
    );
    assert!(
        eng.render(
            &rec,
            &Render::preview(
                RenderRequest::full(RenderScale::SOURCE),
                prism_core::render::NEVER_STALE
            ),
            Encoded
        )
        .is_ok(),
        "nor does it block the render"
    );
}

#[test]
fn insert_index_follows_placement() {
    let eng = engine();
    let mut rec = pattern_record(&eng, "ins");
    push(&eng, &mut rec, "bitmvk.tone", |_| {});
    push(&eng, &mut rec, "bitmvk.sharpen", |_| {});
    let at =
        |rec: &prism_core::EditRecord, t: &str| eng.insert_index(rec, &prism_core::ToolId::new(t));
    assert_eq!(at(&rec, "bitmvk.tone"), 1);
    assert_eq!(at(&rec, "bitmvk.tone_curve"), 1);
    assert_eq!(at(&rec, "bitmvk.geometry"), 2);

    let mut rec = pattern_record(&eng, "ins-adv");
    push(&eng, &mut rec, "bitmvk.geometry", |_| {});
    assert_eq!(at(&rec, "bitmvk.vignette"), 1);

    let mut rec = pattern_record(&eng, "ins-adv2");
    push(&eng, &mut rec, "bitmvk.tone", |_| {});
    push(&eng, &mut rec, "bitmvk.vignette", |_| {});
    assert_eq!(at(&rec, "bitmvk.geometry"), 1);
}

fn mosaic_record(eng: &prism_core::Engine, name: &str, f: impl Fn(u32, u32) -> f32) -> Photo {
    add_photo(
        eng,
        mosaic_source(name, Size::new(W, H), prism_core::io::Cfa::bayer("RGGB"), f),
    )
}

#[test]
fn raw_mosaic_demosaics_and_runs_mosaic_tools() {
    let eng = engine();
    let rec = mosaic_record(&eng, "raw-gray", |_, _| 0.18);
    assert!(rec.raw().is_some());
    let s = sample_encoded(&eng, &rec, Pt::new(0.5, 0.3)).unwrap();
    let want = (srgb_encode(0.18) * 255.0).round() / 255.0;
    for c in 0..3 {
        assert!((s[c] - want).abs() <= 1.0 / 255.0 + 1e-6, "{s:?} vs {want}");
    }
    let mut rec = mosaic_record(&eng, "raw-white", |_, _| 1.0);
    let def = eng
        .registry()
        .tool(&prism_core::ToolId::new("bitmvk.raw.highlight_clip"))
        .unwrap()
        .clone();
    let mut clip = rec.instance(&def);
    clip.params_checked_on_drop(eng.registry())
        .set("threshold", 0.5f32);
    rec.edit(eng.registry(), |rec| {
        rec.raw_mut().unwrap().tools.push(clip)
    });
    let s = sample_encoded(&eng, &rec, Pt::new(0.5, 0.3)).unwrap();
    assert!(
        (s[0] - (srgb_encode(0.5) * 255.0).round() / 255.0).abs() < 1.5 / 255.0,
        "{s:?}"
    );

    let ex = rec.instance(
        eng.registry()
            .tool(&prism_core::ToolId::new("bitmvk.tone"))
            .unwrap(),
    );
    rec.edit(eng.registry(), |rec| rec.raw_mut().unwrap().tools.push(ex));
    assert_eq!(errors(&eng.validate(&rec)), 1);
}

#[test]
fn raw_block_instances_have_a_source_frame_context() {
    let mut def = common::builtin_variant("bitmvk.raw.highlight_clip");
    def.id = prism_core::ToolId::new("test.raw.highlight_clip");
    let seen: Arc<std::sync::Mutex<Option<Ctx>>> = Arc::new(std::sync::Mutex::default());
    let seen_cb = seen.clone();
    def.callbacks
        .set_on_change(Arc::new(move |_, _, ctx, _path, _was| {
            *seen_cb.lock().unwrap() = Some(ctx.clone());
            Ok(prism_core::params::ParamWrites::new())
        }));
    let mut reg = Registry::new(DeviceLimits::MOBILE);
    reg.install(&prism_tools::Builtins).unwrap();
    reg.add_tool(def.clone()).unwrap();
    let eng = prism_core::engine::KeyedEngine::new(gpu(), reg).engine;

    let mut rec = mosaic_record(&eng, "raw-ctx", |_, _| 0.18);
    let demosaic = rec.raw().unwrap().demosaic.id();
    let ctx = eng.tool_ctx(Caller::Plan, &rec, demosaic).unwrap();
    assert_eq!(ctx.source_size, Size::new(W, H));
    assert!((ctx.frame.width() / ctx.frame.height() - W as f32 / H as f32).abs() < 1e-5);

    let mut clip = rec.instance(&def);
    clip.params_checked_on_drop(eng.registry())
        .set("threshold", 0.8f32);
    let clip_id = clip.id();
    rec.edit(eng.registry(), |rec| {
        rec.raw_mut().unwrap().tools.push(clip)
    });
    let ctx = eng.tool_ctx(Caller::Plan, &rec, clip_id).unwrap();
    assert_eq!(
        ctx.frame,
        eng.tool_ctx(Caller::Plan, &rec, demosaic).unwrap().frame
    );

    eng.set_param(
        Caller::Plan,
        &mut rec,
        clip_id,
        param_path!("threshold"),
        ParamValue::Float(0.7),
    )
    .unwrap();
    assert_eq!(
        rec.find(clip_id)
            .unwrap()
            .params()
            .at_as::<f32>(param_path!("threshold")),
        Some(0.7)
    );
    let seen = seen
        .lock()
        .unwrap()
        .clone()
        .expect("raw tool on_change saw its ctx");
    assert_eq!(seen.source_size, Size::new(W, H));
    assert_eq!(seen.frame, ctx.frame);
}

fn srgb_encode(l: f32) -> f32 {
    if l <= 0.0031308 {
        l * 12.92
    } else {
        1.055 * l.powf(1.0 / 2.4) - 0.055
    }
}

#[test]
fn export_matches_screen_and_embeds_icc() {
    let eng = engine();
    let mut rec = pattern_record(&eng, "export");
    push(&eng, &mut rec, "bitmvk.tone", |p| {
        set_field(p, "tone", "exposure", 0.3f32)
    });
    push(&eng, &mut rec, "bitmvk.vignette", |p| {
        p.set("amount", -40.0f32)
    });
    let dir = temp_dir("export");
    let png = dir.join("out.png");
    export_file(&eng, &rec, &png, ExportFormat::Png8);

    use image::ImageDecoder;
    let mut dec = image::codecs::png::PngDecoder::new(std::io::BufReader::new(
        std::fs::File::open(&png).unwrap(),
    ))
    .unwrap();
    let icc = dec.icc_profile().unwrap().expect("ICC profile embedded");
    let cs = ColorSpace::from_icc(&icc).unwrap();
    assert_eq!(cs.transfer, TransferFn::Srgb);
    assert!(
        (cs.primaries.r().x - 0.64).abs() < 1e-3 && (cs.primaries.white().x - 0.3127).abs() < 1e-3,
        "{cs:?}"
    );
    let file = image::DynamicImage::from_decoder(dec).unwrap().to_rgba8();

    let (tex, _) = eng
        .render(
            &rec,
            &Render::preview(
                RenderRequest::full(RenderScale::SOURCE),
                prism_core::render::NEVER_STALE,
            ),
            Display,
        )
        .unwrap();
    let screen = prism_core::gpu::read_texture(eng.gpu(), &tex).unwrap();
    for (i, (s, f)) in screen.iter().zip(file.pixels()).enumerate() {
        let s8 = s.map(|v| (v * 255.0).round() as u8);
        assert_eq!(s8, f.0, "pixel {i}: screen and file differ");
    }

    export_file(&eng, &rec, &dir.join("out16.png"), ExportFormat::Png16);
    let p16 = image::open(dir.join("out16.png")).unwrap().to_rgba16();
    for (wide, narrow) in p16.pixels().zip(file.pixels()) {
        for c in 0..3 {
            let rounded = (wide.0[c] as f32 / 257.0).round() as i32;
            assert!(
                (rounded - narrow.0[c] as i32).abs() <= 1,
                "{wide:?} vs {narrow:?}"
            );
        }
    }
    assert!(
        p16.pixels().any(|p| p.0[..3].iter().any(|v| v % 257 != 0)),
        "a 16-bit export holds 16-bit data, not 8-bit codes widened by 257"
    );
    export_file(
        &eng,
        &rec,
        &dir.join("out.jpg"),
        ExportFormat::Jpeg { quality: 90 },
    );
    assert_eq!(image::open(dir.join("out.jpg")).unwrap().width(), W);
}

#[test]
fn export_image_sizes_to_the_long_edge_without_upscaling() {
    use prism_core::{ExportEncoder, ExportFormat, ExportPixels, ExportSize};
    let eng = engine();
    let rec = pattern_record(&eng, "export-size");
    let half = eng
        .export_image(
            &rec,
            ExportEncoder::Format(ExportFormat::Png8),
            ExportSize::LongEdge(32),
            None,
        )
        .unwrap();
    assert_eq!(half.size, prism_core::Size::new(32, 24));
    assert!(matches!(half.pixels, ExportPixels::Rgb8(ref p) if p.len() == 32 * 24 * 3));
    let big = eng
        .export_image(
            &rec,
            ExportEncoder::Format(ExportFormat::Png16),
            ExportSize::LongEdge(4096),
            None,
        )
        .unwrap();
    assert_eq!(big.size, prism_core::Size::new(W, H));
    assert!(matches!(big.pixels, ExportPixels::Rgb16(_)));

    let dir = temp_dir("export-formats");
    for (name, fmt) in [
        ("out.webp", ExportFormat::WebP { quality: None }),
        ("out.tif", ExportFormat::Tiff16),
        (
            "out.jxl",
            ExportFormat::Jxl {
                quality: Some(90),
                sixteen_bit: false,
            },
        ),
        (
            "out.avif",
            ExportFormat::Avif {
                quality: 80,
                ten_bit: true,
            },
        ),
    ] {
        export_file(&eng, &rec, &dir.join(name), fmt);
        assert!(
            std::fs::metadata(dir.join(name)).unwrap().len() > 0,
            "{name}"
        );
    }
    assert_eq!(image::open(dir.join("out.tif")).unwrap().width(), W);
}

#[test]
fn cache_resumes_from_the_deepest_unchanged_entry() {
    let eng = engine();
    let mut rec = pattern_record(&eng, "cache");
    push(&eng, &mut rec, "bitmvk.tone", |p| {
        set_field(p, "tone", "exposure", 0.5f32)
    });
    push(&eng, &mut rec, "bitmvk.sharpen", |p| {
        p.set("amount", 50.0f32)
    });
    let last = push(&eng, &mut rec, "bitmvk.vignette", |p| {
        p.set("amount", -30.0f32)
    });
    let (_, s1) = eng
        .render(
            &rec,
            &Render::preview(
                RenderRequest::full(RenderScale::SOURCE),
                prism_core::render::NEVER_STALE,
            ),
            Encoded,
        )
        .unwrap();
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
    assert_eq!(s2.cache_hits, 1);
    assert_eq!(s2.dispatches, 0, "fully cached (first: {s1:?})");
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
    assert_eq!(
        (s3.cache_hits, s3.dispatches),
        (1, 1),
        "only the changed tool reruns"
    );
}

#[test]
fn probe_roi_and_scale() {
    let eng = engine();
    let rec = pattern_record(&eng, "probe");
    let full = render(&eng, &rec);
    assert_eq!(full.data.len() as u32, W * H);
    assert!(
        full.data.iter().all(|p| (p[2] * 255.0).round() == 128.0),
        "blue channel is constant 128"
    );

    let roi = Rect::new(Pt::new(0.25, 0.125), Pt::new(0.5, 0.375));
    let (part, _) = eng
        .render(
            &rec,
            &Render::preview(
                RenderRequest::full(RenderScale::SOURCE)
                    .region(eng.region_of(&rec, roi, RenderScale::SOURCE).unwrap()),
                prism_core::render::NEVER_STALE,
            ),
            Encoded,
        )
        .unwrap();
    assert_eq!((part.size.w, part.size.h), (16, 16));
    assert_eq!(px(&part, 0, 0), px(&full, 16, 8));
    assert_eq!(px(&part, 15, 15), px(&full, 31, 23));

    let (half, _) = eng
        .render(
            &rec,
            &Render::preview(
                RenderRequest::full(RenderScale::new(0.5)),
                prism_core::render::NEVER_STALE,
            ),
            Encoded,
        )
        .unwrap();
    assert_eq!((half.size.w, half.size.h), (32, 24));

    let s = sample_encoded(&eng, &rec, Pt::new(10.0 / 64.0, 5.0 / 64.0)).unwrap();
    assert_eq!(s, px(&full, 10, 5));
}

#[test]
fn a_stale_render_is_abandoned_between_stack_entries() {
    use std::sync::atomic::{AtomicU32, Ordering};
    let eng = engine();
    let mut rec = pattern_record(&eng, "abandon");
    push(&eng, &mut rec, "bitmvk.tone", |p| {
        set_field(p, "tone", "exposure", 1.0f32)
    });
    push(&eng, &mut rec, "bitmvk.geometry", |p| {
        set_field(
            p,
            "crop",
            "rotate90",
            prism_core::params::OptionKey::new("90"),
        )
    });
    let err = eng
        .render(
            &rec,
            &Render::preview(RenderRequest::full(RenderScale::SOURCE), &|| true),
            Display,
        )
        .unwrap_err();
    assert!(matches!(err, prism_core::EngineError::Abandoned), "{err}");
    let asked = AtomicU32::new(0);
    let fresh = || {
        asked.fetch_add(1, Ordering::SeqCst);
        false
    };
    assert!(
        eng.render(
            &rec,
            &Render::preview(RenderRequest::full(RenderScale::SOURCE), &fresh),
            Display
        )
        .is_ok()
    );
    assert!(asked.load(Ordering::SeqCst) >= 2, "asked before each entry");
}

#[test]
fn a_render_superseded_while_it_waits_for_the_turn_is_abandoned_before_any_work() {
    use std::sync::atomic::{AtomicBool, Ordering};
    const WAIT_LIMIT: std::time::Duration = std::time::Duration::from_secs(20);
    let eng = engine();
    let rec = pattern_record(&eng, "superseded-waiting");
    let superseded = AtomicBool::new(false);
    let stale = || superseded.load(Ordering::SeqCst);
    let held = eng.hold_renders();
    let result = std::thread::scope(|scope| {
        let waiting = scope.spawn(|| {
            eng.render(
                &rec,
                &Render::preview(RenderRequest::full(RenderScale::SOURCE), &stale),
                Display,
            )
            .map(drop)
        });
        let since = std::time::Instant::now();
        while eng.interactive_renders_waiting() == 0 {
            assert!(
                since.elapsed() < WAIT_LIMIT,
                "the render never asked for the turn"
            );
            std::thread::yield_now();
        }
        superseded.store(true, Ordering::SeqCst);
        drop(held);
        waiting.join().unwrap()
    });
    assert!(
        matches!(result, Err(prism_core::EngineError::Abandoned)),
        "{result:?}"
    );
    assert_eq!(eng.upload_bytes(), 0, "the source was never uploaded");
}

#[test]
fn output_map_lines_up_two_records_through_their_geometry() {
    let eng = engine();
    let close = |a: [f32; 2], b: [f32; 2]| (a[0] - b[0]).abs() < 1e-4 && (a[1] - b[1]).abs() < 1e-4;
    let mut plain = pattern_record(&eng, "output-map");
    let geom = push(&eng, &mut plain, "bitmvk.geometry", |_| {});

    let mut toned = plain.clone();
    push(&eng, &mut toned, "bitmvk.tone", |_| {});
    let map = eng
        .output_map(Caller::Plan, &plain, &toned)
        .unwrap()
        .unwrap();
    assert!(map.is_identity());
    assert!((map.to_aspect() - W as f32 / H as f32).abs() < 1e-5);

    let mut rotated = plain.clone();
    rotated.edit(eng.registry(), |rotated| {
        set_field(
            &mut rotated
                .find_mut(geom)
                .unwrap()
                .params_checked_on_drop(eng.registry()),
            "crop",
            "rotate90",
            prism_core::params::OptionKey::new("90"),
        )
    });
    let map = eng
        .output_map(Caller::Plan, &plain, &rotated)
        .unwrap()
        .unwrap();
    assert!(!map.is_identity());
    assert!((map.to_aspect() - H as f32 / W as f32).abs() < 1e-5);
    let from = map.to_from(Caller::Plan, [0.25, 0.1]).unwrap();
    assert!(close(from, [0.1, 0.75]), "{from:?}");

    let mut cropped = plain.clone();
    cropped.edit(eng.registry(), |cropped| {
        let p = &mut cropped
            .find_mut(geom)
            .unwrap()
            .params_checked_on_drop(eng.registry());
        set_field(
            p,
            "crop",
            "aspect",
            prism_core::params::OptionKey::new("free"),
        );
        set_field(
            p,
            "crop",
            "rect",
            Rect::new(Pt::new(0.25, 0.125), Pt::new(0.75, 0.625)),
        );
    });
    let map = eng
        .output_map(Caller::Plan, &plain, &cropped)
        .unwrap()
        .unwrap();
    assert!(close(
        map.to_from(Caller::Plan, [0.0, 0.0]).unwrap(),
        [0.25, 0.125 / 0.75]
    ));
    assert!(close(
        map.to_from(Caller::Plan, [1.0, 1.0]).unwrap(),
        [0.75, 0.625 / 0.75]
    ));
    let map = eng
        .output_map(Caller::Plan, &cropped, &plain)
        .unwrap()
        .unwrap();
    assert!(close(
        map.to_from(Caller::Plan, [0.25, 0.125 / 0.75]).unwrap(),
        [0.0, 0.0]
    ));
    assert!(close(
        map.to_from(Caller::Plan, [0.0, 0.0]).unwrap(),
        [-0.5, -0.25]
    ));

    let other = pattern_record(&eng, "output-map-other");
    assert!(
        eng.output_map(Caller::Plan, &plain, &other)
            .unwrap()
            .is_none()
    );
}

#[test]
fn handles_map_through_geometry_above_and_back() {
    let eng = engine();
    let mut rec = pattern_record(&eng, "handles");
    let src = inst(&eng, &mut rec, "bitmvk.mask.linear", |p| {
        p.set("start", Pt::new(0.4, 0.3));
        p.set("end", Pt::new(0.6, 0.3));
    });
    let src_id = src.id();
    let exp = inst(&eng, &mut rec, "bitmvk.tone", |_| {});
    let ms = masked(
        &mut rec,
        "m",
        vec![layer(src, Combine::Add)],
        vec![StackEntry::Tool(exp)],
    );
    rec.edit(eng.registry(), |rec| {
        rec.push(prism_core::Place::Stack, StackEntry::Masked(ms))
    });
    push(&eng, &mut rec, "bitmvk.geometry", |p| {
        set_field(
            p,
            "crop",
            "aspect",
            prism_core::params::OptionKey::new("free"),
        );
        set_field(
            p,
            "crop",
            "rect",
            Rect::new(Pt::new(0.25, 0.125), Pt::new(0.75, 0.625)),
        );
    });
    push(&eng, &mut rec, "bitmvk.geometry", |p| {
        set_field(
            p,
            "crop",
            "rotate90",
            prism_core::params::OptionKey::new("90"),
        );
    });

    let hs = eng.handles(Caller::Plan, &rec, src_id).unwrap();
    let start = hs.iter().find(|h| h.id == "start").unwrap().at;
    assert!(
        (start.x - 0.325).abs() < 1e-4 && (start.y - 0.15).abs() < 1e-4,
        "after crop the start is at (0.15, 0.175) in a 0.5×0.5 frame; rotating 90° clockwise \
         sends (x, y) to (0.5 - y, x) = (0.325, 0.15): {start:?}"
    );
    let back = eng
        .screen_to_tool(Caller::Plan, &rec, src_id, start)
        .unwrap();
    assert!(
        (back.x - 0.4).abs() < 1e-4 && (back.y - 0.3).abs() < 1e-4,
        "{back:?}"
    );

    let geom_id = rec.stack()[1].id();
    let def = eng
        .registry()
        .tool(&prism_core::ToolId::new("bitmvk.geometry"))
        .unwrap()
        .clone();
    let ctx = eng.tool_ctx(Caller::Plan, &rec, geom_id).unwrap();
    rec.edit(eng.registry(), |rec| {
        value(
            def.drag(
                Caller::Plan,
                &mut rec
                    .find_mut(geom_id)
                    .unwrap()
                    .params_checked_on_drop(eng.registry()),
                &ctx,
                "br",
                Pt::new(0.5, 0.5),
            ),
        )
    });
    assert_eq!(
        eng.render_size(Caller::Plan, &rec, RenderRequest::full(RenderScale::SOURCE))
            .unwrap(),
        Size::new(24, 16)
    );
}

fn bake_tool() -> ToolDef {
    ToolDef {
        tool: prism_core::tool::Tool {
            id: prism_core::ToolId::new("test.bake_mask"),
            version: 1,
            name: "Baked".into(),
            icon: Icon::Raster(vec![0x89, b'P', b'N', b'G']),
            input: InputKind::Rgb,
            output: ToolOutput::Mask,
            placement: Placement::Middle,
            category: None,
            gesture: true,
            advisories: vec![],
            identity: prism_core::tool::Identity::Never,
            option_icons: Default::default(),
            icon_from: None,
            loop_budget: prism_core::wgsl::budget::DEFAULT_LOOP_BUDGET,
            luau: None,
            bake: None,
            pick: None,
            params: vec![ParamSpec {
                key: "bits".into(),
                label: "Bits".into(),
                kind: ParamKind::Blob,
                hidden: false,
                gesture: true,
            }]
            .into(),
            kind: ToolKind::Pixel {
                wgsl: "fn apply(px: vec4f, ctx: PixelCtx, p: Params) -> f32 {\n\
                       if (p.bits == 0u) { return 0.0; }\n\
                       return blob_bits_sample(ctx.pos, ctx.frame).r;\n}"
                    .into(),
            },
        },
        callbacks: {
            let mut callbacks = Callbacks::default();
            callbacks.set_bake(Arc::new(|cx: BakeCtx| {
                Box::pin(async move {
                    let data = cx
                        .input
                        .data
                        .iter()
                        .map(|p| if p[0] > 0.5 { 1.0 } else { 0.0 })
                        .collect::<Vec<f32>>()
                        .into();
                    prism_core::tool::Recorded::reading_everything(Ok(vec![(
                        "bits".to_string(),
                        Blob {
                            width: cx.input.size.w,
                            height: cx.input.size.h,
                            channels: 1,
                            data,
                        },
                    )]))
                })
            }));
            callbacks
        },
    }
}

#[test]
fn bake_freezes_until_recomputed_and_freeze_mask_keeps_the_result() {
    let mut reg = registry();
    reg.add_tool(bake_tool()).unwrap();
    let eng = prism_core::engine::KeyedEngine::new(gpu(), reg).engine;
    let mut rec = pattern_record(&eng, "bake");
    let base = render(&eng, &rec);
    let src = inst(&eng, &mut rec, "test.bake_mask", |_| {});
    let src_id = src.id();
    let exp = inst(&eng, &mut rec, "bitmvk.tone", |p| {
        set_field(p, "tone", "exposure", -2.0f32)
    });
    let ms = masked(
        &mut rec,
        "baked",
        vec![layer(src, Combine::Add)],
        vec![StackEntry::Tool(exp)],
    );
    let ms_id = ms.id();
    rec.edit(eng.registry(), |rec| {
        rec.push(prism_core::Place::Stack, StackEntry::Masked(ms))
    });
    assert_eq!(
        max_diff(&render(&eng, &rec), &base),
        0.0,
        "not baked yet: empty mask"
    );
    eng.rebake(&mut rec, src_id).unwrap();
    assert_eq!(rec.blobs().len(), 1);
    let baked = render(&eng, &rec);
    assert!(
        px(&baked, 63, 10)[0] < px(&base, 63, 10)[0] - 0.1,
        "bright red side selected"
    );
    assert_eq!(
        px(&baked, 2, 10),
        px(&base, 2, 10),
        "dark side not selected"
    );

    eng.freeze_mask(&mut rec, ms_id).unwrap();
    let StackEntry::Masked(ms) = &rec.stack()[0] else {
        panic!()
    };
    assert_eq!(
        ms.mask.layers[0].source.tool().0,
        prism_core::registry::BITMAP_MASK
    );
    assert!(max_diff(&render(&eng, &rec), &baked) <= 1.0 / 255.0 + 1e-6);
}

#[test]
fn bake_size_renders_the_input_at_the_asked_size() {
    let seen = Arc::new(std::sync::Mutex::new(None));
    let mut def = bake_tool();
    def.callbacks
        .set_bake_size(Arc::new(|_: &prism_core::Params, _: &Ctx| {
            Ok(prism_core::tool::Recorded::reading_everything(W / 2))
        }));
    let inner = def.callbacks.bake().unwrap().clone();
    let log = seen.clone();
    def.callbacks.set_bake(Arc::new(move |cx: BakeCtx| {
        *log.lock().unwrap() = Some(cx.input.size);
        inner(cx)
    }));
    let mut reg = registry();
    reg.add_tool(def).unwrap();
    let eng = prism_core::engine::KeyedEngine::new(gpu(), reg).engine;
    let mut rec = pattern_record(&eng, "bake-size");
    let src = inst(&eng, &mut rec, "test.bake_mask", |_| {});
    let src_id = src.id();
    let base = render(&eng, &rec);
    let exp = inst(&eng, &mut rec, "bitmvk.tone", |p| {
        set_field(p, "tone", "exposure", -2.0f32)
    });
    let ms = masked(
        &mut rec,
        "baked",
        vec![layer(src, Combine::Add)],
        vec![StackEntry::Tool(exp)],
    );
    rec.edit(eng.registry(), |rec| {
        rec.push(prism_core::Place::Stack, StackEntry::Masked(ms))
    });
    eng.rebake(&mut rec, src_id).unwrap();
    assert_eq!(*seen.lock().unwrap(), Some(Size::new(W / 2, H / 2)));
    let baked = render(&eng, &rec);
    assert!(
        px(&baked, 63, 10)[0] < px(&base, 63, 10)[0] - 0.1,
        "bright red side selected"
    );
    assert_eq!(
        px(&baked, 2, 10),
        px(&base, 2, 10),
        "dark side not selected"
    );
}

#[test]
fn mask_modifier_feathers_edges() {
    let eng = engine();
    let mut rec = flat_record(&eng, "feather", 0.18);
    let src = inst(&eng, &mut rec, "bitmvk.mask.radial", |p| {
        p.set("center", Pt::new(0.5, 0.375));
        p.set("feather", 0.0f32);
    });
    let exp = inst(&eng, &mut rec, "bitmvk.tone", |_| {});
    let ms = masked(
        &mut rec,
        "hard",
        vec![layer(src, Combine::Add)],
        vec![StackEntry::Tool(exp)],
    );
    let ms_id = ms.id();
    rec.edit(eng.registry(), |rec| {
        rec.push(prism_core::Place::Stack, StackEntry::Masked(ms))
    });
    let soft_count = |rec: &mut prism_core::EditRecord| {
        let mut r = rec.clone();
        eng.freeze_mask(&mut r, ms_id).unwrap();
        let frozen = &r.blobs().iter().next().unwrap().1.data;
        (0..frozen.len())
            .map(|i| frozen.get(i))
            .filter(|v| *v > 0.05 && *v < 0.95)
            .count()
    };
    let hard = soft_count(&mut rec);
    let feather = inst(&eng, &mut rec, "bitmvk.mask.feather", |p| {
        p.set("radius", 6.0f32)
    });
    rec.edit(eng.registry(), |rec| {
        let first = rec.stack()[0].id();
        rec.find_mask_stack_mut(first)
            .unwrap()
            .mask
            .modifiers
            .push(feather)
    });
    let soft = soft_count(&mut rec);
    assert!(soft > hard * 3, "hard edge {hard} px, feathered {soft} px");
}

#[test]
fn migrate_upgrades_old_params() {
    let mut reg = registry();
    let mut def = bake_tool();
    def.id = prism_core::ToolId::new("test.renamed");
    def.version = 2;
    let mut specs = def.params.clone().into_specs();
    specs.push(ParamSpec {
        key: "strength".into(),
        label: "Strength".into(),
        kind: ParamKind::Float {
            default: 0.0,
            min: 0.0,
            max: 1.0,
            unit: prism_core::params::ParamUnit::Plain,
        },
        hidden: false,
        gesture: true,
    });
    def.params = specs.into();
    def.callbacks.set_migrate(prism_core::tool::Migrations {
        steps_from: [1].into(),
        run: Arc::new(|from, mut p| {
            if from < 2
                && let Some(v) = p.remove(&prism_core::ParamPath::key("amount"))
            {
                p.set("strength", v);
            }
            Ok(p)
        }),
    });
    reg.add_tool(def.clone()).unwrap();
    let eng = prism_core::engine::KeyedEngine::new(gpu(), reg).engine;
    let mut rec = pattern_record(&eng, "migrate");
    let mut i = rec.instance(&def);
    i = i.as_saved_at_version(1, |params| {
        params.remove(&prism_core::ParamPath::key("strength"));
        params.set("amount", 0.7f32);
    });
    let src = layer(i, Combine::Add);
    let ms = masked(&mut rec, "m", vec![src], vec![]);
    rec.edit_as_an_older_app_saved_it(|rec| {
        rec.push(prism_core::Place::Stack, StackEntry::Masked(ms))
    });
    assert_eq!(
        eng.skipped(&rec).iter().map(|s| s.why).collect::<Vec<_>>(),
        [prism_core::Skip::Unmigrated {
            saved: 1,
            loaded: 2
        }],
        "before upgrade the old instance does not run"
    );
    assert_eq!(
        errors(&eng.validate(&rec)),
        0,
        "so its old param is not validated"
    );
    rec.rec = reopen(&eng, &rec);
    let StackEntry::Masked(ms) = &rec.stack()[0] else {
        panic!()
    };
    let s = &ms.mask.layers[0].source;
    assert_eq!(
        (
            s.tool_version(),
            s.params().at_as::<f32>(param_path!("strength"))
        ),
        (2, Some(0.7))
    );
    assert_eq!(errors(&eng.validate(&rec)), 0);
}

#[test]
fn filter_tools_read_frame_probe_data() {
    let dir = temp_dir("probe-data");
    std::fs::write(
        dir.join("tool.toml"),
        prism_core::package::in_this_package_format(
            r#"
id = "user.probe_data"
version = 1
name = "Probe data"
icon = "icon.png"
input = "rgb"
output = "image"
placement = "late"

[kind]
type = "filter"
output = "out"

[[kind.passes]]
name = "out"
wgsl = "main.wgsl"
raw = "every_texel"
writes = { name = "out", format = "rgba32f" }
"#,
        ),
    )
    .unwrap();
    std::fs::write(dir.join("icon.png"), [0x89, b'P', b'N', b'G']).unwrap();
    std::fs::write(
        dir.join("main.wgsl"),
        "@compute @workgroup_size(8, 8)\n\
         fn main(@builtin(global_invocation_id) id: vec3u) {\n\
             let p = vec2i(id.xy);\n\
             let c = textureLoad(core_input, p, 0);\n\
             let n = core_probe_len();\n\
             let k = core_probe_data(n - 1u) + core_probe().x;\n\
             let ok = select(0.0, 1.0, n == 5000u);\n\
             textureStore(core_out, p, vec4f(c.rgb * k * ok, c.a));\n\
         }",
    )
    .unwrap();
    let mut reg = registry();
    let id = reg.load_dir(&dir).unwrap();
    let mut def = reg.tool(&id).unwrap().clone();
    def.id = ToolId::new("user.probe_data_cb");
    def.callbacks.set_frame_probe(FrameProbe {
        needed: None,
        compute: Arc::new(|_, _| {
            let mut data = vec![0.0; 5000];
            data[4999] = 1.5;
            prism_core::tool::Recorded::reading_everything(Ok(ProbeValue {
                stat: [0.5, 0.0, 0.0, 0.0],
                data,
            }))
        }),
    });
    reg.add_tool(def).unwrap();
    let eng = prism_core::engine::KeyedEngine::new(gpu(), reg).engine;
    let mut rec = flat_record(&eng, "probe-data", 0.25);
    push(&eng, &mut rec, "user.probe_data_cb", |_| {});
    let s = sample_encoded(&eng, &rec, Pt::new(0.5, 0.3)).unwrap();
    for c in 0..3 {
        assert!((srgb_decode(s[c]) - 0.5).abs() < 0.01, "{s:?}");
    }
    let inst = match rec.stack().last() {
        Some(StackEntry::Tool(i)) => i.id(),
        _ => unreachable!(),
    };
    let v = eng.frame_probe_value(&rec, inst).unwrap().unwrap();
    assert_eq!((v.stat[0], v.data.len(), v.data[4999]), (0.5, 5000, 1.5));
}

#[test]
fn user_tool_package_from_a_folder() {
    let dir = temp_dir("pkg");
    std::fs::write(
        dir.join("tool.toml"),
        prism_core::package::in_this_package_format(
            r#"
id = "user.invert"
version = 1
name = "Invert"
icon = "icon.png"
input = "rgb"
output = "image"
placement = "late"

[kind]
type = "pixel"
wgsl = "shader.wgsl"
"#,
        ),
    )
    .unwrap();
    std::fs::write(dir.join("icon.png"), [0x89, b'P', b'N', b'G']).unwrap();
    std::fs::write(dir.join("shader.wgsl"), "fn apply(px: vec4f, ctx: PixelCtx, p: Params) -> vec4f { return vec4f(1.0 - px.rgb, px.a); }").unwrap();
    let mut reg = registry();
    let id = reg.load_dir(&dir).unwrap();
    assert!(matches!(reg.tool(&id).unwrap().icon, Icon::Raster(_)));
    let eng = prism_core::engine::KeyedEngine::new(gpu(), reg).engine;
    let mut rec = flat_record(&eng, "invert", 0.25);
    push(&eng, &mut rec, "user.invert", |_| {});
    let s = sample_encoded(&eng, &rec, Pt::new(0.5, 0.3)).unwrap();
    assert!(
        (s[0] - (srgb_encode(0.75) * 255.0).round() / 255.0).abs() < 1.5 / 255.0,
        "{s:?}"
    );

    std::fs::write(
        dir.join("shader.wgsl"),
        "fn apply(px: vec4f, ctx: PixelCtx, p: Params) -> vec4f { return px.rgb; }",
    )
    .unwrap();
    std::fs::write(
        dir.join("tool.toml"),
        std::fs::read_to_string(dir.join("tool.toml"))
            .unwrap()
            .replace("user.invert", "user.broken"),
    )
    .unwrap();
    match registry().load_dir(&dir) {
        Err(RegisterError::Shader { msg, .. }) => {
            assert!(msg.starts_with("shader.wgsl:1: "), "{msg}")
        }
        other => panic!("expected shader error, got {:?}", other.err()),
    }
}

#[test]
fn mobile_limits_reject_large_workgroups() {
    let pass = |wg: &str| Pass {
        name: "p".into(),
        form: prism_core::tool::PassForm::Raw(prism_core::tool::PassWrites::EveryTexel),
        wgsl: format!(
            "@compute @workgroup_size({wg})\nfn main(@builtin(global_invocation_id) id: vec3u) {{\n\
             textureStore(core_out, vec2i(id.xy), textureLoad(core_input, vec2i(id.xy), 0));\n}}"
        ),
        reads: vec![],
        writes: TexDecl {
            name: "out".into(),
            scale: 1.0,
            format: TexFormat::Rgba32f,
        },
        when: vec![],
        fallback: None,
        reach: None,
    };
    let tool = |wg: &str| ToolDef {
        tool: prism_core::tool::Tool {
            id: prism_core::ToolId::new("test.big"),
            version: 1,
            name: "Big".into(),
            icon: Icon::Svg("<svg/>".into()),
            input: InputKind::Rgb,
            output: ToolOutput::Image,
            placement: Placement::Late,
            category: None,
            gesture: true,
            advisories: vec![],
            identity: prism_core::tool::Identity::Never,
            option_icons: Default::default(),
            icon_from: None,
            loop_budget: prism_core::wgsl::budget::DEFAULT_LOOP_BUDGET,
            luau: None,
            bake: None,
            pick: None,
            params: vec![].into(),
            kind: ToolKind::Filter(FilterGraph {
                passes: vec![pass(wg)],
                output: "out".into(),
                pixel: None,
            }),
        },
        callbacks: Default::default(),
    };
    assert!(matches!(
        Registry::new(DeviceLimits::MOBILE).add_tool(tool("16, 16")),
        Err(RegisterError::Limits { .. })
    ));
    assert!(
        Registry::new(DeviceLimits::DESKTOP)
            .add_tool(tool("16, 16"))
            .is_ok()
    );
    assert!(
        Registry::new(DeviceLimits::MOBILE)
            .add_tool(tool("8, 8"))
            .is_ok()
    );
}

#[test]
fn open_from_path_and_stores_roundtrip() {
    let eng = engine();
    let dir = temp_dir("open");
    let path = dir.join("pattern.png");
    let bytes: Vec<u8> = pattern_u8().into_iter().flatten().collect();
    image::save_buffer(&path, &bytes, W, H, image::ExtendedColorType::Rgba8).unwrap();
    let src = PathSource(path.clone());
    let (img, mut rec) = eng.open(&src, &SidecarStore).unwrap();
    assert_eq!(img.image().size, Size::new(W, H));
    let out = render(&eng, &rec);
    assert_eq!((px(&out, 63, 47)[0] * 255.0).round() as u8, 255);
    push(&eng, &mut rec, "bitmvk.tone", |p| {
        set_field(p, "tone", "exposure", 1.0f32)
    });
    SidecarStore.save(&img.image().id, &rec).unwrap();
    let (_reopened_source, reopened) = eng.open(&src, &SidecarStore).unwrap();
    assert_eq!(reopened, rec);

    let cat = CatalogStore {
        dir: dir.join("catalog"),
    };
    let id = SourceId("content://media/external/images/1234".into());
    assert!(cat.load(&id).unwrap().is_none());
    cat.save(&id, &rec).unwrap();
    assert_eq!(eng.admit(cat.load(&id).unwrap().unwrap()).unwrap(), rec);
}

#[test]
fn lut_hsl_grading_and_gradient_map_change_the_image() {
    let eng = engine();
    let base = render(&eng, &pattern_record(&eng, "looks"));

    let cube = |f: fn(f32) -> f32| {
        let mut s = String::from("LUT_3D_SIZE 2\n");
        for b in 0..2 {
            for g in 0..2 {
                for r in 0..2 {
                    s += &format!("{} {} {}\n", f(r as f32), f(g as f32), f(b as f32));
                }
            }
        }
        prism_core::engine::parse_cube(&s).unwrap()
    };
    type Case = (fn(f32) -> f32, bool);
    let cases: [Case; 2] = [(|v| v, false), (|v| 1.0 - v, true)];
    for (f, invert) in cases {
        let mut rec = pattern_record(&eng, "looks");
        let lut = cube(f);
        push(&eng, &mut rec, "bitmvk.lut", |p| {
            p.set("lut", ParamValue::Blob(Some(lut.content_ref())))
        });
        rec.edit(eng.registry(), |rec| rec.put_blob(lut));
        let out = render(&eng, &rec);
        if invert {
            let p = px(&out, 0, 0);
            assert!(
                p[0] > 0.99 && p[1] > 0.99 && (p[2] - 127.0 / 255.0).abs() < 1.5 / 255.0,
                "{p:?}"
            );
        } else {
            assert!(max_diff(&out, &base) <= 1.0 / 255.0 + 1e-6);
        }
    }

    let mut rec = pattern_record(&eng, "looks");
    let band = |sat: f32| {
        ParamValue::Struct(
            [("hue", 0.0f32), ("sat", sat), ("lum", 0.0)]
                .iter()
                .map(|(k, v)| (k.to_string(), ParamValue::Float(*v)))
                .collect(),
        )
    };
    push(&eng, &mut rec, "bitmvk.hsl", |p| {
        p.set("bands", ParamValue::List(vec![band(-100.0); 8]))
    });
    let p = px(&render(&eng, &rec), 63, 0);
    assert!(
        (p[0] - p[1]).abs() < 0.02 && (p[1] - p[2]).abs() < 0.02,
        "desaturated: {p:?}"
    );

    let mut rec = pattern_record(&eng, "looks");
    push(&eng, &mut rec, "bitmvk.color_grading", |p| {
        p.set(
            "shadows",
            prism_core::params::WheelVal {
                hue: 250.0,
                sat: 1.0,
                lum: 0.0,
            },
        )
    });
    let out = render(&eng, &rec);
    let d = |x, y| {
        (0..3)
            .map(|c| (px(&out, x, y)[c] - px(&base, x, y)[c]).abs())
            .fold(0.0f32, f32::max)
    };
    assert!(
        d(0, 0) > 0.03 && d(0, 0) > d(63, 47) * 2.0,
        "dark {} bright {}",
        d(0, 0),
        d(63, 47)
    );

    let mut rec = pattern_record(&eng, "looks");
    push(&eng, &mut rec, "bitmvk.gradient_map", |p| {
        p.set(
            "ramp",
            prism_core::params::ColorRamp {
                stops: vec![
                    prism_core::params::RampStop {
                        pos: 0.0,
                        color: [0.0, 0.0, 0.2],
                    },
                    prism_core::params::RampStop {
                        pos: 1.0,
                        color: [1.0, 0.9, 0.0],
                    },
                ],
            },
        )
    });
    let p = px(&render(&eng, &rec), 0, 0);
    assert!(p[2] > p[0], "shadows mapped to blue: {p:?}");
}

#[test]
fn output_targets_match_the_cpu_reference() {
    let eng = engine();
    let targets = [
        ("display-p3", None),
        ("rec2020-pq", Some(1000.0)),
        ("rec2020-hlg", None),
        ("prophoto", None),
        ("adobe-rgb", None),
    ];
    for (name, peak) in targets {
        let mut rec = flat_record(&eng, "targets", 0.3);
        rec.edit(eng.registry(), |rec| {
            rec.set_output(OutputTarget {
                space: ColorSpace::builtin(name).unwrap(),
                bit_depth: BitDepth::F16,
                dither: false,
                peak_nits: peak,
            })
        });
        let got = sample_encoded(&eng, &rec, Pt::new(0.5, 0.3)).unwrap();
        let working = prism_core::color::rgb_matrix(&Primaries::REC709, &rec.working().primaries)
            .apply([0.3; 3]);
        let want = rec.output().encode_pixel(&rec.working(), working);
        for c in 0..3 {
            assert!(
                (got[c] as f64 - want[c]).abs() < 2e-3,
                "{name}: {got:?} vs {want:?}"
            );
        }
    }
    let mut rec = flat_record(&eng, "targets", 0.3);
    let table: Vec<f32> = (0..256).map(|i| (i as f32 / 255.0).powf(2.0)).collect();
    rec.edit(eng.registry(), |rec| {
        rec.set_output(OutputTarget {
            space: ColorSpace::new(
                "table",
                Primaries::REC709,
                TransferFn::Table(TransferTable::new(table).unwrap()),
            ),
            bit_depth: BitDepth::F16,
            dither: false,
            peak_nits: None,
        })
    });
    let got = sample_encoded(&eng, &rec, Pt::new(0.5, 0.3)).unwrap();
    assert!((got[0] - 0.3f32.sqrt()).abs() < 3e-3, "{got:?}");
}

#[test]
fn dither_varies_codes_but_keeps_the_mean() {
    let eng = engine();
    let mut rec = flat_record(&eng, "dither", 0.18);
    let dithered = prism_core::OutputTarget {
        dither: true,
        ..rec.output().clone()
    };
    rec.edit(eng.registry(), |rec| rec.set_output(dithered));
    let out = render(&eng, &rec);
    let codes: Vec<f32> = out.data.iter().map(|p| (p[0] * 255.0).round()).collect();
    let mean = codes.iter().sum::<f32>() / codes.len() as f32;
    let distinct: std::collections::BTreeSet<i32> = codes.iter().map(|c| *c as i32).collect();
    assert!(distinct.len() >= 2, "{distinct:?}");
    assert!(
        (mean - srgb_encode(0.18) * 255.0).abs() < 0.3,
        "mean {mean}"
    );
}

fn conditional_fallback_tool() -> ToolDef {
    let manifest = prism_core::package::in_this_package_format(
        r#"
id = "test.conditional"
version = 1
name = "Conditional"
icon = "icon.svg"
input = "rgb"
output = "image"
placement = "middle"

[[params]]
key = "a"
label = "A"
kind = { float = { default = 0.0, min = 0.0, max = 1.0, unit = "plain" } }

[[params]]
key = "b"
label = "B"
kind = { float = { default = 0.0, min = 0.0, max = 1.0, unit = "plain" } }

[kind]
type = "filter"
output = "out"

[[kind.passes]]
name = "a"
wgsl = "main.wgsl"
raw = "every_texel"
writes = { name = "a", format = "rgba32f" }
when = ["a"]

[[kind.passes]]
name = "b"
wgsl = "main.wgsl"
raw = "every_texel"
writes = { name = "b", format = "rgba32f" }
when = ["b"]
fallback = "a"

[[kind.passes]]
name = "out"
wgsl = "main.wgsl"
raw = "every_texel"
reads = ["b"]
writes = { name = "out", format = "rgba32f" }
"#,
    );
    let shader = "@compute @workgroup_size(8, 8)\n\
fn main(@builtin(global_invocation_id) id: vec3u) {\n\
    let p = vec2i(id.xy);\n\
    textureStore(core_out, p, textureLoad(core_input, p, 0));\n\
}";
    let files: Vec<(&str, Vec<u8>)> = vec![
        ("tool.toml", manifest.as_bytes().to_vec()),
        ("icon.svg", b"<svg/>".to_vec()),
        ("main.wgsl", shader.as_bytes().to_vec()),
    ];
    ToolDef::from_files(&|n| files.iter().find(|(f, _)| *f == n).map(|(_, b)| b.clone())).unwrap()
}

#[test]
fn a_missing_graph_texture_returns_an_error_instead_of_panicking() {
    let mut reg = registry();
    reg.add_tool(conditional_fallback_tool()).unwrap();
    let eng = prism_core::engine::KeyedEngine::new(gpu(), reg).engine;
    let mut rec = pattern_record(&eng, "missing-intermediate");
    push(&eng, &mut rec, "test.conditional", |_| {});
    let err = eng
        .render(
            &rec,
            &Render::preview(
                RenderRequest::full(RenderScale::SOURCE),
                prism_core::render::NEVER_STALE,
            ),
            Encoded,
        )
        .expect_err("the fallback's writer was skipped");
    assert!(
        matches!(
            &err,
            prism_core::EngineError::Tool { failure: prism_core::ToolFailure::FallbackSkipped { texture, .. }, .. } if texture == "a"
        ),
        "{err}"
    );
}

#[test]
fn renaming_reuses_every_cached_result() {
    let eng = engine();
    let mut rec = pattern_record(&eng, "rename-cache");
    let tone = push(&eng, &mut rec, "bitmvk.tone", |p| {
        set_field(p, "tone", "exposure", 0.5f32)
    });
    let source = inst(&eng, &mut rec, "bitmvk.mask.radial", |_| {});
    let source_id = source.id();
    let adjustment = inst(&eng, &mut rec, "bitmvk.tone", |p| {
        set_field(p, "tone", "exposure", -0.5f32)
    });
    let adjustment_id = adjustment.id();
    let ms = masked(
        &mut rec,
        "",
        vec![layer(source, Combine::Add)],
        vec![StackEntry::Tool(adjustment)],
    );
    let mask_id = ms.id();
    rec.edit(eng.registry(), |rec| {
        rec.push(prism_core::Place::Stack, StackEntry::Masked(ms))
    });
    push(&eng, &mut rec, "bitmvk.vignette", |p| {
        p.set("amount", -30.0f32)
    });
    let (before, _) = eng
        .render(
            &rec,
            &Render::preview(
                RenderRequest::full(RenderScale::SOURCE),
                prism_core::render::NEVER_STALE,
            ),
            Encoded,
        )
        .unwrap();
    for id in [tone, source_id, adjustment_id] {
        rec.edit(eng.registry(), |rec| {
            rec.find_mut(id)
                .unwrap()
                .set_name(Some(format!("Named {}", id.number())))
        });
    }
    rec.edit(eng.registry(), |rec| {
        rec.find_mask_stack_mut(mask_id).unwrap().name = Some("Sky".into())
    });
    let (after, stats) = eng
        .render(
            &rec,
            &Render::preview(
                RenderRequest::full(RenderScale::SOURCE),
                prism_core::render::NEVER_STALE,
            ),
            Encoded,
        )
        .unwrap();
    assert_eq!(stats.dispatches, 0, "names are not render input: {stats:?}");
    assert_eq!(stats.cache_hits, 1);
    assert_eq!(before.data, after.data);
}

#[test]
fn a_version_1_record_opens_renames_and_saves_at_the_current_version() {
    let eng = engine();
    let dir = temp_dir("format-v1");
    let path = dir.join("pattern.png");
    let bytes: Vec<u8> = pattern_u8().into_iter().flatten().collect();
    image::save_buffer(&path, &bytes, W, H, image::ExtendedColorType::Rgba8).unwrap();
    let src = PathSource(path.clone());
    let (img, mut rec) = eng.open(&src, &SidecarStore).unwrap();
    let tone = push(&eng, &mut rec, "bitmvk.tone", |_| {});
    let ms = masked(&mut rec, "Sky", vec![], vec![]);
    let mask_id = ms.id();
    rec.edit(eng.registry(), |rec| {
        rec.push(prism_core::Place::Stack, StackEntry::Masked(ms))
    });

    let mut json = serde_json::to_value(&rec).unwrap();
    json["format_version"] = 1.into();
    assert!(json["stack"][0]["Tool"].get("name").is_none());
    assert_eq!(json["stack"][1]["Masked"]["name"], "Sky");
    std::fs::write(
        SidecarStore::path_for(&img.image().id),
        serde_json::to_vec(&json).unwrap(),
    )
    .unwrap();

    let (_opened_source, mut opened) = eng.open(&src, &SidecarStore).unwrap();
    opened.edit(eng.registry(), |opened| {
        assert_eq!(
            opened.find_mask_stack_mut(mask_id).unwrap().name.as_deref(),
            Some("Sky")
        )
    });
    opened.edit(eng.registry(), |opened| {
        opened.find_mut(tone).unwrap().set_name(Some("Warm".into()))
    });
    SidecarStore.save(&img.image().id, &opened).unwrap();
    let saved: serde_json::Value =
        serde_json::from_slice(&std::fs::read(SidecarStore::path_for(&img.image().id)).unwrap())
            .unwrap();
    assert_eq!(saved["format_version"], prism_core::edit::FORMAT_VERSION);
    let (_reopened_source, reopened) = eng.open(&src, &SidecarStore).unwrap();
    assert_eq!(reopened.find(tone).unwrap().name(), Some("Warm"));
    assert_eq!(reopened, opened);
}

#[test]
fn a_format_3_record_saved_enum_indices_and_opens_with_option_keys_once_their_tool_is_installed() {
    let eng = engine();
    let mut rec = pattern_record(&eng, "format-v3-enums");
    push(&eng, &mut rec, "bitmvk.geometry", |p| {
        set_field(
            p,
            "crop",
            "aspect",
            prism_core::params::OptionKey::new("4_5"),
        );
    });
    push(&eng, &mut rec, "bitmvk.white_balance", |p| {
        p.set("mode", ParamValue::Enum("custom".into()));
    });
    let missing = push(&eng, &mut rec, "bitmvk.white_balance", |_| {});
    let mut json = serde_json::to_value(&rec.rec).unwrap();
    json["format_version"] = 3.into();
    let stack = json["stack"].as_array_mut().unwrap();
    stack[0]["Tool"]["tool"] = "builtin.geometry".into();
    stack[1]["Tool"]["tool"] = "builtin.white_balance".into();
    stack[0]["Tool"]["params"]["crop"]["struct"]["aspect"] = serde_json::json!({ "enum": 3 });
    stack[0]["Tool"]["params"]["crop"]["struct"]["rotate90"] = serde_json::json!({ "enum": 0 });
    stack[1]["Tool"]["params"]["mode"] = serde_json::json!({ "enum": 1 });
    stack[2]["Tool"]["tool"] = "ann.uninstalled".into();
    stack[2]["Tool"]["params"]["mode"] = serde_json::json!({ "enum": 1 });

    let opened = eng
        .admit(prism_core::edit::SavedRecord::from_value(json))
        .unwrap();
    let key = |p: &prism_core::Params, path: &str| {
        p.at_as::<prism_core::params::OptionKey>(&prism_core::ParamPath::parse(path).unwrap())
    };
    let geometry = opened.instances()[0].params();
    assert_eq!(key(geometry, "crop.aspect"), Some("4_5".into()));
    assert_eq!(key(geometry, "crop.rotate90"), Some("0".into()));
    assert_eq!(
        key(opened.instances()[1].params(), "mode"),
        Some("custom".into())
    );
    assert_eq!(
        opened
            .find(missing)
            .unwrap()
            .params()
            .at(param_path!("mode")),
        Some(&ParamValue::UnresolvedEnumIndex(1)),
        "an index no installed schema can name stays an unresolved index"
    );
    let saved = serde_json::to_value(&opened).unwrap();
    assert_eq!(
        saved["stack"][1]["Tool"]["params"]["mode"],
        serde_json::json!({ "enum": "custom" })
    );
    assert_eq!(
        saved["stack"][2]["Tool"]["params"]["mode"],
        serde_json::json!({ "unresolved_enum_index": 1 })
    );

    let mut installed = registry();
    let mut def = installed
        .tool(&ToolId::new("bitmvk.white_balance"))
        .unwrap()
        .clone();
    def.id = ToolId::new("ann.uninstalled");
    installed.add_tool(def).unwrap();
    let reopened = eng
        .with_registry(installed)
        .engine
        .admit(prism_core::edit::SavedRecord::from_value(saved))
        .unwrap();
    assert_eq!(
        key(reopened.find(missing).unwrap().params(), "mode"),
        Some("custom".into())
    );
}

#[test]
fn an_unresolved_enum_index_passes_through_a_luau_migrate_and_opens_as_its_option_key() {
    let eng = engine();
    let mut rec = pattern_record(&eng, "format-v3-migrate");
    let saved_id = push(&eng, &mut rec, "bitmvk.white_balance", |p| {
        p.set("temperature", 6000.0f32)
    });
    let mut json = serde_json::to_value(&rec.rec).unwrap();
    json["format_version"] = 3.into();
    let tool = &mut json["stack"][0]["Tool"];
    tool["tool"] = "ann.white_balance".into();
    tool["tool_version"] = 1.into();
    tool["params"]["mode"] = serde_json::json!({ "enum": 1 });
    let without_the_tool = eng
        .admit(prism_core::edit::SavedRecord::from_value(json))
        .unwrap();
    let saved = serde_json::to_value(&without_the_tool).unwrap();

    let mut v2 = registry()
        .tool(&ToolId::new("bitmvk.white_balance"))
        .unwrap()
        .clone();
    v2.id = ToolId::new("ann.white_balance");
    v2.version = 2;
    v2.luau = Some(prism_core::tool::LuauScript {
        needs: Vec::new(),
        source: "return { migrate = { [1] = function(p)\n\
                   return { temperature = p.temperature / 2 }\n\
                 end } }"
            .into(),
    });
    prism_luau::attach(&mut v2, &prism_luau::Host::without_capabilities()).unwrap();
    let mut installed = registry();
    installed.add_tool(v2).unwrap();
    let eng = eng.with_registry(installed).engine;
    let opened = eng
        .admit(prism_core::edit::SavedRecord::from_value(saved))
        .unwrap();
    assert!(eng.skipped(&opened).is_empty());
    let migrated = opened.find(saved_id).unwrap();
    assert_eq!(migrated.tool_version(), 2);
    assert_eq!(
        migrated.params().at_as::<f32>(param_path!("temperature")),
        Some(3000.0),
        "the migrate ran"
    );
    assert_eq!(
        migrated
            .params()
            .at_as::<prism_core::params::OptionKey>(param_path!("mode")),
        Some("custom".into()),
        "the index resolved against the migrated schema"
    );
}

#[test]
fn a_render_stopping_at_an_instance_outside_the_stack_is_refused() {
    use prism_core::render::{Stage, WorkingAt};
    let eng = engine();
    let rec = pattern_record(&eng, "stop-outside");
    let mut other = rec.clone();
    let elsewhere = push(&eng, &mut other, "bitmvk.grain", |_| {});
    let full = Render::preview(
        RenderRequest::full(RenderScale::SOURCE),
        prism_core::render::NEVER_STALE,
    );
    match eng.render(&rec, &full, WorkingAt(Stage::After(elsewhere))) {
        Err(prism_core::EngineError::UnknownInstance(id)) => assert_eq!(id, elsewhere),
        other => panic!("{:?}", other.map(|_| ())),
    }
}

#[test]
fn a_reload_keeps_the_compiled_pipelines_of_unchanged_tools() {
    let eng = engine();
    let mut rec = pattern_record(&eng, "reload-pipelines");
    push(&eng, &mut rec, "bitmvk.tone", |p| {
        set_field(p, "tone", "exposure", 0.5f32)
    });
    push(&eng, &mut rec, "bitmvk.vignette", |p| {
        p.set("amount", -30.0f32)
    });
    render(&eng, &rec);
    let compiled = eng.debug_stats().pipelines;
    assert!(compiled > 0);
    let reloaded = eng.with_registry(registry()).engine;
    assert_eq!(
        reloaded.debug_stats().pipelines,
        compiled,
        "the reload starts with the compiled pipelines"
    );
    render(&reloaded, &rec);
    assert_eq!(
        reloaded.debug_stats().pipelines,
        compiled,
        "no pipeline was compiled again"
    );
}

#[test]
fn a_swapped_registry_drops_the_pipelines_of_tools_no_live_registry_holds() {
    let manifest = prism_core::package::in_this_package_format(
        r#"
id = "test.halves"
version = 1
name = "Halves"
icon = "icon.svg"

[kind]
type = "filter"
output = "out"

[[kind.passes]]
name = "out"
wgsl = "out.wgsl"
writes = { name = "out", format = "rgba16f" }
"#,
    );
    let shader = "fn run(ctx: PassCtx, p: Params) -> vec4f { let c = textureLoad(core_input, ctx.px, 0); return vec4f(c.rgb * 0.5, c.a); }";
    let files: Vec<(&str, &[u8])> = vec![
        ("tool.toml", manifest.as_bytes()),
        ("icon.svg", b"<svg/>"),
        ("out.wgsl", shader.as_bytes()),
    ];
    let def =
        ToolDef::from_files(&|n| files.iter().find(|(f, _)| *f == n).map(|(_, b)| b.to_vec()))
            .unwrap();
    let mut with_halves = registry();
    with_halves.add_tool(def).unwrap();
    let eng = prism_core::engine::KeyedEngine::new(gpu(), with_halves).engine;
    let mut rec = pattern_record(&eng, "swap-drops");
    push(&eng, &mut rec, "bitmvk.tone", |p| {
        set_field(p, "tone", "exposure", 0.5f32)
    });
    push(&eng, &mut rec, "test.halves", |_| {});
    render(&eng, &rec);
    let with_halves = eng.debug_stats().pipelines;

    let swapped = eng.with_registry(registry()).engine;
    assert_eq!(
        swapped.debug_stats().pipelines,
        with_halves,
        "the replaced engine still holds the halves tool"
    );
    drop(eng);
    let kept = swapped.debug_stats().pipelines;
    assert_eq!(
        kept,
        with_halves - 1,
        "no live registry holds the halves tool, so its one pipeline goes"
    );
    rec.edit(swapped.registry(), |rec| {
        rec.remove(prism_core::Place::Stack, rec.stack().len() - 1)
    });
    render(&swapped, &rec);
    assert_eq!(
        swapped.debug_stats().pipelines,
        kept,
        "the tools both registries hold kept their pipelines"
    );
}

#[test]
fn a_raw_pass_outside_the_catalogue_that_claims_every_texel_gets_a_zeroed_output() {
    let manifest = prism_core::package::in_this_package_format(
        r#"
id = "test.writes_left_half"
version = 1
name = "Writes the left half"
icon = "icon.svg"

[kind]
type = "filter"
output = "out"

[[kind.passes]]
name = "out"
wgsl = "out.wgsl"
raw = "every_texel"
writes = { name = "out", format = "rgba16f" }
"#,
    );
    let shader = "@compute @workgroup_size(8, 8)\nfn main(@builtin(global_invocation_id) id: vec3u) {\n\
                  let dims = textureDimensions(core_out);\n\
                  if (id.x >= dims.x / 2u || id.y >= dims.y) { return; }\n\
                  textureStore(core_out, vec2i(id.xy), textureLoad(core_input, vec2i(id.xy), 0));\n}\n";
    let files: Vec<(&str, &[u8])> = vec![
        ("tool.toml", manifest.as_bytes()),
        ("icon.svg", b"<svg/>"),
        ("out.wgsl", shader.as_bytes()),
    ];
    let def =
        ToolDef::from_files(&|n| files.iter().find(|(f, _)| *f == n).map(|(_, b)| b.to_vec()))
            .unwrap();
    let mut reg = registry();
    reg.add_tool(def.clone()).unwrap();
    let eng = prism_core::engine::KeyedEngine::new(gpu(), reg).engine;
    let mut rec = flat_record(&eng, "zeroed-raw", 0.8);
    let unwritten = |rec: &prism_core::EditRecord| {
        let out = render(&eng, rec);
        px(&out, out.size.w - 2, out.size.h / 2)
    };
    push(&eng, &mut rec, "bitmvk.tone", |p| {
        set_field(p, "tone", "exposure", 1.0f32)
    });
    render(&eng, &rec);
    push(&eng, &mut rec, "test.writes_left_half", |_| {});
    assert_eq!(
        unwritten(&rec),
        [0.0, 0.0, 0.0, 0.0],
        "a texel the pass never wrote reads as zero, never another render's pixels"
    );
}
