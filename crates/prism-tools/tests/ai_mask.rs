//! AI masks (`builtin.mask.subject`) with a stand-in model: the bake, the guided lift to
//! render resolution, the fine-tune controls, and tiling.

mod common;
use common::*;
use prism_core::color::WorkingSpace;
use prism_core::edit::{EditRecord, InstanceId, SourceId, StackEntry};
use prism_core::io::{SourceImage, SourcePixels};
use prism_core::tool::CpuImage;
use prism_core::{Combine, Engine, ParamValue, Primaries, RenderRequest, Size};
use prism_tools::ai_mask::{MaskModels, MaskRunner, ModelMask, Quality, Refine, SUBJECT};
use std::sync::{Arc, Mutex};

const W: u32 = 640;
const H: u32 = 480;
/// The stand-in model's input size: one mask texel covers 10 photo px.
const MODEL_INPUT: u32 = 64;

/// A disk: the "subject" on a dark background.
fn inside(x: f32, y: f32) -> bool {
    (x - 300.0).powi(2) + (y - 250.0).powi(2) < 150.0f32.powi(2)
}

/// Stand-in segmentation model: thresholds luminance, like a perfect model at its own
/// resolution. Logs the input sizes it was run at.
struct Threshold(Mutex<Vec<(String, Quality, Size)>>);

impl MaskRunner for Threshold {
    fn input_size(&self, model: &str, _: Quality) -> Option<u32> {
        (model == "test.threshold").then_some(MODEL_INPUT)
    }

    fn run(
        &self,
        model: &str,
        quality: Quality,
        image: &CpuImage,
        _: &WorkingSpace,
    ) -> Result<ModelMask, String> {
        self.0
            .lock()
            .unwrap()
            .push((model.into(), quality, image.size));
        Ok(ModelMask {
            size: image.size,
            values: image
                .data
                .iter()
                .map(|p| if p[1] > 0.2 { 1.0 } else { 0.0 })
                .collect(),
        })
    }
}

fn setup(name: &str) -> (Engine, EditRecord, Arc<Threshold>) {
    let eng = engine();
    let runner = Arc::new(Threshold(Mutex::default()));
    eng.set_tool_data(MaskModels::new(runner.clone()));
    let data = (0..H)
        .flat_map(|y| (0..W).map(move |x| (x, y)))
        .map(|(x, y)| {
            let v = if inside(x as f32 + 0.5, y as f32 + 0.5) {
                0.5
            } else {
                0.03
            };
            [v, v, v, 1.0]
        })
        .collect();
    let rec = eng
        .add_source(SourceImage::new(
            SourceId(name.into()),
            prism_core::util::hash_bytes(name.as_bytes()),
            Size::new(W, H),
            Primaries::REC709,
            SourcePixels::Rgb(data),
        ))
        .unwrap();
    (eng, rec, runner)
}

/// Adds a subject mask stack (inverted for Background) and returns (stack, layer source).
fn add_subject(
    eng: &Engine,
    rec: &mut EditRecord,
    invert: bool,
    f: impl FnOnce(&mut prism_core::Params),
) -> (InstanceId, InstanceId) {
    let src = inst(eng, rec, SUBJECT, |p| {
        p.set("model", ParamValue::Text("test.threshold".into()));
        f(p);
    });
    let src_id = src.id;
    let mut l = layer(src, Combine::Add);
    l.invert = invert;
    let ms = masked(rec, "subject", vec![l], vec![]);
    let id = ms.id;
    rec.stack.push(StackEntry::Masked(ms));
    (id, src_id)
}

fn mask(eng: &Engine, rec: &EditRecord, ms: InstanceId) -> Vec<f32> {
    let (size, m, _) = eng.render_mask(rec, ms, RenderRequest::full(1.0)).unwrap();
    assert_eq!(size, Size::new(W, H));
    m
}

/// Mean absolute difference from the true disk.
fn error(m: &[f32]) -> f32 {
    let mut e = 0.0;
    for y in 0..H {
        for x in 0..W {
            let t = inside(x as f32 + 0.5, y as f32 + 0.5) as u32 as f32;
            e += (m[(y * W + x) as usize] - t).abs();
        }
    }
    e / (W * H) as f32
}

fn set(rec: &mut EditRecord, id: InstanceId, key: &str, v: f32) {
    rec.find_mut(id).unwrap().params.set(key, v);
}

#[test]
fn bake_runs_the_model_at_its_input_size_and_stores_a_u8_mask() {
    let (eng, mut rec, runner) = setup("ai-bake");
    let (ms, src) = add_subject(&eng, &mut rec, false, |p| p.set("quality", 2usize));
    assert!(
        mask(&eng, &rec, ms).iter().all(|v| *v == 0.0),
        "not baked: empty"
    );
    eng.rebake(&mut rec, src).unwrap();
    let log = runner.0.lock().unwrap().clone();
    assert_eq!(
        log,
        vec![(
            "test.threshold".to_string(),
            Quality::Best,
            Size::new(MODEL_INPUT, 48)
        )]
    );
    let blob = rec.blobs.values().next().unwrap();
    assert!(matches!(blob.data, prism_core::tool::BlobData::U8(_)));
    assert_eq!((blob.width, blob.height), (MODEL_INPUT, 48));
}

#[test]
fn bake_fails_without_a_model_or_a_runner() {
    let (eng, mut rec, _) = setup("ai-no-model");
    let (_, src) = add_subject(&eng, &mut rec, false, |p| {
        p.set("model", ParamValue::Text(String::new()))
    });
    let e = eng.rebake(&mut rec, src).unwrap_err().to_string();
    assert!(e.contains("no model"), "{e}");

    let plain = engine();
    let mut rec = flat_record(&plain, "ai-no-runner", 0.5);
    let (_, src) = add_subject(&plain, &mut rec, false, |_| {});
    let e = plain.rebake(&mut rec, src).unwrap_err().to_string();
    assert!(e.contains("not available"), "{e}");
}

/// The photo-guided upsampling puts the 10 px mask texels' edge back on the photo's edge:
/// far closer to the true disk than the bilinear upscale of the same mask.
#[test]
fn guided_lift_follows_the_photo_edge() {
    let (eng, mut rec, _) = setup("ai-guided");
    let (ms, src) = add_subject(&eng, &mut rec, false, |_| {});
    eng.rebake(&mut rec, src).unwrap();
    let guided = mask(&eng, &rec, ms);

    let blob = rec.blobs.values().next().unwrap();
    let (bw, bh) = (blob.width as f32, blob.height as f32);
    let at = |x: i32, y: i32| {
        let x = x.clamp(0, bw as i32 - 1) as usize;
        let y = y.clamp(0, bh as i32 - 1) as usize;
        blob.data.get(y * bw as usize + x)
    };
    let bilinear: Vec<f32> = (0..H)
        .flat_map(|y| (0..W).map(move |x| (x, y)))
        .map(|(x, y)| {
            let p = [
                (x as f32 + 0.5) / W as f32 * bw - 0.5,
                (y as f32 + 0.5) / H as f32 * bh - 0.5,
            ];
            let (i, j) = (p[0].floor() as i32, p[1].floor() as i32);
            let (fx, fy) = (p[0] - p[0].floor(), p[1] - p[1].floor());
            let a = at(i, j) * (1.0 - fx) + at(i + 1, j) * fx;
            let b = at(i, j + 1) * (1.0 - fx) + at(i + 1, j + 1) * fx;
            a * (1.0 - fy) + b * fy
        })
        .collect();
    let (g, b) = (error(&guided), error(&bilinear));
    eprintln!("guided error {g}, bilinear {b}");
    assert!(g < 0.2 * b, "guided error {g}, bilinear {b}");
}

#[test]
fn background_is_the_subject_inverted() {
    let (eng, mut rec, _) = setup("ai-background");
    let (subject, s1) = add_subject(&eng, &mut rec, false, |_| {});
    let (background, s2) = add_subject(&eng, &mut rec, true, |_| {});
    eng.rebake(&mut rec, s1).unwrap();
    eng.rebake(&mut rec, s2).unwrap();
    let (s, b) = (mask(&eng, &rec, subject), mask(&eng, &rec, background));
    assert!(s.iter().zip(&b).all(|(s, b)| (s + b - 1.0).abs() < 1e-5));
}

#[test]
fn fine_tune_controls_move_and_soften_the_edge() {
    let (eng, mut rec, _) = setup("ai-tune");
    let (ms, src) = add_subject(&eng, &mut rec, false, |_| {});
    eng.rebake(&mut rec, src).unwrap();
    set(&mut rec, src, "feather", 8.0);
    let base = mask(&eng, &rec, ms);
    let sum = |m: &[f32]| m.iter().sum::<f32>();
    let soft = |m: &[f32]| m.iter().filter(|v| **v > 0.02 && **v < 0.98).count();

    set(&mut rec, src, "shift", 60.0);
    let grown = mask(&eng, &rec, ms);
    set(&mut rec, src, "shift", -60.0);
    let shrunk = mask(&eng, &rec, ms);
    assert!(sum(&grown) > sum(&base) && sum(&base) > sum(&shrunk));

    set(&mut rec, src, "shift", 0.0);
    set(&mut rec, src, "contrast", 90.0);
    let hard = mask(&eng, &rec, ms);
    assert!(
        soft(&hard) * 3 < soft(&base),
        "{} vs {}",
        soft(&hard),
        soft(&base)
    );
    assert!(
        (sum(&hard) - sum(&base)).abs() < 0.02 * sum(&base),
        "contrast keeps the edge"
    );

    set(&mut rec, src, "contrast", 0.0);
    set(&mut rec, src, "feather", 0.0);
    assert!(soft(&mask(&eng, &rec, ms)) < soft(&base), "feather softens");
}

/// Tiles see the same mask as one whole-frame pass (the halo covers every window).
#[test]
fn tiled_mask_equals_untiled() {
    let (eng, mut rec, _) = setup("ai-tiles");
    let (ms, src) = add_subject(&eng, &mut rec, false, |p| p.set("feather", 6.0f32));
    eng.rebake(&mut rec, src).unwrap();
    let whole = mask(&eng, &rec, ms);
    eng.set_max_tile(192);
    let (_, tiled, stats) = eng.render_mask(&rec, ms, RenderRequest::full(1.0)).unwrap();
    assert!(stats.tiles > 1, "{stats:?}");
    let d = whole
        .iter()
        .zip(&tiled)
        .map(|(a, b)| (a - b).abs())
        .fold(0.0, f32::max);
    assert!(d < 1e-4, "max diff {d}");
}

/// An edge in hue alone (equal luminance on both sides) is followed too.
#[test]
fn upsampling_follows_an_edge_in_colour_alone() {
    let eng = engine();
    let runner = Arc::new(Threshold(Mutex::default()));
    eng.set_tool_data(MaskModels::new(runner));
    // Rec.709 luminance of (0.4, 0.1, 0.1) and (0.1, 0.1+k, 0.1) match for k = 0.3 * 0.2126 / 0.7152.
    let k = 0.3 * 0.2126 / 0.7152;
    let data = (0..H)
        .flat_map(|y| (0..W).map(move |x| (x, y)))
        .map(|(x, y)| {
            if inside(x as f32 + 0.5, y as f32 + 0.5) {
                [0.4, 0.1, 0.1, 1.0]
            } else {
                [0.1, 0.1 + k, 0.1, 1.0]
            }
        })
        .collect();
    let mut rec = eng
        .add_source(SourceImage::new(
            SourceId("ai-hue".into()),
            1,
            Size::new(W, H),
            Primaries::REC709,
            SourcePixels::Rgb(data),
        ))
        .unwrap();
    let (ms, src) = add_subject(&eng, &mut rec, false, |_| {});
    // The model's mask, as a perfect 64×48 model would draw it: each texel's coverage.
    let (bw, bh) = (MODEL_INPUT, 48);
    let cover = (0..bh)
        .flat_map(|y| (0..bw).map(move |x| (x, y)))
        .map(|(x, y)| {
            let n = 10;
            let hits = (0..n * n)
                .filter(|k| inside((x * 10 + k % n) as f32 + 0.5, (y * 10 + k / n) as f32 + 0.5))
                .count();
            hits as f32 / (n * n) as f32
        })
        .collect::<Vec<f32>>();
    rec.set_baked(
        src,
        vec![(
            "bitmap".into(),
            prism_core::tool::Blob {
                width: bw,
                height: bh,
                channels: 1,
                data: prism_core::tool::BlobData::u8_from(&cover),
            },
        )],
    );
    let e = error(&mask(&eng, &rec, ms));
    // About 0.7 px off along the edge on average (bilinear: 3 px).
    assert!(e < 0.003, "error {e}");
}

/// Stand-in model that, like a real one, sees its input shrunk to `MODEL_INPUT` long edge
/// (each texel the mean disk coverage of its input px, read back from their grey level).
/// Logs its input sizes.
struct Shrinking(Mutex<Vec<Size>>);

impl MaskRunner for Shrinking {
    fn input_size(&self, _: &str, _: Quality) -> Option<u32> {
        Some(MODEL_INPUT)
    }

    fn run(
        &self,
        _: &str,
        _: Quality,
        image: &CpuImage,
        _: &WorkingSpace,
    ) -> Result<ModelMask, String> {
        self.0.lock().unwrap().push(image.size);
        let (iw, ih) = (image.size.w as f32, image.size.h as f32);
        let s = MODEL_INPUT as f32 / iw.max(ih);
        let size = Size::new((iw * s).round() as u32, (ih * s).round() as u32);
        // Exact box filter: each input px weighted by its overlap with the texel.
        let (sx, sy) = (iw / size.w as f32, ih / size.h as f32);
        let overlap = |a: f32, b: f32, i: u32| (b.min(i as f32 + 1.0) - a.max(i as f32)).max(0.0);
        let values = (0..size.h)
            .flat_map(|y| (0..size.w).map(move |x| (x, y)))
            .map(|(x, y)| {
                let (ax, bx) = (x as f32 * sx, (x + 1) as f32 * sx);
                let (ay, by) = (y as f32 * sy, (y + 1) as f32 * sy);
                let (mut hit, mut n) = (0.0, 0.0);
                for yy in ay as u32..(by.ceil() as u32).min(image.size.h) {
                    for xx in ax as u32..(bx.ceil() as u32).min(image.size.w) {
                        let w = overlap(ax, bx, xx) * overlap(ay, by, yy);
                        let g = image.data[(yy * image.size.w + xx) as usize][1];
                        hit += w * ((g - 0.03) / 0.47).clamp(0.0, 1.0);
                        n += w;
                    }
                }
                hit / n
            })
            .collect();
        Ok(ModelMask { size, values })
    }
}

/// Two passes: the second runs on the crop around the subject (its extremes plus padding)
/// at the model's full input size and gives a finer bitmap, set into the first without a
/// seam. (The guided lift puts this clean disk's edge in place from one pass already, so
/// the gain shows on real photos, not here.)
#[test]
fn two_pass_reruns_the_model_on_the_subject_crop() {
    let one_pass = |refine: Refine| {
        let (eng, mut rec, _) = setup(&format!("ai-two-pass-{refine:?}"));
        let runner = Arc::new(Shrinking(Mutex::default()));
        eng.set_tool_data(MaskModels {
            runner: runner.clone(),
            refine,
        });
        let (ms, src) = add_subject(&eng, &mut rec, false, |_| {});
        eng.rebake(&mut rec, src).unwrap();
        let blob = rec.blobs.values().next().unwrap();
        let log = runner.0.lock().unwrap().clone();
        (log, (blob.width, blob.height), error(&mask(&eng, &rec, ms)))
    };
    let (log1, blob1, e1) = one_pass(Refine::Off);
    let (log2, blob2, e2) = one_pass(Refine::TwoPass);
    assert_eq!(log1, vec![Size::new(W / 10, H / 10)]);
    assert_eq!(blob1, (MODEL_INPUT, 48));
    // Rendered at 3× the model input. The disk spans 300 of 640 px, so its padded crop is
    // about 0.6 of the frame: the second pass sees it at the model's full 64 px, and the
    // bitmap is about 64 / 0.6 wide.
    assert_eq!(log2, vec![Size::new(192, 144), Size::new(64, 64)]);
    assert!(blob2.0 > blob1.0 * 3 / 2, "{blob2:?}");
    // On this clean disk one pass is already on the edge; two must stay there too: no seam
    // or shift (1 px off all round would be 0.003).
    eprintln!("error one pass {e1}, two passes {e2}");
    assert!(e2 < 0.0015, "one pass {e1}, two passes {e2}");
}


/// Stand-in subject model (thresholds at its input size, long edge `input`) with a
/// stand-in matting model of tile size `tiles` that answers 0.5 everywhere. Logs the
/// subject runs' input sizes and each matting tile's (tile size, crop size, dist values).
struct WithMatting {
    input: u32,
    tiles: Vec<u32>,
    runs: Mutex<Vec<Size>>,
    mattes: Mutex<Vec<(u32, Size, usize)>>,
}

impl MaskRunner for WithMatting {
    fn input_size(&self, _: &str, _: Quality) -> Option<u32> {
        Some(self.input)
    }

    fn run(
        &self,
        _: &str,
        _: Quality,
        image: &CpuImage,
        _: &WorkingSpace,
    ) -> Result<ModelMask, String> {
        self.runs.lock().unwrap().push(image.size);
        // At the model's own resolution (long edge `input`), sampled at texel centres.
        let s = self.input as f32 / image.size.w.max(image.size.h) as f32;
        let size = Size::new(
            (image.size.w as f32 * s).round() as u32,
            (image.size.h as f32 * s).round() as u32,
        );
        let values = (0..size.h)
            .flat_map(|y| (0..size.w).map(move |x| (x, y)))
            .map(|(x, y)| {
                let ix = ((x as f32 + 0.5) / s) as u32;
                let iy = ((y as f32 + 0.5) / s) as u32;
                let p = image.data[(iy.min(image.size.h - 1) * image.size.w + ix) as usize];
                if p[1] > 0.2 { 1.0 } else { 0.0 }
            })
            .collect();
        Ok(ModelMask { size, values })
    }

    fn matting_tiles(&self) -> Vec<u32> {
        self.tiles.clone()
    }

    fn run_matting(
        &self,
        tile: u32,
        image: &CpuImage,
        _: &WorkingSpace,
        dist: &[f32],
    ) -> Result<Vec<f32>, String> {
        self.mattes
            .lock()
            .unwrap()
            .push((tile, image.size, dist.len()));
        Ok(vec![0.5; (tile * tile) as usize])
    }
}

/// Bakes a subject mask of a 1200×800 photo (a disk of radius 300 at its centre) with
/// `runner` and `refine`; returns the baked bitmap's size and values (0..255).
fn bake_matting(name: &str, runner: Arc<WithMatting>, refine: Refine) -> (Size, Vec<u8>) {
    let (w, h) = (1200u32, 800u32);
    let eng = engine();
    eng.set_tool_data(MaskModels { runner, refine });
    let data = (0..h)
        .flat_map(|y| (0..w).map(move |x| (x, y)))
        .map(|(x, y)| {
            let d = ((x as f32 + 0.5 - 600.0).powi(2) + (y as f32 + 0.5 - 400.0).powi(2)).sqrt();
            let v = if d < 300.0 { 0.5 } else { 0.03 };
            [v, v, v, 1.0]
        })
        .collect();
    let mut rec = eng
        .add_source(SourceImage::new(
            SourceId(name.into()),
            prism_core::util::hash_bytes(name.as_bytes()),
            Size::new(w, h),
            Primaries::REC709,
            SourcePixels::Rgb(data),
        ))
        .unwrap();
    let (_, src) = add_subject(&eng, &mut rec, false, |_| {});
    eng.rebake(&mut rec, src).unwrap();
    let blob = rec.blobs.values().next().unwrap();
    let values = match &blob.data {
        prism_core::tool::BlobData::U8(v) => v.to_vec(),
        other => panic!("{other:?}"),
    };
    (Size::new(blob.width, blob.height), values)
}

/// Matting: the bake asks for twice the model's input, runs the subject model, then the
/// matting model on the band's 512 px tiles (the photo's short side is under 1024), and
/// keeps its alpha in the band and 0 / 1 outside it.
#[test]
fn matting_refines_the_band_in_tiles_at_twice_the_model_input() {
    let runner = Arc::new(WithMatting {
        input: 600,
        tiles: vec![512, 1024],
        runs: Mutex::default(),
        mattes: Mutex::default(),
    });
    let (size, v) = bake_matting("ai-matting", runner.clone(), Refine::Matting);
    assert_eq!(*runner.runs.lock().unwrap(), [Size::new(1200, 800)]);
    assert_eq!(size, Size::new(1200, 800));
    let mattes = runner.mattes.lock().unwrap().clone();
    // A 3 × 2 grid of 512 px tiles; the disk's outline reaches all six.
    assert_eq!(mattes.len(), 6);
    assert!(
        (mattes.iter()).all(|m| *m == (512, Size::new(512, 512), 2 * 512 * 512)),
        "{mattes:?}"
    );
    let at = |x: u32, y: u32| v[(y * 1200 + x) as usize];
    assert_eq!(at(600, 400), 255, "sure foreground");
    assert_eq!(at(20, 20), 0, "sure background");
    // On the outline (x = 300 at the centre row) the band holds the matting model's 0.5.
    assert!((127..=128).contains(&at(300, 400)), "{}", at(300, 400));
    assert!((127..=128).contains(&at(310, 400)), "{}", at(310, 400));
}

/// Without a matting model, a matting bake is a plain one: the model's own input size and
/// no matting runs. Two passes plus matting runs both passes, then matting.
#[test]
fn matting_is_skipped_without_a_model_and_follows_two_passes() {
    let runner = Arc::new(WithMatting {
        input: 600,
        tiles: vec![],
        runs: Mutex::default(),
        mattes: Mutex::default(),
    });
    let (size, _) = bake_matting("ai-matting-none", runner.clone(), Refine::Matting);
    assert_eq!(size, Size::new(600, 400));
    assert!(runner.mattes.lock().unwrap().is_empty());

    let runner = Arc::new(WithMatting {
        input: 300,
        tiles: vec![512],
        runs: Mutex::default(),
        mattes: Mutex::default(),
    });
    let (size, _) = bake_matting("ai-matting-two", runner.clone(), Refine::TwoPassMatting);
    // Rendered at 3 × 300 = 900 px: two passes, then matting at that size.
    let runs = runner.runs.lock().unwrap().clone();
    assert_eq!(runs.len(), 2, "{runs:?}");
    assert_eq!(runs[0], Size::new(900, 600));
    assert_eq!(size, Size::new(900, 600));
    assert!(!runner.mattes.lock().unwrap().is_empty());
}
