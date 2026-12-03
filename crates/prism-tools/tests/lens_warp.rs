//! The core's lens warp stage end to end: `builtin.raw.vignette`'s distortion and chromatic
//! aberration switches resample the developed photo through the source's
//! [`LensWarp`], per colour plane, before every other tool.

mod common;

use common::{engine, push};
use prism_core::edit::SourceId;
use prism_core::engine::Pixels;
use prism_core::io::{Cfa, LensWarp, Mosaic, SourceImage, SourcePixels};
use prism_core::{
    BitDepth, ColorSpace, EditRecord, Engine, OutputTarget, ParamPath, ParamValue, Primaries,
    RenderRequest, Size, ToolId,
};
use std::sync::Arc;

const W: u32 = 160;
const H: u32 = 120;
const TOOL: &str = "builtin.raw.vignette";

/// The captured scene at continuous source position `(x, y)` (px): smooth, so demosaic and
/// resampling are near exact.
fn scene(x: f32, y: f32) -> f32 {
    0.25 + 0.12 * (x * 0.09).sin() * (y * 0.11).cos() + 0.1 * x / W as f32
}

/// Ratios sampled at 33 radii from per-plane functions of `r`.
fn warp(centre: [f32; 2], f: impl Fn(usize, f32) -> f32) -> LensWarp {
    LensWarp {
        centre,
        ratios: [0, 1, 2].map(|p| (0..33).map(|i| f(p, i as f32 / 32.0)).collect()),
    }
}

/// Barrel-correcting distortion (no blank edges) with red and blue spread apart.
fn barrel() -> LensWarp {
    warp([0.45, 0.55], |p, r| {
        let g = 1.0 - 0.06 * r * r;
        g * [1.0 + 0.004 * r * r, 1.0, 1.0 - 0.004 * r * r][p]
    })
}

/// A grey mosaic of `scene` with `w` as its lens warp, rendered linear.
fn record(eng: &Engine, name: &str, w: Option<LensWarp>) -> EditRecord {
    let data = (0..H)
        .flat_map(|y| (0..W).map(move |x| scene(x as f32 + 0.5, y as f32 + 0.5)))
        .collect();
    let mut img = SourceImage::new(
        SourceId(name.into()),
        prism_core::util::hash_bytes(name.as_bytes()),
        Size::new(W, H),
        Primaries::REC709,
        SourcePixels::Mosaic(Mosaic {
            cfa: Cfa::bayer("RGGB"),
            data,
            wb: [1.0, 1.0, 1.0],
            cam_to_xyz: Primaries::REC709.to_xyz(),
        }),
    );
    img.lens_warp = w.map(Arc::new);
    let mut rec = eng.add_source(img).unwrap();
    rec.output = OutputTarget {
        space: ColorSpace::builtin("linear-srgb").unwrap(),
        bit_depth: BitDepth::F16,
        dither: false,
        peak_nits: None,
    };
    rec
}

/// `rec` with the lens corrections tool, its switches set by `f`.
fn with_tool(
    eng: &Engine,
    mut rec: EditRecord,
    f: impl FnOnce(&mut prism_core::Params),
) -> EditRecord {
    let def = eng.registry().tool(&ToolId::new(TOOL)).unwrap().clone();
    let mut inst = rec.instance(&def);
    f(&mut inst.params);
    rec.raw.as_mut().unwrap().tools.push(inst);
    rec
}

fn render_at(eng: &Engine, rec: &EditRecord, req: RenderRequest) -> Pixels {
    eng.render_pixels(rec, req)
        .unwrap_or_else(|e| panic!("{e}"))
        .0
}

fn render(eng: &Engine, rec: &EditRecord) -> Pixels {
    render_at(eng, rec, RenderRequest::full(1.0))
}

/// Largest error against `want(x, y, plane)` over pixels at least `border` px inside.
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

/// What a correct develop shows at `(x, y)` for plane `c` under `w` (`None`: unwarped).
fn expected(w: Option<&LensWarp>, x: f32, y: f32, c: usize) -> f32 {
    match w {
        Some(w) => {
            let q = w.source(c, [W as f32, H as f32], [x, y]);
            scene(q[0], q[1])
        }
        None => scene(x, y),
    }
}

fn diff(a: &Pixels, b: &Pixels) -> f32 {
    common::max_diff(a, b)
}

#[test]
fn each_plane_is_read_where_the_lens_put_it() {
    let eng = engine();
    let w = barrel();
    let rec = with_tool(&eng, record(&eng, "warp-planes", Some(w.clone())), |_| {});
    let out = render(&eng, &rec);
    let err = max_error(&out, 3, |x, y, c| expected(Some(&w), x, y, c));
    assert!(err < 0.006, "corrected: {err}");
    // And it really moved: the unwarped scene is far off.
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
    // Neither: exactly the render without a warp.
    let off = render(&eng, &with_tool(&eng, rec.clone(), set(false, false)));
    assert!(
        diff(&off, &plain) < 1e-6,
        "both off: {}",
        diff(&off, &plain)
    );
    // Distortion only: every plane follows green.
    let d = render(&eng, &with_tool(&eng, rec.clone(), set(true, false)));
    let err = max_error(&d, 3, |x, y, _| expected(Some(&w), x, y, 1));
    assert!(err < 0.006, "distortion only: {err}");
    // CA only: green stays, red and blue land on green's captured position.
    let ca = render(&eng, &with_tool(&eng, rec.clone(), set(false, true)));
    let size = [W as f32, H as f32];
    let err = max_error(&ca, 3, |x, y, c| {
        if c == 1 {
            return scene(x, y);
        }
        // The corrected position whose green was captured at (x, y).
        let mut p = [x, y];
        for _ in 0..30 {
            let g = w.source(1, size, p);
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
    eng.set_max_tile(48);
    let tiled = render(&eng, &rec);
    eng.set_max_tile(eng.gpu().device.limits().max_texture_dimension_2d);
    assert!(
        diff(&whole, &tiled) < 1e-5,
        "tiled: {}",
        diff(&whole, &tiled)
    );

    // A half-scale preview through the proxy equals the direct develop (f16 proxy).
    let req = RenderRequest::full(0.5).develop_at(0.5);
    eng.set_proxy_enabled(false);
    let direct = render_at(&eng, &rec, req);
    eng.set_proxy_enabled(true);
    let proxied = render_at(&eng, &rec, req);
    assert!(
        diff(&direct, &proxied) < 2e-3,
        "proxy: {}",
        diff(&direct, &proxied)
    );
    // Downscaled, the scene is still read through the warp.
    let w = barrel();
    let err = max_error(&direct, 2, |x, y, c| {
        expected(Some(&w), 2.0 * x, 2.0 * y, c)
    });
    assert!(err < 0.01, "half scale: {err}");
}

/// Pincushion correction reaches past the captured frame: those pixels are blank (opaque
/// white), the rest is image.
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
    let id = push(&eng, &mut rec, "builtin.geometry", |_| {});
    // Untouched Geometry is always constrained: rewriting the crop refits the scale.
    let rect = ParamValue::Rect(prism_core::geom::Rect::new(
        prism_core::Pt::new(0.0, 0.0),
        prism_core::Pt::new(100.0, 100.0),
    ));
    eng.set_param(&mut rec, id, &ParamPath::parse("crop.rect"), rect)
        .unwrap();
    let inst = rec.find(id).unwrap();
    let scale = inst.params.get_at_as::<f32>("geometry.scale").unwrap();
    assert!(scale > 100.5, "fit scale {scale}");
    let out = render(&eng, &rec);
    let white = out
        .data
        .iter()
        .filter(|p| p[0] > 0.99 && p[1] > 0.99 && p[2] > 0.99)
        .count();
    assert_eq!(white, 0, "blank pixels left after Constrain");

    // Without the warp the same crop needs no zoom.
    let mut rec = record(&eng, "warp-constrain-none", Some(pincushion()));
    let id = push(&eng, &mut rec, "builtin.geometry", |_| {});
    let rect = ParamValue::Rect(prism_core::geom::Rect::new(
        prism_core::Pt::new(0.0, 0.0),
        prism_core::Pt::new(100.0, 100.0),
    ));
    eng.set_param(&mut rec, id, &ParamPath::parse("crop.rect"), rect)
        .unwrap();
    let scale = rec
        .find(id)
        .unwrap()
        .params
        .get_at_as::<f32>("geometry.scale")
        .unwrap();
    assert_eq!(scale, 100.0);
}

#[test]
fn version_one_instances_keep_vignetting_only() {
    let eng = engine();
    let def = eng.registry().tool(&ToolId::new(TOOL)).unwrap().clone();
    let mut rec = record(&eng, "warp-migrate", Some(barrel()));
    let mut inst = rec.instance(&def);
    inst.tool_version = 1;
    inst.params = prism_core::Params::default();
    rec.raw.as_mut().unwrap().tools.push(inst);
    eng.upgrade(&mut rec);
    let p = &rec.raw.as_ref().unwrap().tools[0].params;
    assert_eq!(p.get::<bool>("vignetting"), Some(true));
    assert_eq!(p.get::<bool>("distortion"), Some(false));
    assert_eq!(p.get::<bool>("chromatic_aberration"), Some(false));
    // So the upgraded record renders exactly as before.
    let plain = with_tool(
        &eng,
        record(&eng, "warp-migrate-plain", Some(barrel())),
        |p| {
            p.set("distortion", false);
            p.set("chromatic_aberration", false);
        },
    );
    let plain = render(&eng, &plain);
    assert!(diff(&render(&eng, &rec), &plain) < 1e-6);
}
