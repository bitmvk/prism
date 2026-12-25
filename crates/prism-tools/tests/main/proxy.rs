use crate::common;
use common::*;
use prism_core::RenderScale;
use prism_core::edit::{EditRecord, StackEntry};
use prism_core::io::Cfa;
use prism_core::param_path;
use prism_core::render::{Encoded, Render, Rgb16};
use prism_core::tool::Caller;
use prism_core::{BitDepth, Engine, Pt, Rect, RenderRequest, Size};

const TW: u32 = 320;
const TH: u32 = 240;

fn mosaiced(eng: &Engine, name: &str) -> Photo {
    let data = (0..TH)
        .flat_map(|y| (0..TW).map(move |x| (x, y)))
        .map(|(x, y)| {
            let fx = x as f32 / TW as f32;
            (0.25 + 0.6 * fx) * (0.8 + 0.2 * (y as f32 * 0.35).sin())
        })
        .collect();
    add_photo(
        eng,
        mosaic_texels_source(name, Size::new(TW, TH), Cfa::bayer("RGGB"), data),
    )
}

fn stack(eng: &Engine, rec: &mut EditRecord) {
    push(eng, rec, "bitmvk.tone", |p| {
        set_field(p, "tone", "exposure", 0.4f32);
        set_field(p, "tone", "contrast", 15.0f32);
    });
    push(eng, rec, "bitmvk.sharpen", |p| {
        p.set("amount", 80.0f32);
        p.set("radius", 1.5f32);
    });
    push(eng, rec, "bitmvk.presence", |p| {
        set_field(p, "presence", "clarity", 40.0f32)
    });
}

#[test]
fn preview_proxy_matches_direct_develop_within_f16() {
    let eng = engine();
    let mut rec = mosaiced(&eng, "proxy-f16");
    stack(&eng, &mut rec);
    let req = RenderRequest::full(RenderScale::new(0.25));

    let (with_proxy, _) = eng
        .render(
            &rec,
            &Render::preview(req, prism_core::render::NEVER_STALE),
            Encoded,
        )
        .unwrap();
    eng.set_proxy_enabled(false);
    let (direct, stats) = eng
        .render(
            &rec,
            &Render::preview(req, prism_core::render::NEVER_STALE),
            Encoded,
        )
        .unwrap();
    eng.set_proxy_enabled(true);
    assert!(
        stats.dispatches > 0 && stats.cache_hits == 0,
        "the direct develop must not reuse proxy results: {stats:?}"
    );
    assert_eq!(with_proxy.size, direct.size);
    let worst = max_diff(&with_proxy, &direct);
    assert!(
        worst < 1.5 / 255.0,
        "U8 output differs by more than a code: {worst}"
    );

    let output = prism_core::OutputTarget {
        bit_depth: prism_core::BitDepth::F16,
        ..rec.output().clone()
    };
    rec.edit(eng.registry(), |r| r.set_output(output));
    let (with_proxy, _) = eng
        .render(
            &rec,
            &Render::preview(req, prism_core::render::NEVER_STALE),
            Encoded,
        )
        .unwrap();
    eng.set_proxy_enabled(false);
    let (direct, _) = eng
        .render(
            &rec,
            &Render::preview(req, prism_core::render::NEVER_STALE),
            Encoded,
        )
        .unwrap();
    eng.set_proxy_enabled(true);
    assert_eq!(with_proxy.size, direct.size);
    let worst = with_proxy
        .data
        .iter()
        .zip(&direct.data)
        .flat_map(|(p, q)| (0..3).map(move |c| (p[c] - q[c]).abs()))
        .fold(0.0f32, f32::max);
    assert!(
        worst < 4e-3,
        "f16 has 11 bits of mantissa (≈ 4.9e-4 relative); a couple of thousandths covers that \
         plus a little stack amplification: proxy differs from direct develop by {worst} (>4e-3)"
    );
}

#[test]
fn interactive_frame_from_finer_proxy_matches_direct_and_reuses_it() {
    let eng = engine_whose_renders_repeat_bit_for_bit();
    let mut rec = mosaiced(&eng, "proxy-interactive");
    stack(&eng, &mut rec);
    let req = RenderRequest::full(RenderScale::new(0.25));

    eng.set_proxy_enabled(false);
    let (direct, _) = eng
        .render(
            &rec,
            &Render::preview(req, prism_core::render::NEVER_STALE),
            Encoded,
        )
        .unwrap();
    eng.set_proxy_enabled(true);

    let builds = eng.debug_stats().proxy_builds;
    let (interactive, _) = eng
        .render(
            &rec,
            &Render::preview(
                req.develop_at(RenderScale::new(0.5)),
                prism_core::render::NEVER_STALE,
            ),
            Encoded,
        )
        .unwrap();
    assert_eq!(interactive.size, direct.size);
    let worst = max_diff(&interactive, &direct);
    assert!(
        worst < 0.01,
        "interactive frame differs from the direct render by {worst} (>0.01)"
    );
    assert_eq!(
        eng.debug_stats().proxy_builds,
        builds + 1,
        "the finer proxy was developed once"
    );

    let (again, _) = eng
        .render(
            &rec,
            &Render::preview(
                req.develop_at(RenderScale::new(0.5)),
                prism_core::render::NEVER_STALE,
            ),
            Encoded,
        )
        .unwrap();
    assert_eq!(eng.debug_stats().proxy_builds, builds + 1);
    assert_eq!(again.data, interactive.data);
}

fn tiling_record(eng: &Engine, name: &str) -> Photo {
    let mut rec = mosaiced(eng, name);
    push(eng, &mut rec, "bitmvk.tone", |p| {
        set_field(p, "tone", "exposure", 0.3f32)
    });
    push(eng, &mut rec, "bitmvk.sharpen", |p| {
        p.set("amount", 60.0f32);
        p.set("radius", 1.0f32);
    });
    rec
}

#[test]
fn sixteen_bit_output_of_an_8_bit_record_survives_a_readback_split_across_tiles() {
    const WHOLE_FRAME_TILE: u32 = 4096;
    const SPLITTING_TILE: u32 = 96;
    const EIGHT_TO_SIXTEEN_BIT_STEP: u16 = 257;
    let req = RenderRequest::full(RenderScale::new(0.5));
    let render_at = |max_tile: u32| {
        let eng = engine_whose_renders_repeat_bit_for_bit();
        eng.set_max_tile(max_tile);
        let rec = tiling_record(&eng, "readback-sixteen");
        assert_eq!(rec.output().bit_depth, BitDepth::U8);
        let ((size, data), stats) = eng.render(&rec, &Render::final_render(req), Rgb16).unwrap();
        assert_eq!(max_tile == SPLITTING_TILE, stats.tiles > 1, "{stats:?}");
        (size, data)
    };
    let whole = render_at(WHOLE_FRAME_TILE);
    let tiled = render_at(SPLITTING_TILE);
    assert_eq!(whole.0, tiled.0);
    assert!(
        whole.1 == tiled.1,
        "16-bit readback differs once split across tiles"
    );
    let off_the_8_bit_grid = whole
        .1
        .iter()
        .filter(|&&v| v % EIGHT_TO_SIXTEEN_BIT_STEP != 0)
        .count();
    assert!(
        off_the_8_bit_grid > whole.1.len() / 2,
        "Rgb16 quantizes to 16 bits whatever the record's output depth: {off_the_8_bit_grid} of {}",
        whole.1.len()
    );
}

#[test]
fn full_scale_is_identical_with_or_without_proxy() {
    let eng = engine_whose_renders_repeat_bit_for_bit();
    let mut rec = mosaiced(&eng, "proxy-full");
    stack(&eng, &mut rec);
    let req = RenderRequest::full(RenderScale::SOURCE);

    let (with_proxy, _) = eng
        .render(
            &rec,
            &Render::preview(req, prism_core::render::NEVER_STALE),
            Encoded,
        )
        .unwrap();
    eng.set_proxy_enabled(false);
    let (direct, _) = eng
        .render(
            &rec,
            &Render::preview(req, prism_core::render::NEVER_STALE),
            Encoded,
        )
        .unwrap();
    eng.set_proxy_enabled(true);

    assert_eq!(with_proxy.size, direct.size);
    assert_eq!(
        with_proxy.data, direct.data,
        "scale 1.0 must ignore the proxy"
    );
}

#[test]
fn proxy_over_max_tile_is_developed_in_tiles() {
    let req = RenderRequest::full(RenderScale::new(0.5));
    let eng = engine();
    let rec = tiling_record(&eng, "proxy-tiled");
    let (whole, s1) = eng
        .render(
            &rec,
            &Render::preview(req, prism_core::render::NEVER_STALE),
            Encoded,
        )
        .unwrap();
    assert_eq!(s1.tiles, 1);

    let eng = engine();
    eng.set_max_tile(64);
    let rec = tiling_record(&eng, "proxy-tiled");
    let (tiled, s2) = eng
        .render(
            &rec,
            &Render::preview(req, prism_core::render::NEVER_STALE),
            Encoded,
        )
        .unwrap();
    let d = eng.debug_stats();
    assert_eq!(
        (d.proxy_builds, d.proxy_bytes),
        (1, 160 * 120 * 8),
        "the proxy is used"
    );
    assert!(
        s2.tiles > 1 && s2.dispatches > s1.dispatches,
        "max_tile 64 should tile ({s2:?} vs {s1:?})"
    );
    assert!(
        max_diff(&whole, &tiled) < 1e-6,
        "tiled proxy differs from untiled"
    );
}

fn android_50mp(name: &str, keep: f32) -> (Engine, Photo, f32) {
    const W: u32 = 8192;
    const H: u32 = 6144;
    let eng = engine();
    eng.set_max_tile(2048);
    eng.set_cache_budget(prism_core::engine::PHONE_CACHE_TOTAL);
    let data = (0..H)
        .flat_map(|y| (0..W).map(move |x| (x, y)))
        .map(|(x, y)| 0.05 + 0.5 * x as f32 / W as f32 + 0.3 * y as f32 / H as f32)
        .collect();
    let mut rec = add_photo(
        &eng,
        mosaic_texels_source(name, Size::new(W, H), Cfa::bayer("RGGB"), data),
    );
    push(&eng, &mut rec, "bitmvk.tone", |p| {
        set_field(p, "tone", "exposure", 0.3f32)
    });
    push(&eng, &mut rec, "bitmvk.geometry", |p| {
        let side = [1.0, H as f32 / W as f32];
        let [x0, y0] = side.map(|v| v * (1.0 - keep) / 2.0);
        let [x1, y1] = side.map(|v| v * (1.0 + keep) / 2.0);
        set_field(
            p,
            "crop",
            "rect",
            Rect::new(Pt::new(x0, y0), Pt::new(x1, y1)),
        );
    });
    let frame = eng
        .render_size(Caller::Plan, &rec, RenderRequest::full(RenderScale::SOURCE))
        .unwrap();
    (eng, rec, 1600.0 / frame.long_edge() as f32)
}

const ANDROID_CACHE: u64 = 64 << 20;

#[test]
fn cropped_50mp_preview_reuses_one_proxy() {
    let (eng, mut rec, scale) = android_50mp("proxy-50mp-60", 0.6);
    let req = RenderRequest::full(RenderScale::new(scale));
    eng.render(
        &rec,
        &Render::preview(req, prism_core::render::NEVER_STALE),
        Encoded,
    )
    .unwrap();
    let d = eng.debug_stats();
    assert_eq!(d.proxy_builds, 1);
    assert!(
        d.proxy_bytes > 2896 * 2172 * 8 && d.proxy_bytes <= ANDROID_CACHE,
        "{} bytes",
        d.proxy_bytes
    );

    let exposure = match &rec.stack()[0] {
        StackEntry::Tool(i) => i.id(),
        StackEntry::Masked(_) => unreachable!(),
    };
    rec.edit(eng.registry(), |rec| {
        set_field(
            &mut rec
                .find_mut(exposure)
                .unwrap()
                .params_checked_on_drop(eng.registry()),
            "tone",
            "exposure",
            0.6f32,
        )
    });
    let before = eng.debug_stats();
    let (out, _) = eng
        .render(
            &rec,
            &Render::preview(req, prism_core::render::NEVER_STALE),
            Encoded,
        )
        .unwrap();
    assert_eq!(out.size.long_edge(), 1600);
    let d = eng.debug_stats();
    assert_eq!(d.proxy_builds, 1);
    assert_eq!(
        (d.upload_entries, d.upload_bytes),
        (before.upload_entries, before.upload_bytes),
        "an edit above the proxy uploads no source"
    );

    eng.set_proxy_enabled(false);
    let (direct, _) = eng
        .render(
            &rec,
            &Render::preview(req, prism_core::render::NEVER_STALE),
            Encoded,
        )
        .unwrap();
    let worst = max_diff(&out, &direct);
    assert!(worst < 1.5 / 255.0, "proxy differs from direct by {worst}");
}

#[test]
fn proxy_over_the_byte_cap_is_built_as_large_as_fits() {
    const CAP: u64 = ANDROID_CACHE;
    let (eng, rec, scale) = android_50mp("proxy-50mp-30", 0.3);
    let interactive =
        RenderRequest::full(RenderScale::new(scale / 2.0)).develop_at(RenderScale::new(scale));
    eng.render(
        &rec,
        &Render::preview(interactive, prism_core::render::NEVER_STALE),
        Encoded,
    )
    .unwrap();
    let built = eng.debug_stats();
    assert_eq!(built.proxy_builds, 1);
    assert!(
        built.proxy_bytes <= CAP && built.proxy_bytes > CAP / 100 * 99,
        "proxy of {} bytes",
        built.proxy_bytes
    );

    let uploaded_before = eng.debug_stats().gpu.uploaded_payload_bytes;
    eng.render(
        &rec,
        &Render::preview(
            RenderRequest::full(RenderScale::new(scale)),
            prism_core::render::NEVER_STALE,
        ),
        Encoded,
    )
    .unwrap();
    let d = eng.debug_stats();
    assert_eq!(
        (d.proxy_builds, d.proxy_bytes),
        (1, built.proxy_bytes),
        "the final frame is finer than any proxy that fits"
    );
    assert!(
        d.gpu.uploaded_payload_bytes > uploaded_before,
        "the final frame develops the source"
    );
}

#[test]
fn proxy_reuse_across_densities() {
    let eng = engine();
    let mut rec = mosaiced(&eng, "proxy-coarse");
    stack(&eng, &mut rec);

    eng.render(
        &rec,
        &Render::preview(
            RenderRequest::full(RenderScale::new(0.25)),
            prism_core::render::NEVER_STALE,
        ),
        Encoded,
    )
    .unwrap();
    assert_eq!(eng.debug_stats().proxy_builds, 1);

    let frame = RenderRequest::full(RenderScale::new(0.4));
    let (interactive, _) = eng
        .render(
            &rec,
            &Render::preview(
                frame.develop_at(RenderScale::new(0.5)),
                prism_core::render::NEVER_STALE,
            ),
            Encoded,
        )
        .unwrap();
    assert_eq!(
        eng.debug_stats().proxy_builds,
        1,
        "the 0.25 proxy is sampled up"
    );
    eng.set_proxy_enabled(false);
    let (direct, _) = eng
        .render(
            &rec,
            &Render::preview(frame, prism_core::render::NEVER_STALE),
            Encoded,
        )
        .unwrap();
    eng.set_proxy_enabled(true);
    assert_eq!(interactive.size, direct.size);
    let mean = mean_diff(&interactive, &direct);
    let worst = max_diff(&interactive, &direct);
    println!("upsampled interactive frame vs direct: mean {mean}, max {worst}");
    assert!(
        mean < 0.02 && worst < 0.08,
        "upsampled interactive frame vs direct: mean {mean}, max {worst}"
    );

    let (fin, _) = eng
        .render(
            &rec,
            &Render::preview(frame, prism_core::render::NEVER_STALE),
            Encoded,
        )
        .unwrap();
    assert_eq!(
        eng.debug_stats().proxy_builds,
        2,
        "a final frame is not upsampled"
    );
    let worst = max_diff(&fin, &direct);
    assert!(worst < 0.02, "final frame differs from direct by {worst}");

    eng.render(
        &rec,
        &Render::preview(
            RenderRequest::full(RenderScale::new(0.3)),
            prism_core::render::NEVER_STALE,
        ),
        Encoded,
    )
    .unwrap();
    eng.render(
        &rec,
        &Render::preview(
            RenderRequest::full(RenderScale::new(0.2)).develop_at(RenderScale::new(0.3)),
            prism_core::render::NEVER_STALE,
        ),
        Encoded,
    )
    .unwrap();
    assert_eq!(eng.debug_stats().proxy_builds, 2, "the 0.5 proxy is reused");

    eng.clear_caches();
    let mut other = mosaiced(&eng, "proxy-coarse-2");
    stack(&eng, &mut other);
    eng.render(
        &other,
        &Render::preview(
            RenderRequest::full(RenderScale::new(0.25)),
            prism_core::render::NEVER_STALE,
        ),
        Encoded,
    )
    .unwrap();
    let builds = eng.debug_stats().proxy_builds;
    eng.render(
        &other,
        &Render::preview(
            RenderRequest::full(RenderScale::new(0.6)).develop_at(RenderScale::new(0.7)),
            prism_core::render::NEVER_STALE,
        ),
        Encoded,
    )
    .unwrap();
    assert_eq!(
        eng.debug_stats().proxy_builds,
        builds + 1,
        "too coarse to sample up"
    );
}

fn mean_diff(
    a: &prism_core::render::Pixels<prism_core::render::EncodedIn>,
    b: &prism_core::render::Pixels<prism_core::render::EncodedIn>,
) -> f32 {
    assert_eq!(a.size, b.size);
    let sum: f64 = a
        .data
        .iter()
        .zip(&b.data)
        .flat_map(|(p, q)| (0..3).map(move |c| (p[c] - q[c]).abs() as f64))
        .sum();
    (sum / (a.data.len() * 3) as f64) as f32
}

fn grating(eng: &Engine, name: &str, f: f32) -> Photo {
    const GW: u32 = 1536;
    const GH: u32 = 48;
    let data = (0..GH)
        .flat_map(|_| 0..GW)
        .map(|x| {
            let v = 0.4 + 0.2 * (std::f32::consts::TAU * f * (x as f32 + 0.5)).cos();
            [v, v, v, 1.0]
        })
        .collect();
    let mut rec = add_photo(eng, rgba_texels_source(name, Size::new(GW, GH), data));
    let output = prism_core::OutputTarget {
        bit_depth: BitDepth::F16,
        ..rec.output().clone()
    };
    rec.edit(eng.registry(), |r| r.set_output(output));
    rec
}

fn amplitude(img: &prism_core::render::Pixels<prism_core::render::EncodedIn>, f: f32) -> f32 {
    let (w, h) = (img.size.w as usize, img.size.h as usize);
    let row = &img.data[(h / 2) * w..(h / 2 + 1) * w];
    let xs = 8..w - 8;
    let n = xs.len() as f32;
    let mean = xs.clone().map(|x| row[x][1]).sum::<f32>() / n;
    let (mut c, mut s) = (0.0f32, 0.0f32);
    for x in xs {
        let t = std::f32::consts::TAU * f * (x as f32 + 0.5);
        c += (row[x][1] - mean) * t.cos();
        s += (row[x][1] - mean) * t.sin();
    }
    2.0 * c.hypot(s) / n
}

#[test]
fn proxy_sampling_keeps_fine_detail_without_aliasing() {
    let sinc = |x: f32| {
        let x = std::f32::consts::PI * x;
        x.sin() / x
    };
    for (stride, f_out, interactive) in [
        (1.03f32, 0.3f32, false),
        (1.03, 0.45, false),
        (1.4, 0.3, false),
        (1.4, 0.45, false),
        (3.0, 0.3, true),
        (3.0, 0.8, true),
    ] {
        let eng = engine();
        let scale = 0.5 / stride;
        let rec = grating(&eng, &format!("grating-{stride}-{f_out}"), f_out * scale);
        eng.render(
            &rec,
            &Render::preview(
                RenderRequest::full(RenderScale::new(0.5)),
                prism_core::render::NEVER_STALE,
            ),
            Encoded,
        )
        .unwrap();
        let built = eng.debug_stats();
        let req = if interactive {
            RenderRequest::full(RenderScale::new(scale)).develop_at(RenderScale::new(0.5))
        } else {
            RenderRequest::full(RenderScale::new(scale))
        };
        let (got, _) = eng
            .render(
                &rec,
                &Render::preview(req, prism_core::render::NEVER_STALE),
                Encoded,
            )
            .unwrap();
        let d = eng.debug_stats();
        assert_eq!(
            (d.proxy_builds, d.proxy_bytes),
            (built.proxy_builds, built.proxy_bytes),
            "stride {stride}: sampled from the 0.5 proxy"
        );
        eng.set_proxy_enabled(false);
        let (want, _) = eng
            .render(
                &rec,
                &Render::preview(
                    RenderRequest::full(RenderScale::new(scale)),
                    prism_core::render::NEVER_STALE,
                ),
                Encoded,
            )
            .unwrap();
        assert_eq!(got.size, want.size);
        let (a_got, a_want) = (amplitude(&got, f_out), amplitude(&want, f_out));
        println!(
            "stride {stride}, {f_out} c/px: amplitude {a_got:.4} vs direct {a_want:.4} ({:.3}; ideal {:.3}), max diff {:.4}",
            a_got / a_want,
            sinc(f_out / stride),
            max_diff(&got, &want)
        );
        if f_out < 0.5 {
            let floor = 0.8 * sinc(f_out / stride) * a_want;
            assert!(
                a_got >= floor && a_got <= 1.05 * a_want,
                "stride {stride}, {f_out} c/px: proxy keeps {a_got} vs direct {a_want} (floor {floor})"
            );
        } else {
            assert!(
                a_got <= a_want + 0.01,
                "past Nyquist the area average leaves little; the proxy must not alias more: \
                 stride {stride}: proxy aliases {a_got} vs direct {a_want}"
            );
        }
    }
}

#[test]
fn a_much_denser_proxy_is_sampled_down_and_replaced() {
    let eng = engine();
    let mut rec = mosaiced(&eng, "proxy-ratchet");
    stack(&eng, &mut rec);
    eng.render(
        &rec,
        &Render::preview(
            RenderRequest::full(RenderScale::new(0.5)),
            prism_core::render::NEVER_STALE,
        ),
        Encoded,
    )
    .unwrap();
    let big = eng.debug_stats();
    assert_eq!(big.proxy_builds, 1);

    eng.render(
        &rec,
        &Render::preview(
            RenderRequest::full(RenderScale::new(0.3)),
            prism_core::render::NEVER_STALE,
        ),
        Encoded,
    )
    .unwrap();
    assert_eq!(
        eng.debug_stats().proxy_bytes,
        big.proxy_bytes,
        "one step: kept"
    );

    let (got, _) = eng
        .render(
            &rec,
            &Render::preview(
                RenderRequest::full(RenderScale::new(0.2)),
                prism_core::render::NEVER_STALE,
            ),
            Encoded,
        )
        .unwrap();
    let d = eng.debug_stats();
    assert_eq!(d.proxy_builds, 1, "derived, not developed");
    assert!(
        d.proxy_bytes * 3 < big.proxy_bytes,
        "the big proxy was dropped: {} -> {}",
        big.proxy_bytes,
        d.proxy_bytes
    );
    let fresh = engine();
    let mut other = mosaiced(&fresh, "proxy-ratchet");
    stack(&fresh, &mut other);
    let (want, _) = fresh
        .render(
            &other,
            &Render::preview(
                RenderRequest::full(RenderScale::new(0.2)),
                prism_core::render::NEVER_STALE,
            ),
            Encoded,
        )
        .unwrap();
    assert_eq!(
        fresh.debug_stats().proxy_bytes,
        d.proxy_bytes,
        "same 0.25 proxy"
    );
    let worst = max_diff(&got, &want);
    assert!(
        worst < 1.5 / 255.0,
        "derived vs developed 0.25 proxy: {worst}"
    );

    eng.render(
        &rec,
        &Render::preview(
            RenderRequest::full(RenderScale::new(0.2)),
            prism_core::render::NEVER_STALE,
        ),
        Encoded,
    )
    .unwrap();
    assert_eq!(eng.debug_stats().proxy_bytes, d.proxy_bytes);
    assert_eq!(eng.debug_stats().proxy_builds, 1);
}

#[test]
fn proxy_matches_direct_with_geometry() {
    let eng = engine();
    let mut rec = mosaiced(&eng, "proxy-geom");
    push(&eng, &mut rec, "bitmvk.tone", |p| {
        set_field(p, "tone", "exposure", 0.2f32)
    });
    push(&eng, &mut rec, "bitmvk.geometry", |p| {
        set_field(p, "geometry", "rotate", 9.0f32);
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
            Rect::new(Pt::new(0.05, 0.04), Pt::new(0.9, 0.7)),
        );
    });
    let req = RenderRequest::full(RenderScale::new(0.5));

    let (with_proxy, _) = eng
        .render(
            &rec,
            &Render::preview(req, prism_core::render::NEVER_STALE),
            Encoded,
        )
        .unwrap();
    eng.set_proxy_enabled(false);
    let (direct, _) = eng
        .render(
            &rec,
            &Render::preview(req, prism_core::render::NEVER_STALE),
            Encoded,
        )
        .unwrap();
    eng.set_proxy_enabled(true);

    assert_eq!(with_proxy.size, direct.size);
    assert!(max_diff(&with_proxy, &direct) < 6.0 / 255.0);
}

#[test]
fn binned_quick_develop_matches_full_and_scales_source_pixel_units() {
    const W: u32 = 4096;
    const H: u32 = 3072;
    let eng = engine();
    eng.set_max_tile(2048);
    let data = (0..H)
        .flat_map(|y| (0..W).map(move |x| (x, y)))
        .map(|(x, y)| {
            let fx = x as f32 / W as f32;
            let fy = y as f32 / H as f32;
            (0.2 + 0.6 * fx) * (0.85 + 0.15 * (fy * 12.0).sin())
        })
        .collect();
    let mut rec = add_photo(
        &eng,
        mosaic_texels_source("binned-4k", Size::new(W, H), Cfa::bayer("RGGB"), data),
    );
    push(&eng, &mut rec, "bitmvk.tone", |p| {
        set_field(p, "tone", "exposure", 0.35f32)
    });
    push(&eng, &mut rec, "bitmvk.sharpen", |p| {
        p.set("amount", 80.0f32);
        p.set("radius", 2.0f32);
    });
    push(&eng, &mut rec, "bitmvk.presence", |p| {
        set_field(p, "presence", "clarity", 35.0f32)
    });

    let scale = 1600.0 / W as f32;
    let req_binned = RenderRequest::full(RenderScale::new(scale))
        .develop_at(RenderScale::new(scale))
        .binned();
    let req_full = RenderRequest::full(RenderScale::new(scale)).develop_at(RenderScale::new(scale));

    let (binned_px, _) = eng
        .render(
            &rec,
            &Render::preview(req_binned, prism_core::render::NEVER_STALE),
            Encoded,
        )
        .unwrap();
    assert_eq!(binned_px.size, Size::new(1600, 1200));
    let after_binned = eng.debug_stats().proxy_builds;
    assert_eq!(after_binned, 1);

    let exp_id = match &rec.stack()[0] {
        StackEntry::Tool(i) => i.id(),
        StackEntry::Masked(_) => unreachable!(),
    };
    rec.edit(eng.registry(), |rec| {
        set_field(
            &mut rec
                .find_mut(exp_id)
                .unwrap()
                .params_checked_on_drop(eng.registry()),
            "tone",
            "exposure",
            0.6f32,
        )
    });
    let (binned_edited, _) = eng
        .render(
            &rec,
            &Render::preview(req_binned, prism_core::render::NEVER_STALE),
            Encoded,
        )
        .unwrap();
    assert_eq!(eng.debug_stats().proxy_builds, after_binned);

    let (full_edited, _) = eng
        .render(
            &rec,
            &Render::preview(req_full, prism_core::render::NEVER_STALE),
            Encoded,
        )
        .unwrap();
    assert_eq!(binned_edited.size, full_edited.size);
    assert_eq!(eng.debug_stats().proxy_builds, after_binned + 1);
    let worst = max_diff(&binned_edited, &full_edited);
    assert!(
        worst < 0.08,
        "binned quick develop with SourcePixels sharpen/clarity differs from full by {worst}"
    );
}

#[test]
fn rebuilt_raw_block_reuses_the_proxy_as_its_key_ignores_instance_ids() {
    let eng = engine();
    let mut rec = mosaiced(&eng, "proxy-raw-ids");
    let demosaic = rec.raw().unwrap().demosaic.tool().clone();
    let req = RenderRequest::full(RenderScale::new(0.5));
    eng.render(
        &rec,
        &Render::preview(req, prism_core::render::NEVER_STALE),
        Encoded,
    )
    .unwrap();
    let builds = eng.debug_stats().proxy_builds;

    let before = rec.raw().unwrap().demosaic.id();
    eng.set_demosaic(&mut rec, &demosaic).unwrap();
    assert_ne!(rec.raw().unwrap().demosaic.id(), before, "a fresh instance");
    eng.render(
        &rec,
        &Render::preview(req, prism_core::render::NEVER_STALE),
        Encoded,
    )
    .unwrap();
    assert_eq!(eng.debug_stats().proxy_builds, builds, "no second develop");
}

#[test]
#[ignore]
fn crop_commit_timing_50mp() {
    for keep in [0.9f32, 0.7, 0.5, 0.3] {
        let (eng, mut rec, _) = android_50mp(&format!("proxy-commit-{keep}"), 1.0);
        let fit = |eng: &Engine, rec: &EditRecord, long: f32| {
            let frame = eng
                .render_size(Caller::Plan, rec, RenderRequest::full(RenderScale::SOURCE))
                .unwrap();
            let f = (1600.0 / frame.long_edge() as f32).min(1.0);
            (
                RenderRequest::full(RenderScale::new((long / frame.long_edge() as f32).min(1.0)))
                    .develop_at(RenderScale::new(f)),
                f,
            )
        };
        let (req, _) = fit(&eng, &rec, 1600.0);
        let t = std::time::Instant::now();
        eng.render(
            &rec,
            &Render::preview(req, prism_core::render::NEVER_STALE),
            Encoded,
        )
        .unwrap();
        let open_ms = t.elapsed().as_secs_f64() * 1e3;
        eng.render(
            &rec,
            &Render::preview(req, prism_core::render::NEVER_STALE),
            Encoded,
        )
        .unwrap();
        let before = eng.debug_stats().proxy_builds;
        let geom = match &rec.stack()[1] {
            StackEntry::Tool(i) => i.id(),
            StackEntry::Masked(_) => unreachable!(),
        };
        let (w, h) = (8192.0f32, 6144.0f32);
        let side = [1.0, h / w];
        let [x0, y0] = side.map(|v| v * (1.0 - keep) / 2.0);
        let [x1, y1] = side.map(|v| v * (1.0 + keep) / 2.0);
        rec.edit(eng.registry(), |rec| {
            set_field(
                &mut rec
                    .find_mut(geom)
                    .unwrap()
                    .params_checked_on_drop(eng.registry()),
                "crop",
                "rect",
                Rect::new(Pt::new(x0, y0), Pt::new(x1, y1)),
            )
        });
        let (progressive, _) = fit(&eng, &rec, 800.0);
        let t = std::time::Instant::now();
        eng.render(
            &rec,
            &Render::preview(progressive, prism_core::render::NEVER_STALE),
            Encoded,
        )
        .unwrap();
        let progressive_ms = t.elapsed().as_secs_f64() * 1e3;
        let mid = eng.debug_stats().proxy_builds;
        let (fin, f) = fit(&eng, &rec, 1600.0);
        let t = std::time::Instant::now();
        eng.render(
            &rec,
            &Render::preview(fin, prism_core::render::NEVER_STALE),
            Encoded,
        )
        .unwrap();
        let final_ms = t.elapsed().as_secs_f64() * 1e3;
        let d = eng.debug_stats();
        println!(
            "crop keep {keep}: uncropped view {open_ms:.0} ms; fit scale {f:.4}; 800 px pass {progressive_ms:.0} ms ({} proxy builds), \
             1600 px final {final_ms:.0} ms ({} proxy builds), proxy {} MB",
            mid - before,
            d.proxy_builds - mid,
            d.proxy_bytes >> 20
        );
    }
}

#[test]
#[ignore]
fn proxy_peak_bytes_50mp() {
    let mb = |b: u64| b as f64 / (1 << 20) as f64;
    let (eng, mut rec, fit) = android_50mp("proxy-peak", 1.0);
    let mut peak = 0u64;
    let run = |eng: &Engine, rec: &EditRecord, req: RenderRequest, peak: &mut u64| {
        eng.render(
            rec,
            &Render::preview(req, prism_core::render::NEVER_STALE),
            Encoded,
        )
        .unwrap();
        *peak = (*peak).max(eng.debug_stats().proxy_bytes);
    };
    run(
        &eng,
        &rec,
        RenderRequest::full(RenderScale::new(fit)),
        &mut peak,
    );
    println!(
        "open at fit ({fit:.3}): peak {:.1} MB, {} builds",
        mb(peak),
        eng.debug_stats().proxy_builds
    );
    for s in [2.0 * fit, 4.0 * fit] {
        run(
            &eng,
            &rec,
            RenderRequest::full(RenderScale::new(s)),
            &mut peak,
        );
    }
    run(
        &eng,
        &rec,
        RenderRequest::full(RenderScale::new(fit)),
        &mut peak,
    );
    println!(
        "zoom to 100% and back: peak {:.1} MB, now {:.1} MB, {} builds",
        mb(peak),
        mb(eng.debug_stats().proxy_bytes),
        eng.debug_stats().proxy_builds
    );

    peak = 0;
    let geom = match &rec.stack()[1] {
        StackEntry::Tool(i) => i.id(),
        StackEntry::Masked(_) => unreachable!(),
    };
    let (w, h) = (8192.0f32, 6144.0f32);
    let keep = 0.4;
    let side = [1.0, h / w];
    let [x0, y0] = side.map(|v| v * (1.0 - keep) / 2.0);
    let [x1, y1] = side.map(|v| v * (1.0 + keep) / 2.0);
    let full_rect = rec
        .find(geom)
        .unwrap()
        .params()
        .at_as::<Rect>(param_path!("crop.rect"))
        .unwrap();
    rec.edit(eng.registry(), |rec| {
        set_field(
            &mut rec
                .find_mut(geom)
                .unwrap()
                .params_checked_on_drop(eng.registry()),
            "crop",
            "rect",
            Rect::new(Pt::new(x0, y0), Pt::new(x1, y1)),
        )
    });
    let cropped = 1600.0
        / eng
            .render_size(Caller::Plan, &rec, RenderRequest::full(RenderScale::SOURCE))
            .unwrap()
            .long_edge() as f32;
    run(
        &eng,
        &rec,
        RenderRequest::full(RenderScale::new(cropped / 2.0)).develop_at(RenderScale::new(cropped)),
        &mut peak,
    );
    run(
        &eng,
        &rec,
        RenderRequest::full(RenderScale::new(cropped)),
        &mut peak,
    );
    rec.edit(eng.registry(), |rec| {
        set_field(
            &mut rec
                .find_mut(geom)
                .unwrap()
                .params_checked_on_drop(eng.registry()),
            "crop",
            "rect",
            full_rect,
        )
    });
    run(
        &eng,
        &rec,
        RenderRequest::full(RenderScale::new(fit)),
        &mut peak,
    );
    println!(
        "40% crop ({cropped:.3}) then leave: peak {:.1} MB, now {:.1} MB, {} builds",
        mb(peak),
        mb(eng.debug_stats().proxy_bytes),
        eng.debug_stats().proxy_builds
    );
}

#[test]
fn a_proxy_build_and_an_export_over_many_tiles_keep_uploads_within_their_share() {
    let eng = engine();
    eng.set_max_tile(128);
    eng.set_cache_budget(prism_core::engine::PHONE_CACHE_TOTAL / 128);
    let rec = tiling_record(&eng, "uploads-per-tile");
    let (_, preview) = eng
        .render(
            &rec,
            &Render::preview(
                RenderRequest::full(RenderScale::new(0.75)),
                prism_core::render::NEVER_STALE,
            ),
            Encoded,
        )
        .unwrap();
    let d = eng.debug_stats();
    assert_eq!(d.proxy_builds, 1, "the preview developed a proxy");
    assert!(
        d.upload_bytes <= d.upload_share,
        "proxy build: {} > {}",
        d.upload_bytes,
        d.upload_share
    );
    let (_, export) = eng
        .render(
            &rec,
            &Render::export(RenderRequest::full(RenderScale::SOURCE)),
            Rgb16,
        )
        .unwrap();
    assert!(
        preview.tiles > 1 && export.tiles > 3,
        "both span many tiles: {preview:?} {export:?}"
    );
    let d = eng.debug_stats();
    assert!(
        d.upload_bytes <= d.upload_share,
        "export: {} > {}",
        d.upload_bytes,
        d.upload_share
    );
}

#[test]
fn two_renders_of_a_large_rgb_source_bin_it_once_at_the_phone_budget() {
    const W: u32 = 3600;
    const H: u32 = 2700;
    let eng = engine();
    eng.set_cache_budget(prism_core::engine::PHONE_CACHE_TOTAL);
    let pixels = (0..W * H)
        .map(|i| [0.1 + 0.8 * (i % W) as f32 / W as f32, 0.4, 0.3, 1.0])
        .collect();
    let rec = add_photo(
        &eng,
        rgba_texels_source("binned-once", Size::new(W, H), pixels),
    );
    let preview = Render::preview(
        RenderRequest::full(RenderScale::new(0.1)).binned(),
        prism_core::render::NEVER_STALE,
    );
    eng.render(&rec, &preview, Encoded).unwrap();
    eng.render(&rec, &preview, Encoded).unwrap();
    assert_eq!(
        eng.debug_stats().source_bins,
        1,
        "the binned source outlives the render that made it"
    );
}

#[test]
fn four_concurrent_first_renders_of_a_large_source_bin_it_once() {
    const W: u32 = 3600;
    const H: u32 = 2700;
    const FIRST_RENDERS: usize = 4;
    let eng = engine();
    let pixels = (0..W * H)
        .map(|i| [0.1 + 0.8 * (i % W) as f32 / W as f32, 0.4, 0.3, 1.0])
        .collect();
    let rec = add_photo(
        &eng,
        rgba_texels_source("binned-by-four", Size::new(W, H), pixels),
    );
    let preview = Render::preview(
        RenderRequest::full(RenderScale::new(0.1)).binned(),
        prism_core::render::NEVER_STALE,
    );
    let start = std::sync::Barrier::new(FIRST_RENDERS);
    std::thread::scope(|scope| {
        for _ in 0..FIRST_RENDERS {
            scope.spawn(|| {
                start.wait();
                eng.render(&rec, &preview, Encoded).unwrap();
            });
        }
    });
    assert_eq!(
        eng.debug_stats().source_bins,
        1,
        "one build per source, however many renders ask at once"
    );
}

#[test]
fn a_developed_render_is_the_base_of_a_full_render_at_the_same_scale_from_the_same_proxy() {
    let eng = engine_whose_renders_repeat_bit_for_bit();
    let mut rec = mosaiced(&eng, "developed-shares-the-base");
    let mut bare = rec.clone();
    bare.edit(eng.registry(), |r| r.set_stack(Vec::new()));
    stack(&eng, &mut rec);
    let preview = Render::preview(
        RenderRequest::full(RenderScale::new(0.25)),
        prism_core::render::NEVER_STALE,
    );
    eng.render(&rec, &preview, Encoded).unwrap();
    let (builds, direct) = (
        eng.debug_stats().proxy_builds,
        eng.debug_stats().direct_develops,
    );
    let (developed, _) = eng
        .render(&rec, &preview, prism_core::render::Developed(Encoded))
        .unwrap();
    assert_eq!(
        eng.debug_stats().proxy_builds,
        builds,
        "the developed render reads the full render's proxy"
    );
    assert_eq!(
        eng.debug_stats().direct_develops,
        direct,
        "and develops nothing from the source"
    );
    let (base, _) = eng.render(&bare, &preview, Encoded).unwrap();
    assert_eq!(developed.size, base.size);
    assert_eq!(
        developed.data, base.data,
        "the developed render is the full render's base"
    );
}

#[test]
fn a_curve_histogram_refresh_reads_the_develop_of_the_one_before() {
    let input_of_the_curve = |eng: &Engine, rec: &EditRecord, curve| {
        let fit = RenderRequest::full(RenderScale::new(0.25)).develop_at(RenderScale::new(0.5));
        let render = Render::preview(fit, prism_core::render::NEVER_STALE).in_background();
        let input = prism_core::render::InputInItsFrame(curve);
        eng.render(rec, &render, input).unwrap().0.data
    };
    let photo_with_a_curve = |eng: &Engine| {
        let mut rec = mosaiced(eng, "histogram");
        let tone = push(eng, &mut rec, "bitmvk.tone", |_| {});
        let curve = push(eng, &mut rec, "bitmvk.tone_curve", |_| {});
        (rec, tone, curve)
    };
    let brighten = |eng: &Engine, rec: &mut EditRecord, tone| {
        rec.edit(eng.registry(), |rec| {
            let mut params = (rec.find_mut(tone).unwrap()).params_checked_on_drop(eng.registry());
            set_field(&mut params, "tone", "exposure", 0.7f32)
        })
    };
    let eng = engine_whose_renders_repeat_bit_for_bit();
    let (mut rec, tone, curve) = photo_with_a_curve(&eng);
    let before_the_edit = input_of_the_curve(&eng, &rec, curve);
    let developed = eng.debug_stats().direct_develops;
    brighten(&eng, &mut rec, tone);
    let refreshed = input_of_the_curve(&eng, &rec, curve);
    assert_eq!(eng.debug_stats().direct_develops, developed);
    assert_ne!(refreshed, before_the_edit);

    let fresh_eng = engine_whose_renders_repeat_bit_for_bit();
    let (mut rec, tone, curve) = photo_with_a_curve(&fresh_eng);
    brighten(&fresh_eng, &mut rec, tone);
    assert!(refreshed == input_of_the_curve(&fresh_eng, &rec, curve));
}
