use prism_core::RenderScale;
use prism_core::edit::{EditRecord, InstanceId, Mask, MaskLayer, SourceId, StackEntry};
use prism_core::io::{Cfa, Mosaic, SourceImage, SourcePixels};
use prism_core::params::RangeVal;
use prism_core::render::{Coverage, Encoded, Render};
use prism_core::tool::Caller;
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
    let id = inst.id();
    rec.edit(eng.registry(), |rec| {
        rec.push(prism_core::Place::Stack, StackEntry::Tool(inst))
    });
    id
}

fn set_exposure(eng: &Engine, rec: &mut EditRecord, id: InstanceId, v: f32) {
    rec.edit(eng.registry(), |rec| {
        set_exposure_params(
            &mut rec
                .find_mut(id)
                .unwrap()
                .params_checked_on_drop(eng.registry()),
            v,
        )
    });
}

fn set_exposure_params(p: &mut prism_core::Params, v: f32) {
    let Some(prism_core::ParamValue::Struct(tone)) = p.value_mut("tone") else {
        panic!("tone has no tone group");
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
        set_exposure(eng, rec, below, v);
        let t = Instant::now();
        eng.render(
            rec,
            &Render::preview(req, prism_core::render::NEVER_STALE),
            Encoded,
        )
        .unwrap();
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
    let cache_mb = env_u64(
        "BENCH_CACHE_MB",
        prism_core::engine::PHONE_CACHE_TOTAL >> 20,
    );
    let export = env_bool("BENCH_EXPORT", true);
    let rgb = env_bool("BENCH_RGB", false);
    let zoom_long = env_u32("BENCH_ZOOM_LONG", 2200) as f32;
    let below_n = env_u32("BENCH_BELOW_N", 10).max(1);

    let gpu = GpuContext::headless().expect("a GPU adapter");
    let eng = prism_core::engine::KeyedEngine::new(gpu, registry()).engine;
    eng.set_cache_budget(cache_mb << 20);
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
                noise: prism_core::NoiseModel::of_a_typical_sensor_at_base_iso(),
            }),
        )
    };
    let (_source, mut rec) = eng.add_source(img).unwrap();
    eprintln!(
        "source {w}×{h} ({:.1} MP, {}), preview long edge {long:.0}, tile {tile}",
        (w as u64 * h as u64) as f64 / 1e6,
        if rgb { "rgb" } else { "raw mosaic" }
    );

    let below = add_tool(&eng, &mut rec, "bitmvk.tone");
    set_exposure(&eng, &mut rec, below, 0.2);

    let def = eng
        .registry()
        .tool(&ToolId::new("bitmvk.mask.luminance"))
        .unwrap()
        .clone();
    let mut source = rec.instance(&def);
    source.params_checked_on_drop(eng.registry()).set(
        "range",
        RangeVal {
            lo: 0.25,
            hi: 0.75,
            feather: 0.05,
        },
    );
    let source_id = source.id();
    let mut inside = new_tool(&eng, &mut rec, "bitmvk.tone");
    set_exposure_params(&mut inside.params_checked_on_drop(eng.registry()), 1.0);
    let ms = rec
        .mask_stack(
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
        )
        .with_entries(vec![StackEntry::Tool(inside)]);

    let ms_id = ms.id();
    rec.edit(eng.registry(), |rec| {
        rec.push(prism_core::Place::Stack, StackEntry::Masked(ms))
    });

    let above = add_tool(&eng, &mut rec, "bitmvk.tone");
    set_exposure(&eng, &mut rec, above, 0.3);

    let full = eng
        .render_size(Caller::Plan, &rec, RenderRequest::full(RenderScale::SOURCE))
        .unwrap();
    let scale = (long / full.long_edge().max(1) as f32).min(1.0);
    let analysis = (2048.0f32 / full.long_edge().max(1) as f32).min(1.0);
    let preview = RenderRequest::full(RenderScale::new(scale)).develop_at(RenderScale::new(scale));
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
            "  {what}: range_inputs {} range_masks {} range_full_resolution_keys {} proxy_builds {}",
            d.range_inputs, d.range_masks, d.range_full_resolution_keys, d.proxy_builds
        );
    };

    timed("cold preview (develop + analysis + mask)", || {
        eng.render(
            &rec,
            &Render::preview(preview, prism_core::render::NEVER_STALE),
            Encoded,
        )
        .unwrap()
    });
    stats("after cold");
    timed("unchanged preview", || {
        eng.render(
            &rec,
            &Render::preview(preview, prism_core::render::NEVER_STALE),
            Encoded,
        )
        .unwrap()
    });
    stats("after unchanged");

    set_exposure(&eng, &mut rec, above, 0.8);
    timed("tool above changed", || {
        eng.render(
            &rec,
            &Render::preview(preview, prism_core::render::NEVER_STALE),
            Encoded,
        )
        .unwrap()
    });
    stats("after above");

    rec.edit(eng.registry(), |rec| {
        rec.find_mut(source_id)
            .unwrap()
            .params_checked_on_drop(eng.registry())
            .set(
                "range",
                RangeVal {
                    lo: 0.2,
                    hi: 0.7,
                    feather: 0.05,
                },
            )
    });
    timed("range params changed", || {
        eng.render(
            &rec,
            &Render::preview(preview, prism_core::render::NEVER_STALE),
            Encoded,
        )
        .unwrap()
    });
    stats("after range");

    set_exposure(&eng, &mut rec, below, 0.6);
    timed("tool below changed (analysis rebuilt)", || {
        eng.render(
            &rec,
            &Render::preview(preview, prism_core::render::NEVER_STALE),
            Encoded,
        )
        .unwrap()
    });
    stats("after below");

    let zoom_scale = (zoom_long / full.long_edge().max(1) as f32).min(1.0);
    let zoom =
        RenderRequest::full(RenderScale::new(zoom_scale)).develop_at(RenderScale::new(zoom_scale));
    timed("zoomed preview, cold (develop + guided)", || {
        eng.render(
            &rec,
            &Render::preview(zoom, prism_core::render::NEVER_STALE),
            Encoded,
        )
        .unwrap()
    });
    stats("after zoom cold");
    timed("zoomed preview, unchanged", || {
        eng.render(
            &rec,
            &Render::preview(zoom, prism_core::render::NEVER_STALE),
            Encoded,
        )
        .unwrap()
    });
    rec.edit(eng.registry(), |rec| {
        rec.find_mut(source_id)
            .unwrap()
            .params_checked_on_drop(eng.registry())
            .set(
                "range",
                RangeVal {
                    lo: 0.25,
                    hi: 0.72,
                    feather: 0.05,
                },
            )
    });
    timed("zoomed preview, range params changed", || {
        eng.render(
            &rec,
            &Render::preview(zoom, prism_core::render::NEVER_STALE),
            Encoded,
        )
        .unwrap()
    });
    stats("after zoom range");

    let drag = below_drag(&eng, &mut rec, below, preview, below_n);
    eprintln!("edit-below drag ({below_n} ticks): {drag:.1} ms/tick");
    stats("after below drags");

    if export {
        timed("full-res mask export (cold tiles)", || {
            eng.render(
                &rec,
                &Render::preview(
                    RenderRequest::full(RenderScale::SOURCE),
                    prism_core::render::NEVER_STALE,
                ),
                Coverage(ms_id),
            )
            .unwrap()
        });
        stats("after export");
        timed("full-res mask export (cached)", || {
            eng.render(
                &rec,
                &Render::preview(
                    RenderRequest::full(RenderScale::SOURCE),
                    prism_core::render::NEVER_STALE,
                ),
                Coverage(ms_id),
            )
            .unwrap()
        });
        stats("after second export");

        let mut plain = rec.clone();
        let def = eng
            .registry()
            .tool(&ToolId::new("bitmvk.mask.radial"))
            .unwrap()
            .clone();
        let radial = plain.instance(&def);
        plain.edit(eng.registry(), |plain| {
            plain.find_mask_stack_mut(ms_id).unwrap().mask.layers = vec![MaskLayer {
                source: radial,
                combine: Combine::Add,
                density: 1.0,
                invert: false,
            }]
        });
        eng.clear_caches();
        timed("full-res mask export, radial baseline (cold)", || {
            eng.render(
                &plain,
                &Render::preview(
                    RenderRequest::full(RenderScale::SOURCE),
                    prism_core::render::NEVER_STALE,
                ),
                Coverage(ms_id),
            )
            .unwrap()
        });
        stats("after baseline");
    }
}
