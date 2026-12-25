use crate::common;
use common::*;
use prism_core::RenderScale;
use prism_core::color::WorkingSpace;
use prism_core::edit::{EditRecord, InstanceId, StackEntry};
use prism_core::host::{MlQuality, MlSetting, MlSettings};
use prism_core::render::{Coverage, Render};
use prism_core::tool::Caller;
use prism_core::tool::CpuImage;
use prism_core::{Combine, Engine, ParamValue, RenderRequest, Size};
use prism_tools::ai_mask::{MaskModels, MaskRunner, MattedTile, MattingModel, MlMask, SUBJECT};
use std::sync::{Arc, Mutex};

const W: u32 = 640;
const H: u32 = 480;
const THRESHOLD_MODEL: &str = "test.threshold";

fn inside(x: f32, y: f32) -> bool {
    (x - 300.0).powi(2) + (y - 250.0).powi(2) < 150.0f32.powi(2)
}

fn setup(name: &str) -> (prism_core::engine::KeyedEngine, Photo, Arc<Threshold>) {
    let prism_core::engine::KeyedEngine {
        engine: eng,
        host_data: key,
    } = keyed_engine();
    let runner = Arc::new(Threshold(Mutex::default()));
    eng.set_ml(
        Some(std::sync::Arc::new(MaskModels::new(runner.clone()))),
        &key,
    );
    let scene = |x: u32, y: u32| {
        let v = if inside(x as f32 + 0.5, y as f32 + 0.5) {
            0.5
        } else {
            0.03
        };
        [v; 3]
    };
    let rec = add_photo(&eng, rgb_source(name, Size::new(W, H), scene));
    (
        prism_core::engine::KeyedEngine {
            engine: eng,
            host_data: key,
        },
        rec,
        runner,
    )
}

fn add_subject(
    eng: &Engine,
    rec: &mut EditRecord,
    invert: bool,
    f: impl FnOnce(&mut prism_core::Params),
) -> (InstanceId, InstanceId) {
    let src = inst(eng, rec, SUBJECT, |p| {
        p.set("model", ParamValue::Text(THRESHOLD_MODEL.into()));
        f(p);
    });
    let src_id = src.id();
    let mut l = layer(src, Combine::Add);
    l.invert = invert;
    let ms = masked(rec, "subject", vec![l], vec![]);
    let id = ms.id();
    rec.edit(eng.registry(), |rec| {
        rec.push(prism_core::Place::Stack, StackEntry::Masked(ms))
    });
    (id, src_id)
}

fn mask(eng: &Engine, rec: &EditRecord, ms: InstanceId) -> Vec<f32> {
    let ((size, m), _) = eng
        .render(
            rec,
            &Render::preview(
                RenderRequest::full(RenderScale::SOURCE),
                prism_core::render::NEVER_STALE,
            ),
            Coverage(ms),
        )
        .unwrap();
    assert_eq!(size, Size::new(W, H));
    m
}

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

fn set(eng: &Engine, rec: &mut EditRecord, id: InstanceId, key: &str, v: f32) {
    rec.edit(eng.registry(), |rec| {
        rec.find_mut(id)
            .unwrap()
            .params_checked_on_drop(eng.registry())
            .set(key, v)
    });
}

#[test]
fn bake_runs_the_model_at_its_input_size_and_stores_a_u8_mask() {
    let (prism_core::engine::KeyedEngine { engine: eng, .. }, mut rec, runner) = setup("ai-bake");
    let (ms, src) = add_subject(&eng, &mut rec, false, |p| {
        p.set("quality", prism_core::params::OptionKey::new("best"))
    });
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
            MlQuality::Best,
            Size::new(MODEL_INPUT, 48)
        )]
    );
    let blob = rec.blobs().iter().next().unwrap().1;
    assert!(matches!(blob.data, prism_core::tool::BlobData::U8(_)));
    assert_eq!((blob.width, blob.height), (MODEL_INPUT, 48));
}

#[test]
fn a_cancelled_bake_stops_while_reading_its_input_and_runs_no_model() {
    let (prism_core::engine::KeyedEngine { engine: eng, .. }, mut rec, runner) =
        setup("ai-cancelled");
    let (_, src) = add_subject(&eng, &mut rec, false, |_| {});
    let cancelled = std::sync::Arc::new(std::sync::atomic::AtomicBool::new(true));
    let e = eng.bake(&rec, src, cancelled).unwrap_err();
    assert!(matches!(e, prism_core::EngineError::Abandoned), "{e}");
    assert!(runner.0.lock().unwrap().is_empty(), "the model never ran");
}

#[test]
fn bake_fails_without_a_model_or_a_runner() {
    let (prism_core::engine::KeyedEngine { engine: eng, .. }, mut rec, _) = setup("ai-no-model");
    let (_, src) = add_subject(&eng, &mut rec, false, |p| {
        p.set("model", ParamValue::Text(String::new()))
    });
    let e = eng.rebake(&mut rec, src).unwrap_err().to_string();
    assert!(e.contains("no model"), "{e}");

    let plain = engine();
    let mut rec = flat_record(&plain, "ai-no-runner", 0.5);
    let (_, src) = add_subject(&plain, &mut rec, false, |_| {});
    let e = plain.rebake(&mut rec, src).unwrap_err().to_string();
    assert!(
        e.contains("no subject model installed"),
        "without the app's models prism.ml has none installed: {e}"
    );
}

#[test]
fn guided_lift_follows_the_photo_edge() {
    let (prism_core::engine::KeyedEngine { engine: eng, .. }, mut rec, _) = setup("ai-guided");
    let (ms, src) = add_subject(&eng, &mut rec, false, |_| {});
    eng.rebake(&mut rec, src).unwrap();
    let guided = mask(&eng, &rec, ms);

    let blob = rec.blobs().iter().next().unwrap().1;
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
    let (prism_core::engine::KeyedEngine { engine: eng, .. }, mut rec, _) = setup("ai-background");
    let (subject, s1) = add_subject(&eng, &mut rec, false, |_| {});
    let (background, s2) = add_subject(&eng, &mut rec, true, |_| {});
    eng.rebake(&mut rec, s1).unwrap();
    eng.rebake(&mut rec, s2).unwrap();
    let (s, b) = (mask(&eng, &rec, subject), mask(&eng, &rec, background));
    assert!(s.iter().zip(&b).all(|(s, b)| (s + b - 1.0).abs() < 1e-5));
}

#[test]
fn fine_tune_controls_move_and_soften_the_edge() {
    let (prism_core::engine::KeyedEngine { engine: eng, .. }, mut rec, _) = setup("ai-tune");
    let (ms, src) = add_subject(&eng, &mut rec, false, |_| {});
    eng.rebake(&mut rec, src).unwrap();
    set(&eng, &mut rec, src, "feather", 8.0);
    let base = mask(&eng, &rec, ms);
    let sum = |m: &[f32]| m.iter().sum::<f32>();
    let soft = |m: &[f32]| m.iter().filter(|v| **v > 0.02 && **v < 0.98).count();

    set(&eng, &mut rec, src, "shift", 60.0);
    let grown = mask(&eng, &rec, ms);
    set(&eng, &mut rec, src, "shift", -60.0);
    let shrunk = mask(&eng, &rec, ms);
    assert!(sum(&grown) > sum(&base) && sum(&base) > sum(&shrunk));

    set(&eng, &mut rec, src, "shift", 0.0);
    set(&eng, &mut rec, src, "contrast", 90.0);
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

    set(&eng, &mut rec, src, "contrast", 0.0);
    set(&eng, &mut rec, src, "feather", 0.0);
    assert!(soft(&mask(&eng, &rec, ms)) < soft(&base), "feather softens");
}

#[test]
fn tiled_mask_equals_untiled_with_every_edge_control_at_export_and_preview_scales() {
    let model = Size::new(MODEL_INPUT, 48);
    for (blob, scale, max_tile) in [(model, 1.0, 192), (Size::new(W, H), 0.5, 192)] {
        let eng = ml_engine();
        let mut rec = colour_edge_photo(&eng, "ai-tiles");
        let (ms, src) = add_subject(&eng, &mut rec, false, |p| {
            p.set("feather", 6.0f32);
            p.set("shift", 40.0f32);
            p.set("contrast", 30.0f32);
        });
        bake_bitmap(&eng, &mut rec, src, blob, &soft_disc(blob, 4.0));
        let (_, whole) = mask_at(&eng, &rec, ms, scale);
        eng.set_max_tile(max_tile);
        eng.clear_caches();
        let ((_, tiled), stats) = eng
            .render(
                &rec,
                &Render::preview(
                    RenderRequest::full(RenderScale::new(scale)),
                    prism_core::render::NEVER_STALE,
                ),
                Coverage(ms),
            )
            .unwrap();
        assert!(stats.tiles > 1, "{stats:?}");
        let d = whole
            .iter()
            .zip(&tiled)
            .map(|(a, b)| (a - b).abs())
            .fold(0.0, f32::max);
        assert_eq!(d, 0.0, "{blob:?} mask at scale {scale}: max diff {d}");
    }
}

#[test]
fn upsampling_follows_an_edge_in_colour_alone() {
    let eng = ml_engine();
    let mut rec = colour_edge_photo(&eng, "ai-hue");
    let (ms, src) = add_subject(&eng, &mut rec, false, |_| {});
    let (bw, bh) = (MODEL_INPUT, 48);
    let blob = Size::new(bw, bh);
    bake_bitmap(&eng, &mut rec, src, blob, &disc_covering(blob));
    let e = error(&mask(&eng, &rec, ms));
    assert!(
        e < 0.003,
        "about 0.7 px off along the edge on average (bilinear: 3 px): error {e}"
    );
}

fn bake_bitmap(eng: &Engine, rec: &mut EditRecord, src: InstanceId, size: Size, values: &[f32]) {
    let subject = eng
        .registry()
        .tool(rec.find(src).unwrap().tool())
        .unwrap()
        .clone();
    rec.edit(eng.registry(), |rec| {
        rec.set_baked(
            &subject,
            src,
            Vec::new(),
            prism_core::tool::Recorded::reading_everything(vec![(
                "bitmap".into(),
                prism_core::tool::Blob {
                    width: size.w,
                    height: size.h,
                    channels: 1,
                    data: prism_core::tool::BlobData::u8_from(values),
                },
            )]),
        )
        .unwrap()
    });
}

fn mask_at(eng: &Engine, rec: &EditRecord, ms: InstanceId, scale: f32) -> (Size, Vec<f32>) {
    let (sized, _) = eng
        .render(
            rec,
            &Render::preview(
                RenderRequest::full(RenderScale::new(scale)),
                prism_core::render::NEVER_STALE,
            ),
            Coverage(ms),
        )
        .unwrap();
    sized
}

fn colour_edge_photo(eng: &Engine, name: &str) -> Photo {
    let k = 0.3 * 0.2126 / 0.7152;
    let scene = |x: u32, y: u32| {
        if inside(x as f32 + 0.5, y as f32 + 0.5) {
            [0.4, 0.1, 0.1]
        } else {
            [0.1, 0.1 + k, 0.1]
        }
    };
    add_photo(eng, rgb_source(name, Size::new(W, H), scene))
}

fn disc_covering(size: Size) -> Vec<f32> {
    let photo_px = W / size.w;
    assert_eq!(H / size.h, photo_px, "whole photo pixels in each texel");
    (0..size.h)
        .flat_map(|y| (0..size.w).map(move |x| (x, y)))
        .map(|(x, y)| {
            let hits = (0..photo_px * photo_px)
                .filter(|k| {
                    let px = (x * photo_px + k % photo_px, y * photo_px + k / photo_px);
                    inside(px.0 as f32 + 0.5, px.1 as f32 + 0.5)
                })
                .count();
            hits as f32 / (photo_px * photo_px) as f32
        })
        .collect()
}

fn soft_disc(size: Size, soft_photo_px: f32) -> Vec<f32> {
    let per_photo_px = W as f32 / size.w as f32;
    (0..size.h)
        .flat_map(|y| (0..size.w).map(move |x| (x, y)))
        .map(|(x, y)| {
            let at = [
                (x as f32 + 0.5) * per_photo_px,
                (y as f32 + 0.5) * per_photo_px,
            ];
            let outside = (at[0] - 300.0).hypot(at[1] - 250.0) - 150.0;
            (0.5 - outside / (2.0 * soft_photo_px)).clamp(0.0, 1.0)
        })
        .collect()
}

fn ml_engine() -> Engine {
    let prism_core::engine::KeyedEngine {
        engine: eng,
        host_data: key,
    } = keyed_engine();
    let runner = Arc::new(Threshold(Mutex::default()));
    eng.set_ml(Some(std::sync::Arc::new(MaskModels::new(runner))), &key);
    eng
}

fn box_shrunk(m: &[f32], size: Size, by: u32) -> Vec<f32> {
    let small = Size::new(size.w / by, size.h / by);
    (0..small.h)
        .flat_map(|y| (0..small.w).map(move |x| (x, y)))
        .map(|(x, y)| {
            let mut sum = 0.0;
            for j in 0..by {
                for i in 0..by {
                    sum += m[((y * by + j) * size.w + x * by + i) as usize];
                }
            }
            sum / (by * by) as f32
        })
        .collect()
}

#[test]
fn a_preview_smaller_than_the_mask_is_refined_like_the_export_shrunk_to_it() {
    const PREVIEW_SHRINK: u32 = 4;
    const BLOB_SHRINK: u32 = 2;
    const SOFT_PHOTO_PX: f32 = 4.0;
    let eng = ml_engine();
    let mut rec = colour_edge_photo(&eng, "ai-preview");
    let (ms, src) = add_subject(&eng, &mut rec, false, |_| {});
    let blob = Size::new(W / BLOB_SHRINK, H / BLOB_SHRINK);
    let soft = soft_disc(blob, SOFT_PHOTO_PX);
    bake_bitmap(&eng, &mut rec, src, blob, &soft);
    let (export_size, export) = mask_at(&eng, &rec, ms, 1.0);
    let (preview_size, preview) = mask_at(&eng, &rec, ms, 1.0 / PREVIEW_SHRINK as f32);
    assert_eq!(
        preview_size,
        Size::new(W / PREVIEW_SHRINK, H / PREVIEW_SHRINK)
    );
    let shrunk = box_shrunk(&export, export_size, PREVIEW_SHRINK);
    let truth = disc_covering(preview_size);
    let plain = box_shrunk(&soft, blob, PREVIEW_SHRINK / BLOB_SHRINK);
    let mean_off = |a: &[f32], b: &[f32]| {
        a.iter().zip(b).map(|(a, b)| (a - b).abs()).sum::<f32>() / a.len() as f32
    };
    let (refined, unrefined) = (mean_off(&preview, &truth), mean_off(&plain, &truth));
    assert!(
        refined < 0.9 * unrefined,
        "the preview follows the photo edge: {refined} vs {unrefined} unrefined"
    );
    let (apart, unrefined_apart) = (mean_off(&preview, &shrunk), mean_off(&plain, &shrunk));
    assert!(
        apart < unrefined_apart,
        "the preview is {apart} from the export shrunk, the unrefined mask {unrefined_apart}"
    );
}

#[test]
fn the_refined_mask_does_not_change_with_exposure_below_it() {
    let eng = ml_engine();
    let mut rec = colour_edge_photo(&eng, "ai-exposure");
    let (ms, src) = add_subject(&eng, &mut rec, false, |_| {});
    let blob = Size::new(MODEL_INPUT, 48);
    bake_bitmap(&eng, &mut rec, src, blob, &disc_covering(blob));
    let before = mask(&eng, &rec, ms);
    for ev in [-3.0f32, 2.0] {
        let tone = StackEntry::Tool(inst(&eng, &mut rec, "bitmvk.tone", |p| {
            set_field(p, "tone", "exposure", ev)
        }));
        let at = rec.clone();
        let mut exposed = at;
        exposed.edit(eng.registry(), |rec| {
            rec.insert(prism_core::Place::Stack, 0, tone)
        });
        let after = mask(&eng, &exposed, ms);
        let d = before
            .iter()
            .zip(&after)
            .map(|(a, b)| (a - b).abs())
            .fold(0.0, f32::max);
        assert!(d < 2e-3, "{ev} EV moves the mask by {d}");
    }
}

fn crossing_along_the_middle_row(m: &[f32]) -> f32 {
    let row = &m[250 * W as usize..251 * W as usize];
    let x = (400..W as usize - 1)
        .find(|&x| row[x] >= 0.5 && row[x + 1] < 0.5)
        .expect("the disc edge crosses the middle row");
    x as f32 + 0.5 + (row[x] - 0.5) / (row[x] - row[x + 1])
}

#[test]
fn shift_edge_moves_a_hard_edge_outward_and_inward_by_its_distance() {
    const SHIFT_PX_AT_FULL_STRENGTH: f32 = 0.01 * W as f32;
    let (prism_core::engine::KeyedEngine { engine: eng, .. }, mut rec, _) = setup("ai-shift");
    let (ms, src) = add_subject(&eng, &mut rec, false, |_| {});
    eng.rebake(&mut rec, src).unwrap();
    let still = crossing_along_the_middle_row(&mask(&eng, &rec, ms));
    for shift in [100.0f32, 50.0, -50.0, -100.0] {
        set(&eng, &mut rec, src, "shift", shift);
        let moved = crossing_along_the_middle_row(&mask(&eng, &rec, ms)) - still;
        let want = shift / 100.0 * SHIFT_PX_AT_FULL_STRENGTH;
        assert!(
            (moved - want).abs() < 0.5,
            "shift {shift} moved the edge {moved} px, not {want}"
        );
    }
}

struct Shrinking(Mutex<Vec<Size>>);

impl MaskRunner for Shrinking {
    fn input_size(&self, _: &prism_core::host::ModelId, _: MlQuality) -> Option<u32> {
        Some(MODEL_INPUT)
    }

    fn subject_models(&self) -> Vec<prism_core::host::ModelId> {
        vec![THRESHOLD_MODEL.into()]
    }

    fn run(
        &self,
        _: &prism_core::host::ModelId,
        _: MlQuality,
        image: &CpuImage,
        _: &WorkingSpace,
    ) -> Result<MlMask, String> {
        self.0.lock().unwrap().push(image.size);
        let (iw, ih) = (image.size.w as f32, image.size.h as f32);
        let s = MODEL_INPUT as f32 / iw.max(ih);
        let size = Size::new((iw * s).round() as u32, (ih * s).round() as u32);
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
        Ok(MlMask { size, values })
    }
}

fn stages(second_pass: bool, matting: bool) -> MlSettings {
    MlSettings {
        second_pass,
        matting,
        ..MlSettings::default()
    }
}

#[test]
fn two_pass_reruns_the_model_on_the_subject_crop() {
    let one_pass = |second_pass: bool| {
        let (
            prism_core::engine::KeyedEngine {
                engine: eng,
                host_data: key,
            },
            mut rec,
            _,
        ) = setup(&format!("ai-two-pass-{second_pass}"));
        let runner = Arc::new(Shrinking(Mutex::default()));
        eng.set_ml(
            Some(std::sync::Arc::new(
                MaskModels::new(runner.clone()).with_settings(stages(second_pass, false)),
            )),
            &key,
        );
        let (ms, src) = add_subject(&eng, &mut rec, false, |_| {});
        eng.rebake(&mut rec, src).unwrap();
        let blob = rec.blobs().iter().next().unwrap().1;
        let log = runner.0.lock().unwrap().clone();
        (log, (blob.width, blob.height), error(&mask(&eng, &rec, ms)))
    };
    let (log1, blob1, e1) = one_pass(false);
    let (log2, blob2, e2) = one_pass(true);
    assert_eq!(log1, vec![Size::new(W / 10, H / 10)]);
    assert_eq!(blob1, (MODEL_INPUT, 48));
    assert_eq!(
        log2,
        vec![Size::new(192, 144), Size::new(64, 64)],
        "rendered at 3× the model input. The disk spans 300 of 640 px, so its padded crop is \
         about 0.6 of the frame: the second pass sees it at the model's full 64 px, and the \
         bitmap is about 64 / 0.6 wide"
    );
    assert!(blob2.0 > blob1.0 * 3 / 2, "{blob2:?}");
    eprintln!("error one pass {e1}, two passes {e2}");
    assert!(e2 < 0.0015, "one pass {e1}, two passes {e2}");
}

struct WithMatting {
    input: u32,
    models: Vec<(&'static str, u32)>,
    answer: f32,
    trimap: bool,
    runs: Mutex<Vec<Size>>,
    mattes: Mutex<Vec<(String, Size, usize)>>,
}

impl WithMatting {
    fn new(input: u32, models: Vec<(&'static str, u32)>) -> Self {
        Self {
            input,
            models,
            answer: 0.5,
            trimap: true,
            runs: Mutex::default(),
            mattes: Mutex::default(),
        }
    }
}

impl MaskRunner for WithMatting {
    fn input_size(&self, _: &prism_core::host::ModelId, _: MlQuality) -> Option<u32> {
        Some(self.input)
    }

    fn subject_models(&self) -> Vec<prism_core::host::ModelId> {
        vec![THRESHOLD_MODEL.into()]
    }

    fn run(
        &self,
        _: &prism_core::host::ModelId,
        _: MlQuality,
        image: &CpuImage,
        _: &WorkingSpace,
    ) -> Result<MlMask, String> {
        self.runs.lock().unwrap().push(image.size);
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
        Ok(MlMask { size, values })
    }

    fn matting_models(&self) -> Vec<MattingModel> {
        (self.models.iter())
            .map(|(id, tile)| MattingModel {
                id: (*id).into(),
                tile: *tile,
            })
            .collect()
    }

    fn run_matting(
        &self,
        model: &prism_core::host::ModelId,
        image: &CpuImage,
        _: &WorkingSpace,
        dist: &[f32],
    ) -> Result<MattedTile, String> {
        self.mattes
            .lock()
            .unwrap()
            .push((model.to_string(), image.size, dist.len()));
        Ok(MattedTile {
            alpha: vec![self.answer; (image.size.w * image.size.h) as usize],
            trimap: self.trimap,
        })
    }
}

fn bake_matting(
    name: &str,
    runner: Arc<WithMatting>,
    second_pass: bool,
    matting_model: Option<&'static str>,
) -> (Size, Vec<u8>) {
    let (w, h) = (1200u32, 800u32);
    let prism_core::engine::KeyedEngine {
        engine: eng,
        host_data: key,
    } = keyed_engine();
    let settings = MlSettings {
        matting_model: matting_model.map(prism_core::host::ModelId::from),
        ..stages(second_pass, true)
    };
    eng.set_ml(
        Some(std::sync::Arc::new(
            MaskModels::new(runner).with_settings(settings),
        )),
        &key,
    );
    let scene = |x: u32, y: u32| {
        let d = ((x as f32 + 0.5 - 600.0).powi(2) + (y as f32 + 0.5 - 400.0).powi(2)).sqrt();
        [if d < 300.0 { 0.5 } else { 0.03 }; 3]
    };
    let mut rec = add_photo(&eng, rgb_source(name, Size::new(w, h), scene));
    let (_, src) = add_subject(&eng, &mut rec, false, |_| {});
    eng.rebake(&mut rec, src).unwrap();
    let blob = rec.blobs().iter().next().unwrap().1;
    let values = match &blob.data {
        prism_core::tool::BlobData::U8(v) => v.to_vec(),
        other => panic!("{other:?}"),
    };
    (Size::new(blob.width, blob.height), values)
}

#[test]
fn matting_refines_the_band_in_tiles_at_twice_the_model_input() {
    let runner = Arc::new(WithMatting::new(600, vec![("m512", 512), ("m1024", 1024)]));
    let (size, v) = bake_matting("ai-matting", runner.clone(), false, None);
    assert_eq!(*runner.runs.lock().unwrap(), [Size::new(1200, 800)]);
    assert_eq!(size, Size::new(1200, 800));
    let mattes = runner.mattes.lock().unwrap().clone();
    assert_eq!(
        mattes.len(),
        6,
        "A 3 × 2 grid of 512 px tiles; the disk's outline reaches all six"
    );
    assert!(
        (mattes.iter()).all(|m| *m == ("m512".into(), Size::new(512, 512), 2 * 512 * 512)),
        "{mattes:?}"
    );
    let at = |x: u32, y: u32| v[(y * 1200 + x) as usize];
    assert_eq!(at(600, 400), 255, "sure foreground");
    assert_eq!(at(20, 20), 0, "sure background");
    assert!(
        (127..=128).contains(&at(300, 400)),
        "on the outline (x = 300 at the centre row) the band holds the matting model's 0.5: {}",
        at(300, 400)
    );
    assert!((127..=128).contains(&at(310, 400)), "{}", at(310, 400));
}

#[test]
fn matting_is_skipped_without_a_model_and_follows_two_passes() {
    let runner = Arc::new(WithMatting::new(600, vec![]));
    let (size, _) = bake_matting("ai-matting-none", runner.clone(), false, None);
    assert_eq!(size, Size::new(600, 400));
    assert!(runner.mattes.lock().unwrap().is_empty());

    let runner = Arc::new(WithMatting::new(300, vec![("m512", 512)]));
    let (size, _) = bake_matting("ai-matting-two", runner.clone(), true, None);
    let runs = runner.runs.lock().unwrap().clone();
    assert_eq!(runs.len(), 2, "{runs:?}");
    assert_eq!(runs[0], Size::new(900, 600));
    assert_eq!(size, Size::new(900, 600));
    assert!(!runner.mattes.lock().unwrap().is_empty());
}

#[test]
fn a_photo_too_small_for_every_matting_file_is_baked_at_the_size_of_the_model() {
    let runner = Arc::new(WithMatting::new(600, vec![("m1024", 1024)]));
    let (size, _) = bake_matting("ai-matting-too-big", runner.clone(), false, None);
    assert!(
        runner.mattes.lock().unwrap().is_empty(),
        "a 1024 px tile is taller than the 1200 × 800 photo"
    );
    assert_eq!(*runner.runs.lock().unwrap(), [Size::new(600, 400)]);
    assert_eq!(size, Size::new(600, 400));
}

#[test]
fn matting_runs_the_preferred_file_when_it_fits() {
    let files = || vec![("fba", 512), ("modnet", 512), ("big", 1024)];
    let runner = Arc::new(WithMatting::new(600, files()));
    bake_matting("ai-matting-pick", runner.clone(), false, Some("modnet"));
    let mattes = runner.mattes.lock().unwrap().clone();
    assert!(
        !mattes.is_empty() && mattes.iter().all(|m| m.0 == "modnet"),
        "{mattes:?}"
    );

    let runner = Arc::new(WithMatting::new(600, files()));
    bake_matting("ai-matting-big", runner.clone(), false, Some("big"));
    let mattes = runner.mattes.lock().unwrap().clone();
    assert!(
        !mattes.is_empty() && mattes.iter().all(|m| m.0 == "fba"),
        "{mattes:?}"
    );
}

#[test]
fn a_tile_from_a_file_without_the_trimap_is_guarded_by_the_coarse_mask() {
    let runner = Arc::new(WithMatting {
        answer: 0.0,
        trimap: false,
        ..WithMatting::new(600, vec![("modnet", 512)])
    });
    let (_, v) = bake_matting("ai-matting-guard", runner, false, None);
    let at = |x: u32, y: u32| v[(y * 1200 + x) as usize];
    assert_eq!(
        at(310, 400),
        255,
        "the disk's outline is at x = 300 on the centre row; the band spans both sides: inside \
         the coarse subject"
    );
    assert_eq!(at(290, 400), 0, "outside it");

    let runner = Arc::new(WithMatting {
        answer: 0.0,
        ..WithMatting::new(600, vec![("fba", 512)])
    });
    let (_, v) = bake_matting("ai-matting-trusted", runner, false, None);
    assert_eq!(v[400 * 1200 + 310], 0);
}

#[test]
fn clearing_a_baked_blob_through_set_param_drops_the_blob() {
    let (prism_core::engine::KeyedEngine { engine: eng, .. }, mut rec, _) = setup("ai-clear-blob");
    let (_, src) = add_subject(&eng, &mut rec, false, |_| {});
    eng.rebake(&mut rec, src).unwrap();
    assert_eq!(rec.blobs().len(), 1);
    eng.set_param(
        Caller::Plan,
        &mut rec,
        src,
        prism_core::param_path!("bitmap"),
        ParamValue::Blob(None),
    )
    .unwrap();
    assert!(
        rec.blobs().is_empty(),
        "the blob no param references is gone"
    );
}

#[test]
fn a_subject_bake_reads_the_stage_settings_and_the_matting_model_only_when_it_mattes() {
    let read = |settings: MlSettings| {
        let (
            prism_core::engine::KeyedEngine {
                engine: eng,
                host_data: key,
            },
            mut rec,
            _,
        ) = setup("ai-reads");
        let runner = Arc::new(Threshold(Mutex::default()));
        eng.set_ml(
            Some(std::sync::Arc::new(
                MaskModels::new(runner).with_settings(settings),
            )),
            &key,
        );
        let (_, src) = add_subject(&eng, &mut rec, false, |_| {});
        let baked = eng.bake(&rec, src, Arc::default()).unwrap();
        baked.host.settings().collect::<Vec<_>>()
    };
    let unmatted = MlSettings {
        matting_model: Some("modnet".into()),
        ..stages(true, false)
    };
    assert_eq!(read(unmatted), [MlSetting::SecondPass, MlSetting::Matting]);
    assert_eq!(
        read(stages(false, true)),
        [
            MlSetting::SecondPass,
            MlSetting::Matting,
            MlSetting::MattingModel
        ]
    );
}

#[test]
fn quality_matches_the_manifest() {
    let def = builtin_variant(SUBJECT);
    let kind = &def.params.iter().find(|p| p.key == "quality").unwrap().kind;
    assert_option_enum_matches_manifest(
        kind,
        &MlQuality::ALL,
        MlQuality::key,
        prism_tools::ai_mask::DEFAULT_QUALITY,
        "quality",
    );
}

const BACKLIT_SKY: f32 = 0.9;
const DARK_HAIR: f32 = 0.04;
const HAIR_PAST_THE_HEAD_PX: f32 = 24.0;
const STRANDS_AROUND_THE_HEAD: f32 = 60.0;
const BRIGHTER_EV: f32 = 1.5;
const U8_LEVELS: f32 = 255.0;

fn hair_share(x: u32, y: u32) -> f32 {
    let (dx, dy) = (x as f32 + 0.5 - 300.0, y as f32 + 0.5 - 250.0);
    let past_the_head = dx.hypot(dy) - 150.0;
    if past_the_head <= 0.0 {
        return 1.0;
    }
    let thinning = (1.0 - past_the_head / HAIR_PAST_THE_HEAD_PX).max(0.0);
    let strand = 0.5 + 0.5 * (dy.atan2(dx) * STRANDS_AROUND_THE_HEAD).cos();
    ((thinning * strand) * U8_LEVELS).round() / U8_LEVELS
}

fn backlit_light(x: u32, y: u32) -> f32 {
    let a = hair_share(x, y);
    a * DARK_HAIR + (1.0 - a) * BACKLIT_SKY
}

fn hair_shares() -> Vec<f32> {
    (0..H)
        .flat_map(|y| (0..W).map(move |x| hair_share(x, y)))
        .collect()
}

fn backlit_photo(eng: &Engine) -> Photo {
    wide_gamut_record(eng, "backlit-hair", Size::new(W, H), |x, y| {
        [backlit_light(x, y); 3]
    })
}

fn backlit_portrait_exposed_through_its_matte(
    eng: &Engine,
    ev: f32,
    the_sky_instead: bool,
) -> (Photo, InstanceId) {
    let mut rec = backlit_photo(eng);
    let inside_the_mask = vec![exposed(eng, &mut rec, ev)];
    let subject = inst(eng, &mut rec, SUBJECT, |p| {
        p.set("model", ParamValue::Text(THRESHOLD_MODEL.into()))
    });
    let src = subject.id();
    let mut matte = layer(subject, Combine::Add);
    matte.invert = the_sky_instead;
    let ms = masked(&mut rec, "subject", vec![matte], inside_the_mask);
    let ms_id = ms.id();
    rec.edit(eng.registry(), |rec| {
        rec.push(prism_core::Place::Stack, StackEntry::Masked(ms))
    });
    bake_bitmap(eng, &mut rec, src, Size::new(W, H), &hair_shares());
    (rec, ms_id)
}

fn exposed(eng: &Engine, rec: &mut EditRecord, ev: f32) -> StackEntry {
    StackEntry::Tool(inst(eng, rec, "bitmvk.tone", |p| {
        set_field(p, "tone", "exposure", ev)
    }))
}

struct OffTheIdeal {
    through_the_plate: f32,
    photo_mixed_with_its_edit: f32,
}

fn between_the_strands(ev: f32, the_sky_instead: bool) -> OffTheIdeal {
    let eng = ml_engine();
    let (rec, ms) = backlit_portrait_exposed_through_its_matte(&eng, ev, the_sky_instead);
    let (through_the_plate, _, _) = working_pixels(&eng, &rec, RenderScale::SOURCE);
    let mask = mask(&eng, &rec, ms);
    let mut everywhere = backlit_photo(&eng);
    let edit = exposed(&eng, &mut everywhere, ev);
    everywhere.edit(eng.registry(), |rec| {
        rec.push(prism_core::Place::Stack, edit)
    });
    let (edited_everywhere, _, _) = working_pixels(&eng, &everywhere, RenderScale::SOURCE);
    let at = |x: u32, y: u32| (y * W + x) as usize;
    let (hair, sky) = match the_sky_instead {
        false => (through_the_plate[at(300, 250)][1], BACKLIT_SKY),
        true => (DARK_HAIR, through_the_plate[at(4, 4)][1]),
    };
    let solid_edited = if the_sky_instead {
        sky / BACKLIT_SKY
    } else {
        hair / DARK_HAIR
    };
    assert!(
        (solid_edited - ev.exp2()).abs() < 0.05,
        "where the matte is solid the edit is the {ev} EV exposure: {solid_edited}"
    );
    let (mut plate_off, mut photo_mixed_off, mut strands) = (0.0, 0.0, 0);
    for y in 0..H {
        for x in 0..W {
            let a = hair_share(x, y);
            if a <= 0.0 || a >= 1.0 {
                continue;
            }
            let i = at(x, y);
            let ideal = a * hair + (1.0 - a) * sky;
            let photo = backlit_light(x, y);
            let photo_mixed = photo + mask[i] * (edited_everywhere[i][1] - photo);
            photo_mixed_off += (photo_mixed - ideal).abs();
            plate_off += (through_the_plate[i][1] - ideal).abs();
            strands += 1;
        }
    }
    OffTheIdeal {
        through_the_plate: plate_off / strands as f32,
        photo_mixed_with_its_edit: photo_mixed_off / strands as f32,
    }
}

#[test]
fn brightening_backlit_hair_through_its_matte_brightens_the_hair_and_not_the_sky_between_it() {
    let off = between_the_strands(BRIGHTER_EV, false);
    assert!(
        off.through_the_plate < 0.25 * off.photo_mixed_with_its_edit,
        "between the strands the sky stays the sky: {} off the ideal against {} for the photo mixed with its brightened self",
        off.through_the_plate,
        off.photo_mixed_with_its_edit
    );
}

#[test]
fn darkening_the_sky_through_the_inverted_matte_darkens_the_sky_and_not_the_hair_in_it() {
    let off = between_the_strands(-BRIGHTER_EV, true);
    assert!(
        off.through_the_plate < 0.25 * off.photo_mixed_with_its_edit,
        "the strands keep their light: {} off the ideal against {} for the photo mixed with its darkened self",
        off.through_the_plate,
        off.photo_mixed_with_its_edit
    );
}

#[test]
fn a_decontaminated_subject_renders_the_same_in_tiles_as_whole() {
    for scale in [1.0, 0.5] {
        assert_tiles_render_like_the_whole(Size::new(W, H), 256, RenderScale::new(scale), |eng| {
            backlit_portrait_exposed_through_its_matte(eng, BRIGHTER_EV, false).0
        });
    }
}
