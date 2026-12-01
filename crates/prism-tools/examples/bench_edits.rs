//! Headless edit/render timing bench for the "preview gets slower with every slider
//! tick" report. Opens a synthetic source at camera-raw scale, builds an edit stack,
//! resets the non-exposure tools, then repeatedly changes exposure and renders the
//! preview scale the Android app uses.
//!
//! Env knobs:
//!   BENCH_W, BENCH_H        source size (default 8192×6144 ≈ 50 MP)
//!   BENCH_N                 exposure ticks (default 300)
//!   BENCH_LONG              preview long edge in px; 0 = render full scale (default 1600)
//!   BENCH_CACHE_MB          result-cache budget (default 64, the Android value)
//!   BENCH_UPLOAD_MB         source-upload budget (default 48, the Android value)
//!   BENCH_TILE              max tile px (default 2048, the Android value)
//!   BENCH_TOOLS             comma list (default exposure,tone,presence,sharpen)
//!   BENCH_RESET             1 = reset non-exposure tools to defaults before the loop
//!   BENCH_RGB               1 = RGB source instead of a raw mosaic
//!   BENCH_EVERY             log every Nth tick (default 10)
//!   BENCH_CROP              share of each side a centered crop keeps (default 1, no crop)

use prism_core::Primaries;
use prism_core::edit::{EditRecord, InstanceId, SourceId, StackEntry};
use prism_core::io::{Cfa, Mosaic, SourceImage, SourcePixels};
use prism_core::{DeviceLimits, Engine, GpuContext, Registry, RenderRequest, Size};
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

fn rss_kb() -> u64 {
    let s = std::fs::read_to_string("/proc/self/status").unwrap_or_default();
    for line in s.lines() {
        if let Some(v) = line.strip_prefix("VmRSS:") {
            return v
                .split_whitespace()
                .next()
                .unwrap_or("0")
                .parse()
                .unwrap_or(0);
        }
    }
    0
}

fn registry() -> Registry {
    let mut reg = Registry::new(DeviceLimits::MOBILE);
    reg.install(&prism_tools::Builtins).unwrap();
    reg
}

fn add_tool(eng: &Engine, rec: &mut EditRecord, id: &str) -> InstanceId {
    let def = eng
        .registry()
        .tool(&prism_core::ToolId::new(id))
        .unwrap_or_else(|| panic!("no tool {id}"))
        .clone();
    let inst = rec.instance(&def);
    let id = inst.id;
    rec.stack.push(StackEntry::Tool(inst));
    id
}

fn reset(eng: &Engine, rec: &mut EditRecord, id: InstanceId) {
    if let Some(i) = rec.find_mut(id)
        && let Some(d) = eng.registry().tool(&i.tool)
    {
        i.params = d.default_params();
    }
}

fn main() {
    let w = env_u32("BENCH_W", 8192);
    let h = env_u32("BENCH_H", 6144);
    let n = env_u32("BENCH_N", 300);
    let long = env_u32("BENCH_LONG", 1600) as f32;
    let cache_mb = env_u64("BENCH_CACHE_MB", 64);
    let upload_mb = env_u64("BENCH_UPLOAD_MB", 48);
    let tile = env_u32("BENCH_TILE", 2048);
    let tools: Vec<String> = std::env::var("BENCH_TOOLS")
        .unwrap_or_else(|_| "exposure,tone,presence,sharpen".into())
        .split(',')
        .filter(|s| !s.is_empty())
        .map(str::to_string)
        .collect();
    let do_reset = env_bool("BENCH_RESET", true);
    let rgb = env_bool("BENCH_RGB", false);
    let every = env_u32("BENCH_EVERY", 10).max(1) as usize;

    let gpu = GpuContext::headless().expect("a GPU adapter");
    let eng = Engine::new(gpu, registry());
    eng.set_cache_budget(cache_mb << 20);
    eng.set_upload_budget(upload_mb << 20);
    eng.set_max_tile(tile);
    // BENCH_PROXY=0 reproduces the pre-proxy per-tile develop (for before/after runs).
    eng.set_proxy_enabled(env_bool("BENCH_PROXY", true));

    eprintln!(
        "source {}×{} ({:.1} MP, {}), preview long edge {}, budgets {}MB/{}MB, tile {}",
        w,
        h,
        (w as u64 * h as u64) as f64 / 1e6,
        if rgb { "rgb" } else { "raw mosaic" },
        long as u32,
        cache_mb,
        upload_mb,
        tile
    );

    let t0 = Instant::now();
    let img = if rgb {
        // 4 f32 per px: keep sizes modest or this alone is gigabytes.
        let data: Vec<[f32; 4]> = (0..h as usize)
            .flat_map(|y| {
                (0..w as usize).map(move |x| {
                    let v = (x as f32 / w as f32 * 0.6 + y as f32 / h as f32 * 0.3).min(1.0);
                    [v, v * 0.9, v * 0.8, 1.0]
                })
            })
            .collect();
        SourceImage::new(
            SourceId(format!("bench-rgb-{w}x{h}")),
            prism_core::util::hash_bytes(format!("rgb{w}x{h}").as_bytes()),
            Size::new(w, h),
            Primaries::REC709,
            SourcePixels::Rgb(data),
        )
    } else {
        let data: Vec<f32> = (0..h as usize)
            .flat_map(|y| {
                (0..w as usize).map(move |x| {
                    let v = (x as f32 / w as f32 * 0.6 + y as f32 / h as f32 * 0.3).min(1.0);
                    0.02 + v * 0.9
                })
            })
            .collect();
        SourceImage::new(
            SourceId(format!("bench-raw-{w}x{h}")),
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
    let mut rec = match eng.add_source(img) {
        Ok(r) => r,
        Err(e) => {
            eprintln!("add_source failed: {e}");
            return;
        }
    };
    eprintln!("source built/registered in {:?}", t0.elapsed());

    let mut ids: Vec<(String, InstanceId)> = Vec::new();
    for t in &tools {
        ids.push((t.clone(), add_tool(&eng, &mut rec, &format!("builtin.{t}"))));
    }
    // Give the reset tools non-default params first (as if the user had moved their
    // sliders), then reset them: the instance stays in the stack and keeps running.
    for (name, id) in &ids {
        let inst = rec.find_mut(*id).unwrap();
        match name.as_str() {
            "tone" => inst.params.set("contrast", 25.0f32),
            "presence" => inst.params.set("saturation", 40.0f32),
            "sharpen" => inst.params.set("amount", 120.0f32),
            _ => {}
        }
    }
    if do_reset {
        for (_, id) in &ids {
            reset(&eng, &mut rec, *id);
        }
    }
    let keep: f32 = std::env::var("BENCH_CROP")
        .ok()
        .and_then(|v| v.parse().ok())
        .unwrap_or(1.0);
    if keep < 1.0 {
        let geom = add_tool(&eng, &mut rec, "builtin.geometry");
        let long = w.max(h) as f32;
        let frame = [w as f32 / long, h as f32 / long];
        let [x0, y0] = frame.map(|v| v * (1.0 - keep) / 2.0);
        let [x1, y1] = frame.map(|v| v * (1.0 + keep) / 2.0);
        if let Some(prism_core::ParamValue::Struct(crop)) =
            rec.find_mut(geom).unwrap().params.0.get_mut("crop")
        {
            crop.insert(
                "rect".into(),
                prism_core::ParamValue::Rect(prism_core::Rect::new(
                    prism_core::Pt::new(x0, y0),
                    prism_core::Pt::new(x1, y1),
                )),
            );
        }
    }
    let exposure = ids
        .iter()
        .find(|(n, _)| n == "exposure")
        .map(|(_, id)| *id)
        .expect("exposure tool required");

    let full = eng.render_size(&rec, RenderRequest::full(1.0)).unwrap();
    let scale = if long > 0.0 {
        (long / full.long_edge().max(1) as f32).min(1.0)
    } else {
        1.0
    };
    eprintln!(
        "full {}×{}, render {}×{}, stack {} entries",
        full.w,
        full.h,
        (full.w as f32 * scale) as u32,
        (full.h as f32 * scale) as u32,
        rec.stack.len()
    );

    println!(
        "i,t_ms,base_ms,up_mb,hits,queries,entry_hits,disp,pu,tiles,cache_ent,cache_mb,up_ent,upstore_mb,proxy_mb,units,pipes,rss_mb"
    );
    let mut times = Vec::with_capacity(n as usize);
    let t_all = Instant::now();
    for i in 0..n {
        let iu = i as usize;
        let v = -2.0 + 4.0 * (i as f32 / (n.max(2) - 1) as f32);
        rec.find_mut(exposure).unwrap().params.set("exposure", v);
        // The app computes render_size every tick (a full plan + validation pass).
        let _full = eng.render_size(&rec, RenderRequest::full(1.0)).unwrap();
        let up0 = eng.debug_stats().uploaded_bytes;
        let t = Instant::now();
        let (px, st) = eng
            .render_pixels(&rec, RenderRequest::full(scale))
            .unwrap_or_else(|e| panic!("render {i}: {e}"));
        // Same CPU float→u8 work the app used to do before handing pixels to the UI.
        let _rgba: Vec<u8> = px
            .data
            .iter()
            .flatten()
            .map(|&v| (v.clamp(0.0, 1.0) * 255.0).round() as u8)
            .collect();
        let ms = t.elapsed().as_secs_f64() * 1000.0;
        times.push(ms);
        if iu.is_multiple_of(every) || i + 1 == n {
            let d = eng.debug_stats();
            println!(
                "{},{:.1},{:.1},{:.1},{},{},{},{},{},{},{},{:.1},{},{:.1},{:.1},{},{},{:.0}",
                i,
                ms,
                st.base_micros as f64 / 1000.0,
                (d.uploaded_bytes - up0) as f64 / (1 << 20) as f64,
                st.cache_hits,
                st.cache_queries,
                st.cache_entry_hits,
                st.dispatches,
                st.pixel_units,
                st.tiles,
                d.cache_entries,
                d.cache_bytes as f64 / (1 << 20) as f64,
                d.upload_entries,
                d.upload_bytes as f64 / (1 << 20) as f64,
                d.proxy_bytes as f64 / (1 << 20) as f64,
                d.units,
                d.pipelines,
                rss_kb() as f64 / 1024.0,
            );
        }
    }
    let total = t_all.elapsed().as_secs_f64();
    let mean = times.iter().sum::<f64>() / times.len() as f64;
    let first: f64 = times.iter().take(10).sum::<f64>() / 10.0;
    let last: f64 = times.iter().rev().take(10).sum::<f64>() / 10.0;
    eprintln!(
        "total {total:.1}s mean {mean:.1}ms first10 {first:.1}ms last10 {last:.1}ms ratio {:.2}",
        last / first
    );
    let d = eng.debug_stats();
    eprintln!("final state: {d:?}");
    // Re-render with the same parameters: should be fully cached unless the budget
    // cannot hold the stack.
    let t = Instant::now();
    let (_, st) = eng.render_pixels(&rec, RenderRequest::full(scale)).unwrap();
    eprintln!(
        "unchanged re-render: {:.1}ms, hits {} dispatches {}",
        t.elapsed().as_secs_f64() * 1000.0,
        st.cache_hits,
        st.dispatches
    );
}
