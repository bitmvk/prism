use prism_core::RenderScale;
use prism_core::edit::{EditRecord, InstanceId, Mask, MaskLayer, SourceId, StackEntry};
use prism_core::io::{Cfa, Mosaic, SourceImage, SourcePixels};
use prism_core::param_path;
use prism_core::render::{Coverage, Encoded, Render};
use prism_core::tool::Caller;
use prism_core::{
    Combine, DeviceLimits, GpuContext, ParamValue, Primaries, Pt, Rect, Registry, RenderRequest,
    Size, ToolId,
};
use std::time::Instant;

fn env(k: &str, d: u32) -> u32 {
    std::env::var(k)
        .ok()
        .and_then(|v| v.parse().ok())
        .unwrap_or(d)
}

fn main() {
    let (w, h) = (env("BENCH_W", 6000), env("BENCH_H", 4000));
    let gpu = GpuContext::headless().expect("a GPU adapter");
    let info = gpu.device.adapter_info();
    println!(
        "adapter: {} ({:?}), source {w}×{h}",
        info.name, info.device_type
    );
    let mut reg = Registry::new(DeviceLimits::MOBILE);
    reg.install(&prism_tools::Builtins).unwrap();
    let eng = prism_core::engine::KeyedEngine::new(gpu, reg).engine;
    eng.set_max_tile(2048.min(eng.max_tile()));
    if env("BENCH_DESKTOP", 0) == 1 {
        eng.set_cache_budget(prism_core::engine::DESKTOP_CACHE_TOTAL);
    } else {
        eng.set_cache_budget(prism_core::engine::PHONE_CACHE_TOTAL);
    }

    let data = (0..h)
        .flat_map(|y| (0..w).map(move |x| (x, y)))
        .map(|(x, y)| {
            let fx = x as f32 / w as f32;
            let fy = y as f32 / h as f32;
            (0.1 + 0.6 * fx) * (0.7 + 0.3 * fy) * (0.85 + 0.15 * (x as f32 * 0.21).sin())
        })
        .collect();
    let (_source, mut rec) = eng
        .add_source(SourceImage::new(
            SourceId("bench".into()),
            42,
            Size::new(w, h),
            Primaries::REC709,
            SourcePixels::Mosaic(Mosaic {
                cfa: Cfa::bayer("RGGB"),
                data,
                wb: [2.0, 1.0, 1.5],
                cam_to_xyz: Primaries::REC709.to_xyz(),
            }),
        ))
        .unwrap();
    if env("BENCH_RAW_EDIT", 0) == 1 {
        eng.set_demosaic(&mut rec, &ToolId::new("builtin.demosaic.mhc"))
            .unwrap();
    }
    let tool = |rec: &mut EditRecord, id: &str| {
        let def = eng.registry().tool(&ToolId::new(id)).unwrap().clone();
        rec.instance(&def)
    };
    let color = tool(&mut rec, "builtin.mask.color");
    let tone = tool(&mut rec, "builtin.tone");
    let tone_id = tone.id();
    let ms = rec
        .mask_stack(
            "mask 1",
            Mask {
                layers: vec![MaskLayer {
                    source: color,
                    combine: Combine::Add,
                    density: 1.0,
                    invert: false,
                }],
                ..Mask::default()
            },
        )
        .with_entries(vec![StackEntry::Tool(tone)]);
    let mask_id = ms.id();

    rec.edit(eng.registry(), |rec| {
        rec.push(prism_core::Place::Stack, StackEntry::Masked(ms))
    });
    eng.set_param(
        Caller::Plan,
        &mut rec,
        tone_id,
        param_path!("tone.exposure"),
        ParamValue::Float(0.7),
    )
    .unwrap();
    let sharpen = tool(&mut rec, "builtin.sharpen");
    let sharpen_id: InstanceId = sharpen.id();
    rec.edit(eng.registry(), |rec| {
        rec.push(prism_core::Place::Stack, StackEntry::Tool(sharpen))
    });
    let set_amount = |rec: &mut EditRecord, v: f32| {
        eng.set_param(
            Caller::Plan,
            rec,
            sharpen_id,
            param_path!("amount"),
            ParamValue::Float(v),
        )
        .unwrap();
    };

    let long = w.max(h) as f32;
    let fit = (1600.0 / long).min(1.0);
    let fit_req = |edge: f32| {
        RenderRequest::full(RenderScale::new((edge / long).min(1.0)))
            .develop_at(RenderScale::new(fit))
    };
    let time = |what: &str, rec: &EditRecord, req: RenderRequest| {
        let t = Instant::now();
        let (prism_core::render::Pixels { size, .. }, st) = eng
            .render(
                rec,
                &Render::preview(req, prism_core::render::NEVER_STALE),
                Encoded,
            )
            .unwrap();
        let s = eng.debug_stats();
        println!(
            "{what:<34} {:>8.1} ms  {}×{} tiles={} disp={} hits={} base={:.0}ms cache={}MB/{} up={}MB pipes={} units={}",
            t.elapsed().as_secs_f64() * 1e3,
            size.w,
            size.h,
            st.tiles,
            st.dispatches,
            st.cache_hits,
            st.base_micros as f64 / 1e3,
            s.cache_bytes >> 20,
            s.cache_entries,
            s.upload_bytes >> 20,
            s.pipelines,
            s.units,
        );
    };

    time(
        "open stage 2: binned fit final",
        &rec,
        fit_req(1600.0).binned(),
    );
    set_amount(&mut rec, 150.0);
    time(
        "stage 2: sharpen 150 binned final",
        &rec,
        fit_req(1600.0).binned(),
    );
    set_amount(&mut rec, 0.0);
    time("open: fit final (sharpen=0)", &rec, fit_req(1600.0));
    time("fit final again", &rec, fit_req(1600.0));
    set_amount(&mut rec, 150.0);
    time("sharpen 150: fit quick", &rec, fit_req(400.0));
    time("sharpen 150: fit final", &rec, fit_req(1600.0));
    for a in [120.0, 90.0, 60.0, 40.0] {
        set_amount(&mut rec, a);
        time(&format!("sharpen {a}: interactive"), &rec, fit_req(800.0));
    }
    time("sharpen 40: fit final", &rec, fit_req(1600.0));

    for a in [70.0, 80.0] {
        set_amount(&mut rec, a);
        let t = Instant::now();
        let ((_, _), st) = eng
            .render(
                &rec,
                &Render::preview(fit_req(1600.0), prism_core::render::NEVER_STALE),
                Coverage(mask_id),
            )
            .unwrap();
        println!(
            "{:<34} {:>8.1} ms  disp={} hits={}",
            format!("mask overlay after sharpen {a}"),
            t.elapsed().as_secs_f64() * 1e3,
            st.dispatches,
            st.cache_hits
        );
    }
    let mut orig = EditRecord::new(rec.source().clone());
    orig.edit(eng.registry(), |orig| {
        orig.set_working(rec.working());
        orig.set_output(rec.output().clone());
        orig.set_raw(rec.raw().cloned());
    });
    let builds = |what: &str| {
        println!(
            "  proxy builds after {what}: {}",
            eng.debug_stats().proxy_builds
        )
    };
    builds("edits");
    time(
        "original fit (press-and-hold prerender)",
        &orig,
        fit_req(1600.0),
    );
    builds("original");
    set_amount(&mut rec, 60.0);
    time(
        "sharpen 60: fit final after original",
        &rec,
        fit_req(1600.0),
    );
    builds("edit");

    let px = 1024.0 / long;
    let roi = Rect::new(Pt::new(0.4, 0.3), Pt::new(0.4 + px, 0.3 + px));
    let zoom = RenderRequest::full(RenderScale::SOURCE)
        .develop_at(RenderScale::new(fit))
        .region(eng.region_of(&rec, roi, RenderScale::SOURCE).unwrap());
    time("zoom 1:1 batch (sharpen 40)", &rec, zoom);
    set_amount(&mut rec, 150.0);
    time("zoom 1:1 batch (sharpen 150)", &rec, zoom);
    eng.clear_caches();
    time("zoom 1:1 batch, caches cleared", &rec, zoom);
    time(
        "full-res render (export-like)",
        &rec,
        RenderRequest::full(RenderScale::SOURCE),
    );
}
