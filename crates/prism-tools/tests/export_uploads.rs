//! Upload accounting for exports. `DebugStats::uploaded_bytes` is a process-wide counter, so
//! these tests live in their own test binary: tests running in parallel in the same process
//! would add their uploads to the measured window.

mod common;
use common::*;
use prism_core::engine::ExportFormat;
use prism_core::{Pt, Rect, RenderRequest, Size};

/// An export is neither cached nor proxied, so a tight crop must not request (upload and
/// develop) the whole input frame just because the render covers the whole output frame.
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
    push(&eng, &mut rec, "builtin.basic", |p| {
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

    let before = eng.debug_stats().uploaded_bytes;
    let mut png = Vec::new();
    eng.export_to(&rec, &mut png, ExportFormat::Png8).unwrap();
    let uploaded = eng.debug_stats().uploaded_bytes - before;

    let output = eng.render_size(&rec, RenderRequest::full(1.0)).unwrap();
    assert!(
        output.w < 64 && output.h < 64,
        "tight crop output {output:?}"
    );
    // The whole 1024×768 frame as Rgba32Float is 12 MiB; the crop needs a tiny region.
    assert!(
        uploaded < 1_000_000,
        "export uploaded {uploaded} bytes for a {}×{} crop of a {w}×{h} source",
        output.w,
        output.h
    );
}
