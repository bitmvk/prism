//! Tiling must be invisible: any tile size renders the same pixels.
//! Also: user-selectable / user-programmable demosaicing.

mod common;
use common::*;
use prism_core::edit::{EditRecord, SourceId, StackEntry};
use prism_core::engine::{Pixels, RenderStats};
use prism_core::io::{Cfa, Mosaic, SourceImage, SourcePixels};
use prism_core::params::Curve;
use prism_core::{Combine, Engine, Primaries, Pt, Rect, RenderRequest, Size, ToolId};

const TW: u32 = 400;
const TH: u32 = 272;

/// Detailed linear test image: smooth color gradients times luminance detail (a fine
/// sinusoid and hard-edged checks). Detail is shared by all channels, as in real photos.
fn texture(x: u32, y: u32) -> [f32; 3] {
    let (fx, fy) = (x as f32 / TW as f32, y as f32 / TH as f32);
    let wave = 0.75 + 0.25 * (x as f32 * 0.45).sin() * (y as f32 * 0.35).cos();
    let edge = if (x / 17 + y / 13).is_multiple_of(2) {
        1.0
    } else {
        0.45
    };
    let detail = wave * edge;
    [
        (0.1 + 0.7 * fx) * detail,
        (0.15 + 0.5 * fy) * detail,
        (0.6 - 0.4 * fx) * detail,
    ]
}

fn textured(eng: &Engine, name: &str) -> EditRecord {
    let data = (0..TH)
        .flat_map(|y| (0..TW).map(move |x| texture(x, y)))
        .map(|c| [c[0], c[1], c[2], 1.0])
        .collect();
    eng.add_source(SourceImage::new(
        SourceId(name.into()),
        prism_core::util::hash_bytes(name.as_bytes()),
        Size::new(TW, TH),
        Primaries::REC709,
        SourcePixels::Rgb(data),
    ))
    .unwrap()
}

/// Same texture, sampled through a CFA (as a camera sensor would).
fn mosaiced(eng: &Engine, name: &str, cfa: Cfa) -> EditRecord {
    let data = (0..TH)
        .flat_map(|y| (0..TW).map(move |x| (x, y)))
        .map(|(x, y)| texture(x, y)[cfa.color_at(x, y) as usize])
        .collect();
    eng.add_source(SourceImage::new(
        SourceId(name.into()),
        prism_core::util::hash_bytes(name.as_bytes()),
        Size::new(TW, TH),
        Primaries::REC709,
        SourcePixels::Mosaic(Mosaic {
            cfa,
            data,
            wb: [1.0; 3],
            cam_to_xyz: Primaries::REC709.to_xyz(),
        }),
    ))
    .unwrap()
}

/// A stack touching every executor path: fused pixels, filters with halos (one with a
/// quarter-res pyramid), geometry, a feathered ministack with a nested local edit.
fn busy_stack(eng: &Engine, rec: &mut EditRecord) {
    push(eng, rec, "builtin.tone", |p| {
        set_field(p, "tone", "exposure", 0.4f32)
    });
    push(eng, rec, "builtin.sharpen", |p| {
        p.set("amount", 150.0f32);
        p.set("radius", 2.0f32);
    });
    push(eng, rec, "builtin.presence", |p| {
        set_field(p, "presence", "clarity", 60.0f32)
    });
    push(eng, rec, "builtin.geometry", |p| {
        set_field(p, "geometry", "rotate", 7.0f32);
        set_field(p, "crop", "aspect", 1usize);
        set_field(
            p,
            "crop",
            "rect",
            Rect::new(Pt::new(0.05, 0.04), Pt::new(0.93, 0.62)),
        );
    });
    let src = inst(eng, rec, "builtin.mask.radial", |p| {
        p.set("center", Pt::new(0.4, 0.3));
        p.set("radius_x", 0.25f32);
        p.set("radius_y", 0.18f32);
        p.set("feather", 10.0f32);
    });
    let feather = inst(eng, rec, "builtin.mask.feather", |p| {
        p.set("radius", 8.0f32)
    });
    let curve = inst(eng, rec, "builtin.tone_curve", |p| {
        p.set(
            "master",
            Curve {
                points: vec![Pt::new(0.0, 0.0), Pt::new(0.4, 0.55), Pt::new(1.0, 1.0)],
            },
        )
    });
    let sharpen = inst(eng, rec, "builtin.sharpen", |p| {
        p.set("amount", 100.0f32);
        p.set("radius", 1.0f32);
    });
    let mut ms = masked(
        rec,
        "local",
        vec![layer(src, Combine::Add)],
        vec![StackEntry::Tool(curve), StackEntry::Tool(sharpen)],
    );
    ms.mask.modifiers.push(feather);
    rec.stack.push(StackEntry::Masked(ms));
    push(eng, rec, "builtin.grain", |p| p.set("amount", 40.0f32));
    push(eng, rec, "builtin.vignette", |p| p.set("amount", -50.0f32));
}

fn render_with(
    max_tile: Option<u32>,
    build: impl Fn(&Engine) -> EditRecord,
    req: RenderRequest,
) -> (Pixels, RenderStats) {
    let eng = engine();
    if let Some(t) = max_tile {
        eng.set_max_tile(t);
    }
    // These tests exercise source-bounded tiling; disable the scale < 1 preview proxy so
    // downscaled renders tile by their full-res source exactly as full-scale ones do (the
    // proxy path is covered by tests/proxy.rs).
    eng.set_proxy_enabled(false);
    let rec = build(&eng);
    eng.render_pixels(&rec, req)
        .unwrap_or_else(|e| panic!("{e}"))
}

fn assert_same(a: &Pixels, b: &Pixels, what: &str) {
    assert_eq!(a.size, b.size, "{what}");
    let d = max_diff(a, b);
    assert!(d < DRIVER_TOL, "{what}: tiled differs from untiled by {d}");
}

#[test]
fn tiled_renders_equal_untiled_renders() {
    let build = |eng: &Engine| {
        let mut rec = textured(eng, "busy");
        busy_stack(eng, &mut rec);
        rec
    };
    // max_tile bounds every texture, including the halo around each tile. Presence's clarity
    // stage is a fixed 40-source-px local contrast (76 px halo at scale 1.0), so the caps
    // below are larger than a small-radius clarity would need.
    for (scale, tiles) in [(1.0, [336, 320]), (0.5, [384, 352])] {
        let req = RenderRequest::full(scale);
        let (whole, s1) = render_with(None, build, req);
        assert_eq!(s1.tiles, 1);
        for tile in tiles {
            let (tiled, s2) = render_with(Some(tile), build, req);
            assert!(
                s2.tiles > 1,
                "max_tile {tile} at scale {scale} should tile ({s2:?})"
            );
            assert_same(
                &whole,
                &tiled,
                &format!("scale {scale}, max_tile {tile}, {} tiles", s2.tiles),
            );
        }
    }
}

#[test]
fn tiled_roi_and_screen_path_match() {
    let build = |eng: &Engine| {
        let mut rec = textured(eng, "busy-roi");
        busy_stack(eng, &mut rec);
        rec
    };
    let (whole, _) = render_with(None, build, RenderRequest::full(1.0));
    // A region of interest, rendered tiled, equals the same pixels of the full render.
    let roi = Rect::new(Pt::new(0.2, 0.1), Pt::new(0.7, 0.45));
    let (part, s) = render_with(
        Some(320),
        build,
        RenderRequest {
            roi: Some(roi),
            ..RenderRequest::full(1.0)
        },
    );
    assert!(s.tiles > 1);
    let (ox, oy) = (
        (0.2f32 * TW as f32).round() as u32,
        (0.1f32 * TW as f32).round() as u32,
    );
    for y in 0..part.size.h {
        for x in 0..part.size.w {
            let (a, b) = (px(&part, x, y), px(&whole, ox + x, oy + y));
            let d = (0..4).map(|c| (a[c] - b[c]).abs()).fold(0.0f32, f32::max);
            assert!(d < DRIVER_TOL, "roi px ({x},{y}): {a:?} vs {b:?}");
        }
    }
    // Rendering tiled into one texture (the screen path) gives the same bytes.
    let eng = engine();
    eng.set_max_tile(320);
    let rec = build(&eng);
    let size = eng.render_size(&rec, RenderRequest::full(1.0)).unwrap();
    let tex = eng.gpu().device.create_texture(&wgpu::TextureDescriptor {
        label: None,
        size: wgpu::Extent3d {
            width: size.w,
            height: size.h,
            depth_or_array_layers: 1,
        },
        mip_level_count: 1,
        sample_count: 1,
        dimension: wgpu::TextureDimension::D2,
        format: wgpu::TextureFormat::Rgba8Unorm,
        usage: wgpu::TextureUsages::RENDER_ATTACHMENT | wgpu::TextureUsages::COPY_SRC,
        view_formats: &[],
    });
    let stats = eng.render(&rec, RenderRequest::full(1.0), &tex).unwrap();
    assert!(stats.tiles > 1);
    let screen = prism_core::gpu::read_texture(eng.gpu(), &tex).unwrap();
    let codes = (DRIVER_TOL * 255.0).ceil() as u8;
    for (i, (s, w)) in screen.iter().zip(&whole.data).enumerate() {
        let (s, w) = (
            s.map(|v| (v * 255.0).round() as u8),
            w.map(|v| (v * 255.0).round() as u8),
        );
        assert!(
            (0..4).all(|c| s[c].abs_diff(w[c]) <= codes),
            "screen px {i}: {s:?} vs {w:?}"
        );
    }
}

#[test]
fn raw_tiles_equal_untiled_for_every_demosaic() {
    for tool in ["builtin.demosaic.mhc", "builtin.demosaic.bilinear"] {
        let build = |eng: &Engine| {
            let mut rec = mosaiced(eng, "raw-busy", Cfa::bayer("GRBG"));
            eng.set_demosaic(&mut rec, &ToolId::new(tool)).unwrap();
            busy_stack(eng, &mut rec);
            rec
        };
        let (whole, _) = render_with(None, build, RenderRequest::full(1.0));
        let (tiled, s) = render_with(Some(256), build, RenderRequest::full(1.0));
        assert!(s.tiles > 1);
        assert_same(&whole, &tiled, tool);
    }
}

#[test]
fn demosaic_is_selectable_and_matches_the_pattern() {
    let eng = engine();
    let ids = |cfa: &Cfa| {
        eng.demosaic_tools(cfa)
            .iter()
            .map(|d| d.id.0.clone())
            .collect::<Vec<_>>()
    };
    assert_eq!(
        ids(&Cfa::bayer("RGGB")),
        ["builtin.demosaic.mhc", "builtin.demosaic.bilinear"]
    );
    // X-Trans-like 6×6 pattern: only the any-pattern bilinear applies.
    let xtrans = Cfa::new(
        6,
        6,
        vec![
            1, 1, 0, 1, 1, 2, //
            1, 1, 2, 1, 1, 0, //
            2, 0, 1, 0, 2, 1, //
            1, 1, 2, 1, 1, 0, //
            1, 1, 0, 1, 1, 2, //
            0, 2, 1, 2, 0, 1,
        ],
    );
    assert_eq!(ids(&xtrans), ["builtin.demosaic.bilinear"]);

    // Bayer defaults to MHC; both GPU algorithms match CPU references of the published
    // kernels pixel for pixel (8-bit output).
    let mut rec = mosaiced(&eng, "pick", Cfa::bayer("RGGB"));
    assert_eq!(
        rec.raw.as_ref().unwrap().demosaic.tool.0,
        "builtin.demosaic.mhc"
    );
    let mhc = render(&eng, &rec);
    check_against_reference(&mhc, &Cfa::bayer("RGGB"), reference_mhc, "mhc");
    eng.set_demosaic(&mut rec, &ToolId::new("builtin.demosaic.bilinear"))
        .unwrap();
    let bil = render(&eng, &rec);
    check_against_reference(&bil, &Cfa::bayer("RGGB"), reference_bilinear, "bilinear");
    assert!(max_diff(&mhc, &bil) > 0.01, "algorithms differ on detail");
    let truth = render(&eng, &textured(&eng, "truth"));
    let err = |p: &Pixels| {
        p.data
            .iter()
            .zip(&truth.data)
            .map(|(a, b)| (0..3).map(|c| (a[c] - b[c]).abs()).sum::<f32>())
            .sum::<f32>()
    };

    // X-Trans gets bilinear; MHC is rejected for it.
    let mut x = mosaiced(&eng, "xtrans", xtrans);
    assert_eq!(
        x.raw.as_ref().unwrap().demosaic.tool.0,
        "builtin.demosaic.bilinear"
    );
    assert!(
        eng.set_demosaic(&mut x, &ToolId::new("builtin.demosaic.mhc"))
            .is_err()
    );
    let out = render(&eng, &x);
    let mean_err = err(&out) / (out.data.len() * 3) as f32;
    assert!(mean_err < 0.06, "X-Trans bilinear mean error {mean_err}");
}

#[test]
fn user_demosaic_package() {
    let dir = std::env::temp_dir().join(format!("prism-demosaic-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    std::fs::write(
        dir.join("tool.toml"),
        r#"
id = "user.demosaic.superpixel"
version = 1
name = "Superpixel (half detail)"
icon = "icon.svg"
input = "mosaic"
output = "image"
placement = "early"
halo = 1

[kind]
type = "demosaic"
patterns = [[2, 2]]

[[kind.passes]]
name = "main"
wgsl = "main.wgsl"
reads = ["input"]
writes = { name = "out", format = "rgba32f" }
"#,
    )
    .unwrap();
    std::fs::write(dir.join("icon.svg"), "<svg/>").unwrap();
    // Each pixel takes R, G, B from its own 2×2 Bayer cell (averaging the two greens).
    std::fs::write(
        dir.join("main.wgsl"),
        r#"
@compute @workgroup_size(8, 8)
fn main(@builtin(global_invocation_id) id: vec3u) {
    let dims = textureDimensions(core_out);
    if (id.x >= dims.x || id.y >= dims.y) { return; }
    let p = vec2i(id.xy);
    let abs = p + core_globals.origin;
    let cell = p - (((abs % 2) + 2) % 2);
    var rgb = vec3f(0.0);
    var n = vec3f(0.0);
    for (var k = 0; k < 4; k++) {
        let q = clamp(cell + vec2i(k & 1, k >> 1), vec2i(0), vec2i(dims) - 1);
        let c = core_cfa(q);
        rgb[c] += textureLoad(core_input, q, 0).r;
        n[c] += 1.0;
    }
    textureStore(core_out, p, vec4f(rgb / max(n, vec3f(1.0)), 1.0));
}
"#,
    )
    .unwrap();
    let mut reg = registry();
    let id = reg.load_dir(&dir).unwrap();
    let eng = Engine::new(gpu(), reg);
    let mut rec = mosaiced(&eng, "user-demosaic", Cfa::bayer("BGGR"));
    assert_eq!(eng.demosaic_tools(&Cfa::bayer("BGGR")).len(), 3);
    eng.set_demosaic(&mut rec, &id).unwrap();
    let out = render(&eng, &rec);
    let truth = render(&eng, &textured(&eng, "user-truth"));
    // Flat areas are reproduced; the 2×2 cells are visible as blockiness.
    let p = |img: &Pixels| px(img, 40, 30);
    for c in 0..3 {
        assert!(
            (p(&out)[c] - p(&truth)[c]).abs() < 0.15,
            "{:?} vs {:?}",
            p(&out),
            p(&truth)
        );
    }
    // Tiled render of a user demosaic equals untiled.
    eng.set_max_tile(96);
    let tiled = eng.render_pixels(&rec, RenderRequest::full(1.0)).unwrap();
    assert!(tiled.1.tiles > 1);
    assert_same(&out, &tiled.0, "user demosaic tiled");
}

type Demosaic = fn(&dyn Fn(i32, i32) -> f32, &dyn Fn(i32, i32) -> usize, i32, i32) -> [f32; 3];

/// Malvar-He-Cutler (2004) kernels, straight from the paper.
fn reference_mhc(
    l: &dyn Fn(i32, i32) -> f32,
    cfa: &dyn Fn(i32, i32) -> usize,
    x: i32,
    y: i32,
) -> [f32; 3] {
    let at = |dx, dy| l(x + dx, y + dy);
    let v = at(0, 0);
    let cross = at(0, -1) + at(0, 1) + at(-1, 0) + at(1, 0);
    let far = at(0, -2) + at(0, 2) + at(-2, 0) + at(2, 0);
    let diag = at(-1, -1) + at(1, -1) + at(-1, 1) + at(1, 1);
    let mut rgb = [0.0; 3];
    match cfa(x, y) {
        1 => {
            let (h, vv) = (at(-1, 0) + at(1, 0), at(0, -1) + at(0, 1));
            let (hf, vf) = (at(-2, 0) + at(2, 0), at(0, -2) + at(0, 2));
            let along_h = (5.0 * v + 4.0 * h - hf - diag + 0.5 * vf) / 8.0;
            let along_v = (5.0 * v + 4.0 * vv - vf - diag + 0.5 * hf) / 8.0;
            rgb[1] = v;
            let red_row = cfa(x + 1, y) == 0;
            rgb[0] = if red_row { along_h } else { along_v };
            rgb[2] = if red_row { along_v } else { along_h };
        }
        c => {
            rgb[c] = v;
            rgb[1] = (4.0 * v + 2.0 * cross - far) / 8.0;
            rgb[2 - c] = (6.0 * v + 2.0 * diag - 1.5 * far) / 8.0;
        }
    }
    rgb.map(|v| v.max(0.0))
}

/// Distance-weighted 3×3 same-color average, own color exact.
fn reference_bilinear(
    l: &dyn Fn(i32, i32) -> f32,
    cfa: &dyn Fn(i32, i32) -> usize,
    x: i32,
    y: i32,
) -> [f32; 3] {
    let (mut sum, mut w) = ([0.0f32; 3], [0.0f32; 3]);
    for dy in -1..=1 {
        for dx in -1..=1 {
            let c = cfa(x + dx, y + dy);
            let k = 1.0 / (1 + dx * dx + dy * dy) as f32;
            sum[c] += l(x + dx, y + dy) * k;
            w[c] += k;
        }
    }
    let mut rgb: [f32; 3] = std::array::from_fn(|c| sum[c] / w[c].max(1e-6));
    rgb[cfa(x, y)] = l(x, y);
    rgb
}

fn srgb8(v: f32) -> f32 {
    let v = v.clamp(0.0, 1.0);
    let e = if v <= 0.0031308 {
        v * 12.92
    } else {
        1.055 * v.powf(1.0 / 2.4) - 0.055
    };
    (e * 255.0).round() / 255.0
}

fn check_against_reference(out: &Pixels, pattern: &Cfa, f: Demosaic, name: &str) {
    let l = |x: i32, y: i32| {
        let (x, y) = (
            x.clamp(0, TW as i32 - 1) as u32,
            y.clamp(0, TH as i32 - 1) as u32,
        );
        texture(x, y)[pattern.color_at(x, y) as usize]
    };
    let cfa = |x: i32, y: i32| {
        pattern.color_at(
            x.rem_euclid(TW as i32) as u32,
            y.rem_euclid(TH as i32) as u32,
        ) as usize
    };
    let mut worst = 0.0f32;
    // Interior only: at the border the GPU clamps the sample, the reference clamps the
    // coordinate (same value, but the color lookup differs on odd-sized edges).
    for y in 2..TH as i32 - 2 {
        for x in 2..TW as i32 - 2 {
            let want = f(&l, &cfa, x, y).map(srgb8);
            let got = px(out, x as u32, y as u32);
            for c in 0..3 {
                worst = worst.max((got[c] - want[c]).abs());
            }
        }
    }
    assert!(
        worst <= 1.0 / 255.0 + 1e-6,
        "{name}: GPU differs from the reference by {worst}"
    );
}
