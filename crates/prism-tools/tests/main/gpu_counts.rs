use crate::common;
use common::*;
use prism_core::RenderScale;
use prism_core::edit::{EditRecord, InstanceId, StackEntry};
use prism_core::gpu::GpuCounts;
use prism_core::params::{Curve, Stroke, StrokePoint};
use prism_core::render::{Encoded, Render};
use prism_core::{
    Engine, ExportEncoder, ExportFormat, ExportSize, ParamValue, Pt, RenderRequest, Size,
};

const SIDE: Size = Size::new(256, 192);
const TILE: u32 = 120;

fn gradient_source(eng: &Engine, name: &str) -> Photo {
    add_photo(eng, rgb_source(name, SIDE, uv_ramp(SIDE)))
}

fn identity_cube() -> prism_core::tool::Blob {
    let mut s = String::from("LUT_3D_SIZE 2\n");
    for b in 0..2 {
        for g in 0..2 {
            for r in 0..2 {
                s += &format!("{r} {g} {b}\n");
            }
        }
    }
    prism_core::engine::parse_cube(&s).unwrap()
}

fn stroke() -> Stroke {
    Stroke {
        points: (0..5)
            .map(|k| StrokePoint {
                at: Pt::new(0.2 + 0.15 * k as f32, 0.5),
                pressure: 1.0,
            })
            .collect(),
        radius: 0.08,
        hardness: 0.5,
        flow: 1.0,
        erase: false,
    }
}

fn studio_record(eng: &Engine, name: &str) -> (Photo, InstanceId) {
    let mut rec = gradient_source(eng, name);
    push(eng, &mut rec, "bitmvk.tone_curve", |p| {
        p.set(
            "master",
            ParamValue::Curve(Curve {
                points: vec![Pt::new(0.0, 0.0), Pt::new(0.5, 0.6), Pt::new(1.0, 1.0)],
            }),
        )
    });
    let lut = identity_cube();
    push(eng, &mut rec, "bitmvk.lut", |p| {
        p.set("lut", ParamValue::Blob(Some(lut.content_ref())))
    });
    rec.edit(eng.registry(), |rec| rec.put_blob(lut));
    let brush = inst(eng, &mut rec, "bitmvk.mask.brush", |p| {
        p.set("strokes", vec![stroke()])
    });
    let inside = inst(eng, &mut rec, "bitmvk.tone", |p| {
        set_field(p, "tone", "exposure", 0.5f32)
    });
    let ms = masked(
        &mut rec,
        "brushed",
        vec![layer(brush, prism_core::Combine::Add)],
        vec![StackEntry::Tool(inside)],
    );
    rec.edit(eng.registry(), |rec| {
        rec.push(prism_core::Place::Stack, StackEntry::Masked(ms))
    });
    let slider = push(eng, &mut rec, "bitmvk.tone", |p| {
        set_field(p, "tone", "exposure", 0.1f32)
    });
    (rec, slider)
}

fn preview(eng: &Engine, rec: &EditRecord) {
    eng.render(
        rec,
        &Render::preview(
            RenderRequest::full(RenderScale::SOURCE),
            prism_core::render::NEVER_STALE,
        ),
        Encoded,
    )
    .unwrap();
}

fn counts(eng: &Engine) -> GpuCounts {
    eng.debug_stats().gpu
}

#[test]
fn what_a_second_render_of_an_unchanged_record_creates_and_uploads() {
    let eng = engine();
    eng.set_max_tile(TILE);
    let (rec, _) = studio_record(&eng, "counts-second");
    preview(&eng, &rec);
    let before = counts(&eng);
    preview(&eng, &rec);
    let want = GpuCounts {
        textures_created: 1,
        buffers_created: 0,
        bind_groups_created: 0,
        submits: 12,
        uploaded_payload_bytes: 3840,
    };
    assert_eq!(counts(&eng) - before, want);
}

#[test]
fn what_a_slider_step_beside_a_curve_a_lut_and_a_stroke_creates_and_uploads() {
    let eng = engine();
    eng.set_max_tile(TILE);
    let (mut rec, slider) = studio_record(&eng, "counts-slider");
    preview(&eng, &rec);
    let before = counts(&eng);
    rec.edit(eng.registry(), |rec| {
        set_field(
            &mut rec
                .find_mut(slider)
                .unwrap()
                .params_checked_on_drop(eng.registry()),
            "tone",
            "exposure",
            0.2f32,
        )
    });
    preview(&eng, &rec);
    let want = GpuCounts {
        textures_created: 12,
        buffers_created: 1,
        bind_groups_created: 24,
        submits: 12,
        uploaded_payload_bytes: 16688,
    };
    assert_eq!(counts(&eng) - before, want);
}

#[test]
fn what_a_tiled_export_creates_and_uploads() {
    let eng = engine();
    eng.set_max_tile(TILE);
    let (rec, _) = studio_record(&eng, "counts-export");
    preview(&eng, &rec);
    let before = counts(&eng);
    eng.export_image(
        &rec,
        ExportEncoder::Format(ExportFormat::Png8),
        ExportSize::Original,
        None,
    )
    .unwrap();
    let want = GpuCounts {
        textures_created: 17,
        buffers_created: 0,
        bind_groups_created: 39,
        submits: 12,
        uploaded_payload_bytes: 87424,
    };
    assert_eq!(counts(&eng) - before, want);
}
