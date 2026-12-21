use prism_core::RenderScale;
use prism_core::edit::{EditRecord, InstanceId, SourceId, StackEntry};
use prism_core::io::{Cfa, Mosaic, SourceImage, SourcePixels};
use prism_core::render::{Encoded, Render};
use prism_core::tool::Caller;
use prism_core::{
    DeviceLimits, Engine, GpuContext, ParamPath, ParamValue, Primaries, Registry, RenderRequest,
};
use std::time::Instant;

const PREVIEW_LONG_EDGE: f32 = 1600.0;
const INTERACTIVE_LONG_EDGE: f32 = PREVIEW_LONG_EDGE / 2.0;

fn env_u32(k: &str, d: u32) -> u32 {
    std::env::var(k)
        .ok()
        .and_then(|v| v.parse().ok())
        .unwrap_or(d)
}

fn add_tool(eng: &Engine, rec: &mut EditRecord, id: &str) -> InstanceId {
    let def = eng
        .registry()
        .tool(&prism_core::ToolId::new(id))
        .unwrap_or_else(|| panic!("no tool {id}"))
        .clone();
    let inst = rec.instance(&def);
    let id = inst.id();
    rec.edit(eng.registry(), |rec| {
        rec.push(prism_core::Place::Stack, StackEntry::Tool(inst))
    });
    id
}

fn set(eng: &Engine, rec: &mut EditRecord, id: InstanceId, path: &str, v: ParamValue) -> f64 {
    let t = Instant::now();
    eng.set_param(Caller::Plan, rec, id, &ParamPath::parse(path).unwrap(), v)
        .unwrap_or_else(|e| panic!("set {path}: {e}"));
    t.elapsed().as_secs_f64() * 1000.0
}

fn preview(eng: &Engine, rec: &EditRecord, long_edge: f32) -> (f64, f64, Stats) {
    let t = Instant::now();
    let frame = eng
        .render_size(Caller::Plan, rec, RenderRequest::full(RenderScale::SOURCE))
        .unwrap();
    let proxy_scale = (PREVIEW_LONG_EDGE / frame.long_edge().max(1) as f32).min(1.0);
    let scale = (long_edge / frame.long_edge().max(1) as f32).min(1.0);
    let (px, stats) = eng
        .render(
            rec,
            &Render::preview(
                RenderRequest::full(RenderScale::new(scale))
                    .develop_at(RenderScale::new(proxy_scale)),
                prism_core::render::NEVER_STALE,
            ),
            Encoded,
        )
        .unwrap();
    std::hint::black_box(px.data.len());
    (
        t.elapsed().as_secs_f64() * 1000.0,
        stats.base_micros as f64 / 1000.0,
        Stats {
            dispatches: stats.dispatches,
            resamples: stats.resamples,
            tiles: stats.tiles,
            cache_hits: stats.cache_hits,
            pixel_units: stats.pixel_units,
        },
    )
}

#[derive(Clone, Copy, Debug)]
struct Stats {
    dispatches: u32,
    resamples: u32,
    tiles: u32,
    cache_hits: u32,
    pixel_units: u32,
}

fn median(mut v: Vec<f64>) -> f64 {
    v.sort_by(|a, b| a.partial_cmp(b).unwrap());
    v[v.len() / 2]
}

fn main() {
    let w = env_u32("BENCH_W", 8192);
    let h = env_u32("BENCH_H", 6144);
    let n = env_u32("BENCH_N", 12) as usize;

    let gpu = GpuContext::headless().expect("a GPU adapter");
    let mut reg = Registry::new(DeviceLimits::MOBILE);
    reg.install(&prism_tools::Builtins).unwrap();
    let eng = prism_core::engine::KeyedEngine::new(gpu, reg).engine;
    eng.set_cache_budget(prism_core::engine::PHONE_CACHE_TOTAL);
    eng.set_max_tile(2048);

    let data: Vec<f32> = (0..h as usize)
        .flat_map(|y| {
            (0..w as usize).map(move |x| {
                let v = (x as f32 / w as f32 * 0.6 + y as f32 / h as f32 * 0.3).min(1.0);
                0.02 + v * 0.9
            })
        })
        .collect();
    let img = SourceImage::new(
        SourceId(format!("bench-geom-{w}x{h}")),
        prism_core::util::hash_bytes(format!("geom{w}x{h}").as_bytes()),
        prism_core::Size::new(w, h),
        Primaries::REC709,
        SourcePixels::Mosaic(Mosaic {
            cfa: Cfa::bayer("RGGB"),
            data,
            wb: [1.0, 1.0, 1.0],
            cam_to_xyz: Primaries::REC709.to_xyz(),
            noise: prism_core::NoiseModel::of_a_typical_sensor_at_base_iso(),
        }),
    );
    let (_source, mut rec) = eng.add_source(img).unwrap();

    let tone = add_tool(&eng, &mut rec, "bitmvk.tone");
    let presence = add_tool(&eng, &mut rec, "bitmvk.presence");
    for (id, path, v) in [
        (tone, "tone.exposure", 0.35f32),
        (tone, "tone.contrast", 22.0),
        (presence, "presence.texture", 30.0),
        (presence, "presence.vibrance", 20.0),
    ] {
        set(&eng, &mut rec, id, path, ParamValue::Float(v));
    }
    let curve = add_tool(&eng, &mut rec, "bitmvk.tone_curve");
    let master = prism_core::params::Curve {
        points: vec![
            prism_core::Pt::new(0.0, 0.0),
            prism_core::Pt::new(0.5, 0.55),
            prism_core::Pt::new(1.0, 1.0),
        ],
    };
    set(&eng, &mut rec, curve, "master", ParamValue::Curve(master));
    let geom = add_tool(&eng, &mut rec, "bitmvk.geometry");

    let long = w.max(h) as f32;
    let frame = [w as f32 / long, h as f32 / long];
    let keep = 0.7f32;
    let [x0, y0] = frame.map(|v| v * (1.0 - keep) / 2.0);
    let [x1, y1] = frame.map(|v| v * (1.0 + keep) / 2.0);
    set(
        &eng,
        &mut rec,
        geom,
        "crop.rect",
        ParamValue::Rect(prism_core::Rect::new(
            prism_core::Pt::new(x0, y0),
            prism_core::Pt::new(x1, y1),
        )),
    );

    let t = Instant::now();
    let _ = preview(&eng, &rec, PREVIEW_LONG_EDGE);
    eprintln!(
        "first final (develops the proxy): {:.0} ms",
        t.elapsed().as_secs_f64() * 1000.0
    );
    let d = eng.debug_stats();
    eprintln!(
        "proxy: {} builds, {:.1} MB, cache {:.1} MB",
        d.proxy_builds,
        d.proxy_bytes as f64 / (1 << 20) as f64,
        d.cache_bytes as f64 / (1 << 20) as f64
    );

    let mut ctx_ms = Vec::new();
    for _ in 0..n {
        let t = Instant::now();
        let _ = eng.tool_ctx(Caller::Plan, &rec, geom).unwrap();
        ctx_ms.push(t.elapsed().as_secs_f64() * 1000.0);
    }
    eprintln!(
        "tool_ctx (plan per set_param): median {:.2} ms",
        median(ctx_ms)
    );

    struct Drag {
        label: &'static str,
        on_change: Vec<f64>,
        render: Vec<f64>,
        base: Vec<f64>,
        total: Vec<f64>,
    }
    let mut runs: Vec<Drag> = Vec::new();

    let cases: [(&str, &str, f32, f32, bool, bool); 9] = [
        ("straighten fit", "crop.straighten", 0.0, 12.0, false, true),
        (
            "straighten fit, unconstrained",
            "crop.straighten",
            0.0,
            12.0,
            false,
            false,
        ),
        (
            "perspective fit",
            "geometry.vertical",
            0.0,
            40.0,
            false,
            true,
        ),
        ("scale fit", "geometry.scale", 110.0, 160.0, false, true),
        (
            "straighten crop view",
            "crop.straighten",
            0.0,
            12.0,
            true,
            true,
        ),
        (
            "perspective crop view",
            "geometry.vertical",
            0.0,
            40.0,
            true,
            true,
        ),
        (
            "scale crop view",
            "geometry.scale",
            110.0,
            160.0,
            true,
            true,
        ),
        (
            "straighten fit after crop view",
            "crop.straighten",
            12.0,
            0.0,
            false,
            true,
        ),
        (
            "perspective fit after crop view",
            "geometry.vertical",
            40.0,
            0.0,
            false,
            true,
        ),
    ];

    for (label, path, from, to, crop_view, constrain) in cases {
        set(&eng, &mut rec, geom, path, ParamValue::Float(from));
        set(
            &eng,
            &mut rec,
            geom,
            "geometry.constrain",
            ParamValue::Bool(constrain),
        );
        if constrain {
            set(&eng, &mut rec, geom, path, ParamValue::Float(from));
        }
        let view = |rec: &EditRecord| -> EditRecord {
            let mut r = rec.clone();
            let def = eng.registry().tool(rec.find(geom).unwrap().tool()).unwrap();
            if crop_view
                && let prism_core::tool::HookOutcome::Value(p) =
                    def.uncropped(Caller::Plan, rec.find(geom).unwrap().params())
            {
                r.edit(eng.registry(), |r| {
                    *r.find_mut(geom)
                        .unwrap()
                        .params_checked_on_drop(eng.registry()) = p
                });
            }
            r
        };
        let mut on_change = Vec::new();
        let mut render = Vec::new();
        let mut base = Vec::new();
        let mut total = Vec::new();
        let mut last = Stats {
            dispatches: 0,
            resamples: 0,
            tiles: 0,
            cache_hits: 0,
            pixel_units: 0,
        };
        for i in 0..n {
            let v = from + (to - from) * (i as f32 / (n.max(2) - 1) as f32);
            let t = Instant::now();
            on_change.push(set(&eng, &mut rec, geom, path, ParamValue::Float(v)));
            let prep = t.elapsed().as_secs_f64() * 1000.0;
            let r = view(&rec);
            let (r_ms, b_ms, s) = preview(&eng, &r, INTERACTIVE_LONG_EDGE);
            render.push(r_ms);
            base.push(b_ms);
            total.push(prep + r_ms);
            last = s;
        }
        eprintln!(
            "  {label}: last {} dispatches, {} resamples, {} tiles, {} cache hits, {} pixel units",
            last.dispatches, last.resamples, last.tiles, last.cache_hits, last.pixel_units
        );
        runs.push(Drag {
            label,
            on_change,
            render,
            base,
            total,
        });
    }

    println!(
        "\n=== Geometry drags on {w}×{h} mosaic raw, app interactive scale (median of {n}) ==="
    );
    println!(
        "{:<24} {:>10} {:>10} {:>10} {:>10}",
        "drag", "on_change", "render", "base", "total"
    );
    for d in &runs {
        println!(
            "{:<24} {:>9.2}  {:>9.2}  {:>9.2}  {:>9.2}",
            d.label,
            median(d.on_change.clone()),
            median(d.render.clone()),
            median(d.base.clone()),
            median(d.total.clone())
        );
    }

    let (final_ms, _, _) = preview(&eng, &rec, PREVIEW_LONG_EDGE);
    println!("\nfinal 1600 px release frame: {final_ms:.1} ms");
    let d = eng.debug_stats();
    println!("proxy builds: {} (each is a full develop)", d.proxy_builds);
}
