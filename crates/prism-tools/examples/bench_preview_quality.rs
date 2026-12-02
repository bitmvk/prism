//! Times the app's two preview renders on a 50 MP synthetic raw once the 1600 px proxy
//! exists: an interactive frame (half the preview long edge, from the same proxy) and the
//! final frame on release (the full preview, from the same proxy).
//!
//! This mirrors `render_preview` in `crates/prism-android/src/lib.rs`: each sample pays the
//! `render_size` plan pass, then `render_pixels_native` at the quality's scale
//! with the 1600 px proxy scale. Exposure changes between samples so the stack actually
//! runs. Env: BENCH_N samples (default 30), BENCH_W/BENCH_H source size, BENCH_CROP the
//! share of each side a centered crop keeps (default 1, no crop).

use prism_core::edit::{EditRecord, InstanceId, SourceId, StackEntry};
use prism_core::io::{Cfa, Mosaic, SourceImage, SourcePixels};
use prism_core::{DeviceLimits, Engine, GpuContext, Primaries, Registry, RenderRequest};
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
    let id = inst.id;
    rec.stack.push(StackEntry::Tool(inst));
    id
}

/// The app's `render_preview`, minus the readback into `RenderedPixels` (included here).
fn preview(eng: &Engine, rec: &EditRecord, long_edge: f32) -> f64 {
    let t = Instant::now();
    let editing = eng.render_size(rec, RenderRequest::full(1.0)).unwrap();
    let _full = eng.source_original_size(rec).unwrap();
    let proxy_scale = (PREVIEW_LONG_EDGE / editing.long_edge().max(1) as f32).min(1.0);
    let scale = (long_edge / editing.long_edge().max(1) as f32).min(1.0);
    let (_, px, _) = eng
        .render_pixels_native(rec, RenderRequest::full(scale).develop_at(proxy_scale))
        .unwrap();
    std::hint::black_box(px.bytes_per_pixel());
    t.elapsed().as_secs_f64() * 1000.0
}

fn stats(mut v: Vec<f64>) -> (f64, f64) {
    v.sort_by(|a, b| a.partial_cmp(b).unwrap());
    let mean = v.iter().sum::<f64>() / v.len() as f64;
    (mean, v[v.len() / 2])
}

fn main() {
    let w = env_u32("BENCH_W", 8192);
    let h = env_u32("BENCH_H", 6144);
    let n = env_u32("BENCH_N", 30);

    let gpu = GpuContext::headless().expect("a GPU adapter");
    let mut reg = Registry::new(DeviceLimits::MOBILE);
    reg.install(&prism_tools::Builtins).unwrap();
    let eng = Engine::new(gpu, reg);
    // The Android app's budgets and tile bound.
    eng.set_cache_budget(64 << 20);
    eng.set_upload_budget(48 << 20);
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
        SourceId(format!("bench-raw-{w}x{h}")),
        prism_core::util::hash_bytes(format!("raw{w}x{h}").as_bytes()),
        prism_core::Size::new(w, h),
        Primaries::REC709,
        SourcePixels::Mosaic(Mosaic {
            cfa: Cfa::bayer("RGGB"),
            data,
            wb: [1.0, 1.0, 1.0],
            cam_to_xyz: Primaries::REC709.to_xyz(),
        }),
    );
    let mut rec = eng.add_source(img).unwrap();
    for id in ["builtin.basic", "builtin.sharpen"] {
        add_tool(&eng, &mut rec, id);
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
    let editing = eng.render_size(&rec, RenderRequest::full(1.0)).unwrap();
    eprintln!("crop {keep}: editing frame {}×{}", editing.w, editing.h);

    let t = Instant::now();
    let first = preview(&eng, &rec, PREVIEW_LONG_EDGE);
    eprintln!(
        "first final (develops the proxy): {first:.0}ms total, {:?}",
        t.elapsed()
    );
    let d = eng.debug_stats();
    eprintln!(
        "proxy: {} builds, {:.1} MB, cache {:.1} MB",
        d.proxy_builds,
        d.proxy_bytes as f64 / (1 << 20) as f64,
        d.cache_bytes as f64 / (1 << 20) as f64
    );

    let exposure = rec
        .stack
        .iter()
        .find_map(|e| match e {
            StackEntry::Tool(i) if i.tool == prism_core::ToolId::new("builtin.basic") => Some(i.id),
            _ => None,
        })
        .expect("basic in the stack");
    let mut inter = Vec::new();
    let mut fin = Vec::new();
    for i in 0..n {
        let v = -2.0 + 4.0 * (i as f32 / (n.max(2) - 1) as f32);
        if let Some(prism_core::ParamValue::Struct(light)) =
            rec.find_mut(exposure).unwrap().params.0.get_mut("light")
        {
            light.insert("exposure".into(), prism_core::ParamValue::Float(v));
        }
        inter.push(preview(&eng, &rec, INTERACTIVE_LONG_EDGE));
        // Release: same parameters, full preview, from the same cached proxy.
        fin.push(preview(&eng, &rec, PREVIEW_LONG_EDGE));
    }
    let (im, ip) = stats(inter);
    let (fm, fp) = stats(fin);
    println!("interactive 800 px: mean {im:.1}ms  median {ip:.1}ms");
    println!("final 1600 px:      mean {fm:.1}ms  median {fp:.1}ms");
    println!("speedup (median):   {:.2}x", fp / ip);
    let d = eng.debug_stats();
    println!("proxy builds: {} (must stay 1)", d.proxy_builds);
}
