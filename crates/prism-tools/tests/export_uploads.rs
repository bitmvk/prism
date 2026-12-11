mod common;
use prism_core::RenderScale;
use common::*;
use prism_core::engine::ExportFormat;
use prism_core::{Pt, Rect, RenderRequest, Size};

#[test]
fn exporting_a_tight_crop_does_not_upload_the_whole_input_frame() {
    let eng = engine();
    let (w, h) = (1024u32, 768u32);
    let mut rec = eng
        .add_source(prism_core::io::SourceImage::new(
            prism_core::edit::SourceId("geom-export-crop".into()),
            prism_core::util::hash_bytes(b"geom-export-crop"),
            Size::new(w, h),
            prism_core::Primaries::REC709,
            prism_core::io::SourcePixels::Rgb(vec![[0.3, 0.2, 0.12, 1.0]; (w * h) as usize]),
        ))
        .unwrap();
    push(&eng, &mut rec, "builtin.tone", |p| {
        set_field(p, "tone", "exposure", 0.3f32)
    });
    push(&eng, &mut rec, "builtin.geometry", |p| {
        set_field(
            p,
            "crop",
            "rect",
            Rect::new(Pt::new(0.02, 0.02), Pt::new(0.06, 0.06)),
        );
        set_field(p, "geometry", "constrain", false)
    });

    let before = eng.debug_stats().gpu.uploaded_bytes;
    export_bytes(&eng, &rec, ExportFormat::Png8);
    let uploaded = eng.debug_stats().gpu.uploaded_bytes - before;

    let output = eng.render_size(&rec, RenderRequest::full(RenderScale::SOURCE)).unwrap();
    assert!(
        output.w < 64 && output.h < 64,
        "tight crop output {output:?}"
    );
    assert!(
        uploaded < 1_000_000,
        "the whole 1024×768 frame as Rgba32Float is 12 MiB; the crop needs a tiny region: export \
         uploaded {uploaded} bytes for a {}×{} crop of a {w}×{h} source",
        output.w,
        output.h
    );
}
