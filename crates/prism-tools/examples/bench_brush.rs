//! Brush timing: what one more stroke costs on a mask that already holds many.
//!
//! Renders a 1600×1200 source (scale 1) with one brush-masked exposure: first with all the
//! strokes already painted (cold), then after each appended stroke, then after each small
//! extension of the last stroke (a drag tick).
//!
//! Env knobs:
//!   BENCH_STROKES           strokes painted before the first append (default 199)
//!   BENCH_DABS              dabs per stroke (default 100)
//!   BENCH_APPENDS           appended strokes to time (default 5)
//!   BENCH_TICKS             drag ticks to time (default 20)

use prism_core::edit::{EditRecord, InstanceId, Mask, MaskLayer, SourceId, StackEntry};
use prism_core::io::{SourceImage, SourcePixels};
use prism_core::params::{Stroke, StrokePoint};
use prism_core::{
    Combine, DeviceLimits, Engine, GpuContext, ParamPath, ParamValue, Primaries, Pt, Registry,
    RenderRequest, Size, ToolId,
};
use std::time::Instant;

const W: u32 = 1600;
const H: u32 = 1200;
/// Brush radius in Pt (24 px): a dab every 6 px.
const RADIUS: f32 = 0.015;

fn env(k: &str, d: usize) -> usize {
    std::env::var(k)
        .ok()
        .and_then(|v| v.parse().ok())
        .unwrap_or(d)
}

/// The `i`-th stroke: a zigzag of `dabs` dabs, spread over the frame.
fn stroke(i: usize, dabs: usize) -> Stroke {
    let step = RADIUS * 0.25;
    let x0 = 0.05 + (i * 37 % 60) as f32 / 100.0;
    let y0 = 0.03 + (i * 53 % 67) as f32 / 100.0;
    // Four dabs per point-to-point segment, slightly longer than 4 steps.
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

fn strokes_of(rec: &mut EditRecord, id: InstanceId) -> &mut Vec<Stroke> {
    match rec.find_mut(id).unwrap().params.0.get_mut("strokes") {
        Some(ParamValue::Strokes(s)) => s,
        _ => unreachable!("the brush has a strokes param"),
    }
}

fn main() {
    let (painted, dabs) = (env("BENCH_STROKES", 199), env("BENCH_DABS", 100));
    let gpu = GpuContext::headless().expect("a GPU adapter");
    let info = gpu.device.adapter_info();
    println!("adapter: {} ({:?})", info.name, info.device_type);
    let mut reg = Registry::new(DeviceLimits::MOBILE);
    reg.install(&prism_tools::Builtins).unwrap();
    let eng = Engine::new(gpu, reg);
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
    let mut rec = eng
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
    let exposure = tool(&mut rec, "builtin.basic");
    let (brush_id, exposure_id) = (brush.id, exposure.id);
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
    let mut ms = rec.mask_stack("brush", mask);
    ms.entries.push(StackEntry::Tool(exposure));
    rec.stack.push(StackEntry::Masked(ms));
    eng.set_param(
        &mut rec,
        exposure_id,
        &ParamPath::parse("tone.exposure"),
        ParamValue::Float(1.0),
    )
    .unwrap();
    *strokes_of(&mut rec, brush_id) = (0..painted).map(|i| stroke(i, dabs)).collect();

    let target = eng.gpu().device.create_texture(&wgpu::TextureDescriptor {
        label: None,
        size: wgpu::Extent3d {
            width: W,
            height: H,
            depth_or_array_layers: 1,
        },
        mip_level_count: 1,
        sample_count: 1,
        dimension: wgpu::TextureDimension::D2,
        format: wgpu::TextureFormat::Rgba8Unorm,
        usage: wgpu::TextureUsages::RENDER_ATTACHMENT,
        view_formats: &[],
    });
    let render = |rec: &EditRecord, what: &str| {
        let t = Instant::now();
        let stats = eng.render(rec, RenderRequest::full(1.0), &target).unwrap();
        println!(
            "{what:<28} {:>9.1} ms  ({} dispatches)",
            t.elapsed().as_secs_f64() * 1e3,
            stats.dispatches
        );
    };
    let mut empty = rec.clone();
    strokes_of(&mut empty, brush_id).clear();
    render(&empty, "no strokes (pipelines warm)");
    render(&rec, &format!("cold, {painted} strokes"));
    for i in painted..painted + env("BENCH_APPENDS", 5) {
        strokes_of(&mut rec, brush_id).push(stroke(i, dabs));
        render(&rec, &format!("append stroke {}", i + 1));
    }
    for t in 0..env("BENCH_TICKS", 20) {
        let last = strokes_of(&mut rec, brush_id).last_mut().unwrap();
        let mut p = *last.points.last().unwrap();
        p.at.y += RADIUS * 0.3;
        last.points.push(p);
        render(&rec, &format!("drag tick {}", t + 1));
    }
}
