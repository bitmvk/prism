use crate::common;

use common::{Photo, add_photo, engine, max_diff, mosaic_source, push, reopen};
use prism_core::RenderScale;
use prism_core::param_path;
use prism_core::render::{Encoded, Render};
use prism_core::tool::Caller;
type Pixels = prism_core::render::Pixels<prism_core::render::EncodedIn>;
use prism_core::io::{Cfa, LensWarp};
use prism_core::{
    BitDepth, ColorSpace, EditRecord, Engine, OutputTarget, ParamValue, RenderRequest, Size, ToolId,
};
use std::sync::Arc;

const W: u32 = 160;
const H: u32 = 120;
const TOOL: &str = "bitmvk.raw.vignette";

fn scene(x: f32, y: f32) -> f32 {
    0.25 + 0.12 * (x * 0.09).sin() * (y * 0.11).cos() + 0.1 * x / W as f32
}

fn warp(centre: [f32; 2], f: impl Fn(usize, f32) -> f32) -> LensWarp {
    LensWarp::for_tests(
        centre,
        [0, 1, 2].map(|p| (0..33).map(|i| f(p, i as f32 / 32.0)).collect()),
    )
}

fn barrel() -> LensWarp {
    warp([0.45, 0.55], |p, r| {
        let g = 1.0 - 0.06 * r * r;
        g * [1.0 + 0.004 * r * r, 1.0, 1.0 - 0.004 * r * r][p]
    })
}

fn record(eng: &Engine, name: &str, w: Option<LensWarp>) -> Photo {
    record_of(eng, name, [W, H], scene, w)
}

fn record_of(
    eng: &Engine,
    name: &str,
    [w_px, h_px]: [u32; 2],
    scene: impl Fn(f32, f32) -> f32,
    w: Option<LensWarp>,
) -> Photo {
    let sensor = |x: u32, y: u32| scene(x as f32 + 0.5, y as f32 + 0.5);
    let mut img = mosaic_source(name, Size::new(w_px, h_px), Cfa::bayer("RGGB"), sensor);
    img.lens_warp = w.map(Arc::new);
    let mut rec = add_photo(eng, img);
    rec.edit(eng.registry(), |rec| {
        rec.set_output(OutputTarget {
            space: ColorSpace::builtin("linear-srgb").unwrap(),
            bit_depth: BitDepth::F16,
            dither: false,
            peak_nits: None,
        })
    });
    rec
}

fn with_tool(eng: &Engine, mut rec: Photo, f: impl FnOnce(&mut prism_core::Params)) -> Photo {
    let def = eng.registry().tool(&ToolId::new(TOOL)).unwrap().clone();
    let mut inst = rec.instance(&def);
    f(&mut inst.params_checked_on_drop(eng.registry()));
    rec.edit_as_an_older_app_saved_it(|rec| rec.raw_mut().unwrap().tools.push(inst));
    rec
}

fn render_at(eng: &Engine, rec: &EditRecord, req: RenderRequest) -> Pixels {
    common::without_display_transform(eng, rec, req)
}

fn render(eng: &Engine, rec: &EditRecord) -> Pixels {
    render_at(eng, rec, RenderRequest::full(RenderScale::SOURCE))
}

fn max_error(p: &Pixels, border: u32, want: impl Fn(f32, f32, usize) -> f32) -> f32 {
    let mut worst = 0.0f32;
    for y in border..p.size.h - border {
        for x in border..p.size.w - border {
            let got = p.data[(y * p.size.w + x) as usize];
            for (c, v) in got.iter().take(3).enumerate() {
                let e = (v - want(x as f32 + 0.5, y as f32 + 0.5, c)).abs();
                worst = worst.max(e);
            }
        }
    }
    worst
}

fn expected(w: Option<&LensWarp>, x: f32, y: f32, c: usize) -> f32 {
    match w {
        Some(w) => {
            let q = w.test_source(c, [W as f32, H as f32], [x, y]);
            scene(q[0], q[1])
        }
        None => scene(x, y),
    }
}

#[test]
fn each_plane_is_read_where_the_lens_put_it() {
    let eng = engine();
    let w = barrel();
    let rec = with_tool(&eng, record(&eng, "warp-planes", Some(w.clone())), |_| {});
    let out = render(&eng, &rec);
    let err = max_error(&out, 3, |x, y, c| expected(Some(&w), x, y, c));
    assert!(err < 0.006, "corrected: {err}");
    let off = max_error(&out, 3, |x, y, c| expected(None, x, y, c));
    assert!(off > 0.03, "warp had no visible effect: {off}");
}

#[test]
fn switches_choose_distortion_chromatic_aberration_or_neither() {
    let eng = engine();
    let w = barrel();
    let rec = record(&eng, "warp-switches", Some(w.clone()));
    let plain = render(&eng, &rec);
    assert!(max_error(&plain, 3, |x, y, c| expected(None, x, y, c)) < 0.006);
    let set = |d: bool, ca: bool| {
        move |p: &mut prism_core::Params| {
            p.set("distortion", d);
            p.set("chromatic_aberration", ca);
        }
    };
    let off = render(&eng, &with_tool(&eng, rec.clone(), set(false, false)));
    assert!(
        max_diff(&off, &plain) < 1e-6,
        "both off: {}",
        max_diff(&off, &plain)
    );
    let d = render(&eng, &with_tool(&eng, rec.clone(), set(true, false)));
    let err = max_error(&d, 3, |x, y, _| expected(Some(&w), x, y, 1));
    assert!(err < 0.006, "distortion only: {err}");
    let ca = render(&eng, &with_tool(&eng, rec.clone(), set(false, true)));
    let size = [W as f32, H as f32];
    let err = max_error(&ca, 3, |x, y, c| {
        if c == 1 {
            return scene(x, y);
        }
        let mut p = [x, y];
        for _ in 0..30 {
            let g = w.test_source(1, size, p);
            p = [p[0] + x - g[0], p[1] + y - g[1]];
        }
        expected(Some(&w), p[0], p[1], c)
    });
    assert!(err < 0.006, "chromatic aberration only: {err}");
}

#[test]
fn tiles_and_the_preview_proxy_match_the_whole_frame() {
    let eng = engine();
    let rec = with_tool(&eng, record(&eng, "warp-tiles", Some(barrel())), |_| {});
    let whole = render(&eng, &rec);
    eng.set_max_tile(64);
    let tiled = render(&eng, &rec);
    eng.set_max_tile(eng.gpu().device.limits().max_texture_dimension_2d);
    assert!(
        max_diff(&whole, &tiled) < 1e-5,
        "tiled: {}",
        max_diff(&whole, &tiled)
    );

    let req = RenderRequest::full(RenderScale::new(0.5)).develop_at(RenderScale::new(0.5));
    eng.set_proxy_enabled(false);
    let direct = render_at(&eng, &rec, req);
    eng.set_proxy_enabled(true);
    let proxied = render_at(&eng, &rec, req);
    assert!(
        max_diff(&direct, &proxied) < 2e-3,
        "proxy: {}",
        max_diff(&direct, &proxied)
    );
    let w = barrel();
    let err = max_error(&direct, 2, |x, y, c| {
        expected(Some(&w), 2.0 * x, 2.0 * y, c)
    });
    assert!(err < 0.01, "half scale: {err}");
}

fn pincushion() -> LensWarp {
    warp([0.5, 0.5], |_, r| 1.0 + 0.08 * r * r)
}

#[test]
fn pixels_the_lens_did_not_capture_are_blank() {
    let eng = engine();
    let rec = with_tool(&eng, record(&eng, "warp-blank", Some(pincushion())), |_| {});
    let out = render(&eng, &rec);
    let at = |x: u32, y: u32| out.data[(y * W + x) as usize];
    assert_eq!(at(0, 0)[..3], [1.0, 1.0, 1.0]);
    assert_eq!(at(W - 1, H - 1)[..3], [1.0, 1.0, 1.0]);
    let c = at(W / 2, H / 2);
    assert!(c[1] < 0.5, "centre is image: {c:?}");
}

#[test]
fn constrained_geometry_crops_out_the_blank_corners() {
    let eng = engine();
    let mut rec = with_tool(
        &eng,
        record(&eng, "warp-constrain", Some(pincushion())),
        |_| {},
    );
    let id = push(&eng, &mut rec, "bitmvk.geometry", |_| {});
    let on = ParamValue::Bool(true);
    eng.set_param(
        Caller::Plan,
        &mut rec,
        id,
        param_path!("geometry.constrain"),
        on,
    )
    .unwrap();
    let inst = rec.find(id).unwrap();
    let scale = inst
        .params()
        .at_as::<f32>(param_path!("geometry.scale"))
        .unwrap();
    assert!(scale > 100.5, "fit scale {scale}");
    let out = render(&eng, &rec);
    let white = out
        .data
        .iter()
        .filter(|p| p[0] > 0.99 && p[1] > 0.99 && p[2] > 0.99)
        .count();
    assert_eq!(white, 0, "blank pixels left after Constrain");

    let mut rec = record(&eng, "warp-constrain-none", Some(pincushion()));
    let id = push(&eng, &mut rec, "bitmvk.geometry", |_| {});
    let on = ParamValue::Bool(true);
    eng.set_param(
        Caller::Plan,
        &mut rec,
        id,
        param_path!("geometry.constrain"),
        on,
    )
    .unwrap();
    let scale = rec
        .find(id)
        .unwrap()
        .params()
        .at_as::<f32>(param_path!("geometry.scale"))
        .unwrap();
    assert_eq!(scale, 100.0);
}

#[test]
fn version_one_instances_keep_vignetting_only() {
    let eng = engine();
    let def = eng.registry().tool(&ToolId::new(TOOL)).unwrap().clone();
    let mut rec = record(&eng, "warp-migrate", Some(barrel()));
    let mut inst = rec.instance(&def);
    inst = inst.as_saved_at_version(1, |params| {
        *params = prism_core::Params::default();
    });
    rec.edit(eng.registry(), |rec| {
        rec.raw_mut().unwrap().tools.push(inst)
    });
    rec.rec = reopen(&eng, &rec);
    let p = rec.raw().unwrap().tools[0].params();
    assert_eq!(p.at_as::<bool>(param_path!("vignetting")), Some(true));
    assert_eq!(p.at_as::<bool>(param_path!("distortion")), Some(false));
    assert_eq!(
        p.at_as::<bool>(param_path!("chromatic_aberration")),
        Some(false)
    );
    let plain = with_tool(
        &eng,
        record(&eng, "warp-migrate-plain", Some(barrel())),
        |p| {
            p.set("distortion", false);
            p.set("chromatic_aberration", false);
        },
    );
    let plain = render(&eng, &plain);
    assert!(max_diff(&render(&eng, &rec), &plain) < 1e-6);
}

fn assert_tiles_match(eng: &Engine, rec: &EditRecord, what: &str) {
    let whole = render(eng, rec);
    eng.set_max_tile(96);
    let tiled = render(eng, rec);
    eng.set_max_tile(eng.gpu().device.limits().max_texture_dimension_2d);
    assert!(
        max_diff(&whole, &tiled) < 1e-5,
        "{what}: {}",
        max_diff(&whole, &tiled)
    );
}

#[test]
fn strong_warps_and_chromatic_aberration_alone_tile_like_the_whole_frame() {
    let eng = engine();
    let pin = warp([0.5, 0.5], |_, r| 1.0 + 0.8 * r * r);
    let rec = with_tool(
        &eng,
        record_of(&eng, "tile-pincushion", [320, 240], scene, Some(pin)),
        |_| {},
    );
    assert_tiles_match(&eng, &rec, "pincushion");
    let barrel_strong = warp([0.4, 0.6], |p, r| {
        (1.0 - 0.3 * r * r) * [1.0 + 0.01 * r, 1.0, 1.0 - 0.01 * r][p]
    });
    let rec = with_tool(
        &eng,
        record_of(&eng, "tile-barrel", [320, 240], scene, Some(barrel_strong)),
        |_| {},
    );
    assert_tiles_match(&eng, &rec, "barrel");
    let rec = with_tool(
        &eng,
        record_of(&eng, "tile-ca", [320, 240], scene, Some(barrel())),
        |p| {
            p.set("distortion", false);
        },
    );
    assert_tiles_match(&eng, &rec, "chromatic aberration");
}

#[test]
fn a_preview_proxy_developed_in_tiles_matches_one_developed_whole() {
    let pin = warp([0.5, 0.5], |_, r| 1.0 + 0.8 * r * r);
    let req = RenderRequest::full(RenderScale::new(0.5)).develop_at(RenderScale::new(0.5));
    let whole = {
        let eng = engine();
        let rec = with_tool(
            &eng,
            record_of(&eng, "proxy-tiles", [320, 240], scene, Some(pin.clone())),
            |_| {},
        );
        render_at(&eng, &rec, req)
    };
    let eng = engine();
    eng.set_max_tile(128);
    let rec = with_tool(
        &eng,
        record_of(&eng, "proxy-tiles", [320, 240], scene, Some(pin)),
        |_| {},
    );
    let tiled = render_at(&eng, &rec, req);
    assert!(
        max_diff(&whole, &tiled) < 1e-5,
        "{}",
        max_diff(&whole, &tiled)
    );
}

#[test]
fn padding_repeats_the_edge_under_a_warp_so_halo_filters_see_no_white() {
    let eng = engine();
    let size = [157, 117];
    let noop = warp([0.5, 0.5], |_, _| 1.0);
    let mut rec = with_tool(
        &eng,
        record_of(&eng, "warp-pad", size, scene, Some(noop)),
        |_| {},
    );
    push(&eng, &mut rec, "bitmvk.sharpen", |p| {
        p.set("amount", 300.0);
        p.set("radius", 3.0);
    });
    let on = render(&eng, &rec);
    let mut off = rec.clone();
    off.edit(eng.registry(), |off| {
        let t = &mut off.raw_mut().unwrap().tools[0].params_checked_on_drop(eng.registry());
        t.set("distortion", false);
        t.set("chromatic_aberration", false);
    });
    let off = render(&eng, &off);
    let edge = |p: &Pixels| {
        let (w, h) = (p.size.w, p.size.h);
        (0..h)
            .map(|y| p.data[(y * w + w - 1) as usize])
            .chain((0..w).map(|x| p.data[((h - 1) * w + x) as usize]))
            .collect::<Vec<_>>()
    };
    let worst = edge(&on)
        .iter()
        .zip(edge(&off))
        .flat_map(|(a, b)| (0..3).map(move |c| (a[c] - b[c]).abs()))
        .fold(0.0f32, f32::max);
    assert!(worst < 1e-4, "last column/row differ by {worst}");
}

#[test]
fn downscaled_warps_average_the_stretched_footprint() {
    let fine = |x: f32, y: f32| 0.3 + 0.2 * (x * 1.9).sin() * (y * 1.7).sin();
    let pin = warp([0.5, 0.5], |_, r| 1.0 + 0.3 * r * r);
    let size = [320, 240];
    let eng = engine();
    eng.set_proxy_enabled(false);
    let rec = with_tool(
        &eng,
        record_of(&eng, "warp-alias", size, fine, Some(pin)),
        |_| {},
    );
    let full = render(&eng, &rec);
    let quarter = render_at(
        &eng,
        &rec,
        RenderRequest::full(RenderScale::new(0.25)).develop_at(RenderScale::new(0.25)),
    );
    let (qw, qh) = (quarter.size.w, quarter.size.h);
    let (mut se, mut n) = (0.0f64, 0usize);
    for y in 0..qh {
        for x in 0..qw {
            let (u, v) = (x as f32 / qw as f32 - 0.5, y as f32 / qh as f32 - 0.5);
            if (u * u + v * v).sqrt() < 0.3 {
                continue;
            }
            let mut sum = [0.0f32; 3];
            let mut blank = false;
            for j in 0..4 {
                for i in 0..4 {
                    let p = full.data[((4 * y + j) * full.size.w + 4 * x + i) as usize];
                    blank |= p[1] > 0.99;
                    for c in 0..3 {
                        sum[c] += p[c] / 16.0;
                    }
                }
            }
            let q = quarter.data[(y * qw + x) as usize];
            if blank || q[1] > 0.99 {
                continue;
            }
            for c in 0..3 {
                se += ((q[c] - sum[c]) as f64).powi(2);
                n += 1;
            }
        }
    }
    let rms = (se / n.max(1) as f64).sqrt();
    eprintln!("downscale rms vs averaged full size: {rms:.4} over {n} samples");
    assert!(n > 1000, "{n}");
    assert!(
        rms < 0.0018,
        "0.0008 with the stretched footprint; a fixed `inv` box (the footprint without the warp) \
         gives 0.0033 here: aliasing: rms {rms}"
    );
}

#[test]
fn a_barrel_lens_is_corrected_without_softening_fine_detail() {
    const SHARE_A_LINEAR_FILTER_KEEPS: f32 = 0.86;
    let fine = |x: f32, _: f32| 0.3 + 0.1 * (x * std::f32::consts::TAU / 4.0).sin();
    let eng = engine();
    let barrel = warp([0.5, 0.5], |_, r| 1.0 - 0.06 * r * r);
    let plain = record_of(&eng, "barrel-detail", [W, H], fine, Some(barrel));
    let corrected = with_tool(&eng, plain.clone(), |_| {});
    let contrast = |rec: &EditRecord| {
        let out = render(&eng, rec);
        let green: Vec<f32> = (8..H - 8)
            .flat_map(|y| (8..W - 8).map(move |x| y * W + x))
            .map(|at| out.data[at as usize][1])
            .collect();
        let mean = green.iter().sum::<f32>() / green.len() as f32;
        (green.iter().map(|v| (v - mean).powi(2)).sum::<f32>() / green.len() as f32).sqrt()
    };
    let kept = contrast(&corrected) / contrast(&plain);
    assert!(kept > SHARE_A_LINEAR_FILTER_KEEPS + 0.04, "kept ×{kept}");
}

#[test]
fn a_corrected_lens_does_not_ring_at_a_bright_edge() {
    const DARK: f32 = 0.01;
    const BRIGHT: f32 = 0.9;
    let edge = |x: f32, _: f32| if x < W as f32 / 2.0 { DARK } else { BRIGHT };
    let eng = engine();
    let barrel = warp([0.4, 0.5], |_, r| 1.0 - 0.08 * r * r);
    let plain = record_of(&eng, "barrel-edge", [W, H], edge, Some(barrel));
    let corrected = with_tool(&eng, plain.clone(), |_| {});
    let range = |rec: &EditRecord| {
        let out = render(&eng, rec);
        let green = || out.data.iter().map(|p| p[1]);
        (
            green().fold(f32::MAX, f32::min),
            green().fold(f32::MIN, f32::max),
        )
    };
    let ((plain_low, plain_high), (low, high)) = (range(&plain), range(&corrected));
    assert!(
        low >= plain_low - 1e-4 && high <= plain_high + 1e-4,
        "{low}..{high} from {plain_low}..{plain_high}"
    );
}

#[test]
fn vignetting_off_skips_the_tools_pixel_pass() {
    let stats = |vignetting: bool| {
        let eng = engine();
        let rec = with_tool(&eng, record(&eng, "warp-skip", Some(barrel())), |p| {
            p.set("vignetting", vignetting);
        });
        eng.render(
            &rec,
            &Render::preview(
                RenderRequest::full(RenderScale::SOURCE),
                prism_core::render::NEVER_STALE,
            ),
            Encoded,
        )
        .unwrap()
    };
    let (on_px, on) = stats(true);
    let (off_px, off) = stats(false);
    assert!(
        off.dispatches < on.dispatches,
        "dispatches {} vs {}",
        off.dispatches,
        on.dispatches
    );
    assert!(
        max_diff(&on_px, &off_px) < 1e-3,
        "the flat test scene has no vignetting estimate to apply either way: {}",
        max_diff(&on_px, &off_px)
    );
}
