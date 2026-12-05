//! Benchmarks Lightroom-style progressive rendering on a 50 MP (8192×6144) synthetic RAW:
//!
//! 1. **Open time-to-first-pixels per stage:**
//!    - Stage 1: Embedded JPEG extraction via `Engine::embedded_preview` (with EXIF orientation)
//!    - Stage 2: Quick develop from CFA-aware binned mosaic (`RenderRequest::binned`)
//!    - Stage 3: Full-quality 1600 px preview proxy (baseline path)
//!
//! 2. **Edit latency with and without the quick low-res pass (fit & zoomed 1:1):**
//!    - Fit: 400 px quick pass vs 1600 px Final (reusing cached proxy)
//!    - Zoomed 1:1 (~1024×1024 visible ROI): next-coarser pyramid level vs target level

use prism_core::edit::{EditRecord, InstanceId, SourceId, StackEntry};
use prism_core::geom::{Pt, Rect};
use prism_core::io::{EditStore, IoError, MemorySource};
use prism_core::{DeviceLimits, Engine, GpuContext, Registry, RenderRequest};
use std::sync::Arc;
use std::time::Instant;

const W: u32 = 8192;
const H: u32 = 6144;
const PREVIEW_LONG: f32 = 1600.0;
const QUICK_LONG: f32 = 400.0;

struct NoopStore;
impl EditStore for NoopStore {
    fn load(&self, _: &SourceId) -> Result<Option<EditRecord>, IoError> {
        Ok(None)
    }
    fn save(&self, _: &SourceId, _: &EditRecord) -> Result<(), IoError> {
        Ok(())
    }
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

/// Sets one field of a Tone or Presence struct param (`tone`, `levels`, `presence`).
fn set_group(rec: &mut EditRecord, id: InstanceId, group: &str, key: &str, v: f32) {
    let Some(prism_core::ParamValue::Struct(m)) = rec.find_mut(id).unwrap().params.0.get_mut(group)
    else {
        panic!("missing struct `{group}`");
    };
    m.insert(key.into(), prism_core::ParamValue::Float(v));
}

/// Builds a synthetic 50 MP Bayer RGGB DNG with an embedded 2048×1536 JPEG preview SubIFD
/// (Orientation = 1).
fn synthetic_50mp_dng_with_jpeg(w: u32, h: u32) -> Vec<u8> {
    let short = |v: &[u16]| -> Vec<u8> { v.iter().flat_map(|x| x.to_le_bytes()).collect() };
    let long = |v: u32| v.to_le_bytes().to_vec();

    // 2048×1536 embedded JPEG preview.
    let (pw, ph) = (w / 4, h / 4);
    let prev_img = image::RgbImage::from_fn(pw, ph, |x, y| {
        let fx = x as f32 / pw as f32;
        let fy = y as f32 / ph as f32;
        let v = ((0.12 + 0.65 * fx * (0.7 + 0.3 * fy)).powf(1.0 / 2.2) * 255.0) as u8;
        image::Rgb([v, v.saturating_sub(10), v.saturating_sub(20)])
    });
    let mut jpeg = Vec::new();
    image::codecs::jpeg::JpegEncoder::new_with_quality(&mut jpeg, 85)
        .encode_image(&prev_img)
        .unwrap();

    let raw_bytes_len = (w as usize) * (h as usize) * 2;
    let mut root_tags: Vec<(u16, u16, u32, Vec<u8>)> = vec![
        (254, 4, 1, long(0)),
        (256, 4, 1, long(w)),
        (257, 4, 1, long(h)),
        (258, 3, 1, short(&[16])),
        (259, 3, 1, short(&[1])),
        (262, 3, 1, short(&[32803])),
        (273, 4, 1, long(0)),
        (274, 3, 1, short(&[1])),
        (277, 3, 1, short(&[1])),
        (278, 4, 1, long(h)),
        (279, 4, 1, long(raw_bytes_len as u32)),
        (284, 3, 1, short(&[1])),
        (330, 4, 1, long(0)),
        (33421, 3, 2, short(&[2, 2])),
        (33422, 1, 4, vec![0, 1, 1, 2]),
        (50706, 1, 4, vec![1, 4, 0, 0]),
        (50714, 3, 1, short(&[64])),
        (50717, 4, 1, long(65535)),
    ];
    root_tags.sort_by_key(|t| t.0);
    let root_ifd_len = 2 + root_tags.len() * 12 + 4;
    let root_extra_at = 8 + root_ifd_len;
    let root_extra_len: usize = root_tags.iter().map(|t| t.3.len()).filter(|&n| n > 4).sum();
    let raw_data_at = root_extra_at + root_extra_len;
    let after_raw = raw_data_at + raw_bytes_len;
    root_tags.iter_mut().find(|t| t.0 == 273).unwrap().3 = long(raw_data_at as u32);
    root_tags.iter_mut().find(|t| t.0 == 330).unwrap().3 = long(after_raw as u32);

    let write_ifd = |out: &mut Vec<u8>, tags: Vec<(u16, u16, u32, Vec<u8>)>, extra_base: usize| {
        let mut extra = Vec::new();
        out.extend_from_slice(&(tags.len() as u16).to_le_bytes());
        for (tag, ty, count, mut val) in tags {
            out.extend_from_slice(&tag.to_le_bytes());
            out.extend_from_slice(&ty.to_le_bytes());
            out.extend_from_slice(&count.to_le_bytes());
            if val.len() > 4 {
                out.extend_from_slice(&((extra_base + extra.len()) as u32).to_le_bytes());
                extra.append(&mut val);
            } else {
                val.resize(4, 0);
                out.extend_from_slice(&val);
            }
        }
        out.extend_from_slice(&0u32.to_le_bytes());
        out.append(&mut extra);
    };

    let mut out = Vec::with_capacity(after_raw + jpeg.len() + 256);
    out.extend_from_slice(b"II");
    out.extend_from_slice(&42u16.to_le_bytes());
    out.extend_from_slice(&8u32.to_le_bytes());
    write_ifd(&mut out, root_tags, root_extra_at);
    // Fill raw sensor samples directly into `out`.
    for y in 0..h {
        let fy = y as f32 / h as f32;
        for x in 0..w {
            let fx = x as f32 / w as f32;
            let v = (0.12 + 0.65 * fx * (0.7 + 0.3 * fy)).min(1.0);
            let sample = 64u16 + (v * (65535.0 - 64.0)) as u16;
            out.extend_from_slice(&sample.to_le_bytes());
        }
    }
    let mut sub_tags: Vec<(u16, u16, u32, Vec<u8>)> = vec![
        (254, 4, 1, long(1)),
        (256, 4, 1, long(pw)),
        (257, 4, 1, long(ph)),
        (258, 3, 3, short(&[8, 8, 8])),
        (259, 3, 1, short(&[7])),
        (262, 3, 1, short(&[6])),
        (273, 4, 1, long(0)),
        (277, 3, 1, short(&[3])),
        (278, 4, 1, long(ph)),
        (279, 4, 1, long(jpeg.len() as u32)),
        (284, 3, 1, short(&[1])),
    ];
    sub_tags.sort_by_key(|t| t.0);
    let sub_ifd_len = 2 + sub_tags.len() * 12 + 4;
    let sub_extra_at = after_raw + sub_ifd_len;
    let sub_extra_len: usize = sub_tags.iter().map(|t| t.3.len()).filter(|&n| n > 4).sum();
    let jpeg_at = sub_extra_at + sub_extra_len;
    sub_tags.iter_mut().find(|t| t.0 == 273).unwrap().3 = long(jpeg_at as u32);
    write_ifd(&mut out, sub_tags, sub_extra_at);
    out.extend_from_slice(&jpeg);
    out
}

fn median(mut v: Vec<f64>) -> f64 {
    v.sort_by(|a, b| a.partial_cmp(b).unwrap());
    v[v.len() / 2]
}

fn main() {
    let gpu = GpuContext::headless().expect("GPU adapter");
    let mut reg = Registry::new(DeviceLimits::MOBILE);
    reg.install(&prism_tools::Builtins).unwrap();
    let eng = Engine::new(gpu, reg);
    eng.set_cache_budget(64 << 20);
    eng.set_upload_budget(48 << 20);
    eng.set_max_tile(2048);

    eprintln!("Building synthetic 50 MP ({W}×{H}) DNG with embedded 2048×1536 JPEG...");
    let dng_bytes = Arc::new(synthetic_50mp_dng_with_jpeg(W, H));
    eprintln!(
        "DNG size: {:.1} MB",
        dng_bytes.len() as f64 / (1 << 20) as f64
    );

    let src = MemorySource {
        id: SourceId("bench-50mp-dng".into()),
        bytes: dng_bytes,
    };

    // ── Open stages benchmark ───────────────────────────────────────
    // Stage 1: Embedded JPEG extraction
    let t_open = Instant::now();
    let emb = Engine::embedded_preview(&src)
        .unwrap()
        .expect("embedded preview");
    let stage1_ms = t_open.elapsed().as_secs_f64() * 1000.0;

    // Decode & register RAW in Engine
    let t_dec = Instant::now();
    let (img, rec) = eng.open(&src, &NoopStore).unwrap();
    let decode_ms = t_dec.elapsed().as_secs_f64() * 1000.0;

    let fit_scale = (PREVIEW_LONG / img.size.long_edge() as f32).min(1.0);

    // Stage 2: Binned quick develop (cold pipelines: first photo after launch)
    let t_s2 = Instant::now();
    let (s2_sz, _, _) = eng
        .render_pixels_native(
            &rec,
            RenderRequest::full(fit_scale)
                .develop_at(fit_scale)
                .binned(),
        )
        .unwrap();
    let stage2_cold_ms = t_s2.elapsed().as_secs_f64() * 1000.0;

    // Stage 3: Full-quality preview proxy (baseline path)
    let t_s3 = Instant::now();
    let (s3_sz, _, _) = eng
        .render_pixels_native(&rec, RenderRequest::full(fit_scale).develop_at(fit_scale))
        .unwrap();
    let stage3_dev_ms = t_s3.elapsed().as_secs_f64() * 1000.0;

    // Re-open with warm pipelines (typical photo-to-photo switch after launch).
    eng.clear_sources();
    let t_dec2 = Instant::now();
    let (_, rec2) = eng.open(&src, &NoopStore).unwrap();
    let decode_warm_ms = t_dec2.elapsed().as_secs_f64() * 1000.0;
    let t_s2_warm = Instant::now();
    let _ = eng
        .render_pixels_native(
            &rec2,
            RenderRequest::full(fit_scale)
                .develop_at(fit_scale)
                .binned(),
        )
        .unwrap();
    let stage2_warm_ms = t_s2_warm.elapsed().as_secs_f64() * 1000.0;
    let t_s3_warm = Instant::now();
    let _ = eng
        .render_pixels_native(&rec2, RenderRequest::full(fit_scale).develop_at(fit_scale))
        .unwrap();
    let stage3_warm_ms = t_s3_warm.elapsed().as_secs_f64() * 1000.0;
    let mut rec = rec2;

    println!("=== 50 MP Synthetic RAW Open (Time to First Pixels) ===");
    println!(
        "Stage 1 (Embedded JPEG {}×{}):        {stage1_ms:.1} ms",
        emb.0.w, emb.0.h
    );
    println!(
        "RAW decode (rawler + normalize):      {decode_ms:.1} ms (warm: {decode_warm_ms:.1} ms)"
    );
    println!(
        "Stage 2 (Binned develop {}×{}):       {stage2_warm_ms:.1} ms develop / {:.1} ms TTFP (cold shaders: {stage2_cold_ms:.1} ms / {:.1} ms TTFP)",
        s2_sz.w,
        s2_sz.h,
        decode_warm_ms + stage2_warm_ms,
        decode_ms + stage2_cold_ms
    );
    println!(
        "Stage 3 / Baseline ({}×{}):           {stage3_warm_ms:.1} ms develop / {:.1} ms TTFP (first run: {stage3_dev_ms:.1} ms / {:.1} ms TTFP)",
        s3_sz.w,
        s3_sz.h,
        decode_warm_ms + stage3_warm_ms,
        decode_ms + stage3_dev_ms
    );

    // ── Edit latency benchmark (with vs without quick pass) ─────────
    // Heavy realistic stack: Tone (exposure, contrast), Presence (clarity, dehaze) + sharpen.
    let exp_id = add_tool(&eng, &mut rec, "builtin.tone");
    set_group(&mut rec, exp_id, "tone", "contrast", 25.0);
    let presence_id = add_tool(&eng, &mut rec, "builtin.presence");
    set_group(&mut rec, presence_id, "presence", "clarity", 45.0);
    set_group(&mut rec, presence_id, "presence", "dehaze", 20.0);
    let sharpen_id = add_tool(&eng, &mut rec, "builtin.sharpen");
    rec.find_mut(sharpen_id)
        .unwrap()
        .params
        .set("amount", 90.0f32);
    rec.find_mut(sharpen_id)
        .unwrap()
        .params
        .set("radius", 2.0f32);

    // Warm shaders once.
    let quick_scale = (QUICK_LONG / img.size.long_edge() as f32).min(1.0);
    let _ = eng
        .render_pixels_native(&rec, RenderRequest::full(quick_scale).develop_at(fit_scale))
        .unwrap();
    let _ = eng
        .render_pixels_native(&rec, RenderRequest::full(fit_scale).develop_at(fit_scale))
        .unwrap();

    // Fit edit latencies (10 samples).
    let mut fit_quick_ms = Vec::new();
    let mut fit_final_ms = Vec::new();
    for i in 0..10 {
        let v = -1.0 + 0.25 * i as f32;
        set_group(&mut rec, exp_id, "tone", "exposure", v);
        let t = Instant::now();
        let _ = eng
            .render_pixels_native(&rec, RenderRequest::full(quick_scale).develop_at(fit_scale))
            .unwrap();
        fit_quick_ms.push(t.elapsed().as_secs_f64() * 1000.0);

        let t = Instant::now();
        let _ = eng
            .render_pixels_native(&rec, RenderRequest::full(fit_scale).develop_at(fit_scale))
            .unwrap();
        fit_final_ms.push(t.elapsed().as_secs_f64() * 1000.0);
    }

    // Zoomed 1:1 visible viewport (~1024×1024 at scale 1.0 -> ~512×512 at next-coarser scale 0.5).
    let roi = Rect::new(Pt::new(0.35, 0.25), Pt::new(0.475, 0.375)); // 1024×1024 at 8192 long edge
    let coarse_req = RenderRequest {
        roi: Some(roi),
        scale: 0.5,
        proxy_scale: Some(1.0),
        binned: false,
    };
    let target_req = RenderRequest {
        roi: Some(roi),
        scale: 1.0,
        proxy_scale: Some(1.0),
        binned: false,
    };
    // Warm shaders.
    let _ = eng.render_pixels_native(&rec, coarse_req).unwrap();
    let _ = eng.render_pixels_native(&rec, target_req).unwrap();

    let mut zoom_coarse_ms = Vec::new();
    let mut zoom_target_ms = Vec::new();
    for i in 0..10 {
        let v = -0.8 + 0.2 * i as f32;
        set_group(&mut rec, exp_id, "tone", "exposure", v);
        let t = Instant::now();
        let _ = eng.render_pixels_native(&rec, coarse_req).unwrap();
        zoom_coarse_ms.push(t.elapsed().as_secs_f64() * 1000.0);

        let t = Instant::now();
        let _ = eng.render_pixels_native(&rec, target_req).unwrap();
        zoom_target_ms.push(t.elapsed().as_secs_f64() * 1000.0);
    }

    let fq = median(fit_quick_ms);
    let ff = median(fit_final_ms);
    let zc = median(zoom_coarse_ms);
    let zt = median(zoom_target_ms);
    println!("\n=== Edit Latencies (50 MP RAW, exposure+tone+clarity+sharpen, median of 10) ===");
    println!("Fit quick pass (400 px):         {fq:.1} ms  (time to first edited pixels)");
    println!(
        "Fit Final (1600 px):             {ff:.1} ms  (without quick pass: {ff:.1} ms, total w/ quick: {:.1} ms)",
        fq + ff
    );
    println!("Zoomed coarse (L-1, ~512×512):   {zc:.1} ms  (time to first edited pixels)");
    println!(
        "Zoomed target (1:1, ~1024×1024): {zt:.1} ms  (without quick pass: {zt:.1} ms, total w/ quick: {:.1} ms)",
        zc + zt
    );
}
