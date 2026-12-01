//! End-to-end tests for `builtin.basic`: equivalence with standalone tools, pixel fusion,
//! conditional filter execution, tiling invariance, Dehaze physics and Texture frequency
//! selectivity.

mod common;
use common::*;
use prism_core::edit::{EditRecord, SourceId};
use prism_core::engine::Pixels;
use prism_core::io::{Cfa, Mosaic, SourceImage, SourcePixels};
use prism_core::{BitDepth, Engine, ParamPath, ParamValue, Primaries, Pt, Rect, RenderRequest, Size};

const TW: u32 = 384;
const TH: u32 = 240;

fn set_basic(eng: &Engine, rec: &mut EditRecord, id: prism_core::InstanceId, path: &str, v: f32) {
    eng.set_param(rec, id, &ParamPath::parse(path), ParamValue::Float(v))
        .unwrap_or_else(|e| panic!("set {path} = {v}: {e}"));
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

#[test]
fn basic_matches_each_standalone_tool() {
    let eng = engine();

    // 1. Exposure
    for ev in [-1.75f32, 0.65, 2.25] {
        let mut a = rich_scene(&eng, "eq-exp", 96, 64);
        let id = push(&eng, &mut a, "builtin.basic", |_| {});
        set_basic(&eng, &mut a, id, "light.exposure", ev);

        let mut b = rich_scene(&eng, "eq-exp", 96, 64);
        push(&eng, &mut b, "builtin.exposure", |p| p.set("exposure", ev));

        let d = max_diff(&render(&eng, &a), &render(&eng, &b));
        assert!(d <= 1e-6, "exposure {ev}: diff {d}");
    }

    // 2. Tone (contrast, highlights, shadows, whites, blacks)
    {
        let mut a = rich_scene(&eng, "eq-tone", 96, 64);
        let id = push(&eng, &mut a, "builtin.basic", |_| {});
        set_basic(&eng, &mut a, id, "light.contrast", 35.0);
        set_basic(&eng, &mut a, id, "light.highlights", -45.0);
        set_basic(&eng, &mut a, id, "light.shadows", 50.0);
        set_basic(&eng, &mut a, id, "light.whites", 20.0);
        set_basic(&eng, &mut a, id, "light.blacks", -25.0);

        let mut b = rich_scene(&eng, "eq-tone", 96, 64);
        push(&eng, &mut b, "builtin.tone", |p| {
            p.set("contrast", 35.0f32);
            p.set("highlights", -45.0f32);
            p.set("shadows", 50.0f32);
            p.set("whites", 20.0f32);
            p.set("blacks", -25.0f32);
        });

        let d = max_diff(&render(&eng, &a), &render(&eng, &b));
        assert!(d <= 1e-6, "tone: diff {d}");
    }

    // 3. Presence (vibrance & saturation)
    {
        let mut a = rich_scene(&eng, "eq-pres", 96, 64);
        let id = push(&eng, &mut a, "builtin.basic", |_| {});
        set_basic(&eng, &mut a, id, "color.vibrance", 40.0);
        set_basic(&eng, &mut a, id, "color.saturation", -20.0);

        let mut b = rich_scene(&eng, "eq-pres", 96, 64);
        push(&eng, &mut b, "builtin.presence", |p| {
            p.set("vibrance", 40.0f32);
            p.set("saturation", -20.0f32);
        });

        let d = max_diff(&render(&eng, &a), &render(&eng, &b));
        assert!(d <= 1e-6, "presence: diff {d}");
    }

    // 4. White Balance (RGB and RAW mosaic)
    for (temp, tint) in [(4200.0f32, -30.0f32), (8800.0, 45.0)] {
        let mut a = rich_scene(&eng, "eq-wb-rgb", 96, 64);
        let id = push(&eng, &mut a, "builtin.basic", |_| {});
        set_basic(&eng, &mut a, id, "color.temperature", temp);
        set_basic(&eng, &mut a, id, "color.tint", tint);

        let mut b = rich_scene(&eng, "eq-wb-rgb", 96, 64);
        push(&eng, &mut b, "builtin.white_balance", |p| {
            p.set("temperature", temp);
            p.set("tint", tint);
        });

        let d = max_diff(&render(&eng, &a), &render(&eng, &b));
        assert!(d <= 1e-6, "WB RGB ({temp}, {tint}): diff {d}");

        let mut ra = raw_scene(&eng, "eq-wb-raw");
        let rid = push(&eng, &mut ra, "builtin.basic", |_| {});
        set_basic(&eng, &mut ra, rid, "color.temperature", temp);
        set_basic(&eng, &mut ra, rid, "color.tint", tint);

        let mut rb = raw_scene(&eng, "eq-wb-raw");
        push(&eng, &mut rb, "builtin.white_balance", |p| {
            p.set("temperature", temp);
            p.set("tint", tint);
        });

        let d = max_diff(&render(&eng, &ra), &render(&eng, &rb));
        assert!(d <= 1e-6, "WB RAW ({temp}, {tint}): diff {d}");
    }

    // 5. Clarity (default radius 40 source px)
    for amount in [-60.0f32, 55.0] {
        let mut a = rich_scene(&eng, "eq-clarity", 128, 96);
        let id = push(&eng, &mut a, "builtin.basic", |_| {});
        set_basic(&eng, &mut a, id, "effects.clarity", amount);

        let mut b = rich_scene(&eng, "eq-clarity", 128, 96);
        push(&eng, &mut b, "builtin.clarity", |p| p.set("amount", amount));

        let d = max_diff(&render(&eng, &a), &render(&eng, &b));
        assert!(d <= 1e-6, "clarity {amount}: diff {d}");
    }
}

/// Basic's stage order is WB → Exposure → Tone → Dehaze → Texture → Clarity → Presence.
/// With an effect active the pre stages move from the fused pixel pass into `pre.wgsl` and
/// Vibrance/Saturation into `post.wgsl`; both must stay identical to the standalone tools
/// applied in that order. These are the pre/post-path equivalence checks.
#[test]
fn basic_pre_and_post_stages_match_the_standalone_chain() {
    fn basic_record(eng: &Engine, name: &str, edits: &[(&str, f32)]) -> EditRecord {
        let mut rec = rich_scene(eng, name, 256, 192);
        let id = push(eng, &mut rec, "builtin.basic", |_| {});
        for &(k, v) in edits {
            set_basic(eng, &mut rec, id, k, v);
        }
        rec
    }
    fn chain_record(eng: &Engine, name: &str, effect: (&str, f32)) -> EditRecord {
        let mut rec = rich_scene(eng, name, 256, 192);
        push(eng, &mut rec, "builtin.white_balance", |p| {
            p.set("temperature", 4800.0f32);
            p.set("tint", 25.0f32);
        });
        push(eng, &mut rec, "builtin.exposure", |p| {
            p.set("exposure", 0.6f32)
        });
        push(eng, &mut rec, "builtin.tone", |p| {
            p.set("contrast", 30.0f32);
            p.set("highlights", -35.0f32);
            p.set("shadows", 45.0f32);
            p.set("whites", 15.0f32);
            p.set("blacks", -20.0f32);
        });
        let id = push(eng, &mut rec, "builtin.basic", |_| {});
        set_basic(eng, &mut rec, id, effect.0, effect.1);
        rec
    }

    const PRE: [(&str, f32); 8] = [
        ("color.temperature", 4800.0),
        ("color.tint", 25.0),
        ("light.exposure", 0.6),
        ("light.contrast", 30.0),
        ("light.highlights", -35.0),
        ("light.shadows", 45.0),
        ("light.whites", 15.0),
        ("light.blacks", -20.0),
    ];

    // Pre + Texture + Post: covers pre.wgsl and post.wgsl.
    {
        let eng = engine();
        let mut edits = PRE.to_vec();
        edits.push(("effects.texture", 60.0));
        edits.push(("color.vibrance", 35.0));
        edits.push(("color.saturation", -15.0));
        let a = basic_record(&eng, "eq-chain-all", &edits);
        let mut b = chain_record(&eng, "eq-chain-all", ("effects.texture", 60.0));
        push(&eng, &mut b, "builtin.presence", |p| {
            p.set("vibrance", 35.0f32);
            p.set("saturation", -15.0f32);
        });
        let d = max_diff(&render(&eng, &a), &render(&eng, &b));
        assert!(d <= 1e-6, "pre+texture+post chain: diff {d}");
    }

    // Pre + Dehaze: the airlight CPU port must match the GPU pre stages.
    {
        let eng = engine();
        let mut edits = PRE.to_vec();
        edits.push(("effects.dehaze", 55.0));
        let a = basic_record(&eng, "eq-chain-dehaze", &edits);
        let b = chain_record(&eng, "eq-chain-dehaze", ("effects.dehaze", 55.0));
        let d = max_diff(&render(&eng, &a), &render(&eng, &b));
        assert!(d <= 2e-5, "pre+dehaze chain: diff {d}");
    }

    // Pre + Clarity.
    {
        let eng = engine();
        let mut edits = PRE.to_vec();
        edits.push(("effects.clarity", 50.0));
        let a = basic_record(&eng, "eq-chain-clarity", &edits);
        let b = chain_record(&eng, "eq-chain-clarity", ("effects.clarity", 50.0));
        let d = max_diff(&render(&eng, &a), &render(&eng, &b));
        assert!(d <= 1e-6, "pre+clarity chain: diff {d}");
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
    let id = push(&eng, &mut rec, "builtin.basic", |_| {});
    for (k, v) in [
        ("color.temperature", 7000.0),
        ("light.exposure", 0.4),
        ("light.contrast", 20.0),
        ("effects.dehaze", 65.0),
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

    // Pixel-only Basic fuses with an adjacent Pixel tool into a single fused pixel unit.
    let mut rec = rich_scene(&eng, "basic-fuse", 96, 64);
    let id = push(&eng, &mut rec, "builtin.basic", |_| {});
    set_basic(&eng, &mut rec, id, "light.exposure", 0.5);
    set_basic(&eng, &mut rec, id, "light.contrast", 20.0);
    set_basic(&eng, &mut rec, id, "color.temperature", 5500.0);
    set_basic(&eng, &mut rec, id, "color.vibrance", 25.0);
    push(&eng, &mut rec, "builtin.vignette", |p| {
        p.set("amount", -30.0f32)
    });
    let (_, stats) = eng.render_pixels(&rec, RenderRequest::full(1.0)).unwrap();
    assert_eq!(
        stats.pixel_units, 1,
        "pixel-only Basic + Vignette must fuse into 1 pixel unit: {stats:?}"
    );

    // Filter passes only run when non-zero: compare dispatch counts for Texture alone vs
    // Texture + Clarity + Dehaze.
    let mut tex_only = rich_scene(&eng, "basic-tex-only", 96, 64);
    let id = push(&eng, &mut tex_only, "builtin.basic", |_| {});
    set_basic(&eng, &mut tex_only, id, "effects.texture", 40.0);
    let (_, s_tex) = eng
        .render_pixels(&tex_only, RenderRequest::full(1.0))
        .unwrap();

    let mut all_fx = rich_scene(&eng, "basic-all-fx", 96, 64);
    let id = push(&eng, &mut all_fx, "builtin.basic", |_| {});
    set_basic(&eng, &mut all_fx, id, "effects.texture", 40.0);
    set_basic(&eng, &mut all_fx, id, "effects.clarity", 40.0);
    set_basic(&eng, &mut all_fx, id, "effects.dehaze", 40.0);
    let (_, s_all) = eng.render_pixels(&all_fx, RenderRequest::full(1.0)).unwrap();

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
        ("texture+", &[("effects.texture", 70.0)], 240, Some(320)),
        ("texture-", &[("effects.texture", -65.0)], 240, Some(320)),
        ("clarity+", &[("effects.clarity", 60.0)], 288, Some(352)),
        ("dehaze+", &[("effects.dehaze", 65.0)], 288, Some(352)),
        ("dehaze-", &[("effects.dehaze", -55.0)], 288, Some(352)),
        (
            "all",
            &[
                ("light.exposure", 0.3),
                ("light.contrast", 18.0),
                ("color.temperature", 7200.0),
                ("color.vibrance", 25.0),
                ("effects.dehaze", 45.0),
                ("effects.texture", 50.0),
                ("effects.clarity", 40.0),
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
    set_basic(&eng, &mut rec, id, "effects.dehaze", 60.0);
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
    assert!(worst < 1e-5, "dehaze ROI differs from full render by {worst}");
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
    set_basic(&eng, &mut pos_rec, pid, "effects.dehaze", 80.0);
    let dehazed = render(&eng, &pos_rec);

    let mut neg_rec = make("hazy-neg");
    let nid = push(&eng, &mut neg_rec, "builtin.basic", |_| {});
    set_basic(&eng, &mut neg_rec, nid, "effects.dehaze", -70.0);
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
        set_basic(&eng, &mut rec, id, "effects.texture", texture);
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
    set_basic(&eng, &mut dz_rec, did, "effects.dehaze", 75.0);
    let dz_px = render(&eng, &dz_rec);

    // Texture +85 vs Before (crop across textured foreground meadow + mid foliage).
    let mut tx_rec = make("demo-texture");
    let tid = push(&eng, &mut tx_rec, "builtin.basic", |_| {});
    set_basic(&eng, &mut tx_rec, tid, "effects.texture", 85.0);
    let tx_px = render(&eng, &tx_rec);

    let save_split = |before: &Pixels, after: &Pixels, rx: u32, ry: u32, cw: u32, ch: u32, name: &str| {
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

    save_split(&base_px, &dz_px, 160, 120, 400, 320, "dehaze_before_after.png");
    save_split(&base_px, &tx_px, 240, 320, 400, 300, "texture_before_after.png");
}
