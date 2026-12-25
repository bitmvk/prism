use super::*;
use crate::fit_size::{FitRoom, PreviewDetail};
use crate::geometry::{Aspect, ImageSize, StagePt, StageSize};
use crate::session::view::ViewTransform;
use crate::stage::{StageGeometry, ZoomView};
use prism_core::RenderScale;
use prism_core::edit::SourceId;
use prism_core::io::{Cfa, Mosaic, SourceImage, SourcePixels};
use std::time::Instant;

const PHONE_STAGE: StageSize = StageSize::new(390.0, 844.0);
const PHONE_DPI_SCALE: f32 = 3.0;
const SHARE_OF_THE_LEVEL_THE_ZOOM_SHOWS: f32 = 0.9;
const TILES_A_PAN_MOVES: u32 = 2;
const BENCHED_FRAME: ImageSize = ImageSize::new(8192, 6144);

type TileRange = (u32, u32, u32, u32);

struct Zoomed {
    level: u8,
    visible: TileRange,
    room: FitRoom,
}

struct Step {
    what: String,
    ms: f64,
    proxy_builds: u64,
    direct_develops: u64,
    submits: u64,
    bind_groups: u64,
    uploaded_mib: f64,
}

struct Bench {
    eng: Arc<prism_core::Engine>,
    rec: Arc<prism_core::edit::EditRecord>,
    pyramid: tiles::Pyramid,
    stage: StageGeometry,
    steps: Vec<Step>,
}

fn phone_stage() -> StageGeometry {
    let mut stage = StageGeometry::default();
    stage.sync_layout(PHONE_STAGE, PHONE_DPI_SCALE);
    stage
}

impl Bench {
    fn measure(&mut self, what: String, work: impl FnOnce(&Self)) {
        let before = self.eng.debug_stats();
        let t0 = Instant::now();
        work(self);
        self.eng.gpu().wait().expect("the GPU finishes the step");
        let ms = t0.elapsed().as_secs_f64() * 1000.0;
        let after = self.eng.debug_stats();
        let gpu = after.gpu - before.gpu;
        self.steps.push(Step {
            what,
            ms,
            proxy_builds: after.proxy_builds - before.proxy_builds,
            direct_develops: after.direct_develops - before.direct_develops,
            submits: gpu.submits,
            bind_groups: gpu.bind_groups_created,
            uploaded_mib: gpu.uploaded_payload_bytes as f64 / (1 << 20) as f64,
        });
    }

    fn at_fit(&self) -> ZoomView {
        ZoomView::of(self.stage, ViewTransform::FIT)
    }

    fn zoomed_to(&self, level: u8, pan_tiles: u32) -> Zoomed {
        let aspect = Aspect::of_frame(BENCHED_FRAME);
        let zoom = zoom_showing(&self.pyramid, self.stage, level, pan_tiles);
        Zoomed {
            level,
            visible: self
                .pyramid
                .visible_tile_range(level, zoom.visible_uv(aspect)),
            room: FitRoom::showing(zoom),
        }
    }

    fn batch(&self, z: &Zoomed, (tx0, tx1, ty0, ty1): TileRange) -> tiles::TileBatchJob {
        tiles::TileBatchJob {
            eng: self.eng.clone(),
            grid: tiles::TileGrid {
                namespace: tiles::TileNamespace::Edited,
                crop: None,
                frame_px: BENCHED_FRAME,
                level: z.level,
            },
            version: crate::document::DrawnVersion::next(),
            generation: 0,
            tx0,
            tx1,
            ty0,
            ty1,
            scale: RenderScale::new(self.pyramid.level_scale(z.level)),
            develop: self.pyramid.develop_scale(z.level, z.room),
            binned: false,
            rec: self.rec.clone(),
            session_id: crate::session::SessionId::default(),
            life: crate::session::Session::none(&crate::jobs::AppWake::default()).life(),
            is_visible: true,
            is_coarse_pass: false,
            quality: Quality::Final,
            live: None,
        }
    }

    fn render(&self, z: &Zoomed, range: TileRange) {
        tiles::render_tile_batch(&self.eng, &self.batch(z, range)).expect("the batch renders");
    }

    fn refresh_the_fit(&self, room: FitRoom) {
        let photo = crate::render::WholePhoto {
            rec: self.rec.clone(),
            shown: crate::render::Shown::Edit,
            generation: 1,
            quality: Quality::Final,
            crop_view: None,
            edit_rev: crate::document::DrawnVersion::next(),
            binned: false,
            live: None,
            detail: PreviewDetail {
                fit: room,
                interactive_long_edge: crate::render::PREVIEW_LONG_EDGE,
            },
            priority: crate::render::Priority::Visible,
        };
        (photo.render(&self.eng, prism_core::render::NEVER_STALE)).expect("the fit renders");
    }

    fn margin_rings(&self, z: &Zoomed) -> Vec<TileRange> {
        let (gx, gy) = self.pyramid.grid_dims(z.level);
        let (tx0, tx1, ty0, ty1) = z.visible;
        let (mx0, mx1) = (tx0.saturating_sub(1), (tx1 + 1).min(gx - 1));
        let mut rings = Vec::new();
        if ty0 > 0 {
            rings.push((mx0, mx1, ty0 - 1, ty0 - 1));
        }
        if ty1 + 1 < gy {
            rings.push((mx0, mx1, ty1 + 1, ty1 + 1));
        }
        if tx0 > 0 {
            rings.push((tx0 - 1, tx0 - 1, ty0, ty1));
        }
        if tx1 + 1 < gx {
            rings.push((tx1 + 1, tx1 + 1, ty0, ty1));
        }
        rings
    }

    fn raise_the_exposure(&mut self, exposure: f32) {
        let mut rec = (*self.rec).clone();
        let tone = ToolId::new("bitmvk.tone");
        let def = self.eng.registry().tool(&tone).expect("tone").clone();
        let at = self.eng.insert_index(&rec, &tone);
        let inst = rec.instance(&def);
        let id = inst.id();
        rec.edit(self.eng.registry(), |rec| {
            rec.insert(prism_core::Place::Stack, at, StackEntry::Tool(inst))
        });
        self.eng
            .set_param(
                prism_core::tool::Caller::Gesture,
                &mut rec,
                id,
                &prism_core::ParamPath::parse("tone.exposure").expect("a path"),
                ParamValue::Float(exposure),
            )
            .expect("the exposure is set");
        self.rec = Arc::new(rec);
    }

    fn zoom_in_to(&mut self, level: u8) {
        let z = self.zoomed_to(level, 0);
        let (tx0, tx1, ty0, ty1) = z.visible;
        self.measure(
            format!(
                "level {level} visible {}x{} tiles",
                tx1 - tx0 + 1,
                ty1 - ty0 + 1
            ),
            |b| b.render(&z, z.visible),
        );
        let rings = self.margin_rings(&z);
        self.measure(format!("level {level} {} margin rings", rings.len()), |b| {
            for ring in rings {
                b.render(&z, ring);
            }
        });
        let panned = self.zoomed_to(level, TILES_A_PAN_MOVES);
        self.measure(
            format!("level {level} pan by {TILES_A_PAN_MOVES} tiles"),
            |b| b.render(&panned, panned.visible),
        );
    }

    fn edit_then_pan_at(&mut self, level: u8) {
        self.raise_the_exposure(0.4);
        let z = self.zoomed_to(level, 0);
        self.measure("fit refresh after an edit".into(), |b| {
            b.refresh_the_fit(z.room)
        });
        self.measure(format!("level {level} visible after the edit"), |b| {
            b.render(&z, z.visible)
        });
        let panned = self.zoomed_to(level, 2 * TILES_A_PAN_MOVES);
        self.measure(format!("level {level} pan after the edit"), |b| {
            b.render(&panned, panned.visible)
        });
    }
}

fn zoom_showing(
    pyramid: &tiles::Pyramid,
    stage: StageGeometry,
    level: u8,
    pan_tiles: u32,
) -> ZoomView {
    let aspect = Aspect::of_frame(pyramid.frame_px);
    let fit = ZoomView::of(stage, ViewTransform::FIT);
    let displayed = pyramid.frame_px.width as f32
        * pyramid.level_scale(level)
        * SHARE_OF_THE_LEVEL_THE_ZOOM_SHOWS;
    let mut zoom = fit.with_zoom_pan(displayed / fit.displayed_width_px(aspect), StagePt::ORIGIN);
    let level_width_px = pyramid.level_dims(level).width as f32;
    let stage_pt_per_level_px = displayed / PHONE_DPI_SCALE / level_width_px;
    let pan_pt = (pan_tiles * tiles::TILE_PX) as f32 * stage_pt_per_level_px;
    zoom.pan_by(StagePt::new(-pan_pt, 0.0), aspect);
    assert_eq!(
        pyramid.target_level(zoom.displayed_width_px(aspect)),
        level,
        "the zoom shows the level it was made for"
    );
    zoom
}

#[test]
fn every_zoom_level_short_of_the_source_develops_at_least_at_its_own_scale() {
    let pyramid = tiles::Pyramid::new(BENCHED_FRAME);
    let fit_develop = FitRoom::UNMEASURED
        .develop_scale_of(prism_core::Size::new(
            BENCHED_FRAME.width,
            BENCHED_FRAME.height,
        ))
        .get();
    assert_eq!(
        pyramid.develop_scale(0, FitRoom::UNMEASURED).get(),
        fit_develop,
        "level 0 shares the Fit's proxy"
    );
    for level in 1..pyramid.max_level {
        assert_eq!(
            pyramid.develop_scale(level, FitRoom::UNMEASURED).get(),
            pyramid.level_scale(level).max(fit_develop),
            "level {level} develops a proxy its tiles sample without upsampling"
        );
    }
    assert_eq!(
        pyramid.develop_scale(pyramid.max_level, FitRoom::UNMEASURED),
        RenderScale::SOURCE,
        "the full-size level develops straight from the source"
    );
}

#[test]
fn a_fit_rendered_while_zoomed_develops_at_the_scale_the_tiles_show() {
    let pyramid = tiles::Pyramid::new(BENCHED_FRAME);
    let frame = prism_core::Size::new(BENCHED_FRAME.width, BENCHED_FRAME.height);
    let at_fit = FitRoom::showing(ZoomView::of(phone_stage(), ViewTransform::FIT));
    let fit_develop = at_fit.develop_scale_of(frame).get();
    for level in 1..pyramid.max_level {
        let zoomed = FitRoom::showing(zoom_showing(&pyramid, phone_stage(), level, 0));
        assert_eq!(
            zoomed.develop_scale_of(frame).get(),
            pyramid.develop_scale(level, zoomed).get(),
            "the Fit refreshed at level {level} keeps the tiles' proxy instead of thinning it"
        );
    }
    let at_full_size =
        FitRoom::showing(zoom_showing(&pyramid, phone_stage(), pyramid.max_level, 0));
    assert_eq!(
        at_full_size.develop_scale_of(frame).get(),
        fit_develop,
        "full-size tiles develop from the source, so the Fit keeps its own proxy"
    );
}

#[test]
fn a_raw_drag_on_dropped_tiles_develops_only_as_densely_as_the_dropped_level() {
    let pyramid = tiles::Pyramid::new(BENCHED_FRAME);
    let target = pyramid.max_level - 1;
    let zoomed = FitRoom::showing(zoom_showing(&pyramid, phone_stage(), target, 0));
    let dropped = target - crate::drag_detail::DragDetail::QUARTER.level_drop;
    let alone = pyramid.develop_scale_of_the_level_alone(dropped).get();
    assert_eq!(alone, pyramid.level_scale(dropped));
    assert!(
        alone < pyramid.develop_scale(dropped, zoomed).get(),
        "sharing the zoom's develop would redo the raw stage at the target's density"
    );
    assert_eq!(
        pyramid.develop_scale_of_the_level_alone(pyramid.max_level),
        RenderScale::SOURCE
    );
}

fn fifty_megapixel_mosaic() -> SourceImage {
    let ImageSize {
        width: w,
        height: h,
    } = BENCHED_FRAME;
    let data: Vec<f32> = (0..(w as usize * h as usize))
        .map(|i| {
            let (x, y) = (i % w as usize, i / w as usize);
            0.05 + 0.7 * ((x as f32 / w as f32) * 0.6 + (y as f32 / h as f32) * 0.4)
        })
        .collect();
    SourceImage::new(
        SourceId("bench-50mp-zoom-develop".into()),
        prism_core::util::hash_bytes(b"bench-50mp-zoom-develop-8192x6144"),
        prism_core::Size::new(w, h),
        prism_core::Primaries::REC709,
        SourcePixels::Mosaic(Mosaic {
            cfa: Cfa::bayer("RGGB"),
            data,
            wb: [1.0, 1.0, 1.0],
            cam_to_xyz: prism_core::Primaries::REC709.to_xyz(),
            noise: prism_core::NoiseModel::of_a_typical_sensor_at_base_iso(),
        }),
    )
}

#[test]
#[ignore]
fn perf_zoomed_tiles_develop_at_levels_one_and_two() {
    let keyed = crate::engine_host::make_engine(prism_core::testing::gpu()).expect("an engine");
    let eng = Arc::new(keyed.engine);
    eng.set_cache_budget(prism_core::engine::PHONE_CACHE_TOTAL);
    let (_source, mut rec) = eng
        .add_source(fifty_megapixel_mosaic())
        .expect("the source");
    rec.edit(eng.registry(), |rec| {
        crate::open::add_default_raw_tools(&eng, rec, &crate::open::DEFAULT_RAW_TOOLS)
    });
    let mut bench = Bench {
        eng: eng.clone(),
        rec: Arc::new(rec),
        pyramid: tiles::Pyramid::new(BENCHED_FRAME),
        stage: phone_stage(),
        steps: Vec::new(),
    };
    let fit = FitRoom::showing(bench.at_fit());
    bench.measure("fit preview".into(), |b| b.refresh_the_fit(fit));
    bench.zoom_in_to(1);
    bench.zoom_in_to(2);
    bench.edit_then_pan_at(2);
    bench.zoom_in_to(1);
    eprintln!("ZOOMED_TILE_DEVELOP_50MP:");
    for s in &bench.steps {
        eprintln!(
            "  {:<34} {:>8.1} ms | proxy_builds={} direct_develops={} submits={} bind_groups={} uploaded={:.1} MiB",
            s.what,
            s.ms,
            s.proxy_builds,
            s.direct_develops,
            s.submits,
            s.bind_groups,
            s.uploaded_mib
        );
    }
}
