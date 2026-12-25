use prism_core::edit::{EditRecord, SourceId, StackEntry};
use prism_core::export::{
    ExportDepth, ExportEncoder, ExportFormat, ExportImage, ExportPixels, ExportSize, ExportSpace,
    encode,
};
use prism_core::io::{MemorySource, SourceImage};
use prism_core::render::{Encoded, NEVER_STALE, Render};
use prism_core::{DeviceLimits, Engine, GpuContext, Registry, RenderRequest, RenderScale, Size};
use std::sync::Arc;
use std::time::Instant;

const FIT_LONG_EDGE: f32 = 1600.0;
const STACK: [&str; 8] = [
    "white_balance",
    "tone",
    "presence",
    "hsl",
    "color_grading",
    "tone_curve",
    "noise_reduction",
    "sharpen",
];

fn env_u32(key: &str, default: u32) -> u32 {
    std::env::var(key)
        .ok()
        .and_then(|v| v.parse().ok())
        .unwrap_or(default)
}

fn status_mb(field: &str) -> f64 {
    let status = std::fs::read_to_string("/proc/self/status").unwrap_or_default();
    status
        .lines()
        .find_map(|l| l.strip_prefix(field))
        .and_then(|v| v.split_whitespace().next()?.parse::<f64>().ok())
        .map_or(0.0, |kb| kb / 1024.0)
}

fn restart_peak_memory() {
    let _ = std::fs::write("/proc/self/clear_refs", "5");
}

fn timed<T>(step: &str, run: impl FnOnce() -> T) -> T {
    restart_peak_memory();
    let before = status_mb("VmRSS:");
    let start = Instant::now();
    let out = run();
    println!(
        "{step:<34} {:>9.1} ms  peak +{:>6.0} MB",
        start.elapsed().as_secs_f64() * 1000.0,
        status_mb("VmHWM:") - before
    );
    out
}

fn photo_like_rgb(size: Size) -> Vec<u8> {
    let (w, h) = (size.w as usize, size.h as usize);
    let mut noise = 0x9E37_79B9_7F4A_7C15u64;
    let mut out = Vec::with_capacity(w * h * 3);
    for y in 0..h {
        for x in 0..w {
            noise ^= noise << 13;
            noise ^= noise >> 7;
            noise ^= noise << 17;
            let (u, v) = (x as f32 / w as f32, y as f32 / h as f32);
            let shape = 0.5
                + 0.25 * (u * 41.0 + (v * 9.0).sin() * 3.0).sin()
                + 0.15 * (v * 173.0 + u * 37.0).sin();
            let edge = if ((x / 97) ^ (y / 61)) & 7 == 0 {
                0.18
            } else {
                0.0
            };
            for (c, tint) in [0.95, 0.85, 0.7].into_iter().enumerate() {
                let grain = ((noise >> (c * 8)) & 0xFF) as f32 / 255.0 * 0.03;
                out.push((((shape + edge) * tint + grain).clamp(0.0, 1.0) * 255.0) as u8);
            }
        }
    }
    out
}

fn add_tool(eng: &Engine, rec: &mut EditRecord, name: &str) -> prism_core::edit::InstanceId {
    let id = prism_core::ToolId::new(&format!("bitmvk.{name}"));
    let def = eng.registry().tool(&id).expect("a built-in tool").clone();
    let inst = rec.instance(&def);
    let id = inst.id();
    rec.edit(eng.registry(), |rec| {
        rec.push(prism_core::Place::Stack, StackEntry::Tool(inst))
    });
    id
}

fn set(
    eng: &Engine,
    rec: &mut EditRecord,
    id: prism_core::edit::InstanceId,
    group: &str,
    key: &str,
    v: f32,
) {
    rec.edit(eng.registry(), |rec| {
        let inst = rec.find_mut(id).expect("the tool just added");
        let mut params = inst.params_checked_on_drop(eng.registry());
        if group.is_empty() {
            params.set(key, v);
            return;
        }
        let Some(prism_core::ParamValue::Struct(fields)) = params.value_mut(group) else {
            panic!("missing struct param `{group}`");
        };
        fields.insert(key.into(), prism_core::ParamValue::Float(v));
    });
}

fn fit(eng: &Engine, rec: &EditRecord, size: Size) {
    let scale = RenderScale::new((FIT_LONG_EDGE / size.long_edge() as f32).min(1.0));
    let render = Render::preview(RenderRequest::full(scale), NEVER_STALE);
    std::hint::black_box(eng.render(rec, &render, Encoded).expect("a render"));
}

fn portrait_exif() -> Vec<u8> {
    let mut tiff = b"II*\0\x08\0\0\0\x01\0".to_vec();
    tiff.extend([0x12, 0x01, 3, 0, 1, 0, 0, 0, 6, 0, 0, 0]);
    tiff.extend([0; 4]);
    tiff
}

fn open_a_photo_from_disk(eng: &Engine, path: &str) {
    let bytes = Arc::new(std::fs::read(path).expect("BENCH_PHOTO is readable"));
    println!("{path}: {:.1} MB", bytes.len() as f64 / 1e6);
    let src = MemorySource {
        id: SourceId(path.into()),
        bytes,
    };
    timed("photo: embedded preview", || {
        prism_core::raw::embedded_preview_at_least(src.bytes.clone(), FIT_LONG_EDGE as u32)
            .expect("a preview or none")
    });
    let decoded = timed("photo: full decode", || {
        SourceImage::decode(&src).expect("decode")
    });
    let size = decoded.size;
    println!("{:>34} {}x{}", "", size.w, size.h);
    let (_source, rec) = timed("photo: add source", || {
        eng.add_source(decoded).expect("source")
    });
    timed("photo: first fit", || fit(eng, &rec, size));
    println!("{:>34} {:?}", "", eng.debug_stats());
}

fn main() {
    if let Ok(path) = std::env::var("BENCH_PHOTO") {
        let mut registry = Registry::new(DeviceLimits::MOBILE);
        registry.install(&prism_tools::Builtins).expect("tools");
        let gpu = GpuContext::headless().expect("a GPU");
        let eng = prism_core::engine::KeyedEngine::new(gpu, registry).engine;
        let side_from = |key: &str| std::env::var(key).ok().and_then(|v| v.parse().ok());
        if let Some(px) = side_from("BENCH_TILE") {
            eng.set_max_tile(px);
        }
        if let Some(px) = side_from("BENCH_PREFERRED_TILE") {
            eng.set_preferred_tile(px);
        }
        for round in 1..=env_u32("BENCH_ROUNDS", 2) {
            println!("-- open {round}");
            eng.clear_caches();
            open_a_photo_from_disk(&eng, &path);
        }
        return;
    }
    let size = Size::new(env_u32("BENCH_W", 6000), env_u32("BENCH_H", 4000));
    println!("photo {}x{}", size.w, size.h);
    let rgb = photo_like_rgb(size);
    let image = ExportImage {
        size,
        pixels: ExportPixels::Rgb8(rgb),
        space: ExportSpace::Srgb.color_space(),
    };

    let mut registry = Registry::new(DeviceLimits::MOBILE);
    timed("start: load built-in tools", || {
        registry.install(&prism_tools::Builtins).expect("tools")
    });
    let gpu = timed("start: gpu device", || {
        GpuContext::headless().expect("a GPU")
    });
    let eng = timed("start: engine", || {
        prism_core::engine::KeyedEngine::new(gpu, registry).engine
    });

    let formats = [
        ("jpeg", ExportFormat::Jpeg { quality: 92 }),
        ("png8", ExportFormat::Png8),
        ("webp", ExportFormat::WebP { quality: Some(90) }),
        ("tiff8", ExportFormat::Tiff8),
        (
            "jxl",
            ExportFormat::Jxl {
                quality: Some(90),
                sixteen_bit: false,
            },
        ),
        (
            "avif",
            ExportFormat::Avif {
                quality: 80,
                ten_bit: false,
            },
        ),
    ];
    let wanted =
        std::env::var("BENCH_FORMATS").unwrap_or_else(|_| "jpeg,png8,webp,tiff8,jxl".into());
    let mut jpeg = Vec::new();
    for (name, format) in formats {
        if name != "jpeg" && !wanted.split(',').any(|w| w == name) {
            continue;
        }
        let bytes = timed(&format!("encode: {name}"), || {
            encode(&image, format, None).expect("encode")
        });
        println!("{:>34} {:.2} MB", "", bytes.len() as f64 / 1e6);
        if name == "jpeg" {
            jpeg = bytes;
        }
    }
    let portrait = encode(
        &image,
        ExportFormat::Jpeg { quality: 92 },
        Some(&portrait_exif()),
    )
    .expect("encode");
    drop(image);
    let portrait = MemorySource {
        id: SourceId("portrait".into()),
        bytes: Arc::new(portrait),
    };
    drop(timed("open: decode portrait jpeg", || {
        SourceImage::decode(&portrait).expect("decode")
    }));
    let src = MemorySource {
        id: SourceId("journey".into()),
        bytes: Arc::new(jpeg),
    };
    let decoded = timed("open: decode jpeg", || {
        SourceImage::decode(&src).expect("decode")
    });
    let (_source, mut rec) = timed("open: add source", || {
        eng.add_source(decoded).expect("source")
    });
    timed("open: first fit, no tools", || fit(&eng, &rec, size));

    let ids: Vec<_> = STACK.iter().map(|t| add_tool(&eng, &mut rec, t)).collect();
    set(&eng, &mut rec, ids[1], "tone", "contrast", 25.0);
    set(&eng, &mut rec, ids[2], "presence", "clarity", 30.0);
    set(&eng, &mut rec, ids[7], "", "amount", 60.0);
    timed("edit: first fit, 8 tools", || fit(&eng, &rec, size));
    timed("edit: same fit again", || fit(&eng, &rec, size));

    for (label, tool, group, key) in [
        ("drag: exposure (early tool)", 1, "tone", "exposure"),
        ("drag: sharpen (last tool)", 7, "", "amount"),
    ] {
        const MOVES: usize = 30;
        let start = Instant::now();
        for i in 0..MOVES {
            set(
                &eng,
                &mut rec,
                ids[tool],
                group,
                key,
                i as f32 / MOVES as f32,
            );
            fit(&eng, &rec, size);
        }
        println!(
            "{label:<34} {:>9.1} ms/move",
            start.elapsed().as_secs_f64() * 1000.0 / MOVES as f64
        );
    }

    let encoder = ExportEncoder::Format(ExportFormat::Jpeg { quality: 92 });
    assert_eq!(
        encoder.depth(),
        ExportDepth::Eight,
        "a jpeg holds 8-bit samples"
    );
    let out = timed("export: render full size", || {
        eng.export_image(&rec, encoder, ExportSize::Original, None)
            .expect("export")
    });
    println!("{:>34} {}x{}", "", out.size.w, out.size.h);
}
