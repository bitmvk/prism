//! End-to-end tests for `builtin.basic`: the Tone/Presence/Levels stages (Basic is their
//! only home), `builtin.white_balance` (Basic's first stage up to v3), pixel fusion,
//! conditional filter execution, tiling invariance, Dehaze physics and Texture frequency
//! selectivity.

mod common;
use common::*;
use prism_core::edit::{EditRecord, SourceId};
use prism_core::engine::{Pixels, ProbePoint};
use prism_core::io::{Cfa, Mosaic, SourceImage, SourcePixels};
use prism_core::{
    BitDepth, Engine, ParamPath, ParamValue, Primaries, Pt, Rect, RenderRequest, Size,
};

const TW: u32 = 384;
const TH: u32 = 240;

fn set_basic(eng: &Engine, rec: &mut EditRecord, id: prism_core::InstanceId, path: &str, v: f32) {
    eng.set_param(rec, id, &ParamPath::parse(path), ParamValue::Float(v))
        .unwrap_or_else(|e| panic!("set {path} = {v}: {e}"));
}

/// `probe_after / probe_before` on channel `c` at the centre of `rec`.
fn ratio(eng: &Engine, rec: &EditRecord, id: prism_core::InstanceId, c: usize) -> f32 {
    let before = eng
        .probe(rec, ProbePoint::Before(id), Pt::new(0.5, 0.3))
        .unwrap()
        .rgba;
    let after = eng
        .probe(rec, ProbePoint::After(id), Pt::new(0.5, 0.3))
        .unwrap()
        .rgba;
    after[c] / before[c]
}

/// Detailed RGB test image spanning shadows, midtones, highlights and saturated colors.
fn rich_scene(eng: &Engine, name: &str, w: u32, h: u32) -> EditRecord {
    let data = (0..h)
        .flat_map(|y| {
            (0..w).map(move |x| {
                let fx = x as f32 / w as f32;
                let fy = y as f32 / h as f32;
                let wave = 0.72 + 0.28 * (x as f32 * 0.4).sin() * (y as f32 * 0.35).cos();
                let block = if (x / 19 + y / 15).is_multiple_of(2) {
                    1.0
                } else {
                    0.42
                };
                let d = wave * block;
                [
                    (0.04 + 0.85 * fx) * d,
                    (0.06 + 0.70 * fy) * d,
                    (0.75 - 0.65 * fx) * d,
                    1.0,
                ]
            })
        })
        .collect();
    let mut rec = eng
        .add_source(SourceImage::new(
            SourceId(name.into()),
            prism_core::util::hash_bytes(name.as_bytes()),
            Size::new(w, h),
            Primaries::REC709,
            SourcePixels::Rgb(data),
        ))
        .unwrap();
    // Unquantized F16 output so equivalence checks test true floating-point agreement (< 1e-6).
    rec.output.bit_depth = BitDepth::F16;
    rec
}

fn raw_scene(eng: &Engine, name: &str) -> EditRecord {
    let cfa = Cfa::bayer("RGGB");
    let data = (0..H)
        .flat_map(|y| (0..W).map(move |x| (x, y)))
        .map(|(x, y)| {
            let fx = x as f32 / W as f32;
            let fy = y as f32 / H as f32;
            let rgb = [0.1 + 0.6 * fx, 0.12 + 0.5 * fy, 0.5 - 0.3 * fx];
            rgb[cfa.color_at(x, y) as usize]
        })
        .collect();
    let mut rec = eng
        .add_source(SourceImage::new(
            SourceId(name.into()),
            prism_core::util::hash_bytes(name.as_bytes()),
            Size::new(W, H),
            Primaries::REC709,
            SourcePixels::Mosaic(Mosaic {
                cfa,
                data,
                wb: [1.6, 1.0, 1.4],
                cam_to_xyz: Primaries::REC709.to_xyz(),
            }),
        ))
        .unwrap();
    rec.output.bit_depth = BitDepth::F16;
    rec
}

/// Basic is the only home of the Tone/Presence/Levels stages, so these check the stage math
/// against its documented definition: exposure in stops, the log-luminance tone response,
/// neutral white balance at 6500 K (the White Balance tool), OKLCH presence, and clarity as
/// local contrast.
#[test]
fn basic_stages_match_their_known_math() {
    let eng = engine();

    // 1. Exposure: +ev stops multiply working-space linear light by 2^ev.
    for ev in [-1.75f32, 0.65, 2.25] {
        let mut rec = flat_record(&eng, "basic-exp", 0.18);
        let id = push(&eng, &mut rec, "builtin.basic", |_| {});
        set_basic(&eng, &mut rec, id, "tone.exposure", ev);
        for c in 0..3 {
            let got = ratio(&eng, &rec, id, c);
            let want = ev.exp2();
            assert!(
                (got - want).abs() <= 1e-3 * want,
                "exposure {ev} channel {c}: ratio {got} vs {want}"
            );
        }
    }

    // 2. Tone: works in stops around middle gray (0.18).
    let tone = |name: &str, value: f32, path: &str, slider: f32, want: f32| {
        let mut rec = flat_record(&eng, name, value);
        let id = push(&eng, &mut rec, "builtin.basic", |_| {});
        set_basic(&eng, &mut rec, id, path, slider);
        for c in 0..3 {
            let got = ratio(&eng, &rec, id, c);
            assert!(
                (got - want).abs() <= 2e-3,
                "{path} {slider} on {value} channel {c}: ratio {got} vs {want}"
            );
        }
    };
    // Contrast +100 doubles the distance from middle gray (+2 EV → +1 stop, -2 EV → -1).
    tone("basic-contrast-hi", 0.18 * 4.0, "tone.contrast", 100.0, 2.0);
    tone("basic-contrast-lo", 0.18 / 4.0, "tone.contrast", 100.0, 0.5);
    // Highlights -100 pulls a +4 EV pixel down one stop; shadows +100 lifts -4 EV.
    tone(
        "basic-highlights",
        0.18 * 16.0,
        "tone.highlights",
        -100.0,
        0.5,
    );
    tone("basic-shadows", 0.18 / 16.0, "tone.shadows", 100.0, 2.0);
    // Whites +100 lifts +4 EV one stop; blacks -100 crushes -6 EV one stop.
    tone("basic-whites", 0.18 * 16.0, "tone.whites", 100.0, 2.0);
    tone("basic-blacks", 0.18 / 64.0, "tone.blacks", -100.0, 0.5);

    // 3. White balance: neutral at 6500 K, and the slider direction is the physical one
    // (a lower scene temperature cools the corrected image, positive tint goes magenta).
    {
        let mut rec = flat_record(&eng, "basic-wb-neutral", 0.3);
        let id = push(&eng, &mut rec, "builtin.white_balance", |_| {});
        let before = eng
            .probe(&rec, ProbePoint::Before(id), Pt::new(0.5, 0.3))
            .unwrap()
            .rgba;
        let after = eng
            .probe(&rec, ProbePoint::After(id), Pt::new(0.5, 0.3))
            .unwrap()
            .rgba;
        assert_eq!(before, after, "6500 K / 0 tint must be neutral");
    }
    {
        let mut cool = flat_record(&eng, "basic-wb-cool", 0.3);
        let id = push(&eng, &mut cool, "builtin.white_balance", |_| {});
        set_basic(&eng, &mut cool, id, "temperature", 4000.0);
        assert!(
            ratio(&eng, &cool, id, 2) > ratio(&eng, &cool, id, 0),
            "a lower scene temperature must make the corrected image bluer"
        );

        let mut warm = flat_record(&eng, "basic-wb-warm", 0.3);
        let id = push(&eng, &mut warm, "builtin.white_balance", |_| {});
        set_basic(&eng, &mut warm, id, "temperature", 9000.0);
        assert!(
            ratio(&eng, &warm, id, 2) < ratio(&eng, &warm, id, 0),
            "a higher scene temperature must make the corrected image warmer"
        );

        let mut green = flat_record(&eng, "basic-wb-tint", 0.3);
        let id = push(&eng, &mut green, "builtin.white_balance", |_| {});
        set_basic(&eng, &mut green, id, "tint", 18.0);
        assert!(
            ratio(&eng, &green, id, 1) < ratio(&eng, &green, id, 0),
            "positive (Lightroom) tint names a green light: the image turns magenta"
        );
    }
    // The same stage on a raw mosaic (the raw block develops first, then the tool runs).
    {
        let base = raw_scene(&eng, "basic-wb-raw");
        let mut rec = raw_scene(&eng, "basic-wb-raw");
        let id = push(&eng, &mut rec, "builtin.white_balance", |_| {});
        set_basic(&eng, &mut rec, id, "temperature", 4200.0);
        set_basic(&eng, &mut rec, id, "tint", 30.0);
        let d = max_diff(&render(&eng, &base), &render(&eng, &rec));
        assert!(d > 0.01, "raw White Balance changed nothing: {d}");
    }

    // 4. Presence: saturation -100 is grey; vibrance lifts low chroma more than high chroma.
    {
        let mut rec = rich_scene(&eng, "basic-grey", 96, 64);
        let id = push(&eng, &mut rec, "builtin.basic", |_| {});
        set_basic(&eng, &mut rec, id, "presence.saturation", -100.0);
        for (x, y) in [(8, 8), (48, 32), (90, 60)] {
            let c = eng
                .probe(
                    &rec,
                    ProbePoint::After(id),
                    Pt::new(x as f32 / 96.0, y as f32 / 64.0),
                )
                .unwrap()
                .rgba;
            let d = (c[0] - c[1])
                .abs()
                .max((c[1] - c[2]).abs())
                .max((c[0] - c[2]).abs());
            // The OKLab matrices are rounded to 10 digits; a neutral round trip leaves a
            // ~1e-3 relative channel spread (the same for every neutral colour).
            assert!(d < 1.5e-3, "saturation -100 left chroma {d} at ({x},{y})");
        }
    }
    let spread = |name: &str, rgb: [f32; 3], vibrance: f32| {
        let data = vec![[rgb[0], rgb[1], rgb[2], 1.0]; (W * H) as usize];
        let mut rec = eng
            .add_source(SourceImage::new(
                SourceId(name.into()),
                prism_core::util::hash_bytes(name.as_bytes()),
                Size::new(W, H),
                Primaries::REC709,
                SourcePixels::Rgb(data),
            ))
            .unwrap();
        let id = push(&eng, &mut rec, "builtin.basic", |_| {});
        set_basic(&eng, &mut rec, id, "presence.vibrance", vibrance);
        let before = eng
            .probe(&rec, ProbePoint::Before(id), Pt::new(0.5, 0.3))
            .unwrap()
            .rgba;
        let after = eng
            .probe(&rec, ProbePoint::After(id), Pt::new(0.5, 0.3))
            .unwrap()
            .rgba;
        let s = |c: [f32; 4]| c[0].max(c[1]).max(c[2]) - c[0].min(c[1]).min(c[2]);
        s(after) / s(before).max(1e-6)
    };
    let low = spread("basic-vib-low", [0.30, 0.34, 0.30], 100.0);
    let high = spread("basic-vib-high", [0.80, 0.02, 0.02], 100.0);
    assert!(
        low > 1.2 && high < 1.05,
        "vibrance must favour low chroma: low {low:.3}, high {high:.3}"
    );

    // 5. Clarity is local contrast: a flat frame is untouched, structure is boosted.
    {
        let mut flat = flat_record(&eng, "basic-clarity-flat", 0.18);
        let id = push(&eng, &mut flat, "builtin.basic", |_| {});
        set_basic(&eng, &mut flat, id, "presence.clarity", 70.0);
        let before = eng
            .render_pixels(&flat, RenderRequest::full(1.0))
            .unwrap()
            .0;
        let mut untouched = flat.clone();
        untouched.stack.clear();
        let plain = eng
            .render_pixels(&untouched, RenderRequest::full(1.0))
            .unwrap()
            .0;
        let d = max_diff(&before, &plain);
        assert!(d < 1e-6, "clarity must not change a flat frame: {d}");

        let mut rec = rich_scene(&eng, "basic-clarity", 128, 96);
        let id = push(&eng, &mut rec, "builtin.basic", |_| {});
        set_basic(&eng, &mut rec, id, "presence.clarity", 70.0);
        let after = render(&eng, &rec);
        let base = rich_scene(&eng, "basic-clarity", 128, 96);
        let d = max_diff(&render(&eng, &base), &after);
        assert!(d > 0.01, "clarity must change structured content: {d}");
    }
}

/// Basic's stage order is Exposure → Levels → Tone → Dehaze → Texture → Clarity → Presence. With a spatial effect active the pre stages move from the fused pixel pass into
/// `pre.wgsl` and Vibrance/Saturation into `post.wgsl`. Running one Basic instance per stage
/// must produce the identical image, so both paths hold the same math.
#[test]
fn basic_pre_and_post_paths_match_one_instance_per_stage() {
    const PRE: [(&str, f32); 8] = [
        ("tone.exposure", 0.6),
        ("levels.black_point", 2.0),
        ("levels.white_point", 95.0),
        ("tone.contrast", 30.0),
        ("tone.highlights", -35.0),
        ("tone.shadows", 45.0),
        ("tone.whites", 15.0),
        ("tone.blacks", -20.0),
    ];

    fn basic_record(eng: &Engine, name: &str, edits: &[(&str, f32)]) -> EditRecord {
        let mut rec = rich_scene(eng, name, 256, 192);
        let id = push(eng, &mut rec, "builtin.basic", |_| {});
        for &(k, v) in edits {
            set_basic(eng, &mut rec, id, k, v);
        }
        rec
    }
    /// The PRE stages in one Basic, then one Basic per extra stage.
    fn chain_record(eng: &Engine, name: &str, effects: &[(&str, f32)]) -> EditRecord {
        let mut rec = basic_record(eng, name, &PRE);
        for &(k, v) in effects {
            let id = push(eng, &mut rec, "builtin.basic", |_| {});
            set_basic(eng, &mut rec, id, k, v);
        }
        rec
    }

    // Pre + Texture + Post: covers pre.wgsl and post.wgsl.
    {
        let eng = engine();
        let mut edits = PRE.to_vec();
        edits.push(("presence.texture", 60.0));
        edits.push(("presence.vibrance", 35.0));
        edits.push(("presence.saturation", -15.0));
        let a = basic_record(&eng, "eq-chain-all", &edits);
        let mut b = chain_record(&eng, "eq-chain-all", &[("presence.texture", 60.0)]);
        // Vibrance and saturation are one OKLCH round trip in `apply_presence`: keep them on
        // one instance so the comparison is about the pre/post passes, not float re-rounding.
        let id = push(&eng, &mut b, "builtin.basic", |_| {});
        set_basic(&eng, &mut b, id, "presence.vibrance", 35.0);
        set_basic(&eng, &mut b, id, "presence.saturation", -15.0);
        let d = max_diff(&render(&eng, &a), &render(&eng, &b));
        assert!(d <= 1e-6, "pre+texture+post chain: diff {d}");
    }

    // Pre + Dehaze: the airlight CPU port must match the GPU pre stages.
    {
        let eng = engine();
        let mut edits = PRE.to_vec();
        edits.push(("presence.dehaze", 55.0));
        let a = basic_record(&eng, "eq-chain-dehaze", &edits);
        let b = chain_record(&eng, "eq-chain-dehaze", &[("presence.dehaze", 55.0)]);
        let d = max_diff(&render(&eng, &a), &render(&eng, &b));
        assert!(d <= 2e-5, "pre+dehaze chain: diff {d}");
    }

    // Pre + Clarity.
    {
        let eng = engine();
        let mut edits = PRE.to_vec();
        edits.push(("presence.clarity", 50.0));
        let a = basic_record(&eng, "eq-chain-clarity", &edits);
        let b = chain_record(&eng, "eq-chain-clarity", &[("presence.clarity", 50.0)]);
        let d = max_diff(&render(&eng, &a), &render(&eng, &b));
        assert!(d <= 1e-6, "pre+clarity chain: diff {d}");
    }
}

/// Levels-style Black/White Point: linear remap before Tone, in scene-referred working
/// space. Defaults are an exact no-op; a closed gap stays finite and non-negative.
#[test]
fn basic_black_and_white_points_remap_before_tone() {
    let eng = engine();
    let remap = |black: f32, white: f32, v: f32| -> f32 {
        ((v - black / 100.0) / ((white - black) / 100.0).max(1e-3)).max(0.0)
    };

    // Default is exact identity.
    {
        let mut rec = flat_record(&eng, "levels-default", 0.3);
        let id = push(&eng, &mut rec, "builtin.basic", |_| {});
        let before = eng
            .probe(&rec, ProbePoint::Before(id), Pt::new(0.5, 0.3))
            .unwrap()
            .rgba;
        let after = eng
            .probe(&rec, ProbePoint::After(id), Pt::new(0.5, 0.3))
            .unwrap()
            .rgba;
        assert_eq!(before, after);
    }

    // Remap correctness: black 20 % / white 100 % maps 0.2 → 0.0 and 0.6 → 0.5.
    {
        let mut rec = flat_record(&eng, "levels-remap", 0.6);
        let id = push(&eng, &mut rec, "builtin.basic", |_| {});
        set_basic(&eng, &mut rec, id, "levels.black_point", 20.0);
        let after = eng
            .probe(&rec, ProbePoint::After(id), Pt::new(0.5, 0.3))
            .unwrap()
            .rgba;
        for (c, got) in after.iter().take(3).enumerate() {
            assert!(
                (got - remap(20.0, 100.0, 0.6)).abs() < 1e-5,
                "channel {c}: {got} vs {}",
                remap(20.0, 100.0, 0.6)
            );
        }

        let mut rec = flat_record(&eng, "levels-white", 0.3);
        let id = push(&eng, &mut rec, "builtin.basic", |_| {});
        set_basic(&eng, &mut rec, id, "levels.white_point", 50.0);
        let after = eng
            .probe(&rec, ProbePoint::After(id), Pt::new(0.5, 0.3))
            .unwrap()
            .rgba;
        for (c, got) in after.iter().take(3).enumerate() {
            assert!(
                (got - 2.0 * 0.3).abs() < 1e-5,
                "white 50 %: channel {c} {got} vs {}",
                2.0 * 0.3
            );
        }
    }

    // Extremes and a closed gap: finite, non-negative, no NaN in the rendered output.
    for (black, white) in [(100.0f32, 0.0f32), (100.0, 100.0), (0.0, 0.0)] {
        let mut rec = pattern_record(&eng, "levels-extreme");
        let id = push(&eng, &mut rec, "builtin.basic", |_| {});
        set_basic(&eng, &mut rec, id, "levels.black_point", black);
        set_basic(&eng, &mut rec, id, "levels.white_point", white);
        let a = eng
            .probe(&rec, ProbePoint::After(id), Pt::new(0.5, 0.3))
            .unwrap()
            .rgba;
        assert!(
            a.iter().all(|v| v.is_finite() && *v >= 0.0),
            "black {black} white {white}: {a:?}"
        );
        let out = render(&eng, &rec);
        assert!(out.data.iter().flatten().all(|v| v.is_finite()));
    }
}

/// Dehaze's airlight is a whole-frame statistic. It must not depend on whether a preview
/// proxy exists, on the render scale, on the ROI, or on caching (exports): every path has
/// to divide by the same atmospheric light.
#[test]
fn dehaze_airlight_is_identical_with_and_without_the_preview_proxy() {
    let eng = engine();
    // A 512 px long edge has a 0.25 probe scale, so a 0.5 fit proxy is fine enough for the
    // old probe path to have reused it.
    let mut rec = rich_scene(&eng, "dehaze-airlight", 512, 384);
    // White Balance below Basic is part of the probe input, as it was inside Basic v3.
    push(&eng, &mut rec, "builtin.white_balance", |p| {
        p.set("mode", ParamValue::Enum(1));
        p.set("temperature", 7000.0f32);
    });
    let id = push(&eng, &mut rec, "builtin.basic", |_| {});
    for (k, v) in [
        ("tone.exposure", 0.4),
        ("tone.contrast", 20.0),
        ("presence.dehaze", 65.0),
    ] {
        set_basic(&eng, &mut rec, id, k, v);
    }
    let fit = RenderRequest::full(0.5);

    // Direct develop reference (no proxy at all).
    eng.set_proxy_enabled(false);
    let (direct, _) = eng.render_pixels(&rec, fit).unwrap();

    // First proxy render: the probe runs before the proxy is built.
    eng.set_proxy_enabled(true);
    let (first, _) = eng.render_pixels(&rec, fit).unwrap();
    assert_eq!(eng.debug_stats().proxy_builds, 1, "the fit proxy was built");

    // Drop the result and probe caches but keep the proxy: the render must come out
    // identical. Before the fix the second probe read the proxy and changed the airlight.
    eng.clear_caches();
    let (second, _) = eng.render_pixels(&rec, fit).unwrap();
    assert_eq!(
        second.data, first.data,
        "the airlight changed once the preview proxy existed"
    );

    // The f16 proxy base is the only allowed difference from a direct develop.
    let d = max_diff(&first, &direct);
    assert!(d < 0.02, "proxy fit differs from direct by {d}");

    // A ROI tile at fit uses the same whole-frame airlight and base.
    eng.clear_caches();
    let (full, _) = eng.render_pixels(&rec, fit).unwrap();
    let roi = Rect::new(Pt::new(0.25, 0.25), Pt::new(0.75, 0.75));
    let (part, _) = eng
        .render_pixels(
            &rec,
            RenderRequest {
                roi: Some(roi),
                ..fit
            },
        )
        .unwrap();
    let (ox, oy) = (
        (0.25f32 * 512.0 * 0.5).round() as u32,
        (0.25f32 * 512.0 * 0.5).round() as u32,
    );
    let mut worst = 0.0f32;
    for y in 0..part.size.h {
        for x in 0..part.size.w {
            let a = px(&part, x, y);
            let b = px(&full, ox + x, oy + y);
            for c in 0..3 {
                worst = worst.max((a[c] - b[c]).abs());
            }
        }
    }
    assert!(worst < 1e-5, "dehaze fit ROI differs from full by {worst}");

    // Full scale with the finer proxy cached vs proxy disabled: identical, because a
    // full-scale render never uses the proxy for its base either.
    eng.set_proxy_enabled(true);
    eng.clear_caches();
    let (cached_full, _) = eng.render_pixels(&rec, RenderRequest::full(1.0)).unwrap();
    eng.set_proxy_enabled(false);
    eng.clear_caches();
    let (direct_full, _) = eng.render_pixels(&rec, RenderRequest::full(1.0)).unwrap();
    assert_eq!(
        cached_full.data, direct_full.data,
        "full-scale render changed its airlight because a proxy was cached"
    );

    // The export path (caching off) sees the same airlight as the cached render.
    eng.set_proxy_enabled(true);
    let (size, rgb8, _) = eng.render_rgb8(&rec, RenderRequest::full(1.0)).unwrap();
    assert_eq!(size, cached_full.size);
    for (i, b) in rgb8.iter().enumerate() {
        let want = cached_full.data[i / 3][i % 3].clamp(0.0, 1.0) * 255.0;
        assert!(
            (*b as f32 - want).abs() <= 1.0,
            "export code {b} vs cached render {want}"
        );
    }
}

#[test]
fn basic_fuses_pixel_parts_and_skips_inactive_effects() {
    let eng = engine();

    // Pixel-only Basic fuses with adjacent Pixel tools (White Balance below, Vignette above)
    // into a single fused pixel unit.
    let mut rec = rich_scene(&eng, "basic-fuse", 96, 64);
    push(&eng, &mut rec, "builtin.white_balance", |p| {
        p.set("mode", ParamValue::Enum(1));
        p.set("temperature", 5500.0f32);
    });
    let id = push(&eng, &mut rec, "builtin.basic", |_| {});
    set_basic(&eng, &mut rec, id, "tone.exposure", 0.5);
    set_basic(&eng, &mut rec, id, "tone.contrast", 20.0);
    set_basic(&eng, &mut rec, id, "presence.vibrance", 25.0);
    push(&eng, &mut rec, "builtin.vignette", |p| {
        p.set("amount", -30.0f32)
    });
    let (_, stats) = eng.render_pixels(&rec, RenderRequest::full(1.0)).unwrap();
    assert_eq!(
        stats.pixel_units, 1,
        "White Balance + pixel-only Basic + Vignette must fuse into 1 pixel unit: {stats:?}"
    );

    // Filter passes only run when non-zero: compare dispatch counts for Texture alone vs
    // Texture + Clarity + Dehaze.
    let mut tex_only = rich_scene(&eng, "basic-tex-only", 96, 64);
    let id = push(&eng, &mut tex_only, "builtin.basic", |_| {});
    set_basic(&eng, &mut tex_only, id, "presence.texture", 40.0);
    let (_, s_tex) = eng
        .render_pixels(&tex_only, RenderRequest::full(1.0))
        .unwrap();

    let mut all_fx = rich_scene(&eng, "basic-all-fx", 96, 64);
    let id = push(&eng, &mut all_fx, "builtin.basic", |_| {});
    set_basic(&eng, &mut all_fx, id, "presence.texture", 40.0);
    set_basic(&eng, &mut all_fx, id, "presence.clarity", 40.0);
    set_basic(&eng, &mut all_fx, id, "presence.dehaze", 40.0);
    let (_, s_all) = eng
        .render_pixels(&all_fx, RenderRequest::full(1.0))
        .unwrap();

    // Base resample (1) + texture_h + texture_v + texture_combine (3) = 4 dispatches.
    assert_eq!(
        s_tex.dispatches, 4,
        "texture-only Basic must skip pre, dehaze, clarity, post and filter_blend: {s_tex:?}"
    );
    assert!(
        s_all.dispatches > s_tex.dispatches + 8,
        "enabling clarity + dehaze must dispatch their passes ({s_all:?} vs {s_tex:?})"
    );
}

#[test]
fn basic_tiled_equals_untiled_for_texture_clarity_and_dehaze() {
    type TileCase<'a> = (&'a str, &'a [(&'a str, f32)], u32, Option<u32>);
    let cases: &[TileCase] = &[
        ("texture+", &[("presence.texture", 70.0)], 240, Some(320)),
        ("texture-", &[("presence.texture", -65.0)], 240, Some(320)),
        ("clarity+", &[("presence.clarity", 60.0)], 288, Some(352)),
        ("dehaze+", &[("presence.dehaze", 65.0)], 288, Some(352)),
        ("dehaze-", &[("presence.dehaze", -55.0)], 288, Some(352)),
        (
            "all",
            &[
                ("tone.exposure", 0.3),
                ("tone.contrast", 18.0),
                ("presence.vibrance", 25.0),
                ("presence.dehaze", 45.0),
                ("presence.texture", 50.0),
                ("presence.clarity", 40.0),
            ],
            368,
            None,
        ),
    ];

    for (label, edits, cap_full, cap_half) in cases {
        let mut scales = vec![(1.0f32, *cap_full)];
        if let Some(c) = cap_half {
            scales.push((0.5f32, *c));
        }
        for (scale, tile_cap) in scales {
            let run = |tile_limit: Option<u32>| {
                let eng = engine();
                if let Some(t) = tile_limit {
                    eng.set_max_tile(t);
                }
                eng.set_proxy_enabled(false);
                let mut rec = rich_scene(&eng, &format!("tile-{label}-{scale}"), TW, TH);
                let id = push(&eng, &mut rec, "builtin.basic", |_| {});
                for &(k, v) in *edits {
                    set_basic(&eng, &mut rec, id, k, v);
                }
                eng.render_pixels(&rec, RenderRequest::full(scale)).unwrap()
            };
            let (whole, s1) = run(None);
            assert_eq!(s1.tiles, 1, "{label} scale {scale}: expected 1 whole tile");
            let (tiled, s2) = run(Some(tile_cap));
            assert!(
                s2.tiles > 1,
                "{label} scale {scale} max_tile {tile_cap}: expected multiple tiles ({s2:?})"
            );
            let d = max_diff(&whole, &tiled);
            assert!(
                d < 1e-6,
                "{label} scale {scale}: tiled ({} tiles) differs from untiled by {d}",
                s2.tiles
            );
        }
    }

    // ROI render of Dehaze matches the corresponding region of the full render (proving the
    // whole-frame airlight probe is ROI-invariant as well as tile-invariant).
    let eng = engine();
    eng.set_proxy_enabled(false);
    let mut rec = rich_scene(&eng, "dehaze-roi", TW, TH);
    let id = push(&eng, &mut rec, "builtin.basic", |_| {});
    set_basic(&eng, &mut rec, id, "presence.dehaze", 60.0);
    let (full, _) = eng.render_pixels(&rec, RenderRequest::full(1.0)).unwrap();
    let roi = Rect::new(Pt::new(0.25, 0.15), Pt::new(0.75, 0.55));
    let (part, _) = eng
        .render_pixels(
            &rec,
            RenderRequest {
                roi: Some(roi),
                ..RenderRequest::full(1.0)
            },
        )
        .unwrap();
    let (ox, oy) = (
        (0.25 * TW as f32).round() as u32,
        (0.15 * TW as f32).round() as u32,
    );
    let mut worst = 0.0f32;
    for y in 0..part.size.h {
        for x in 0..part.size.w {
            let a = px(&part, x, y);
            let b = px(&full, ox + x, oy + y);
            for c in 0..3 {
                worst = worst.max((a[c] - b[c]).abs());
            }
        }
    }
    assert!(
        worst < 1e-5,
        "dehaze ROI differs from full render by {worst}"
    );
}

fn mean_dark_channel(img: &Pixels) -> f32 {
    img.data
        .iter()
        .map(|p| p[0].min(p[1]).min(p[2]))
        .sum::<f32>()
        / img.data.len() as f32
}

fn luma_stddev(img: &Pixels) -> f32 {
    let lumas: Vec<f32> = img
        .data
        .iter()
        .map(|p| 0.2126 * p[0] + 0.7152 * p[1] + 0.0722 * p[2])
        .collect();
    let mean = lumas.iter().sum::<f32>() / lumas.len() as f32;
    let var = lumas.iter().map(|&l| (l - mean) * (l - mean)).sum::<f32>() / lumas.len() as f32;
    var.sqrt()
}

#[test]
fn dehaze_reduces_haze_and_negative_dehaze_adds_it() {
    let eng = engine();
    let (w, h) = (256u32, 192u32);
    // Synthetic clean scene with distinct dark/bright foreground and a bright hazy horizon.
    // Apply physical atmospheric scattering I = J * t + A * (1 - t).
    let airlight = [0.75f32, 0.78, 0.85];
    let data: Vec<[f32; 4]> = (0..h)
        .flat_map(|y| {
            (0..w).map(move |x| {
                let fx = x as f32 / w as f32;
                let fy = y as f32 / h as f32;
                if fy < 0.25 {
                    // Pure atmospheric sky band at the top.
                    [airlight[0], airlight[1], airlight[2], 1.0]
                } else {
                    // Foreground colorful pattern with genuine dark channels.
                    let checker = if ((x / 16) + (y / 16)).is_multiple_of(2) {
                        1.0
                    } else {
                        0.08
                    };
                    let j = [
                        (0.03 + 0.65 * fx) * checker,
                        (0.04 + 0.55 * (1.0 - fx)) * checker,
                        0.02 + 0.35 * ((x as f32 * 0.2).sin() * 0.5 + 0.5) * checker,
                    ];
                    // Deeper haze near the horizon (fy=0.25), lighter closer (fy=1.0).
                    let t = 0.35 + 0.25 * ((fy - 0.25) / 0.75);
                    [
                        j[0] * t + airlight[0] * (1.0 - t),
                        j[1] * t + airlight[1] * (1.0 - t),
                        j[2] * t + airlight[2] * (1.0 - t),
                        1.0,
                    ]
                }
            })
        })
        .collect();

    let make = |name: &str| {
        let mut rec = eng
            .add_source(SourceImage::new(
                SourceId(name.into()),
                prism_core::util::hash_bytes(name.as_bytes()),
                Size::new(w, h),
                Primaries::REC709,
                SourcePixels::Rgb(data.clone()),
            ))
            .unwrap();
        rec.output.bit_depth = BitDepth::F16;
        rec
    };

    let base_rec = make("hazy-base");
    let base = render(&eng, &base_rec);

    let mut pos_rec = make("hazy-pos");
    let pid = push(&eng, &mut pos_rec, "builtin.basic", |_| {});
    set_basic(&eng, &mut pos_rec, pid, "presence.dehaze", 80.0);
    let dehazed = render(&eng, &pos_rec);

    let mut neg_rec = make("hazy-neg");
    let nid = push(&eng, &mut neg_rec, "builtin.basic", |_| {});
    set_basic(&eng, &mut neg_rec, nid, "presence.dehaze", -70.0);
    let hazier = render(&eng, &neg_rec);

    let dc_base = mean_dark_channel(&base);
    let dc_pos = mean_dark_channel(&dehazed);
    let dc_neg = mean_dark_channel(&hazier);
    let sd_base = luma_stddev(&base);
    let sd_pos = luma_stddev(&dehazed);
    let sd_neg = luma_stddev(&hazier);

    assert!(
        dc_pos < dc_base - 0.08,
        "positive dehaze must lower dark channel: base={dc_base:.4}, dehazed={dc_pos:.4}"
    );
    assert!(
        sd_pos > sd_base * 1.25,
        "positive dehaze must increase contrast: base={sd_base:.4}, dehazed={sd_pos:.4}"
    );
    assert!(
        dc_neg > dc_base + 0.04,
        "negative dehaze must raise dark channel: base={dc_base:.4}, hazier={dc_neg:.4}"
    );
    assert!(
        sd_neg < sd_base * 0.85,
        "negative dehaze must reduce contrast: base={sd_base:.4}, hazier={sd_neg:.4}"
    );
}

#[test]
fn texture_changes_mid_frequencies_more_than_high_or_low() {
    let eng = engine();
    let (w, h) = (256u32, 64u32);

    // Measure the RMS change in interior luminance produced by Texture on a pure sinusoidal
    // grating of spatial period `period_px` centered on middle gray (0.18 linear).
    let response = |period_px: f32, texture: f32| -> (f32, f32) {
        let freq = std::f32::consts::TAU / period_px;
        let data: Vec<[f32; 4]> = (0..h)
            .flat_map(|_| {
                (0..w).map(move |x| {
                    // Multiplicative modulation in log2 luminance (±0.35 stops around 0.18).
                    let v = 0.18 * (0.35 * (x as f32 * freq).sin()).exp2();
                    [v, v, v, 1.0]
                })
            })
            .collect();
        let name = format!("tex-p{period_px}-t{texture}");
        let mut rec = eng
            .add_source(SourceImage::new(
                SourceId(name.clone()),
                prism_core::util::hash_bytes(name.as_bytes()),
                Size::new(w, h),
                Primaries::REC709,
                SourcePixels::Rgb(data),
            ))
            .unwrap();
        rec.output.bit_depth = BitDepth::F16;
        let before = render(&eng, &rec);
        let id = push(&eng, &mut rec, "builtin.basic", |_| {});
        set_basic(&eng, &mut rec, id, "presence.texture", texture);
        let after = render(&eng, &rec);

        // Interior strip away from borders (x in 32..w-32, y in 16..h-16).
        let mut diff_sq = 0.0f64;
        let mut base_var = 0.0f64;
        let mut out_var = 0.0f64;
        let mut count = 0.0f64;
        let mid_srgb = 0.18f64.powf(1.0 / 2.4) * 1.055 - 0.055;
        for y in 16..h - 16 {
            for x in 32..w - 32 {
                let b = px(&before, x, y)[1] as f64;
                let a = px(&after, x, y)[1] as f64;
                diff_sq += (a - b) * (a - b);
                base_var += (b - mid_srgb) * (b - mid_srgb);
                out_var += (a - mid_srgb) * (a - mid_srgb);
                count += 1.0;
            }
        }
        let rms_delta = (diff_sq / count).sqrt() as f32;
        let amp_ratio = (out_var / base_var.max(1e-12)).sqrt() as f32;
        (rms_delta, amp_ratio)
    };

    // High frequency (2.5 px — fine noise), Mid frequency (16 px — texture), Low frequency (128 px).
    let (hi_pos, _) = response(2.5, 80.0);
    let (mid_pos, mid_amp_pos) = response(16.0, 80.0);
    let (lo_pos, _) = response(128.0, 80.0);

    assert!(
        mid_pos > hi_pos * 4.0 && mid_pos > lo_pos * 4.0,
        "positive texture must peak strongly at mid frequencies: hi={hi_pos:.5}, mid={mid_pos:.5}, lo={lo_pos:.5}"
    );
    assert!(
        mid_amp_pos > 1.5,
        "positive texture must boost mid-frequency amplitude: ratio={mid_amp_pos:.3}"
    );

    let (hi_neg, _) = response(2.5, -80.0);
    let (mid_neg, mid_amp_neg) = response(16.0, -80.0);
    let (lo_neg, _) = response(128.0, -80.0);

    assert!(
        mid_neg > hi_neg * 4.0 && mid_neg > lo_neg * 4.0,
        "negative texture must peak strongly at mid frequencies: hi={hi_neg:.5}, mid={mid_neg:.5}, lo={lo_neg:.5}"
    );
    assert!(
        mid_amp_neg < 0.65 && mid_amp_neg > 0.1,
        "negative texture must soften mid-frequency amplitude without inverting: ratio={mid_amp_neg:.3}"
    );
}

/// Optional visual artifact generator (set `PRISM_BASIC_DEMO_DIR` to write a synthetic hazy
/// mountain landscape input plus side-by-side before/after crops for Dehaze and Texture).
#[test]
fn render_basic_visual_crops() {
    let Ok(out_dir) = std::env::var("PRISM_BASIC_DEMO_DIR") else {
        return;
    };
    let dir = std::path::PathBuf::from(out_dir);
    std::fs::create_dir_all(&dir).unwrap();
    let eng = engine();

    // Synthesize a 960×640 hazy mountain + textured foreground scene in linear Rec.709.
    let (w, h) = (960u32, 640u32);
    let hash2 = |ix: i32, iy: i32| -> f32 {
        let mut n = (ix.wrapping_mul(374_761_393) ^ iy.wrapping_mul(668_265_263)) as u32;
        n = (n ^ (n >> 13)).wrapping_mul(1_274_126_177);
        ((n ^ (n >> 16)) & 0xffff) as f32 / 65535.0
    };
    let smooth_noise = |x: f32, y: f32| -> f32 {
        let (ix, iy) = (x.floor() as i32, y.floor() as i32);
        let (fx, fy) = (x - ix as f32, y - iy as f32);
        let (ux, uy) = (fx * fx * (3.0 - 2.0 * fx), fy * fy * (3.0 - 2.0 * fy));
        let a = hash2(ix, iy) * (1.0 - ux) + hash2(ix + 1, iy) * ux;
        let b = hash2(ix, iy + 1) * (1.0 - ux) + hash2(ix + 1, iy + 1) * ux;
        a * (1.0 - uy) + b * uy
    };
    let fbm = |x: f32, y: f32| -> f32 {
        0.55 * smooth_noise(x, y)
            + 0.28 * smooth_noise(x * 2.1, y * 2.1)
            + 0.17 * smooth_noise(x * 4.3, y * 4.3)
    };

    let airlight = [0.68f32, 0.74, 0.84];
    let mut data = Vec::with_capacity((w * h) as usize);
    for y in 0..h {
        let fy = y as f32 / h as f32;
        for x in 0..w {
            let fx = x as f32 / w as f32;
            // Ridgelinks for three mountain ranges.
            let ridge_far =
                0.34 - 0.10 * (fx * 5.2 + 0.5).sin().abs() - 0.04 * smooth_noise(fx * 9.0, 1.3);
            let ridge_mid =
                0.50 - 0.09 * (fx * 7.5 + 1.8).cos().abs() - 0.05 * smooth_noise(fx * 14.0, 4.7);
            let ridge_near =
                0.68 - 0.05 * (fx * 4.0 + 0.2).sin() - 0.03 * smooth_noise(fx * 18.0, 9.1);

            let (j, t) = if fy < ridge_far {
                // Hazy sky gradient.
                let sky_t = (fy / ridge_far.max(0.01)).clamp(0.0, 1.0);
                let sky = [
                    0.35 + 0.35 * sky_t,
                    0.48 + 0.28 * sky_t,
                    0.76 + 0.12 * sky_t,
                ];
                (sky, 0.25)
            } else if fy < ridge_mid {
                // Distant pine ridge (heavily hazed).
                let tex = 0.65 + 0.7 * fbm(x as f32 / 14.0, y as f32 / 14.0);
                ([0.07 * tex, 0.12 * tex, 0.14 * tex], 0.32)
            } else if fy < ridge_near {
                // Midground forested slopes with rich mid-frequency foliage texture.
                let foliage = 0.55
                    + 0.45 * smooth_noise(x as f32 / 8.0, y as f32 / 8.0)
                    + 0.25 * smooth_noise(x as f32 / 3.5, y as f32 / 3.5);
                let shade = 0.75 + 0.25 * (fx * 12.0 + fy * 4.0).sin();
                (
                    [
                        0.09 * foliage * shade,
                        0.18 * foliage * shade,
                        0.08 * foliage * shade,
                    ],
                    0.50,
                )
            } else {
                // Foreground rocky meadow with crisp medium-scale stone/grass texture + fine noise.
                let med = smooth_noise(x as f32 / 7.0, y as f32 / 7.0);
                let fine = hash2(x as i32, y as i32) - 0.5;
                let rock = (0.45 + 0.85 * med + 0.06 * fine).clamp(0.05, 1.5);
                ([0.22 * rock, 0.20 * rock, 0.15 * rock], 0.78)
            };
            data.push([
                j[0] * t + airlight[0] * (1.0 - t),
                j[1] * t + airlight[1] * (1.0 - t),
                j[2] * t + airlight[2] * (1.0 - t),
                1.0,
            ]);
        }
    }

    let make = |name: &str| {
        eng.add_source(SourceImage::new(
            SourceId(name.into()),
            prism_core::util::hash_bytes(name.as_bytes()),
            Size::new(w, h),
            Primaries::REC709,
            SourcePixels::Rgb(data.clone()),
        ))
        .unwrap()
    };

    let to_rgb8 = |p: &Pixels| -> image::RgbImage {
        image::RgbImage::from_fn(p.size.w, p.size.h, |x, y| {
            let c = px(p, x, y);
            image::Rgb([
                (c[0].clamp(0.0, 1.0) * 255.0).round() as u8,
                (c[1].clamp(0.0, 1.0) * 255.0).round() as u8,
                (c[2].clamp(0.0, 1.0) * 255.0).round() as u8,
            ])
        })
    };

    let base_rec = make("demo-base");
    let base_px = render(&eng, &base_rec);
    to_rgb8(&base_px)
        .save(dir.join("hazy_landscape.png"))
        .unwrap();

    // Dehaze +75 vs Before (crop across sky + distant/mid mountain ridges).
    let mut dz_rec = make("demo-dehaze");
    let did = push(&eng, &mut dz_rec, "builtin.basic", |_| {});
    set_basic(&eng, &mut dz_rec, did, "presence.dehaze", 75.0);
    let dz_px = render(&eng, &dz_rec);

    // Texture +85 vs Before (crop across textured foreground meadow + mid foliage).
    let mut tx_rec = make("demo-texture");
    let tid = push(&eng, &mut tx_rec, "builtin.basic", |_| {});
    set_basic(&eng, &mut tx_rec, tid, "presence.texture", 85.0);
    let tx_px = render(&eng, &tx_rec);

    let save_split =
        |before: &Pixels, after: &Pixels, rx: u32, ry: u32, cw: u32, ch: u32, name: &str| {
            let gap = 4u32;
            let out = image::RgbImage::from_fn(cw * 2 + gap, ch, |x, y| {
                if x >= cw && x < cw + gap {
                    return image::Rgb([230, 230, 230]);
                }
                let (src, sx) = if x < cw {
                    (before, rx + x)
                } else {
                    (after, rx + (x - cw - gap))
                };
                let c = px(src, sx, ry + y);
                image::Rgb([
                    (c[0].clamp(0.0, 1.0) * 255.0).round() as u8,
                    (c[1].clamp(0.0, 1.0) * 255.0).round() as u8,
                    (c[2].clamp(0.0, 1.0) * 255.0).round() as u8,
                ])
            });
            out.save(dir.join(name)).unwrap();
        };

    save_split(
        &base_px,
        &dz_px,
        160,
        120,
        400,
        320,
        "dehaze_before_after.png",
    );
    save_split(
        &base_px,
        &tx_px,
        240,
        320,
        400,
        300,
        "texture_before_after.png",
    );
}

/// A Struct param from `(field, value)` pairs, for building pre-v3 Basic layouts.
fn float_struct(fields: &[(&str, f32)]) -> ParamValue {
    ParamValue::Struct(
        fields
            .iter()
            .map(|(k, v)| (k.to_string(), ParamValue::Float(*v)))
            .collect(),
    )
}

#[test]
fn v1_records_get_the_levels_points_on_upgrade() {
    use prism_core::edit::StackEntry;
    use prism_core::tool::ToolId;
    let eng = engine();
    let mut rec = flat_record(&eng, "basic-upgrade", 0.3);
    let def = eng
        .registry()
        .tool(&ToolId::new("builtin.basic"))
        .unwrap()
        .clone();
    let mut inst = rec.instance(&def);
    // v1 had no Levels points; the chained v1 → … → v4 migration must still supply them.
    inst.params = prism_core::Params::default()
        .with(
            "light",
            float_struct(&[
                ("exposure", 0.8),
                ("contrast", 10.0),
                ("highlights", -5.0),
                ("shadows", 6.0),
                ("whites", 7.0),
                ("blacks", -8.0),
            ]),
        )
        .with(
            "color",
            float_struct(&[("temperature", 5100.0), ("tint", 12.0)]),
        )
        .with(
            "effects",
            float_struct(&[("texture", 20.0), ("clarity", 10.0)]),
        );
    inst.tool_version = 1;
    let id = inst.id;
    rec.stack.push(StackEntry::Tool(inst));

    eng.upgrade(&mut rec);
    let inst = rec.find(id).unwrap();
    assert_eq!(inst.tool_version, 4);
    let p = &inst.params;
    assert_eq!(p.get_at_as::<f32>("tone.exposure"), Some(0.8));
    assert_eq!(p.get_at_as::<f32>("tone.blacks"), Some(-8.0));
    assert!(
        p.value("white_balance").is_none(),
        "v4 Basic has no White Balance section"
    );
    assert_eq!(p.get_at_as::<f32>("presence.texture"), Some(20.0));
    assert_eq!(p.get_at_as::<f32>("levels.black_point"), Some(0.0));
    assert_eq!(p.get_at_as::<f32>("levels.white_point"), Some(100.0));
    let def = eng.registry().tool(&ToolId::new("builtin.basic")).unwrap();
    assert!(
        def.params
            .iter()
            .all(|s| s.kind.accepts(p.value(&s.key).unwrap())),
        "migrated params match the v4 schema"
    );
}

/// The panel schema follows Lightroom's Basic order, with Levels as the final extra section.
#[test]
fn basic_schema_matches_lightroom_section_order() {
    use prism_core::params::ParamKind;
    use prism_core::tool::ToolId;
    let eng = engine();
    let def = eng.registry().tool(&ToolId::new("builtin.basic")).unwrap();
    assert_eq!(def.version, 4);
    let sections: Vec<(&str, &str)> = def
        .params
        .iter()
        .map(|p| (p.key.as_str(), p.label.as_str()))
        .collect();
    assert_eq!(
        sections,
        [
            ("tone", "Tone"),
            ("presence", "Presence"),
            ("levels", "Levels"),
        ]
    );
    let fields = |i: usize| -> Vec<&str> {
        let ParamKind::Struct { fields } = &def.params[i].kind else {
            panic!("{} is not a struct", def.params[i].key);
        };
        fields.iter().map(|f| f.key.as_str()).collect()
    };
    assert_eq!(
        fields(0),
        vec![
            "exposure",
            "contrast",
            "highlights",
            "shadows",
            "whites",
            "blacks"
        ]
    );
    assert_eq!(
        fields(1),
        vec!["texture", "clarity", "dehaze", "vibrance", "saturation"]
    );
    assert_eq!(fields(2), vec!["black_point", "white_point"]);
}

/// Every v2 value moves to its v3 key (then on through v4), the old sections disappear, and
/// the migrated record renders exactly like the same values written through the v4 schema.
/// White Balance is the exception: v4 moved it out of Basic (see `migrate_basic`).
#[test]
fn v2_records_migrate_every_value_into_the_v3_sections() {
    use prism_core::edit::StackEntry;
    use prism_core::tool::ToolId;
    let eng = engine();
    let mut rec = rich_scene(&eng, "basic-v2-migrate", 96, 64);
    let def = eng
        .registry()
        .tool(&ToolId::new("builtin.basic"))
        .unwrap()
        .clone();
    let mut inst = rec.instance(&def);
    inst.params = prism_core::Params::default()
        .with(
            "light",
            float_struct(&[
                ("exposure", 0.55),
                ("contrast", 18.0),
                ("highlights", -22.0),
                ("shadows", 31.0),
                ("whites", 9.0),
                ("blacks", -14.0),
                ("black_point", 6.0),
                ("white_point", 94.0),
            ]),
        )
        .with(
            "color",
            float_struct(&[
                ("temperature", 4800.0),
                ("tint", 27.0),
                ("vibrance", 33.0),
                ("saturation", -11.0),
            ]),
        )
        .with(
            "effects",
            float_struct(&[("texture", 41.0), ("clarity", 22.0), ("dehaze", 13.0)]),
        );
    inst.tool_version = 2;
    let id = inst.id;
    rec.stack.push(StackEntry::Tool(inst));

    eng.upgrade(&mut rec);
    let inst = rec.find(id).unwrap();
    assert_eq!(inst.tool_version, 4);
    let p = &inst.params;
    let moved = [
        ("tone.exposure", 0.55),
        ("tone.contrast", 18.0),
        ("tone.highlights", -22.0),
        ("tone.shadows", 31.0),
        ("tone.whites", 9.0),
        ("tone.blacks", -14.0),
        ("presence.texture", 41.0),
        ("presence.clarity", 22.0),
        ("presence.dehaze", 13.0),
        ("presence.vibrance", 33.0),
        ("presence.saturation", -11.0),
        ("levels.black_point", 6.0),
        ("levels.white_point", 94.0),
    ];
    for (path, want) in moved {
        assert_eq!(p.get_at_as::<f32>(path), Some(want), "{path}");
    }
    for old in ["light", "color", "effects", "white_balance"] {
        assert!(p.value(old).is_none(), "old section `{old}` must be gone");
    }

    // Same values through the v4 schema must render identically: the migration is a move.
    let mut rewritten = rich_scene(&eng, "basic-v2-migrate", 96, 64);
    let rid = push(&eng, &mut rewritten, "builtin.basic", |_| {});
    for (path, want) in moved {
        set_basic(&eng, &mut rewritten, rid, path, want);
    }
    let migrated = render(&eng, &rec);
    let native = render(&eng, &rewritten);
    assert_eq!(migrated.data, native.data, "migrated record changed pixels");
}

/// Basic v3 ran White Balance as its first stage. A White Balance instance directly below
/// Basic v4 must reproduce it: the v3 package (kept as a test fixture) with WB set renders
/// like `builtin.white_balance` followed by `builtin.basic` v4 with the same values, on both
/// the fused pixel path and the spatial filter path.
///
/// Dehaze is left out: the fixture has no airlight probe of its own, and v4's probe already
/// reads the White Balance tool's output as its input (see `dehaze_airlight_is_identical_...`).
#[test]
fn white_balance_below_basic_v4_matches_basic_v3() {
    use prism_core::ToolDef;
    use prism_core::tool::ToolId;
    let fixture = |name: &str| -> Option<Vec<u8>> {
        let dir = concat!(env!("CARGO_MANIFEST_DIR"), "/");
        [
            format!("{dir}tests/fixtures/basic_v3/{name}"),
            format!("{dir}tools/basic/{name}"),
            format!("{dir}tools/{name}"),
        ]
        .iter()
        .find_map(|p| std::fs::read(p).ok())
    };
    // The fixture's manifest, pre-dehaze shaders and v1 (relative) White Balance math,
    // everything else from today's packages.
    let mut v3 = ToolDef::from_files(&fixture).expect("Basic v3 fixture");
    // Texture and Clarity need Basic's halo to tile; the v4 callback reads the same keys.
    let v4 = registry()
        .tool(&ToolId::new("builtin.basic"))
        .unwrap()
        .clone();
    v3.callbacks.halo = v4.callbacks.halo.clone();
    let mut reg = registry();
    reg.add_tool(v3).unwrap();
    let eng = Engine::new(gpu(), reg);

    // Basic v3's Tint counted 1e-4 Δuv toward magenta; White Balance v2's is Lightroom's
    // (3000 × Δuv toward green): the same light is -0.3 times the v3 value.
    const WB_V3: [(&str, f32); 2] = [("temperature", 4600.0), ("tint", 24.0)];
    const WB: [(&str, f32); 2] = [("temperature", 4600.0), ("tint", 24.0 * -0.3)];
    let fused: &[(&str, f32)] = &[
        ("tone.exposure", 0.45),
        ("tone.contrast", 22.0),
        ("tone.shadows", 30.0),
        ("levels.black_point", 2.0),
        ("presence.vibrance", 20.0),
    ];
    let spatial: &[(&str, f32)] = &[
        ("tone.exposure", -0.3),
        ("tone.highlights", -40.0),
        ("presence.texture", 35.0),
        ("presence.clarity", 25.0),
        ("presence.saturation", 15.0),
    ];
    for (label, edits) in [("fused", fused), ("spatial", spatial)] {
        let name = format!("wb-split-{label}");
        let mut old = rich_scene(&eng, &name, 128, 96);
        let id = push(&eng, &mut old, "test.basic_v3", |_| {});
        for (k, v) in WB_V3 {
            set_basic(&eng, &mut old, id, &format!("white_balance.{k}"), v);
        }
        for &(k, v) in edits {
            set_basic(&eng, &mut old, id, k, v);
        }

        let mut new = rich_scene(&eng, &name, 128, 96);
        let wb = push(&eng, &mut new, "builtin.white_balance", |_| {});
        for (k, v) in WB {
            set_basic(&eng, &mut new, wb, k, v);
        }
        let id = push(&eng, &mut new, "builtin.basic", |_| {});
        for &(k, v) in edits {
            set_basic(&eng, &mut new, id, k, v);
        }

        let d = max_diff(&render(&eng, &old), &render(&eng, &new));
        assert!(
            d < 1e-4,
            "{label}: v3 Basic vs White Balance + v4 Basic differ by {d}"
        );
    }
}
