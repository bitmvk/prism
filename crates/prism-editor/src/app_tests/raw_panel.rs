use super::*;
use prism_core::tool::Caller;

#[test]
fn raw_mosaic_offers_demosaic_choice() {
    use prism_core::io::{Cfa, Mosaic, SourceImage, SourcePixels};
    let mut rt = runtime();
    rt.frame(0.0);
    settle(&mut rt, "engine", |s| s.engine.get().is_some());
    let eng = rt.state.engine.cloned().unwrap();
    let cfa = Cfa::bayer("RGGB");
    let data = (0..96 * 64)
        .map(|i| 0.2 + 0.1 * ((i % 7) as f32 / 7.0))
        .collect();
    let (source, rec) = eng
        .add_source(SourceImage::new(
            SourceId("raw".into()),
            7,
            prism_core::Size::new(96, 64),
            prism_core::Primaries::REC709,
            SourcePixels::Mosaic(Mosaic {
                cfa,
                data,
                wb: [2.0, 1.0, 1.5],
                cam_to_xyz: prism_core::Primaries::REC709.to_xyz(),
                noise: prism_core::NoiseModel::of_a_typical_sensor_at_base_iso(),
            }),
        ))
        .unwrap();
    rt.update(|s, _| {
        s.land_an_open(Opened {
            source,
            rec,
            name: "raw".into(),
            session_id: s.session.id(),
            use_binned_stage: false,
            key: SourceId("test-key".into()),
            source_exif: None,
            contexts_not_followed: Vec::new(),
        })
    });
    settle(&mut rt, "render", |s| s.has_preview && idle(s));
    let bilinear = ToolId::new("bitmvk.demosaic.bilinear");
    rt.update(|s, _| {
        assert!(crate::raw_panel::set_demosaic(s, &bilinear));
    });
    settle(&mut rt, "render", idle);
    assert_eq!(
        rt.state
            .session
            .doc
            .rec()
            .unwrap()
            .raw()
            .as_ref()
            .unwrap()
            .demosaic
            .tool(),
        &bilinear
    );
    let demosaic = |rt: &Runtime<State>| {
        rt.state
            .session
            .doc
            .rec()
            .unwrap()
            .raw()
            .as_ref()
            .unwrap()
            .demosaic
            .tool()
            .clone()
    };
    tap(&mut rt, "undo");
    settle(&mut rt, "undone", idle);
    assert_ne!(demosaic(&rt), bilinear);
    tap(&mut rt, "redo");
    settle(&mut rt, "redone", idle);
    assert_eq!(demosaic(&rt), bilinear);
    assert!(
        !toast_text(&rt.state).contains("failed"),
        "{:?}",
        rt.state.toasts.shown()
    );

    rt.frame(0.0);
    assert_eq!(panel_view(&rt.state), PanelView::Hidden);
    tap(&mut rt, crate::tool_row::keys::RAW_TOOL);
    assert_eq!(panel_view(&rt.state), PanelView::Raw);
    settle(&mut rt, "raw render", idle);
    close_panel(&mut rt);
    assert_eq!(panel_view(&rt.state), PanelView::Hidden);
}

#[test]
fn raw_panel_toggles_vignette_correction_and_names_its_source() {
    use prism_core::io::{Cfa, LensInfo, Mosaic, SourceImage, SourcePixels};
    let mut rt = runtime();
    rt.frame(0.0);
    settle(&mut rt, "engine", |s| s.engine.get().is_some());
    let eng = rt.state.engine.cloned().unwrap();
    let mut img = SourceImage::new(
        SourceId("raw-lens".into()),
        11,
        prism_core::Size::new(96, 64),
        prism_core::Primaries::REC709,
        SourcePixels::Mosaic(Mosaic {
            cfa: Cfa::bayer("RGGB"),
            data: vec![0.2; 96 * 64],
            wb: [2.0, 1.0, 1.5],
            cam_to_xyz: prism_core::Primaries::REC709.to_xyz(),
            noise: prism_core::NoiseModel::of_a_typical_sensor_at_base_iso(),
        }),
    );
    img.lens = Some(Arc::new(LensInfo {
        camera_make: "Sony".into(),
        camera_model: "NEX-7".into(),
        lens_make: "Sony".into(),
        lens_model: "E 16mm F2.8".into(),
        focal_length: Some(16.0),
        f_number: Some(2.8),
        crop_factor: None,
    }));
    let (source, rec) = eng.add_source(img).unwrap();
    rt.update(|s, _| {
        s.land_an_open(Opened {
            source,
            rec,
            name: "raw".into(),
            session_id: s.session.id(),
            use_binned_stage: false,
            key: SourceId("test-key".into()),
            source_exif: None,
            contexts_not_followed: Vec::new(),
        })
    });
    settle(&mut rt, "render", |s| s.has_preview && idle(s));
    tap(&mut rt, crate::tool_row::keys::RAW_TOOL);
    assert_eq!(panel_view(&rt.state), PanelView::Raw);
    for _ in 0..60 {
        rt.frame(1.0 / 60.0);
    }
    let [_, y, _, h] = element_rect(&rt, crate::raw_panel::keys::RAW_VIGNETTE);
    assert!(y + h <= 844.0, "the switch fits on screen: {y} + {h}");
    assert!(
        texts(&rt)
            .iter()
            .any(|t| t == "Lens profile: Sony E 16mm f/2.8"),
        "{:?}",
        texts(&rt)
    );
    let vignette = ToolId::new("bitmvk.raw.vignette");
    let on = |rt: &Runtime<State>| {
        let raw = rt.state.session.doc.rec().unwrap().raw().unwrap();
        raw.tools.iter().filter(|t| t.tool() == &vignette).count()
    };
    assert_eq!(
        on(&rt),
        0,
        "not in a record made by the engine (the app adds it on open)"
    );
    tap(&mut rt, crate::raw_panel::keys::RAW_VIGNETTE);
    settle(&mut rt, "corrected render", idle);
    assert_eq!(on(&rt), 1);
    assert!(
        !toast_text(&rt.state).contains("failed"),
        "{:?}",
        rt.state.toasts.shown()
    );
    tap(&mut rt, crate::raw_panel::keys::RAW_VIGNETTE);
    settle(&mut rt, "uncorrected render", idle);
    assert_eq!(on(&rt), 0);
    tap(&mut rt, "undo");
    settle(&mut rt, "undone", idle);
    assert_eq!(on(&rt), 1);
}

#[test]
fn vignette_correction_reports_an_empty_estimate_as_unavailable() {
    use prism_core::io::{Cfa, Mosaic, SourceImage, SourcePixels};
    let mut rt = runtime();
    rt.frame(0.0);
    settle(&mut rt, "engine", |s| s.engine.get().is_some());
    let eng = rt.state.engine.cloned().unwrap();
    let (source, rec) = eng
        .add_source(SourceImage::new(
            SourceId("raw-flat".into()),
            12,
            prism_core::Size::new(96, 64),
            prism_core::Primaries::REC709,
            SourcePixels::Mosaic(Mosaic {
                cfa: Cfa::bayer("RGGB"),
                data: vec![0.2; 96 * 64],
                wb: [1.0, 1.0, 1.0],
                cam_to_xyz: prism_core::Primaries::REC709.to_xyz(),
                noise: prism_core::NoiseModel::of_a_typical_sensor_at_base_iso(),
            }),
        ))
        .unwrap();
    rt.update(|s, _| {
        s.land_an_open(Opened {
            source,
            rec,
            name: "raw".into(),
            session_id: s.session.id(),
            use_binned_stage: false,
            key: SourceId("test-key".into()),
            source_exif: None,
            contexts_not_followed: Vec::new(),
        })
    });
    settle(&mut rt, "render", |s| s.has_preview && idle(s));
    tap(&mut rt, crate::tool_row::keys::RAW_TOOL);
    for _ in 0..60 {
        rt.frame(1.0 / 60.0);
    }
    assert!(
        texts(&rt).iter().any(|t| t == "Estimated"),
        "{:?}",
        texts(&rt)
    );
    tap(&mut rt, crate::raw_panel::keys::RAW_VIGNETTE);
    settle(&mut rt, "corrected render", idle);
    rt.frame(1.0 / 60.0);
    assert!(
        texts(&rt).iter().any(|t| t == "Unavailable"),
        "{:?}",
        texts(&rt)
    );
}

#[test]
fn vignette_correction_is_on_for_newly_opened_raws() {
    let mut rt = runtime();
    rt.frame(0.0);
    settle(&mut rt, "engine", |s| s.engine.get().is_some());
    open_via(&mut rt, "new.dng", synthetic_dng(400, 300));
    settle(&mut rt, "raw open", |s| s.has_preview && idle(s));
    let vignette = |rt: &Runtime<State>| {
        let raw = rt.state.session.doc.rec().unwrap().raw().unwrap();
        raw.tools
            .iter()
            .filter(|t| t.tool().0 == VIGNETTE_CORRECTION)
            .count()
    };
    assert_eq!(vignette(&rt), 1);
    assert_eq!(
        rt.state.session.doc.history().len(history::Dir::Undo),
        0,
        "part of the opened record"
    );
    tap(&mut rt, crate::tool_row::keys::RAW_TOOL);
    for _ in 0..60 {
        rt.frame(1.0 / 60.0);
    }
    let switch = |rt: &Runtime<State>, key: &str| {
        let raw = rt.state.session.doc.rec().unwrap().raw().unwrap();
        let t = raw.tools.iter().find(|t| t.tool().0 == VIGNETTE_CORRECTION);
        t.and_then(|t| t.params().at_as::<bool>(&prism_core::ParamPath::key(key)))
    };
    for key in ["vignetting", "distortion", "chromatic_aberration"] {
        assert_eq!(switch(&rt, key), Some(true), "{key} starts on");
    }
    assert!(
        texts(&rt).iter().any(|t| t == "Not in this file"),
        "{:?}",
        texts(&rt)
    );
    reveal_panel_row(&mut rt, "raw-distortion");
    tap(&mut rt, "raw-distortion");
    settle(&mut rt, "unavailable", idle);
    assert_eq!(switch(&rt, "distortion"), Some(true), "nothing to press");
    assert_eq!(rt.state.session.doc.history().len(history::Dir::Undo), 0);
    reveal_panel_row(&mut rt, crate::raw_panel::keys::RAW_VIGNETTE);
    tap(&mut rt, crate::raw_panel::keys::RAW_VIGNETTE);
    settle(&mut rt, "uncorrected", idle);
    assert_eq!(vignette(&rt), 0, "the last switch removes the tool");
    tap(&mut rt, crate::raw_panel::keys::RAW_VIGNETTE);
    settle(&mut rt, "corrected", idle);
    assert_eq!(vignette(&rt), 1);
    assert_eq!(switch(&rt, "vignetting"), Some(true));
    assert_eq!(
        switch(&rt, "distortion"),
        Some(false),
        "only the tapped switch"
    );
    open_via(&mut rt, "test.png", photo_png());
    settle(&mut rt, "png open", |s| s.has_preview && idle(s));
    assert!(rt.state.session.doc.rec().unwrap().raw().is_none());
}

#[test]
fn newly_opened_raws_denoise_the_mosaic_first_under_a_raw_panel_slider() {
    let mut rt = runtime();
    rt.frame(0.0);
    settle(&mut rt, "engine", |s| s.engine.get().is_some());
    open_via(&mut rt, "new.dng", synthetic_dng(400, 300));
    settle(&mut rt, "raw open", |s| s.has_preview && idle(s));
    let raw_tools = |rt: &Runtime<State>| -> Vec<String> {
        let raw = rt.state.session.doc.rec().unwrap().raw().unwrap();
        raw.tools.iter().map(|t| t.tool().0.to_string()).collect()
    };
    assert_eq!(
        raw_tools(&rt),
        [crate::raw_panel::RAW_NOISE_REDUCTION, VIGNETTE_CORRECTION],
        "the mosaic is denoised before the lens gain lifts its corners"
    );
    let raw = rt.state.session.doc.rec().unwrap().raw().unwrap();
    let id = raw.tools[0].id();
    let strength = ParamPath::key("strength");
    let opened_strength = current_scalar(&rt.state, id, &strength).expect("a strength");
    assert!(opened_strength > 0.0, "raws open denoised");
    assert_eq!(rt.state.session.doc.history().len(history::Dir::Undo), 0);

    tap(&mut rt, crate::tool_row::keys::RAW_TOOL);
    for _ in 0..60 {
        rt.frame(1.0 / 60.0);
    }
    reveal_panel_row(&mut rt, crate::raw_panel::keys::RAW_NOISE_REDUCTION);
    let (cx, cy) = rt
        .find(&param_key(id, &strength))
        .expect("the raw panel shows the noise reduction slider");
    rt.pointer_down(cx, cy);
    for step in 1..=10 {
        rt.pointer_move(cx - 100.0 * step as f32, cy);
        rt.frame(1.0 / 60.0);
    }
    rt.pointer_up(cx - 1000.0, cy);
    settle(&mut rt, "slid off", idle);
    assert_eq!(
        current_scalar(&rt.state, id, &strength),
        Some(0.0),
        "sliding to the left end turns raw noise reduction off"
    );
    assert_eq!(rt.state.session.doc.history().len(history::Dir::Undo), 1);
    assert!(
        rt.state.session.doc.rec().unwrap().stack().is_empty(),
        "the slider edits the raw stage, not the stack"
    );

    open_via(&mut rt, "test.png", photo_png());
    settle(&mut rt, "png open", |s| s.has_preview && idle(s));
    assert!(
        rt.find(&param_key(id, &strength)).is_none(),
        "pictures have no raw stage to denoise"
    );
}

fn warped_raw(eng: &Engine) -> (prism_core::Source, EditRecord, InstanceId, InstanceId) {
    use prism_core::io::{Cfa, LensWarp, Mosaic, SourceImage, SourcePixels};
    let mut img = SourceImage::new(
        SourceId("raw-warped".into()),
        hash_bytes(b"raw-warped"),
        prism_core::Size::new(96, 64),
        prism_core::Primaries::REC709,
        SourcePixels::Mosaic(Mosaic {
            cfa: Cfa::bayer("RGGB"),
            data: vec![0.2; 96 * 64],
            wb: [2.0, 1.0, 1.5],
            cam_to_xyz: prism_core::Primaries::REC709.to_xyz(),
            noise: prism_core::NoiseModel::of_a_typical_sensor_at_base_iso(),
        }),
    );
    let g = |r: f32| 1.0 + 0.08 * r * r;
    let table = |f: &dyn Fn(f32) -> f32| (0..33).map(|i| f(i as f32 / 32.0)).collect();
    img.lens_warp = Some(Arc::new(LensWarp::for_tests(
        [0.5, 0.5],
        [
            table(&|r| g(r) * (1.0 + 0.002 * r * r)),
            table(&g),
            table(&|r| g(r) * (1.0 - 0.002 * r * r)),
        ],
    )));
    let (source, mut rec) = eng.add_source(img).unwrap();
    rec.edit(eng.registry(), |rec| {
        add_default_raw_tools(eng, rec, &DEFAULT_RAW_TOOLS)
    });
    let geometry = eng
        .registry()
        .tool(&ToolId::new("bitmvk.geometry"))
        .unwrap()
        .clone();
    let mut manual = rec.instance(&geometry);
    let set = |i: &mut prism_core::edit::Instance, k: &str, v: ParamValue| {
        let mut params = i.params_checked_on_drop(eng.registry());
        let Some(ParamValue::Struct(m)) = params.value_mut("geometry") else {
            panic!("geometry struct");
        };
        m.insert(k.into(), v);
    };
    set(&mut manual, "scale", ParamValue::Float(150.0));
    set(&mut manual, "scale_manual", ParamValue::Bool(true));
    set(&mut manual, "constrain", ParamValue::Bool(true));
    let auto = rec.instance(&geometry);
    let ids = (manual.id(), auto.id());
    rec.edit(eng.registry(), |rec| {
        rec.push(Place::Stack, StackEntry::Tool(manual));
        rec.push(Place::Stack, StackEntry::Tool(auto));
    });
    (source, rec, ids.0, ids.1)
}

#[test]
fn lens_switches_follow_the_files_data_and_a_constrained_crop_follows_the_lens() {
    let mut rt = runtime();
    rt.frame(0.0);
    settle(&mut rt, "engine", |s| s.engine.get().is_some());
    let eng = rt.state.engine.cloned().unwrap();
    let (source, rec, manual, auto) = warped_raw(&eng);
    rt.update(|s, _| {
        s.land_an_open(Opened {
            source,
            rec,
            name: "warped".into(),
            session_id: s.session.id(),
            use_binned_stage: false,
            key: SourceId("test-key".into()),
            source_exif: None,
            contexts_not_followed: Vec::new(),
        })
    });
    settle(&mut rt, "render", |s| s.has_preview && idle(s));
    tap(&mut rt, crate::tool_row::keys::RAW_TOOL);
    for _ in 0..60 {
        rt.frame(1.0 / 60.0);
    }
    let camera = texts(&rt).iter().filter(|t| *t == "Camera data").count();
    assert_eq!(camera, 2, "{:?}", texts(&rt));
    let scale = |rt: &Runtime<State>, id| {
        rt.state
            .session
            .doc
            .rec()
            .unwrap()
            .find(id)
            .unwrap()
            .params()
            .at_as::<f32>(param_path!("geometry.scale"))
            .unwrap()
    };
    let press = |rt: &mut Runtime<State>, key: &str| {
        reveal_panel_row(rt, key);
        tap(rt, key);
        settle(rt, key, idle);
    };
    assert_eq!(
        scale(&rt, auto),
        100.0,
        "the photo opens as saved, unfitted to the distortion already on"
    );
    press(&mut rt, "raw-chromatic-aberration");
    let fitted_on_opening = scale(&rt, auto);
    assert!(
        fitted_on_opening > 100.5,
        "a CA toggle changes the lens warp, so an automatic Scale refits to the distortion in force: {fitted_on_opening}"
    );
    press(&mut rt, "raw-distortion");
    assert!(
        (scale(&rt, auto) - 100.0).abs() < 0.01,
        "without distortion nothing needs a zoom: {}",
        scale(&rt, auto)
    );
    assert_eq!(scale(&rt, manual), 150.0);
    press(&mut rt, "raw-distortion");
    let fitted = scale(&rt, auto);
    assert!(fitted > 100.5, "refit to {fitted}");
    assert_eq!(
        scale(&rt, manual),
        150.0,
        "a hand-set Scale is never lowered"
    );
    press(&mut rt, "raw-distortion");
    assert!(
        (scale(&rt, auto) - 100.0).abs() < 0.01,
        "an automatic Scale refits back: {fitted} -> {}",
        scale(&rt, auto)
    );
    assert_eq!(scale(&rt, manual), 150.0);
    let count = |rt: &Runtime<State>| {
        let raw = rt.state.session.doc.rec().unwrap().raw().unwrap();
        raw.tools
            .iter()
            .filter(|t| t.tool().0 == VIGNETTE_CORRECTION)
            .count()
    };
    press(&mut rt, crate::raw_panel::keys::RAW_VIGNETTE);
    assert_eq!(count(&rt), 0, "the last switch removes the tool");
    press(&mut rt, "raw-chromatic-aberration");
    assert_eq!(count(&rt), 1);
}

fn lens_xml(k1: f32) -> String {
    format!(
        r#"<?xml version="1.0"?>
<!DOCTYPE lensdatabase SYSTEM "lensfun-database.dtd">
<lensdatabase version="2">
    <camera><maker>Testmaker</maker><model>TC-1</model><mount>Test Mount</mount>
        <cropfactor>1.5</cropfactor></camera>
    <lens><maker>Testmaker</maker><model>TM 50mm f/2</model><mount>Test Mount</mount>
        <cropfactor>1.5</cropfactor><calibration>
        <vignetting model="pa" focal="50" aperture="2" distance="1000" k1="{k1}" k2="0" k3="0"/>
    </calibration></lens>
</lensdatabase>"#
    )
}

fn vignette_correction_of(rec: &EditRecord) -> &prism_core::edit::Instance {
    (rec.raw().expect("a raw record").tools.iter())
        .find(|t| t.tool().0 == VIGNETTE_CORRECTION)
        .expect("the raw record corrects vignetting")
}

fn testmaker_raw(eng: &Engine, id: &str) -> (prism_core::Source, EditRecord) {
    use prism_core::io::{Cfa, LensInfo, Mosaic, SourceImage, SourcePixels};
    let mut img = SourceImage::new(
        SourceId(id.into()),
        hash_bytes(id.as_bytes()),
        prism_core::Size::new(96, 64),
        prism_core::Primaries::REC709,
        SourcePixels::Mosaic(Mosaic {
            cfa: Cfa::bayer("RGGB"),
            data: vec![0.2; 96 * 64],
            wb: [2.0, 1.0, 1.5],
            cam_to_xyz: prism_core::Primaries::REC709.to_xyz(),
            noise: prism_core::NoiseModel::of_a_typical_sensor_at_base_iso(),
        }),
    );
    img.lens = Some(Arc::new(LensInfo {
        camera_make: "Testmaker".into(),
        camera_model: "TC-1".into(),
        lens_make: "Testmaker".into(),
        lens_model: "TM 50mm f/2".into(),
        focal_length: Some(50.0),
        f_number: Some(2.0),
        crop_factor: None,
    }));
    let (source, mut rec) = eng.add_source(img).unwrap();
    rec.edit(eng.registry(), |rec| {
        add_default_raw_tools(eng, rec, &DEFAULT_RAW_TOOLS)
    });
    (source, rec)
}

#[test]
fn app_data_keeps_lens_profiles_and_settings_in_its_folder() {
    use crate::app_data::AppData;
    let dir = crate::masks::tests::temp_app_dir("app-data");
    let wake = crate::jobs::AppWake::default();
    let mut data = AppData::load(Some(&dir), &wake);
    assert!(data.lens_profiles().is_empty());
    assert!(!data.hide_first_layer_warning());

    let err = data
        .add_lens_profile("notes.xml", b"just text")
        .unwrap_err();
    assert!(err.contains("not valid XML"), "{err}");
    assert!(
        data.add_lens_profile("x.xml", &[0xff, 0xfe, 0])
            .unwrap_err()
            .contains("not a text")
    );
    assert!(data.lens_profiles().is_empty());
    assert!(!dir.join("lens-profiles/notes.xml").exists());

    let name = data
        .add_lens_profile("../My Lens.XML", lens_xml(-0.3).as_bytes())
        .unwrap();
    assert_eq!(name, "My Lens.xml");
    assert_eq!(
        std::fs::read_to_string(dir.join("lens-profiles/My Lens.xml")).unwrap(),
        lens_xml(-0.3)
    );
    data.add_lens_profile("My Lens.xml", lens_xml(-0.4).as_bytes())
        .unwrap();
    data.add_lens_profile("a.xml", lens_xml(-0.5).as_bytes())
        .unwrap();
    data.set_hide_first_layer_warning();
    assert!(data.writer.flush(0.0).is_empty());

    std::fs::write(dir.join("lens-profiles/broken.xml"), "<lensdatabase>").unwrap();
    let mut data = AppData::load(Some(&dir), &wake);
    let names: Vec<&str> = data
        .lens_profiles()
        .iter()
        .map(|f| f.name.as_str())
        .collect();
    assert_eq!(names, ["My Lens.xml", "a.xml", "broken.xml"]);
    assert!(data.lens_profiles()[2].profiles.is_err());
    let k1 = data.lens_profiles()[0]
        .profiles
        .as_ref()
        .unwrap()
        .db()
        .lenses[0]
        .entries[0]
        .k_r1_at_calibration_crop_corners[0];
    assert_eq!(k1, -0.4);
    assert!(data.hide_first_layer_warning());
    let prism_core::engine::KeyedEngine {
        engine: eng,
        host_data: key,
    } = make_engine(prism_core::testing::gpu()).unwrap();
    data.apply_lens_profiles(&eng, &key);

    data.remove_lens_profile("broken.xml").unwrap();
    data.remove_lens_profile("a.xml").unwrap();
    assert!(!dir.join("lens-profiles/a.xml").exists());
    let data = AppData::load(Some(&dir), &wake);
    let names: Vec<&str> = data
        .lens_profiles()
        .iter()
        .map(|f| f.name.as_str())
        .collect();
    assert_eq!(names, ["My Lens.xml"]);
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn raw_panel_imports_and_deletes_lens_profiles() {
    use crate::app_data::AppData;
    let dir = crate::masks::tests::temp_app_dir("lens-profiles-ui");
    let mut rt = runtime();
    rt.frame(0.0);
    settle(&mut rt, "engine", |s| s.engine.get().is_some());
    rt.update(|s, _| s.app_data = AppData::load(Some(&dir), &s.wake));
    let eng = rt.state.engine.cloned().unwrap();
    let (source, rec) = testmaker_raw(&eng, "raw-testmaker");
    rt.update(|s, _| {
        s.land_an_open(Opened {
            source,
            rec,
            name: "raw".into(),
            session_id: s.session.id(),
            use_binned_stage: false,
            key: SourceId("test-key".into()),
            source_exif: None,
            contexts_not_followed: Vec::new(),
        })
    });
    settle(&mut rt, "render", |s| s.has_preview && idle(s));
    let steps = |rt: &Runtime<State>| rt.state.session.doc.history().len(history::Dir::Undo);
    tap(&mut rt, crate::tool_row::keys::RAW_TOOL);
    for _ in 0..60 {
        rt.frame(1.0 / 60.0);
    }
    assert!(
        texts(&rt).iter().any(|t| t == "Unavailable"),
        "{:?}",
        texts(&rt)
    );
    assert!(
        texts(&rt).iter().any(|t| t == "None imported"),
        "{:?}",
        texts(&rt)
    );
    reveal_panel_row(&mut rt, crate::raw_panel::keys::RAW_LENS_PROFILES);
    tap(&mut rt, crate::raw_panel::keys::RAW_LENS_PROFILES);
    assert!(
        rt.find(crate::raw_panel::keys::LENS_PROFILES_EMPTY)
            .is_some()
    );

    let pick = |rt: &mut Runtime<State>, name: &str, bytes: Vec<u8>| {
        tap(rt, "lens-profile-add");
        rt.frame(0.0);
        let (kind, options) = rt.file_dialog().expect("the picker opened");
        assert_eq!(kind, rune::FileDialogKind::Open);
        assert_eq!(
            options.filters,
            [(
                "Lens profiles (lensfun XML)".to_string(),
                vec!["xml".to_string()]
            )]
        );
        rt.resolve_file_dialog_handle(Some(FileHandle::from_bytes(name, bytes)))
            .unwrap();
        rt.frame(1.0 / 60.0);
    };
    pick(&mut rt, "notes.xml", b"hello".to_vec());
    assert!(
        toast_text(&rt.state).starts_with("notes.xml is not a usable lens profile: not valid XML")
    );
    assert!(rt.state.app_data.lens_profiles().is_empty());
    assert!(
        rt.find(crate::raw_panel::keys::LENS_PROFILES_EMPTY)
            .is_some()
    );

    pick(&mut rt, "testmaker.xml", lens_xml(-0.3).into_bytes());
    assert_eq!(toast_text(&rt.state), "Imported lens profile testmaker.xml");
    assert!(dir.join("lens-profiles/testmaker.xml").exists());
    assert!(
        texts(&rt).iter().any(|t| t == "testmaker.xml"),
        "{:?}",
        texts(&rt)
    );
    assert!(
        texts(&rt).iter().any(|t| t == "1 lens calibration"),
        "{:?}",
        texts(&rt)
    );
    settle(&mut rt, "re-render", idle);
    assert_eq!(steps(&rt), 0, "not an edit");
    tap(&mut rt, "lens-profiles-back");
    rt.frame(1.0 / 60.0);
    assert!(
        texts(&rt)
            .iter()
            .any(|t| t == "Lens profile: Testmaker TM 50mm f/2 (imported)"),
        "{:?}",
        texts(&rt)
    );
    assert!(
        texts(&rt).iter().any(|t| t == "1 file imported"),
        "{:?}",
        texts(&rt)
    );
    let inst = vignette_correction_of(rt.state.session.doc.rec().unwrap()).id();
    let value = eng
        .frame_probe_value(rt.state.session.doc.rec().unwrap(), inst)
        .unwrap()
        .unwrap();
    assert_eq!(value.stat, [-0.3, 0.0, 0.0, 1.0]);

    let fresh = make_engine(prism_core::testing::gpu()).unwrap();
    let (_source, rec) = testmaker_raw(&fresh.engine, "raw-testmaker-2");
    rt.update(|s, _| {
        s.app_data = AppData::load(Some(&dir), &s.wake);
        s.set_engine(fresh);
    });
    let fresh = rt.state.engine.cloned().unwrap();
    let vignette = vignette_correction_of(&rec);
    let ctx = fresh.tool_ctx(Caller::Plan, &rec, vignette.id()).unwrap();
    let def = fresh.registry().tool(vignette.tool()).unwrap();
    assert_eq!(
        def.callbacks
            .status(Caller::Gesture, vignette.params(), &ctx, None)
            .defined()
            .unwrap()
            .flatten()
            .as_deref(),
        Some("Lens profile: Testmaker TM 50mm f/2 (imported)")
    );
    rt.update(|s, _| s.set_engine(eng.with_registry(eng.registry().clone())));

    reveal_panel_row(&mut rt, crate::raw_panel::keys::RAW_LENS_PROFILES);
    tap(&mut rt, crate::raw_panel::keys::RAW_LENS_PROFILES);
    tap(&mut rt, "lens-profile-delete-0");
    assert!(rt.state.app_data.lens_profiles().is_empty());
    assert!(!dir.join("lens-profiles/testmaker.xml").exists());
    settle(&mut rt, "re-render", idle);
    assert_eq!(steps(&rt), 0, "not an edit");
    tap(&mut rt, "lens-profiles-back");
    rt.frame(1.0 / 60.0);
    assert!(
        texts(&rt).iter().any(|t| t == "Unavailable"),
        "{:?}",
        texts(&rt)
    );
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn v5_geometry_refits_under_a_lens_warp_as_before() {
    let mut rt = runtime();
    rt.frame(0.0);
    settle(&mut rt, "engine", |s| s.engine.get().is_some());
    let eng = rt.state.engine.cloned().unwrap();
    let (_source, mut rec, _, auto) = warped_raw(&eng);
    let geometry = eng
        .registry()
        .tool(&ToolId::new("bitmvk.geometry"))
        .unwrap()
        .clone();
    let touched = rec.instance(&geometry);
    let touched_id = touched.id();
    rec.edit(eng.registry(), |rec| {
        rec.push(Place::Stack, StackEntry::Tool(touched))
    });
    let v5 = |rec: &mut EditRecord, id: InstanceId, fields: &[(&str, ParamValue)]| {
        rec.edit_as_an_older_app_saved_it(|rec| {
            let i = rec.find_mut(id).unwrap();
            *i = i.as_saved_at_version(5, |params| {
                let Some(ParamValue::Struct(g)) = params.value_mut("geometry") else {
                    panic!("geometry struct");
                };
                for (k, v) in fields {
                    g.insert(k.to_string(), v.clone());
                }
            });
        });
    };
    v5(&mut rec, auto, &[("constrain", ParamValue::Bool(false))]);
    v5(
        &mut rec,
        touched_id,
        &[
            ("constrain", ParamValue::Bool(false)),
            ("vertical", ParamValue::Float(5.0)),
        ],
    );
    rec = eng
        .admit(prism_core::edit::SavedRecord::current(rec.clone()))
        .unwrap();
    let lens = eng
        .registry()
        .tool(&ToolId::new(VIGNETTE_CORRECTION))
        .unwrap()
        .clone();
    rec.edit(eng.registry(), |rec| {
        let raw = rec.raw_mut().unwrap();
        if let Some(t) = raw.tools.iter_mut().find(|t| t.tool() == &lens.id) {
            t.params_checked_on_drop(eng.registry())
                .set("distortion", false);
        }
    });
    let seen =
        crate::follow_context::ContextsSeen::before_the_host_changes(&eng, Caller::Plan, &rec);
    rec.edit(eng.registry(), |rec| {
        let has_lens = rec
            .raw()
            .unwrap()
            .tools
            .iter()
            .any(|t| t.tool() == &lens.id);
        match has_lens {
            true => {
                let raw = rec.raw_mut().unwrap();
                let t = raw.tools.iter_mut().find(|t| t.tool() == &lens.id).unwrap();
                t.params_checked_on_drop(eng.registry())
                    .set("distortion", true);
            }
            false => {
                let mut inst = rec.instance(&lens);
                for k in LENS_SWITCHES {
                    inst.params_checked_on_drop(eng.registry())
                        .set(k, k == "distortion");
                }
                rec.raw_mut().unwrap().tools.push(inst);
            }
        }
        assert!(
            crate::follow_context::follow_a_changed_context(
                &eng,
                prism_core::tool::Caller::Gesture,
                rec,
                &seen
            )
            .is_empty(),
            "every context is followed"
        );
    });
    let scale = |id| {
        rec.find(id)
            .unwrap()
            .params()
            .at_as::<f32>(param_path!("geometry.scale"))
            .unwrap()
    };
    assert!(
        scale(auto) > 100.5,
        "untouched v5: refit to {}",
        scale(auto)
    );
    assert_eq!(
        scale(touched_id),
        100.0,
        "touched v5 with the switch off: no refit"
    );
}

#[test]
fn a_lens_switch_whose_on_change_fails_changes_nothing_and_says_so() {
    let mut vignette = crate::app_tests::builtin_variant(VIGNETTE_CORRECTION);
    vignette
        .callbacks
        .set_on_change(Arc::new(|_, _, _, _, _| Err("the hook broke".into())));
    let mut rt = runtime();
    rt.frame(0.0);
    settle(&mut rt, "engine", |s| s.engine.get().is_some());
    rt.state
        .engine
        .put(crate::app_tests::keyed_engine_with(vec![vignette]));
    open_via(&mut rt, "new.dng", synthetic_dng(400, 300));
    settle(&mut rt, "raw open", |s| s.has_preview && idle(s));
    let before = rt.state.session.doc.rec().cloned();
    rt.update(|s, _| crate::raw_panel::toggle_lens_switch(s, "vignetting"));
    settle(&mut rt, "refused", idle);
    assert_eq!(
        rt.state.session.doc.rec().cloned(),
        before,
        "a refused switch leaves the record as it was"
    );
    assert_eq!(
        rt.state.session.doc.history().len(history::Dir::Undo),
        0,
        "and adds no undo step"
    );
    let toast = rt
        .state
        .toasts
        .latest()
        .map(|t| t.message.clone())
        .unwrap_or_default();
    assert!(
        toast.contains("the hook broke"),
        "the refusal is reported: {toast:?}"
    );
}

#[test]
fn a_failed_vignette_probe_shows_its_reason_on_the_vignetting_row() {
    let mut vignette = crate::app_tests::builtin_variant(VIGNETTE_CORRECTION);
    let compute: prism_core::tool::ProbeComputeFn = Arc::new(|_, _| {
        prism_core::tool::Recorded::reading_everything(Err("the estimate broke".into()))
    });
    vignette
        .callbacks
        .set_frame_probe(prism_core::tool::FrameProbe {
            needed: None,
            compute,
        });
    let mut rt = runtime();
    rt.frame(0.0);
    settle(&mut rt, "engine", |s| s.engine.get().is_some());
    rt.state
        .engine
        .put(crate::app_tests::keyed_engine_with(vec![vignette]));
    open_via(&mut rt, "new.dng", synthetic_dng(400, 300));
    settle(&mut rt, "raw open", |s| s.has_preview && idle(s));
    tap(&mut rt, crate::tool_row::keys::RAW_TOOL);
    for _ in 0..60 {
        rt.frame(1.0 / 60.0);
    }
    let shown = texts(&rt);
    assert!(
        shown.iter().any(|t| t.contains("the estimate broke")),
        "{shown:?}"
    );
}

#[test]
fn a_lens_profile_change_renders_the_photo_again_through_a_new_engine_epoch() {
    let mut rt = opened();
    let epoch = rt.state.engine.epoch();
    let fits = crate::test_seam::fits_applied().len();
    rt.update(|s, _| s.lens_profiles_changed());
    settle(&mut rt, "rendered with the new profiles", idle);
    assert_ne!(
        rt.state.engine.epoch(),
        epoch,
        "the engine's output changed"
    );
    assert!(
        crate::test_seam::fits_applied().len() > fits,
        "the same record is asked again under the new epoch"
    );
}
