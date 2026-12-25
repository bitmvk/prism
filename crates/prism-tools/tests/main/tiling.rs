use crate::common;
use common::*;
use prism_core::edit::{EditRecord, StackEntry};
use prism_core::engine::RenderStats;
use prism_core::render::EncodedIn;
use prism_core::render::{Display, Encoded, Render};
use prism_core::{Region, RenderScale};
type Pixels = prism_core::render::Pixels<EncodedIn>;
use prism_core::io::Cfa;
use prism_core::params::Curve;
use prism_core::{Combine, Engine, Params, Pt, Rect, RenderRequest, Size, ToolId};

const TW: u32 = 400;
const TH: u32 = 272;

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

fn textured(eng: &Engine, name: &str) -> Photo {
    let data = (0..TH)
        .flat_map(|y| (0..TW).map(move |x| texture(x, y)))
        .map(|c| [c[0], c[1], c[2], 1.0])
        .collect();
    add_photo(eng, rgba_texels_source(name, Size::new(TW, TH), data))
}

fn mosaiced(eng: &Engine, name: &str, cfa: Cfa) -> Photo {
    let data = (0..TH)
        .flat_map(|y| (0..TW).map(move |x| (x, y)))
        .map(|(x, y)| texture(x, y)[cfa.color_at(x, y) as usize])
        .collect();
    add_photo(
        eng,
        mosaic_texels_source(name, Size::new(TW, TH), cfa, data),
    )
}

fn busy_stack(eng: &Engine, rec: &mut EditRecord) {
    push(eng, rec, "bitmvk.tone", |p| {
        set_field(p, "tone", "exposure", 0.4f32)
    });
    push(eng, rec, "bitmvk.sharpen", |p| {
        p.set("amount", 150.0f32);
        p.set("radius", 2.0f32);
    });
    push(eng, rec, "bitmvk.presence", |p| {
        set_field(p, "presence", "clarity", 60.0f32)
    });
    push(eng, rec, "bitmvk.geometry", |p| {
        set_field(p, "geometry", "rotate", 7.0f32);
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
            Rect::new(Pt::new(0.05, 0.04), Pt::new(0.93, 0.62)),
        );
    });
    let src = inst(eng, rec, "bitmvk.mask.radial", |p| {
        p.set("center", Pt::new(0.4, 0.3));
        p.set("radius_x", 0.25f32);
        p.set("radius_y", 0.18f32);
        p.set("feather", 10.0f32);
    });
    let feather = inst(eng, rec, "bitmvk.mask.feather", |p| p.set("radius", 8.0f32));
    let curve = inst(eng, rec, "bitmvk.tone_curve", |p| {
        p.set(
            "master",
            Curve {
                points: vec![Pt::new(0.0, 0.0), Pt::new(0.4, 0.55), Pt::new(1.0, 1.0)],
            },
        )
    });
    let sharpen = inst(eng, rec, "bitmvk.sharpen", |p| {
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
    rec.edit(eng.registry(), |rec| {
        rec.push(prism_core::Place::Stack, StackEntry::Masked(ms))
    });
    push(eng, rec, "bitmvk.grain", |p| p.set("amount", 40.0f32));
    push(eng, rec, "bitmvk.vignette", |p| p.set("amount", -50.0f32));
}

fn render_with(
    max_tile: Option<u32>,
    build: impl Fn(&Engine) -> Photo,
    req: RenderRequest,
) -> (Pixels, RenderStats) {
    let eng = engine();
    if let Some(t) = max_tile {
        eng.set_max_tile(t);
    }
    eng.set_proxy_enabled(false);
    let rec = build(&eng);
    eng.render(
        &rec,
        &Render::preview(req, prism_core::render::NEVER_STALE),
        Encoded,
    )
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
    for (scale, tiles) in [(1.0, [336, 320]), (0.5, [192, 176])] {
        let req = RenderRequest::full(RenderScale::new(scale));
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
    let (whole, _) = render_with(None, build, RenderRequest::full(RenderScale::SOURCE));
    let at = |fraction_of_width: f32| (fraction_of_width * TW as f32).round() as u32;
    let (ox, oy) = (at(0.2), at(0.1));
    let region = Region::new(ox as i32, oy as i32, at(0.5) as i32, at(0.35) as i32);
    let (part, s) = render_with(
        Some(320),
        build,
        RenderRequest::full(RenderScale::SOURCE).region(region),
    );
    assert!(s.tiles > 1);
    for y in 0..part.size.h {
        for x in 0..part.size.w {
            let (a, b) = (px(&part, x, y), px(&whole, ox + x, oy + y));
            let d = (0..4).map(|c| (a[c] - b[c]).abs()).fold(0.0f32, f32::max);
            assert!(d < DRIVER_TOL, "roi px ({x},{y}): {a:?} vs {b:?}");
        }
    }
    let eng = engine();
    eng.set_max_tile(320);
    let rec = build(&eng);
    let (tex, stats) = eng
        .render(
            &rec,
            &Render::preview(
                RenderRequest::full(RenderScale::SOURCE),
                prism_core::render::NEVER_STALE,
            ),
            Display,
        )
        .unwrap();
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
    for tool in [
        "bitmvk.demosaic.lmmse",
        "bitmvk.demosaic.mhc",
        "bitmvk.demosaic.bilinear",
    ] {
        let build = |eng: &Engine| {
            let mut rec = mosaiced(eng, "raw-busy", Cfa::bayer("GRBG"));
            eng.set_demosaic(&mut rec, &ToolId::new(tool)).unwrap();
            busy_stack(eng, &mut rec);
            rec
        };
        let (whole, _) = render_with(None, build, RenderRequest::full(RenderScale::SOURCE));
        let (tiled, s) = render_with(Some(272), build, RenderRequest::full(RenderScale::SOURCE));
        assert!(s.tiles > 1);
        assert_same(&whole, &tiled, tool);
    }
}

fn x_trans() -> Cfa {
    Cfa::new(
        6,
        6,
        vec![
            1, 1, 0, 1, 1, 2, 1, 1, 2, 1, 1, 0, 2, 0, 1, 0, 2, 1, 1, 1, 2, 1, 1, 0, 1, 1, 0, 1, 1,
            2, 0, 2, 1, 2, 0, 1,
        ],
    )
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
        [
            "bitmvk.demosaic.lmmse",
            "bitmvk.demosaic.mhc",
            "bitmvk.demosaic.bilinear"
        ]
    );
    let xtrans = x_trans();
    assert_eq!(ids(&xtrans), ["bitmvk.demosaic.bilinear"]);

    let mut rec = mosaiced(&eng, "pick", Cfa::bayer("RGGB"));
    assert_eq!(
        rec.raw().unwrap().demosaic.tool().0,
        "bitmvk.demosaic.lmmse"
    );
    eng.set_demosaic(&mut rec, &ToolId::new("bitmvk.demosaic.mhc"))
        .unwrap();
    let mhc = developed(&eng, &rec);
    let bayer = Cfa::bayer("RGGB");
    check_against_reference(&mhc, &bayer, reference_mhc, mirrored, "mhc");
    eng.set_demosaic(&mut rec, &ToolId::new("bitmvk.demosaic.bilinear"))
        .unwrap();
    let bil = developed(&eng, &rec);
    check_against_reference(&bil, &bayer, reference_bilinear, repeated, "bilinear");
    assert!(max_diff(&mhc, &bil) > 0.01, "algorithms differ on detail");
    let truth = render(&eng, &textured(&eng, "truth"));
    let err = |p: &Pixels| {
        p.data
            .iter()
            .zip(&truth.data)
            .map(|(a, b)| (0..3).map(|c| (a[c] - b[c]).abs()).sum::<f32>())
            .sum::<f32>()
    };

    let mut x = mosaiced(&eng, "xtrans", xtrans);
    assert_eq!(
        x.raw().unwrap().demosaic.tool().0,
        "bitmvk.demosaic.bilinear"
    );
    assert!(
        eng.set_demosaic(&mut x, &ToolId::new("bitmvk.demosaic.mhc"))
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
        prism_core::package::in_this_package_format(
            r#"
id = "user.demosaic.superpixel"
version = 1
name = "Superpixel (half detail)"
icon = "icon.svg"
input = "mosaic"
output = "image"
placement = "early"

[kind]
type = "demosaic"
patterns = [[2, 2]]
output = "out"

[[kind.passes]]
name = "main"
wgsl = "main.wgsl"
raw = "every_texel"
reach = { render_px = 1 }
writes = { name = "out", format = "rgba32f" }
"#,
        ),
    )
    .unwrap();
    std::fs::write(dir.join("icon.svg"), "<svg/>").unwrap();
    std::fs::write(
        dir.join("main.wgsl"),
        r#"
@compute @workgroup_size(8, 8)
fn main(@builtin(global_invocation_id) id: vec3u) {
    let dims = textureDimensions(core_out);
    if (id.x >= dims.x || id.y >= dims.y) { return; }
    let p = vec2i(id.xy);
    let abs = p + core_origin();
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
    let eng = prism_core::engine::KeyedEngine::new(gpu(), reg).engine;
    let mut rec = mosaiced(&eng, "user-demosaic", Cfa::bayer("BGGR"));
    assert_eq!(eng.demosaic_tools(&Cfa::bayer("BGGR")).len(), 4);
    eng.set_demosaic(&mut rec, &id).unwrap();
    let out = render(&eng, &rec);
    let truth = render(&eng, &textured(&eng, "user-truth"));
    let p = |img: &Pixels| px(img, 40, 30);
    for c in 0..3 {
        assert!(
            (p(&out)[c] - p(&truth)[c]).abs() < 0.15,
            "{:?} vs {:?}",
            p(&out),
            p(&truth)
        );
    }
    eng.set_max_tile(96);
    let tiled = eng
        .render(
            &rec,
            &Render::preview(
                RenderRequest::full(RenderScale::SOURCE),
                prism_core::render::NEVER_STALE,
            ),
            Encoded,
        )
        .unwrap();
    assert!(tiled.1.tiles > 1);
    assert_same(&out, &tiled.0, "user demosaic tiled");
}

type Demosaic = fn(&dyn Fn(i32, i32) -> f32, &dyn Fn(i32, i32) -> usize, i32, i32) -> [f32; 3];

fn reference_mhc(
    l: &dyn Fn(i32, i32) -> f32,
    cfa: &dyn Fn(i32, i32) -> usize,
    x: i32,
    y: i32,
) -> [f32; 3] {
    let at = |dx, dy| {
        let light: f32 = l(x + dx, y + dy);
        light.signum() * light.abs().sqrt()
    };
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
    let mut light = rgb.map(|v| v * v.abs());
    light[cfa(x, y)] = l(x, y);
    light
}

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

type EdgeRule = fn(i32, u32) -> u32;

fn mirrored(i: i32, count: u32) -> u32 {
    let last = count as i32 - 1;
    (last - (last - i.abs()).abs()) as u32
}

fn repeated(i: i32, count: u32) -> u32 {
    i.clamp(0, count as i32 - 1) as u32
}

fn check_against_reference(
    out: &Pixels,
    pattern: &Cfa,
    f: Demosaic,
    beyond_the_edge: EdgeRule,
    name: &str,
) {
    let cfa =
        |x: i32, y: i32| pattern.color_at(beyond_the_edge(x, TW), beyond_the_edge(y, TH)) as usize;
    let l = |x: i32, y: i32| texture(beyond_the_edge(x, TW), beyond_the_edge(y, TH))[cfa(x, y)];
    let mut worst = 0.0f32;
    for y in 0..TH as i32 {
        for x in 0..TW as i32 {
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

#[test]
fn a_preview_that_drops_spent_halos_equals_a_final_render_that_carries_them() {
    const TILE: u32 = 320;
    let eng = engine();
    eng.set_max_tile(TILE);
    eng.set_proxy_enabled(false);
    let mut rec = textured(&eng, "spent-halos");
    busy_stack(&eng, &mut rec);
    let dragged = rec.stack().last().expect("the busy stack").id();
    let whole = RenderRequest::full(RenderScale::SOURCE);
    let zoomed = whole.region(Region::new(150, 60, 96, 64));
    for (what, view) in [("tiled", whole), ("zoomed", zoomed)] {
        let encoded = |render: &Render| eng.render(&rec, render, Encoded).unwrap().0;
        let carried = encoded(&Render::final_render(view));
        let never_stale = prism_core::render::NEVER_STALE;
        let halos_dropped = || eng.debug_stats().halos_dropped;
        let dropped_by_the_final_render = halos_dropped();
        for frame in ["cold", "with the frame before the dragged tool kept"] {
            let dropped = encoded(&Render::live_preview(view, dragged, never_stale));
            assert_eq!(dropped.size, carried.size);
            assert!(dropped.data == carried.data, "{what}, {frame}");
        }
        assert!(halos_dropped() > dropped_by_the_final_render, "{what}");
    }
}

#[test]
fn partial_renders_larger_than_the_tile_limit_equal_untiled_ones() {
    use prism_core::render::{Stage, WorkingAt};
    const TILE: u32 = 320;
    let working_at = |max_tile: Option<u32>, at: &dyn Fn(&EditRecord) -> Stage| {
        let eng = engine();
        if let Some(t) = max_tile {
            eng.set_max_tile(t);
        }
        let mut rec = textured(&eng, "busy-partial");
        busy_stack(&eng, &mut rec);
        let (px, stats) = eng
            .render(
                &rec,
                &Render::final_render(RenderRequest::full(RenderScale::SOURCE)),
                WorkingAt(at(&rec)),
            )
            .unwrap_or_else(|e| panic!("max tile {max_tile:?}: {e}"));
        (px, stats)
    };
    let before_grain = |rec: &EditRecord| Stage::Before(rec.stack()[rec.stack().len() - 2].id());
    let after_the_masked_curve = |rec: &EditRecord| {
        let masked = rec.stack().iter().find_map(|e| match e {
            StackEntry::Masked(ms) => Some(ms),
            StackEntry::Tool(_) => None,
        });
        Stage::After(masked.expect("the busy stack has a mask stack").entries()[0].id())
    };
    type StopIn = dyn Fn(&EditRecord) -> Stage;
    let stops: [(&str, &StopIn); 2] = [
        ("before grain", &before_grain),
        ("after the masked curve", &after_the_masked_curve),
    ];
    for (name, at) in stops {
        let (whole, s1) = working_at(None, at);
        let (tiled, s2) = working_at(Some(TILE), at);
        assert_eq!((s1.tiles, whole.size), (1, tiled.size), "{name}");
        assert!(s2.tiles > 1, "{name}: {s2:?}");
        let worst = whole
            .data
            .iter()
            .zip(&tiled.data)
            .flat_map(|(a, b)| (0..4).map(move |c| (a[c] - b[c]).abs()))
            .fold(0.0f32, f32::max);
        assert!(
            worst < DRIVER_TOL,
            "{name}: read in {TILE} px tiles it differs from the whole by {worst}"
        );
    }
}

#[test]
fn an_interactive_render_runs_between_the_tiles_of_a_background_render_that_still_matches() {
    use std::sync::atomic::{AtomicBool, Ordering};
    const SMALL_TILE: u32 = 24;
    const WAIT_LIMIT: std::time::Duration = std::time::Duration::from_secs(20);
    let eng = engine();
    eng.set_max_tile(SMALL_TILE);
    let mut rec = pattern_record(&eng, "turn-classes");
    push(&eng, &mut rec, "bitmvk.vignette", |p| {
        p.set("amount", -30.0f32)
    });
    let full = || Render::final_render(RenderRequest::full(RenderScale::SOURCE));
    let (alone, _) = eng.render(&rec, &full(), Encoded).unwrap();
    let (started, interactive_ran, background_saw_it) = (
        AtomicBool::new(false),
        AtomicBool::new(false),
        AtomicBool::new(false),
    );
    let wait_for_an_interactive_render = || {
        if !started.swap(true, Ordering::SeqCst) {
            let since = std::time::Instant::now();
            while eng.interactive_renders_waiting() == 0 {
                assert!(
                    since.elapsed() < WAIT_LIMIT,
                    "the interactive render never asked for the turn"
                );
                std::thread::yield_now();
            }
        }
        if interactive_ran.load(Ordering::SeqCst) {
            background_saw_it.store(true, Ordering::SeqCst);
        }
        false
    };
    let note_interactive_ran = || {
        interactive_ran.store(true, Ordering::SeqCst);
        false
    };
    let (background, stats) = std::thread::scope(|scope| {
        let background = scope.spawn(|| {
            eng.render(
                &rec,
                &full().cancel_when(&wait_for_an_interactive_render),
                Encoded,
            )
            .unwrap()
        });
        while !started.load(Ordering::SeqCst) {
            std::thread::yield_now();
        }
        eng.render(
            &rec,
            &Render::preview(
                RenderRequest::full(RenderScale::SOURCE),
                &note_interactive_ran,
            ),
            Encoded,
        )
        .unwrap();
        background.join().unwrap()
    });
    assert!(stats.tiles > 4, "the background render is tiled: {stats:?}");
    assert!(
        background_saw_it.load(Ordering::SeqCst),
        "the interactive render finished while the background one still had tiles to do"
    );
    assert_eq!(
        background.data, alone.data,
        "giving the turn away between tiles leaves the result unchanged"
    );
}

#[test]
fn a_raw_pass_reaching_along_y_only_tiles_like_the_whole_frame() {
    const REACH_Y_PX: i32 = 12;
    let dir = std::env::temp_dir().join(format!("prism-demosaic-y-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    std::fs::write(
        dir.join("tool.toml"),
        prism_core::package::in_this_package_format(&format!(
            r#"
id = "user.demosaic.column_mean"
version = 1
name = "Column mean"
icon = "icon.svg"
input = "mosaic"
output = "image"
placement = "early"

[kind]
type = "demosaic"
patterns = [[2, 2]]
output = "out"

[[kind.passes]]
name = "main"
wgsl = "main.wgsl"
raw = "every_texel"
reach = {{ render_px = {REACH_Y_PX}, along = "y" }}
writes = {{ name = "out", format = "rgba32f" }}
"#
        )),
    )
    .unwrap();
    std::fs::write(dir.join("icon.svg"), "<svg/>").unwrap();
    std::fs::write(
        dir.join("main.wgsl"),
        format!(
            r#"
@compute @workgroup_size(8, 8)
fn main(@builtin(global_invocation_id) id: vec3u) {{
    let dims = textureDimensions(core_out);
    if (id.x >= dims.x || id.y >= dims.y) {{ return; }}
    let p = vec2i(id.xy);
    var sum = 0.0;
    for (var dy = -{REACH_Y_PX}; dy <= {REACH_Y_PX}; dy++) {{
        sum += core_load(core_input, p + vec2i(0, dy)).r;
    }}
    let v = sum / f32(2 * {REACH_Y_PX} + 1);
    textureStore(core_out, p, vec4f(v, v, v, 1.0));
}}
"#
        ),
    )
    .unwrap();
    let build = |eng: &Engine| {
        let mut rec = mosaiced(eng, "raw-reach-y", Cfa::bayer("BGGR"));
        eng.set_demosaic(&mut rec, &ToolId::new("user.demosaic.column_mean"))
            .unwrap();
        rec
    };
    let render_tiled = |max_tile: Option<u32>| {
        let mut reg = registry();
        reg.load_dir(&dir).unwrap();
        let eng = prism_core::engine::KeyedEngine::new(gpu(), reg).engine;
        eng.set_proxy_enabled(false);
        if let Some(t) = max_tile {
            eng.set_max_tile(t);
        }
        let rec = build(&eng);
        eng.render(
            &rec,
            &Render::preview(
                RenderRequest::full(RenderScale::SOURCE),
                prism_core::render::NEVER_STALE,
            ),
            Encoded,
        )
        .unwrap_or_else(|e| panic!("{e}"))
    };
    let (whole, _) = render_tiled(None);
    let (tiled, stats) = render_tiled(Some(96));
    assert!(stats.tiles > 1);
    assert_same(&whole, &tiled, "a demosaic reaching along y");
}

const FINE_SOURCE: Size = Size { w: 1024, h: 768 };
const SOURCE_PX_PER_PROBE_PX: u32 = 8;
const TILE_A_PROBE_FITS_BUT_ITS_SOURCE_DOES_NOT: u32 = 256;

fn fine_mosaic(eng: &Engine, name: &str) -> Photo {
    let data = (0..FINE_SOURCE.h)
        .flat_map(|y| (0..FINE_SOURCE.w).map(move |x| (x, y)))
        .map(|(x, y)| {
            let at = (x * TW / FINE_SOURCE.w, y * TH / FINE_SOURCE.h);
            texture(at.0, at.1)[Cfa::bayer("RGGB").color_at(x, y) as usize]
        })
        .collect();
    add_photo(
        eng,
        mosaic_texels_source(name, FINE_SOURCE, Cfa::bayer("RGGB"), data),
    )
}

fn dehazed_after(eng: &Engine, name: &str, tool: &str, set: impl FnOnce(&mut Params)) -> Photo {
    let mut rec = fine_mosaic(eng, name);
    push(eng, &mut rec, tool, set);
    push(eng, &mut rec, "bitmvk.presence", |p| {
        set_field(p, "presence", "dehaze", 40.0f32)
    });
    rec
}

type BuildPhoto<'a> = &'a dyn Fn(&Engine) -> Photo;

fn untiled_and_tiled(
    max_tile: u32,
    build: impl Fn(&Engine) -> Photo,
    render: Render,
) -> [(Pixels, RenderStats); 2] {
    [None, Some(max_tile)].map(|limit| {
        let eng = engine();
        if let Some(px) = limit {
            eng.set_max_tile(px);
        }
        eng.render(&build(&eng), &render, Encoded)
            .unwrap_or_else(|e| panic!("max tile {limit:?}: {e}"))
    })
}

#[test]
fn a_probe_below_a_tool_with_a_halo_is_not_limited_by_the_source_it_does_not_read() {
    let sharpened = |eng: &Engine| {
        dehazed_after(eng, "probe-sharpen", "bitmvk.sharpen", |p| {
            p.set("amount", 100.0f32);
            p.set("radius", 3.0f32);
        })
    };
    let rotated = |eng: &Engine| {
        dehazed_after(eng, "probe-rotate", "bitmvk.geometry", |p| {
            set_field(p, "geometry", "rotate", 3.0f32)
        })
    };
    let builds: [(&str, BuildPhoto); 2] = [("sharpen", &sharpened), ("rotate", &rotated)];
    let scale = RenderScale::new(1.0 / SOURCE_PX_PER_PROBE_PX as f32);
    let fit = Render::preview(RenderRequest::full(scale), prism_core::render::NEVER_STALE);
    for (name, build) in builds {
        let [(whole, _), (limited, _)] =
            untiled_and_tiled(TILE_A_PROBE_FITS_BUT_ITS_SOURCE_DOES_NOT, build, fit);
        assert_same(&whole, &limited, name);
    }
}

#[test]
fn a_small_export_of_a_large_source_reads_it_in_parts_and_equals_the_untiled_one() {
    let build = |eng: &Engine| {
        dehazed_after(eng, "small-export", "bitmvk.sharpen", |p| {
            p.set("amount", 100.0f32);
            p.set("radius", 3.0f32);
        })
    };
    let scale = RenderScale::new(1.0 / SOURCE_PX_PER_PROBE_PX as f32);
    let [(whole, _), (limited, stats)] = untiled_and_tiled(
        TILE_A_PROBE_FITS_BUT_ITS_SOURCE_DOES_NOT,
        build,
        Render::export(RenderRequest::full(scale)),
    );
    assert_eq!(
        stats.tiles, 1,
        "the output fits one tile, only its source does not"
    );
    assert_same(&whole, &limited, "small export");
}

#[test]
fn a_mosaic_white_balanced_while_uploading_equals_one_white_balanced_after_a_raw_tool() {
    for cfa in [Cfa::bayer("RGGB"), x_trans()] {
        let eng = engine_with_mosaic_ceiling();
        eng.set_max_tile(160);
        let sensor = mosaic_texels_source(
            "balanced-upload",
            Size::new(TW, TH),
            cfa.clone(),
            (0..TH)
                .flat_map(|y| (0..TW).map(move |x| (x, y)))
                .map(|(x, y)| texture(x, y)[cfa.color_at(x, y) as usize])
                .collect(),
        );
        let without = add_photo(&eng, with_camera_white_balance(sensor, [2.13, 1.0, 1.57]));
        let mut with = without.rec.clone();
        let changes_nothing = inst(&eng, &mut with, MOSAIC_CEILING, |p| p.set("level", 1.0f32));
        with.edit(eng.registry(), |rec| {
            rec.raw_mut().unwrap().tools.push(changes_nothing)
        });
        for scale in [RenderScale::SOURCE, RenderScale::new(0.3)] {
            let render = Render::final_render(RenderRequest::full(scale));
            let (balanced_while_uploading, uploading) = eng
                .render(&without, &render, prism_core::render::Working)
                .unwrap();
            let (balanced_after_the_tool, after) = eng
                .render(&with, &render, prism_core::render::Working)
                .unwrap();
            assert!(
                after.dispatches > uploading.dispatches,
                "the raw tool and the white balance after it ran: {after:?} vs {uploading:?}"
            );
            assert!(
                balanced_while_uploading.data == balanced_after_the_tool.data,
                "{cfa:?} at {scale:?}"
            );
        }
    }
}
