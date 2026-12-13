use prism_core::RenderScale;
use prism_core::edit::{EditRecord, InstanceId, Mask, MaskLayer, SourceId, StackEntry};
use prism_core::io::{SourceImage, SourcePixels};
use prism_core::param_path;
use prism_core::params::{Stroke, StrokePoint};
use prism_core::render::{Display, Render};
use prism_core::shared::Shared;
use prism_core::tool::Caller;
use prism_core::{
    Combine, DeviceLimits, Engine, GpuContext, ParamValue, Primaries, Pt, Registry, RenderRequest,
    Size, ToolId,
};
use std::time::Instant;

const W: u32 = 1600;
const H: u32 = 1200;
const RADIUS: f32 = 0.015;

fn env(k: &str, d: usize) -> usize {
    std::env::var(k)
        .ok()
        .and_then(|v| v.parse().ok())
        .unwrap_or(d)
}

fn stroke(i: usize, dabs: usize) -> Stroke {
    let step = RADIUS * 0.25;
    let x0 = 0.05 + (i * 37 % 60) as f32 / 100.0;
    let y0 = 0.03 + (i * 53 % 67) as f32 / 100.0;
    let points = (0..=dabs / 4)
        .map(|k| StrokePoint {
            at: Pt::new(
                x0 + k as f32 * step * 2.9,
                y0 + if k % 2 == 0 { 0.0 } else { step * 2.9 },
            ),
            pressure: 1.0,
        })
        .collect();
    Stroke {
        points,
        radius: RADIUS,
        hardness: 0.5,
        flow: 0.6,
        erase: i % 10 == 9,
    }
}

fn edit_strokes<T>(
    eng: &Engine,
    rec: &mut EditRecord,
    id: InstanceId,
    change: impl FnOnce(&mut Vec<Shared<Stroke>>) -> T,
) -> T {
    rec.edit(eng.registry(), |rec| {
        match rec
            .find_mut(id)
            .unwrap()
            .params_checked_on_drop(eng.registry())
            .value_mut("strokes")
        {
            Some(ParamValue::Strokes(s)) => change(s),
            _ => unreachable!("the brush has a strokes param"),
        }
    })
}

fn main() {
    let (painted, dabs) = (env("BENCH_STROKES", 199), env("BENCH_DABS", 100));
    let gpu = GpuContext::headless().expect("a GPU adapter");
    let info = gpu.device.adapter_info();
    println!("adapter: {} ({:?})", info.name, info.device_type);
    let mut reg = Registry::new(DeviceLimits::MOBILE);
    reg.install(&prism_tools::Builtins).unwrap();
    let eng = prism_core::engine::KeyedEngine::new(gpu, reg).engine;
    let data = (0..W * H)
        .map(|i| {
            [
                (i % W) as f32 / W as f32,
                (i / W) as f32 / H as f32,
                0.3,
                1.0,
            ]
        })
        .collect();
    let (_source, mut rec) = eng
        .add_source(SourceImage::new(
            SourceId("bench".into()),
            1,
            Size::new(W, H),
            Primaries::REC709,
            SourcePixels::Rgb(data),
        ))
        .unwrap();
    let tool = |rec: &mut EditRecord, id: &str| {
        let def = eng.registry().tool(&ToolId::new(id)).unwrap().clone();
        rec.instance(&def)
    };
    let brush = tool(&mut rec, "builtin.mask.brush");
    let exposure = tool(&mut rec, "builtin.tone");
    let (brush_id, exposure_id) = (brush.id(), exposure.id());
    let layer = MaskLayer {
        source: brush,
        combine: Combine::Add,
        density: 1.0,
        invert: false,
    };
    let mask = Mask {
        layers: vec![layer],
        ..Mask::default()
    };
    let ms = rec
        .mask_stack("brush", mask)
        .with_entries(vec![StackEntry::Tool(exposure)]);

    rec.edit(eng.registry(), |rec| {
        rec.push(prism_core::Place::Stack, StackEntry::Masked(ms))
    });
    eng.set_param(
        Caller::Plan,
        &mut rec,
        exposure_id,
        param_path!("tone.exposure"),
        ParamValue::Float(1.0),
    )
    .unwrap();
    edit_strokes(&eng, &mut rec, brush_id, |s| {
        *s = (0..painted).map(|i| Shared::new(stroke(i, dabs))).collect()
    });

    let render = |rec: &EditRecord, what: &str| {
        let t = Instant::now();
        let (_, stats) = eng
            .render(
                rec,
                &Render::preview(
                    RenderRequest::full(RenderScale::SOURCE),
                    prism_core::render::NEVER_STALE,
                ),
                Display,
            )
            .unwrap();
        println!(
            "{what:<28} {:>9.1} ms  ({} dispatches)",
            t.elapsed().as_secs_f64() * 1e3,
            stats.dispatches
        );
    };
    let mut empty = rec.clone();
    edit_strokes(&eng, &mut empty, brush_id, Vec::clear);
    render(&empty, "no strokes (pipelines warm)");
    render(&rec, &format!("cold, {painted} strokes"));
    for i in painted..painted + env("BENCH_APPENDS", 5) {
        edit_strokes(&eng, &mut rec, brush_id, |s| {
            s.push(Shared::new(stroke(i, dabs)))
        });
        render(&rec, &format!("append stroke {}", i + 1));
    }
    for t in 0..env("BENCH_TICKS", 20) {
        edit_strokes(&eng, &mut rec, brush_id, |s| {
            let last = s
                .last_mut()
                .unwrap()
                .make_mut(prism_core::cost::Cost::StrokeCopiedOnWrite);
            let mut p = *last.points.last().unwrap();
            p.at.y += RADIUS * 0.3;
            last.points.push(p);
        });
        render(&rec, &format!("drag tick {}", t + 1));
    }
}
