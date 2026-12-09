//! The RAW panel: demosaic, vignette correction and lens profiles.

use super::*;

#[test]
fn raw_mosaic_offers_demosaic_choice() {
    use prism_core::io::{Cfa, Mosaic, SourceImage, SourcePixels};
    let mut rt = runtime();
    rt.frame(0.0);
    settle(&mut rt, "engine", |s| s.engine.is_some());
    let eng = rt.state.engine.clone().unwrap();
    let cfa = Cfa::bayer("RGGB");
    let data = (0..96 * 64)
        .map(|i| 0.2 + 0.1 * ((i % 7) as f32 / 7.0))
        .collect();
    let rec = eng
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
            }),
        ))
        .unwrap();
    rt.update(|s, _| {
        s.open_result(Ok(Opened {
            rec,
            name: "raw".into(),
            open_gen: s.open_gen.load(Ordering::SeqCst),
            use_binned_stage: false,
            key: SourceId("test-key".into()),
            original: Arc::new(crate::nd_export::Original::new(
                SourceId("test-key".into()),
                &[],
                None,
            )),
            notice: None,
        }))
    });
    settle(&mut rt, "render", |s| s.has_preview && idle(s));
    let bilinear = ToolId::new("builtin.demosaic.bilinear");
    rt.update(|s, _| {
        let eng = s.engine.clone().unwrap();
        s.edit(Quality::Final, |rec| {
            eng.set_demosaic(rec, &bilinear).unwrap()
        });
    });
    settle(&mut rt, "render", idle);
    assert_eq!(
        rt.state
            .rec
            .as_ref()
            .unwrap()
            .raw
            .as_ref()
            .unwrap()
            .demosaic
            .tool,
        bilinear
    );
    // The choice is an undo step like any edit.
    let demosaic = |rt: &Runtime<State>| {
        rt.state
            .rec
            .as_ref()
            .unwrap()
            .raw
            .as_ref()
            .unwrap()
            .demosaic
            .tool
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
        rt.state.toast
    );

    // RAW settings have their own tool-bar entry, and closing them hides the panel.
    rt.frame(0.0);
    assert_eq!(panel_view(&rt.state), PanelView::Hidden);
    tap(&mut rt, "tool-raw");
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
    settle(&mut rt, "engine", |s| s.engine.is_some());
    let eng = rt.state.engine.clone().unwrap();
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
    let rec = eng.add_source(img).unwrap();
    rt.update(|s, _| {
        s.open_result(Ok(Opened {
            rec,
            name: "raw".into(),
            open_gen: s.open_gen.load(Ordering::SeqCst),
            use_binned_stage: false,
            key: SourceId("test-key".into()),
            original: Arc::new(crate::nd_export::Original::new(
                SourceId("test-key".into()),
                &[],
                None,
            )),
            notice: None,
        }))
    });
    settle(&mut rt, "render", |s| s.has_preview && idle(s));
    tap(&mut rt, "tool-raw");
    assert_eq!(panel_view(&rt.state), PanelView::Raw);
    // Let the panel finish opening so the whole row is on screen.
    for _ in 0..60 {
        rt.frame(1.0 / 60.0);
    }
    let [_, y, _, h] = element_rect(&rt, "raw-vignette");
    assert!(y + h <= 844.0, "the switch fits on screen: {y} + {h}");
    assert!(
        texts(&rt)
            .iter()
            .any(|t| t == "Lens profile: Sony E 16mm f/2.8"),
        "{:?}",
        texts(&rt)
    );
    let vignette = ToolId::new("builtin.raw.vignette");
    let on = |rt: &Runtime<State>| {
        let raw = rt.state.rec.as_ref().unwrap().raw.as_ref().unwrap();
        raw.tools.iter().filter(|t| t.tool == vignette).count()
    };
    assert_eq!(
        on(&rt),
        0,
        "not in a record made by the engine (the app adds it on open)"
    );
    tap(&mut rt, "raw-vignette");
    settle(&mut rt, "corrected render", idle);
    assert_eq!(on(&rt), 1);
    assert!(
        !toast_text(&rt.state).contains("failed"),
        "{:?}",
        rt.state.toast
    );
    tap(&mut rt, "raw-vignette");
    settle(&mut rt, "uncorrected render", idle);
    assert_eq!(on(&rt), 0);
    // Each toggle is an undo step.
    tap(&mut rt, "undo");
    settle(&mut rt, "undone", idle);
    assert_eq!(on(&rt), 1);
}

#[test]
fn vignette_correction_reports_an_empty_estimate_as_unavailable() {
    use prism_core::io::{Cfa, Mosaic, SourceImage, SourcePixels};
    let mut rt = runtime();
    rt.frame(0.0);
    settle(&mut rt, "engine", |s| s.engine.is_some());
    let eng = rt.state.engine.clone().unwrap();
    // A flat frame without camera or lens data: nothing to estimate.
    let rec = eng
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
            }),
        ))
        .unwrap();
    rt.update(|s, _| {
        s.open_result(Ok(Opened {
            rec,
            name: "raw".into(),
            open_gen: s.open_gen.load(Ordering::SeqCst),
            use_binned_stage: false,
            key: SourceId("test-key".into()),
            original: Arc::new(crate::nd_export::Original::new(
                SourceId("test-key".into()),
                &[],
                None,
            )),
            notice: None,
        }))
    });
    settle(&mut rt, "render", |s| s.has_preview && idle(s));
    tap(&mut rt, "tool-raw");
    for _ in 0..60 {
        rt.frame(1.0 / 60.0);
    }
    assert!(
        texts(&rt).iter().any(|t| t == "Estimated"),
        "{:?}",
        texts(&rt)
    );
    tap(&mut rt, "raw-vignette");
    settle(&mut rt, "corrected render", idle);
    rt.frame(1.0 / 60.0);
    assert!(
        texts(&rt).iter().any(|t| t == "Unavailable"),
        "{:?}",
        texts(&rt)
    );
}

/// Newly opened raw photos have Lens Corrections on (vignetting, distortion and chromatic
/// aberration); the RAW panel's switches still turn each off, and the tool leaves the raw
/// block with the last one.
#[test]
fn vignette_correction_is_on_for_newly_opened_raws() {
    let mut rt = runtime();
    rt.frame(0.0);
    settle(&mut rt, "engine", |s| s.engine.is_some());
    open_via(&mut rt, "new.dng", synthetic_dng(400, 300));
    settle(&mut rt, "raw open", |s| s.has_preview && idle(s));
    let vignette = |rt: &Runtime<State>| {
        let raw = rt.state.rec.as_ref().unwrap().raw.as_ref().unwrap();
        raw.tools
            .iter()
            .filter(|t| t.tool.0 == VIGNETTE_CORRECTION)
            .count()
    };
    assert_eq!(vignette(&rt), 1);
    assert_eq!(
        rt.state.history.len(history::Dir::Undo),
        0,
        "part of the opened record"
    );
    tap(&mut rt, "tool-raw");
    for _ in 0..60 {
        rt.frame(1.0 / 60.0);
    }
    let switch = |rt: &Runtime<State>, key: &str| {
        let raw = rt.state.rec.as_ref().unwrap().raw.as_ref().unwrap();
        let t = raw.tools.iter().find(|t| t.tool.0 == VIGNETTE_CORRECTION);
        t.and_then(|t| t.params.get::<bool>(key))
    };
    for key in ["vignetting", "distortion", "chromatic_aberration"] {
        assert_eq!(switch(&rt, key), Some(true), "{key} starts on");
    }
    // The synthetic DNG carries no warp opcode: those switches show off, as unavailable,
    // and tapping them does nothing.
    assert!(
        texts(&rt).iter().any(|t| t == "Not in this file"),
        "{:?}",
        texts(&rt)
    );
    reveal_panel_row(&mut rt, "raw-distortion");
    tap(&mut rt, "raw-distortion");
    settle(&mut rt, "unavailable", idle);
    assert_eq!(switch(&rt, "distortion"), Some(true), "nothing to press");
    assert_eq!(rt.state.history.len(history::Dir::Undo), 0);
    // Vignetting is the only switch doing anything, so turning it off removes the tool.
    reveal_panel_row(&mut rt, "raw-vignette");
    tap(&mut rt, "raw-vignette");
    settle(&mut rt, "uncorrected", idle);
    assert_eq!(vignette(&rt), 0, "the last switch removes the tool");
    tap(&mut rt, "raw-vignette");
    settle(&mut rt, "corrected", idle);
    assert_eq!(vignette(&rt), 1);
    assert_eq!(switch(&rt, "vignetting"), Some(true));
    assert_eq!(
        switch(&rt, "distortion"),
        Some(false),
        "only the tapped switch"
    );
    // Non-raw photos have no raw block to add it to.
    open_via(&mut rt, "test.png", photo_png());
    settle(&mut rt, "png open", |s| s.has_preview && idle(s));
    assert!(rt.state.rec.as_ref().unwrap().raw.is_none());
}

/// A raw photo whose file carries a pincushion correction with lateral CA, with two
/// Geometry instances: `manual` zoomed in by hand to 150 % with Constrain on, `auto`
/// at its defaults (Constrain on) at 100 %.
fn warped_raw(eng: &Engine) -> (EditRecord, InstanceId, InstanceId) {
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
    let mut rec = eng.add_source(img).unwrap();
    add_default_raw_tools(eng, &mut rec, &DEFAULT_RAW_TOOLS);
    let geometry = eng
        .registry()
        .tool(&ToolId::new("builtin.geometry"))
        .unwrap()
        .clone();
    let mut manual = rec.instance(&geometry);
    let set = |i: &mut prism_core::edit::Instance, k: &str, v: ParamValue| {
        let Some(ParamValue::Struct(m)) = i.params.0.get_mut("geometry") else {
            panic!("geometry struct");
        };
        m.insert(k.into(), v);
    };
    set(&mut manual, "scale", ParamValue::Float(150.0));
    set(&mut manual, "scale_manual", ParamValue::Bool(true));
    set(&mut manual, "constrain", ParamValue::Bool(true));
    let auto = rec.instance(&geometry);
    let ids = (manual.id, auto.id);
    rec.stack.push(StackEntry::Tool(manual));
    rec.stack.push(StackEntry::Tool(auto));
    (rec, ids.0, ids.1)
}

/// With lens data in the file the Distortion and Chromatic aberration switches are live.
/// Turning Distortion on fits a constrained Geometry again (only ever zooming in, never
/// below a Scale set by hand); Chromatic aberration never refits.
#[test]
fn lens_switches_follow_the_files_data_and_refit_constrained_geometry() {
    let mut rt = runtime();
    rt.frame(0.0);
    settle(&mut rt, "engine", |s| s.engine.is_some());
    let eng = rt.state.engine.clone().unwrap();
    let (rec, manual, auto) = warped_raw(&eng);
    rt.update(|s, _| {
        s.open_result(Ok(Opened {
            rec,
            name: "warped".into(),
            open_gen: s.open_gen.load(Ordering::SeqCst),
            use_binned_stage: false,
            key: SourceId("test-key".into()),
            original: Arc::new(crate::nd_export::Original::new(
                SourceId("test-key".into()),
                &[],
                None,
            )),
            notice: None,
        }))
    });
    settle(&mut rt, "render", |s| s.has_preview && idle(s));
    tap(&mut rt, "tool-raw");
    for _ in 0..60 {
        rt.frame(1.0 / 60.0);
    }
    let camera = texts(&rt).iter().filter(|t| *t == "Camera data").count();
    assert_eq!(camera, 2, "{:?}", texts(&rt));
    let scale = |rt: &Runtime<State>, id| {
        rt.state
            .rec
            .as_ref()
            .unwrap()
            .find(id)
            .unwrap()
            .params
            .get_at_as::<f32>("geometry.scale")
            .unwrap()
    };
    let press = |rt: &mut Runtime<State>, key: &str| {
        reveal_panel_row(rt, key);
        tap(rt, key);
        settle(rt, key, idle);
    };
    assert_eq!(scale(&rt, auto), 100.0);
    // Chromatic aberration does not refit (the default, constrained Geometry would zoom in).
    press(&mut rt, "raw-chromatic-aberration");
    assert_eq!(scale(&rt, auto), 100.0, "CA toggles never refit");
    // Distortion off: the uncorrected frame is covered at the current Scales.
    press(&mut rt, "raw-distortion");
    assert_eq!(scale(&rt, auto), 100.0);
    assert_eq!(scale(&rt, manual), 150.0);
    // Distortion on: the corrected frame has blank corners; the default Geometry zooms
    // in to crop them out, the hand-set 150 % already does and stays.
    press(&mut rt, "raw-distortion");
    let fitted = scale(&rt, auto);
    assert!(fitted > 100.5, "refit to {fitted}");
    assert_eq!(
        scale(&rt, manual),
        150.0,
        "a hand-set Scale is never lowered"
    );
    // Off again: the automatic Scale follows the refit back out; the hand-set one stays.
    press(&mut rt, "raw-distortion");
    assert!(
        (scale(&rt, auto) - 100.0).abs() < 0.01,
        "an automatic Scale refits back: {fitted} -> {}",
        scale(&rt, auto)
    );
    assert_eq!(scale(&rt, manual), 150.0);
    // The switches still add and remove the tool: vignetting off leaves nothing on.
    let count = |rt: &Runtime<State>| {
        let raw = rt.state.rec.as_ref().unwrap().raw.as_ref().unwrap();
        raw.tools
            .iter()
            .filter(|t| t.tool.0 == VIGNETTE_CORRECTION)
            .count()
    };
    press(&mut rt, "raw-vignette");
    assert_eq!(count(&rt), 0, "the last switch removes the tool");
    press(&mut rt, "raw-chromatic-aberration");
    assert_eq!(count(&rt), 1);
}

/// A lensfun XML file with one camera and one lens calibrated with `k1`.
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

/// A flat raw mosaic shot with the Testmaker lens, Vignette Correction on.
fn testmaker_raw(eng: &Engine, id: &str) -> EditRecord {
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
    let mut rec = eng.add_source(img).unwrap();
    add_default_raw_tools(eng, &mut rec, &DEFAULT_RAW_TOOLS);
    rec
}

#[test]
fn app_data_keeps_lens_profiles_and_settings_in_its_folder() {
    use crate::app_data::AppData;
    let dir = crate::masks::tests::temp_app_dir("app-data");
    let mut data = AppData::load(Some(&dir));
    assert!(data.lens_profiles().is_empty());
    assert!(!data.hide_first_layer_warning());

    // Invalid files are refused with a reason and leave nothing behind.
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

    // A valid one is copied in under a safe name, and replaced by a file of the same name.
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
    data.set_hide_first_layer_warning().unwrap();

    // Everything is there after a restart; a damaged file is listed (to delete) but unused.
    std::fs::write(dir.join("lens-profiles/broken.xml"), "<lensdatabase>").unwrap();
    let mut data = AppData::load(Some(&dir));
    let names: Vec<&str> = data
        .lens_profiles()
        .iter()
        .map(|f| f.name.as_str())
        .collect();
    assert_eq!(names, ["My Lens.xml", "a.xml", "broken.xml"]);
    assert!(data.lens_profiles()[2].profiles.is_err());
    let k1 = data.lens_profiles()[0].profiles.as_ref().unwrap().lenses[0].entries[0].k[0];
    assert_eq!(k1, -0.4);
    assert!(data.hide_first_layer_warning());
    let eng = make_engine(gpu_context().unwrap()).unwrap();
    data.apply_lens_profiles(&eng);

    data.remove_lens_profile("broken.xml").unwrap();
    data.remove_lens_profile("a.xml").unwrap();
    assert!(!dir.join("lens-profiles/a.xml").exists());
    let data = AppData::load(Some(&dir));
    let names: Vec<&str> = data
        .lens_profiles()
        .iter()
        .map(|f| f.name.as_str())
        .collect();
    assert_eq!(names, ["My Lens.xml"]);
    let _ = std::fs::remove_dir_all(&dir);
}

/// The RAW panel lists the imported lens profiles; Add copies a picked file in and Delete
/// removes it, each applied to the photo at once and neither an undo step.
#[test]
fn raw_panel_imports_and_deletes_lens_profiles() {
    use crate::app_data::AppData;
    let dir = crate::masks::tests::temp_app_dir("lens-profiles-ui");
    let mut rt = runtime();
    rt.frame(0.0);
    settle(&mut rt, "engine", |s| s.engine.is_some());
    rt.update(|s, _| s.app_data = AppData::load(Some(&dir)));
    let eng = rt.state.engine.clone().unwrap();
    let rec = testmaker_raw(&eng, "raw-testmaker");
    rt.update(|s, _| {
        s.open_result(Ok(Opened {
            rec,
            name: "raw".into(),
            open_gen: s.open_gen.load(Ordering::SeqCst),
            use_binned_stage: false,
            key: SourceId("test-key".into()),
            original: Arc::new(crate::nd_export::Original::new(
                SourceId("test-key".into()),
                &[],
                None,
            )),
            notice: None,
        }))
    });
    settle(&mut rt, "render", |s| s.has_preview && idle(s));
    let steps = |rt: &Runtime<State>| rt.state.history.len(history::Dir::Undo);
    tap(&mut rt, "tool-raw");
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
    reveal_panel_row(&mut rt, "raw-lens-profiles");
    tap(&mut rt, "raw-lens-profiles");
    assert!(rt.find("lens-profiles-empty").is_some());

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
    assert!(rt.find("lens-profiles-empty").is_some());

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
    // The probe was computed with the profile (k1 = -0.3, radial).
    let inst = rt.state.rec.as_ref().unwrap().raw.as_ref().unwrap().tools[0].id;
    let value = eng
        .frame_probe_value(rt.state.rec.as_ref().unwrap(), inst)
        .unwrap()
        .unwrap();
    assert_eq!(value.stat, [-0.3, 0.0, 0.0, 1.0]);

    // Loaded at startup and handed to a new engine.
    let fresh = make_engine(gpu_context().unwrap()).unwrap();
    let rec = testmaker_raw(&fresh, "raw-testmaker-2");
    rt.update(|s, _| {
        s.app_data = AppData::load(Some(&dir));
        s.set_engine(fresh.clone());
    });
    let raw = rec.raw.as_ref().unwrap();
    let ctx = fresh.tool_ctx(&rec, raw.tools[0].id).unwrap();
    let def = fresh.registry().tool(&raw.tools[0].tool).unwrap();
    let status = def.callbacks.status.as_ref().unwrap();
    assert_eq!(
        status(&raw.tools[0].params, &ctx, None).as_deref(),
        Some("Lens profile: Testmaker TM 50mm f/2 (imported)")
    );
    rt.update(|s, _| s.set_engine(eng.clone()));

    // Delete: gone from the list, the folder and the photo.
    reveal_panel_row(&mut rt, "raw-lens-profiles");
    tap(&mut rt, "raw-lens-profiles");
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

/// v5 Geometry records upgraded to v6 refit under a lens warp (`refit_constrained_geometry`)
/// exactly when v5 did: an untouched one whose switch read off (v5 constrained it anyway)
/// zooms in to crop the blank corners; a touched one with the switch off keeps its Scale.
#[test]
fn v5_geometry_refits_under_a_lens_warp_as_before() {
    let mut rt = runtime();
    rt.frame(0.0);
    settle(&mut rt, "engine", |s| s.engine.is_some());
    let eng = rt.state.engine.clone().unwrap();
    let (mut rec, _, auto) = warped_raw(&eng);
    let geometry = eng
        .registry()
        .tool(&ToolId::new("builtin.geometry"))
        .unwrap()
        .clone();
    let touched = rec.instance(&geometry);
    let touched_id = touched.id;
    rec.stack.push(StackEntry::Tool(touched));
    let v5 = |rec: &mut EditRecord, id: InstanceId, fields: &[(&str, ParamValue)]| {
        let i = rec.find_mut(id).unwrap();
        i.tool_version = 5;
        let Some(ParamValue::Struct(g)) = i.params.0.get_mut("geometry") else {
            panic!("geometry struct");
        };
        for (k, v) in fields {
            g.insert(k.to_string(), v.clone());
        }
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
    eng.upgrade(&mut rec);
    // Distortion on: the corrected frame has blank corners.
    let raw = rec.raw.as_mut().unwrap();
    let lens = eng
        .registry()
        .tool(&ToolId::new(VIGNETTE_CORRECTION))
        .unwrap()
        .clone();
    match raw.tools.iter_mut().find(|t| t.tool == lens.id) {
        Some(t) => t.params.set("distortion", true),
        None => {
            let mut inst = rec.instance(&lens);
            for k in LENS_SWITCHES {
                inst.params.set(k, k == "distortion");
            }
            rec.raw.as_mut().unwrap().tools.push(inst);
        }
    }
    refit_constrained_geometry(&eng, &mut rec);
    let scale = |id| {
        rec.find(id)
            .unwrap()
            .params
            .get_at_as::<f32>("geometry.scale")
            .unwrap()
    };
    assert!(scale(auto) > 100.5, "untouched v5: refit to {}", scale(auto));
    assert_eq!(scale(touched_id), 100.0, "touched v5 with the switch off: no refit");
}
