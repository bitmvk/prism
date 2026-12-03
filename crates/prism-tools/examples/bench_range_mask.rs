//! Range-mask analysis cost on a large photo: the first preview develops the fixed
//! 2048 px analysis input and evaluates each layer once; later previews reuse both, and a
//! full-resolution mask export guided-upsamples the cached analysis.
//!
//! Env knobs:
//!   BENCH_W, BENCH_H      source size (default 8192×6144 ≈ 50 MP)
//!   BENCH_LONG            preview long edge in px (default 1600)
//!   BENCH_TILE            max tile px (default 2048)
//!   BENCH_CACHE_MB        result-cache budget (default 64)
//!   BENCH_UPLOAD_MB       source-upload budget (default 48)
//!   BENCH_EXPORT          1 = also time a full-resolution mask export (default 1)
//!   BENCH_RGB             1 = RGB source instead of a raw mosaic (default 0)
//!   BENCH_ZOOM_LONG       zoomed-in preview long edge, above the 2048 analysis (default 2200)
//!   BENCH_BELOW_N         edit-below slider ticks (default 10)

use prism_core::edit::{EditRecord, InstanceId, Mask, MaskLayer, SourceId, StackEntry};
use prism_core::io::{Cfa, Mosaic, SourceImage, SourcePixels};
use prism_core::params::RangeVal;
use prism_core::{
    Combine, DeviceLimits, Engine, GpuContext, Primaries, Registry, RenderRequest, Size, ToolId,
};
use std::time::Instant;

fn env_u32(k: &str, d: u32) -> u32 {
    std::env::var(k)
        .ok()
        .and_then(|v| v.parse().ok())
        .unwrap_or(d)
}
fn env_u64(k: &str, d: u64) -> u64 {
    std::env::var(k)
        .ok()
        .and_then(|v| v.parse().ok())
        .unwrap_or(d)
}
fn env_bool(k: &str, d: bool) -> bool {
    std::env::var(k).ok().map(|v| v == "1").unwrap_or(d)
}

fn registry() -> Registry {
    let mut reg = Registry::new(DeviceLimits::MOBILE);
    reg.install(&prism_tools::Builtins).unwrap();
    reg
}

fn new_tool(eng: &Engine, rec: &mut EditRecord, id: &str) -> prism_core::edit::Instance {
    let def = eng
        .registry()
        .tool(&ToolId::new(id))
        .unwrap_or_else(|| panic!("no tool {id}"))
        .clone();
    rec.instance(&def)
}

fn add_tool(eng: &Engine, rec: &mut EditRecord, id: &str) -> InstanceId {
    let inst = new_tool(eng, rec, id);
    let id = inst.id;
    rec.stack.push(StackEntry::Tool(inst));
    id
}

fn set_exposure(rec: &mut EditRecord, id: InstanceId, v: f32) {
    set_exposure_params(&mut rec.find_mut(id).unwrap().params, v);
}

fn set_exposure_params(p: &mut prism_core::Params, v: f32) {
    let Some(prism_core::ParamValue::Struct(tone)) = p.0.get_mut("tone") else {
        panic!("basic has no tone group");
    };
    tone.insert("exposure".into(), prism_core::ParamValue::Float(v));
}

fn below_drag(
    eng: &Engine,
    rec: &mut EditRecord,
    below: InstanceId,
    req: RenderRequest,
    n: u32,
) -> f64 {
    let mut total = 0.0;
    for i in 0..n {
        let v = 0.2 + i as f32 * 0.03;
        set_exposure(rec, below, v);
        let t = Instant::now();
        eng.render_pixels(rec, req).unwrap();
        total += t.elapsed().as_secs_f64() * 1000.0;
    }
    total / n as f64
}

fn timed<T>(label: &str, f: impl FnOnce() -> T) -> T {
    let t = Instant::now();
    let r = f();
    eprintln!("{label}: {:.1} ms", t.elapsed().as_secs_f64() * 1000.0);
    r
}

fn main() {
    let w = env_u32("BENCH_W", 8192);
    let h = env_u32("BENCH_H", 6144);
    let long = env_u32("BENCH_LONG", 1600) as f32;
    let tile = env_u32("BENCH_TILE", 2048);
    let cache_mb = env_u64("BENCH_CACHE_MB", 64);
    let upload_mb = env_u64("BENCH_UPLOAD_MB", 48);
    let export = env_bool("BENCH_EXPORT", true);
    let rgb = env_bool("BENCH_RGB", false);
    let zoom_long = env_u32("BENCH_ZOOM_LONG", 2200) as f32;
    let below_n = env_u32("BENCH_BELOW_N", 10).max(1);

    let gpu = GpuContext::headless().expect("a GPU adapter");
    let eng = Engine::new(gpu, registry());
    eng.set_cache_budget(cache_mb << 20);
    eng.set_upload_budget(upload_mb << 20);
    eng.set_max_tile(tile);

    let data: Vec<[f32; 4]> = if rgb {
        (0..h as usize)
            .flat_map(|y| (0..w as usize).map(move |x| (x, y)))
            .map(|(x, y)| {
                let v = (x as f32 / w as f32 * 0.6 + y as f32 / h as f32 * 0.3).min(1.0);
                [v, v * 0.9, v * 0.8, 1.0]
            })
            .collect()
    } else {
        // A mosaic only carries one channel; the mask sees the developed RGB.
        Vec::new()
    };
    let img = if rgb {
        SourceImage::new(
            SourceId(format!("bench-range-rgb-{w}x{h}")),
            prism_core::util::hash_bytes(format!("rgb{w}x{h}").as_bytes()),
            Size::new(w, h),
            Primaries::REC709,
            SourcePixels::Rgb(data),
        )
    } else {
        let data: Vec<f32> = (0..h as usize)
            .flat_map(|y| (0..w as usize).map(move |x| (x, y)))
            .map(|(x, y)| {
                0.02 + (x as f32 / w as f32 * 0.6 + y as f32 / h as f32 * 0.3).min(1.0) * 0.9
            })
            .collect();
        SourceImage::new(
            SourceId(format!("bench-range-raw-{w}x{h}")),
            prism_core::util::hash_bytes(format!("raw{w}x{h}").as_bytes()),
            Size::new(w, h),
            Primaries::REC709,
            SourcePixels::Mosaic(Mosaic {
                cfa: Cfa::bayer("RGGB"),
                data,
                wb: [1.0, 1.0, 1.0],
                cam_to_xyz: Primaries::REC709.to_xyz(),
            }),
        )
    };
    let mut rec = eng.add_source(img).unwrap();
    eprintln!(
        "source {w}×{h} ({:.1} MP, {}), preview long edge {long:.0}, tile {tile}",
        (w as u64 * h as u64) as f64 / 1e6,
        if rgb { "rgb" } else { "raw mosaic" }
    );

    let below = add_tool(&eng, &mut rec, "builtin.basic");
    set_exposure(&mut rec, below, 0.2);

    let def = eng
        .registry()
        .tool(&ToolId::new("builtin.mask.luminance"))
        .unwrap()
        .clone();
    let mut source = rec.instance(&def);
    source.params.set(
        "range",
        RangeVal {
            lo: 0.25,
            hi: 0.75,
            feather: 0.05,
        },
    );
    let source_id = source.id;
    let mut inside = new_tool(&eng, &mut rec, "builtin.basic");
    set_exposure_params(&mut inside.params, 1.0);
    let mut ms = rec.mask_stack(
        "range",
        Mask {
            layers: vec![MaskLayer {
                source,
                combine: Combine::Add,
                density: 1.0,
                invert: false,
            }],
            modifiers: vec![],
            invert: false,
        },
    );
    ms.entries.push(StackEntry::Tool(inside));
    let ms_id = ms.id;
    rec.stack.push(StackEntry::Masked(ms));

    let above = add_tool(&eng, &mut rec, "builtin.basic");
    set_exposure(&mut rec, above, 0.3);

    let full = eng.render_size(&rec, RenderRequest::full(1.0)).unwrap();
    let scale = (long / full.long_edge().max(1) as f32).min(1.0);
    let analysis = (2048.0f32 / full.long_edge().max(1) as f32).min(1.0);
    let preview = RenderRequest::full(scale).develop_at(scale);
    eprintln!(
        "full {w}×{h}, preview {}×{}, analysis {}×{}",
        (w as f32 * scale) as u32,
        (h as f32 * scale) as u32,
        (w as f32 * analysis) as u32,
        (h as f32 * analysis) as u32
    );

    let stats = |what: &str| {
        let d = eng.debug_stats();
        eprintln!(
            "  {what}: range_inputs {} range_masks {} range_guided {} proxy_builds {}",
            d.range_inputs, d.range_masks, d.range_guided, d.proxy_builds
        );
    };

    timed("cold preview (develop + analysis + mask)", || {
        eng.render_pixels(&rec, preview).unwrap()
    });
    stats("after cold");
    timed("unchanged preview", || {
        eng.render_pixels(&rec, preview).unwrap()
    });
    stats("after unchanged");

    set_exposure(&mut rec, above, 0.8);
    timed("tool above changed", || {
        eng.render_pixels(&rec, preview).unwrap()
    });
    stats("after above");

    rec.find_mut(source_id).unwrap().params.set(
        "range",
        RangeVal {
            lo: 0.2,
            hi: 0.7,
            feather: 0.05,
        },
    );
    timed("range params changed", || {
        eng.render_pixels(&rec, preview).unwrap()
    });
    stats("after range");

    set_exposure(&mut rec, below, 0.6);
    timed("tool below changed (analysis rebuilt)", || {
        eng.render_pixels(&rec, preview).unwrap()
    });
    stats("after below");

    // Zoomed-in preview: render scale is above the analysis grid, so this is the guided
    // path (the normal 1600 preview samples the analysis mask directly).
    let zoom_scale = (zoom_long / full.long_edge().max(1) as f32).min(1.0);
    let zoom = RenderRequest::full(zoom_scale).develop_at(zoom_scale);
    timed("zoomed preview, cold (develop + guided)", || {
        eng.render_pixels(&rec, zoom).unwrap()
    });
    stats("after zoom cold");
    timed("zoomed preview, unchanged", || {
        eng.render_pixels(&rec, zoom).unwrap()
    });
    rec.find_mut(source_id).unwrap().params.set(
        "range",
        RangeVal {
            lo: 0.25,
            hi: 0.72,
            feather: 0.05,
        },
    );
    timed("zoomed preview, range params changed", || {
        eng.render_pixels(&rec, zoom).unwrap()
    });
    stats("after zoom range");

    // Edit-below drag: each tick reruns the prefix over the cached analysis base (compare
    // against the parent commit for the old redevelop-per-tick cost).
    let drag = below_drag(&eng, &mut rec, below, preview, below_n);
    eprintln!("edit-below drag ({below_n} ticks): {drag:.1} ms/tick");
    stats("after below drags");

    if export {
        timed("full-res mask export (cold tiles)", || {
            eng.render_mask(&rec, ms_id, RenderRequest::full(1.0))
                .unwrap()
        });
        stats("after export");
        timed("full-res mask export (cached)", || {
            eng.render_mask(&rec, ms_id, RenderRequest::full(1.0))
                .unwrap()
        });
        stats("after second export");

        // Same stack and full-resolution develop with a vector mask instead: isolates
        // the guided-filter passes (the analysis itself is cached).
        let mut plain = rec.clone();
        let def = eng
            .registry()
            .tool(&ToolId::new("builtin.mask.radial"))
            .unwrap()
            .clone();
        let radial = plain.instance(&def);
        plain.find_mask_stack_mut(ms_id).unwrap().mask.layers = vec![MaskLayer {
            source: radial,
            combine: Combine::Add,
            density: 1.0,
            invert: false,
        }];
        eng.clear_caches();
        eng.clear_uploads();
        timed("full-res mask export, radial baseline (cold)", || {
            eng.render_mask(&plain, ms_id, RenderRequest::full(1.0))
                .unwrap()
        });
        stats("after baseline");
    }
}
