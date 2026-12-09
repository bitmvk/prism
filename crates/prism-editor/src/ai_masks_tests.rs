//! Headless tests of AI masks in the editor, with a tiny real model (prism-ml's
//! `brightness.onnx`: positive where the photo is bright) installed in a model store.

use super::*;
use crate::history::Dir;
use crate::masks::tests::{Rt, settled};
use crate::tests::{opened, settle, tap};
use prism_ml::Manifest;
use rune::{Key, KeyEvent};

const MODEL: &[u8] = include_bytes!("../../prism-ml/tests/fixtures/brightness.onnx");
const SHA: &str = "5e162e658f4fc6e3806d5c8b0b8d8d727f95e13c0dd5b52b3f1408c777ed405f";
const MODEL_ID: &str = "test.brightness";

/// A second model: the test model's file under another id and name.
const OTHER_ID: &str = "test.other";

/// Installs the test model's file into `ai`'s store as model `id` named `name`.
fn install(ai: &mut AiMasks, id: &str, name: &str) {
    let m: Manifest = serde_json::from_str(&format!(
        r#"{{"id":"{id}","name":"{name}","kind":"subject",
            "input":{{"sizes":[32,64]}},"output":{{"activation":"sigmoid"}}}}"#
    ))
    .unwrap();
    let mut src = MODEL;
    let store = ai.store.clone().unwrap();
    let none = AtomicBool::new(false);
    store
        .install_from(&m, SHA, &mut src, MODEL.len() as u64, &|_, _| {}, &none)
        .unwrap();
    ai.refresh();
}

/// Gives the app a model store under a fresh folder, holding the test model unless `empty`.
fn with_store(rt: &mut Rt, name: &str, empty: bool) {
    let dir = std::env::temp_dir().join(format!("prism-ai-{}-{name}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    let mut ai = AiMasks::new(Some(&dir));
    if !empty {
        install(&mut ai, MODEL_ID, "Brightness");
    }
    if let Some(w) = rt.state.waker.clone() {
        ai.set_waker(w);
    }
    if let Some(eng) = rt.state.engine.clone() {
        eng.set_tool_data(ai_mask::MaskModels::new(ai.store.clone().unwrap()));
    }
    rt.state.ai = ai;
}

fn manifest_of(rt: &Rt, id: &str) -> Manifest {
    rt.state.ai.installed_model(id).unwrap().manifest.clone()
}

fn layer(rt: &Rt) -> prism_core::edit::Instance {
    let id = rt.state.masks.open_layer().expect("a layer is selected");
    rt.state.find_instance(id).unwrap().clone()
}

fn mask_layer(rt: &Rt) -> prism_core::edit::MaskLayer {
    crate::masks::current_layer(&rt.state).unwrap().1.clone()
}

/// Mask mode with a new mask holding a Subject layer whose model has not run; returns the
/// layer.
fn enter_mode_with_subject(rt: &mut Rt) -> InstanceId {
    crate::masks::tests::enter_mode(rt);
    let ty = crate::masks::AI_LAYER_TYPES[0];
    let init = |l: &mut prism_core::edit::MaskLayer| {
        l.source
            .params
            .set("model", ParamValue::Text(MODEL_ID.into()));
    };
    let tool = prism_core::ToolId::new(ty.tool);
    let (_, id) = crate::masks::create_mask_with(&mut rt.state, &tool, init).unwrap();
    settled(rt);
    id
}

fn baked(rt: &Rt) -> bool {
    matches!(
        layer(rt).params.value("bitmap"),
        Some(ParamValue::Blob(Some(_)))
    )
}

fn steps(rt: &Rt) -> usize {
    rt.state.history.len(Dir::Undo)
}

fn bakes_land(rt: &mut Rt) {
    settle(rt, "bakes", |s| s.bakes.running.is_empty());
    settled(rt);
}

/// A new mask of AI layer type `key` from the type sheet; returns the layer.
fn add_ai(rt: &mut Rt, key: &str) -> InstanceId {
    crate::masks::tests::enter_mode(rt);
    tap(rt, "mask-new");
    settled(rt);
    tap(rt, &format!("mask-type-{key}"));
    settled(rt);
    rt.state.masks.open_layer().expect("a layer is selected")
}

/// The most any pixel of the overlay on screen covers (its alpha), once it shows the mask as
/// it is.
fn overlay_peak(rt: &Rt) -> u8 {
    let (_, _, rgba) = crate::masks::overlay_rgba(&rt.state).expect("the overlay shows");
    rgba.as_chunks::<4>().0.iter().map(|p| p[3]).max().unwrap_or(0)
}

/// Background makes an inverted Subject layer with the default model, which waits for
/// Make mask, selecting nothing meanwhile (no overlay over the whole photo); its run lands as
/// its own step, inverted, and timed for the next run's progress. Make mask again gives the
/// same mask, no new step.
#[test]
fn background_waits_for_make_mask_then_runs_its_model() {
    let mut rt = opened();
    with_store(&mut rt, "background", false);
    let before = steps(&rt);
    let id = add_ai(&mut rt, "background");
    let l = mask_layer(&rt);
    assert!(l.invert, "Background is the inverted subject");
    assert_eq!(l.source.name.as_deref(), Some("Background"));
    assert_eq!(ai_mask::model_of(&l.source.params), MODEL_ID);
    assert!(
        rt.state.bakes.running.is_empty() && rt.state.ai.run.is_none(),
        "nothing runs yet"
    );
    assert!(!baked(&rt));
    assert_eq!(overlay_peak(&rt), 0, "it selects nothing before its mask");

    tap(&mut rt, &format!("ai-make-{}", id.0));
    assert!(rt.state.bakes.running.contains_key(&id));
    assert!(rt.state.ai.run.is_some(), "the progress dialog shows");
    assert_eq!(overlay_peak(&rt), 0, "nor while its model runs");
    bakes_land(&mut rt);
    assert!(rt.state.ai.run.is_none());
    assert!(baked(&rt), "the model's mask is kept in the layer");
    assert!(mask_layer(&rt).invert, "still inverted");
    let peak = overlay_peak(&rt);
    assert!(peak > 0, "then it selects the inverse of the subject");
    assert_eq!(
        steps(&rt),
        before + 2,
        "the new layer, then its mask as its own step"
    );
    assert!(
        rt.state.app_data.model_secs(MODEL_ID).is_some(),
        "the run is timed"
    );

    tap(&mut rt, &format!("ai-make-{}", id.0));
    assert!(rt.state.ai.run.is_some());
    let req = &rt.state.bakes.running[&id];
    assert!(req.expected.is_some(), "the second run shows progress");
    bakes_land(&mut rt);
    assert_eq!(steps(&rt), before + 2, "the same mask again is no new step");
}

/// The progress dialog's Cancel stops the run: no mask lands.
#[test]
fn cancel_stops_the_run() {
    let mut rt = opened();
    with_store(&mut rt, "cancel-run", false);
    let id = add_ai(&mut rt, "subject");
    // Started and cancelled with no frame between: the test model is quicker than one.
    bake(&mut rt.state, id);
    assert!(run_dialog(&rt.state).is_some(), "the progress dialog shows");
    assert!(cancel_run(&mut rt.state));
    assert!(rt.state.ai.run.is_none() && rt.state.bakes.running.is_empty());
    // Whatever the worker answers is dropped.
    for _ in 0..20 {
        rt.frame(1.0 / 60.0);
        std::thread::sleep(std::time::Duration::from_millis(10));
    }
    assert!(!baked(&rt));
}

/// A new Subject layer asks nothing: picking its type makes it at once, as one step, with
/// the default model; so does Background, and another Subject added from the Layers panel.
#[test]
fn a_new_ai_layer_takes_the_default_model_without_asking() {
    let mut rt = opened();
    with_store(&mut rt, "no-dialog", false);
    install(&mut rt.state.ai, OTHER_ID, "Other");
    set_default(&mut rt.state, OTHER_ID);
    crate::masks::tests::enter_mode(&mut rt);
    let before = steps(&rt);
    tap(&mut rt, "mask-new");
    settled(&mut rt);
    tap(&mut rt, "mask-type-subject");
    settled(&mut rt);
    assert!(rt.find("mask-picker").is_none(), "the type sheet closed");
    assert!(
        rt.elements()
            .iter()
            .all(|e| e.role != "dialog" || e.exiting),
        "no dialog asks which model"
    );
    assert_eq!(steps(&rt), before + 1, "the layer is made at once");
    assert_eq!(ai_mask::model_of(&layer(&rt).params), OTHER_ID);

    add_ai(&mut rt, "background");
    assert_eq!(ai_mask::model_of(&layer(&rt).params), OTHER_ID);
    assert_eq!(steps(&rt), before + 2);

    crate::masks::add_layer(
        &mut rt.state,
        &prism_core::ToolId::new(SUBJECT),
        prism_core::edit::Combine::Add,
    );
    settled(&mut rt);
    assert_eq!(ai_mask::model_of(&layer(&rt).params), OTHER_ID);
    assert_eq!(mask_layer(&rt).source.name.as_deref(), Some("Subject"));
}

/// Without an installed model a Subject layer is still made (nothing to ask); it says why
/// it has no mask.
#[test]
fn without_a_model_the_layer_says_to_download_one() {
    let mut rt = opened();
    with_store(&mut rt, "none", true);
    let id = add_ai(&mut rt, "subject");
    assert_eq!(ai_mask::model_of(&layer(&rt).params), "");
    assert!(rt.state.bakes.running.is_empty());
    assert!(status_note(&rt.state, id).unwrap().contains("download"));
    assert!(!baked(&rt));
    rt.frame(1.0 / 60.0);
    assert!(crate::tests::element_rect(&rt, &format!("ai-status-{}", id.0))[3] > 0.0);
}

/// The gear beside the model dropdown opens the mask settings: Edge refinement, and a
/// quality, which changes the layer, used on its next Make mask; Back closes the dialog.
#[test]
fn the_settings_dialog_changes_quality() {
    let mut rt = opened();
    with_store(&mut rt, "dialog", false);
    let id = add_ai(&mut rt, "subject");
    tap(&mut rt, &format!("ai-settings-{}", id.0));
    assert_eq!(rt.state.ai.popup, Some(Popup::Settings(id)));
    rt.frame(1.0 / 60.0);
    tap(&mut rt, "ai-refine-two-pass");
    assert_eq!(rt.state.settings.ai_refine, Refine::TwoPass);
    tap(&mut rt, "ai-quality-2");
    assert_eq!(
        ModelQuality::of(&layer(&rt).params),
        ModelQuality::Best,
        "the quality is the layer's"
    );
    assert!(
        rt.state.bakes.running.is_empty(),
        "nothing runs until Make mask"
    );
    rt.key(KeyEvent::from(Key::Escape));
    rt.frame(1.0 / 60.0);
    assert_eq!(rt.state.ai.popup, None);
    assert!(rt.state.masks.open(), "Back closed only the dialog");
}

/// Edge refinement is a radio list, in the layer's mask settings and on the Settings screen:
/// one row per choice, stacked, each as wide as the list and a touch target high, its label
/// whole on a 320 pt phone; only the chosen one is checked, and a tap chooses another.
#[test]
fn edge_refinement_is_a_radio_list_that_fits_a_narrow_phone() {
    const ROWS: [(&str, &str, Refine); 4] = [
        ("off", "Off", Refine::Off),
        ("two-pass", "2 passes", Refine::TwoPass),
        ("matting", "Matting", Refine::Matting),
        ("two-pass-matting", "2 passes + matting", Refine::TwoPassMatting),
    ];
    fn find<'a>(v: &'a serde_json::Value, key: &str) -> Option<&'a serde_json::Value> {
        if v["key"] == key {
            return Some(v);
        }
        v["children"].as_array()?.iter().find_map(|c| find(c, key))
    }
    let check = |rt: &Rt, prefix: &str, chosen: Refine| {
        let list = crate::tests::element_rect(rt, &format!("{prefix}-list"));
        let json = rt.accessibility_json();
        let group = find(&json, &format!("{prefix}-list")).expect("the list's a11y node");
        assert_eq!(group["role"], "radio-group");
        let mut bottom = list[1];
        for (k, label, r) in ROWS {
            let key = format!("{prefix}-{k}");
            let node = find(&json, &key).unwrap_or_else(|| panic!("no a11y node {key}"));
            assert_eq!(node["role"], "radio-button", "{key}");
            let checked = node["states"]
                .as_array()
                .is_some_and(|s| s.iter().any(|v| v == "checked"));
            assert_eq!(checked, r == chosen, "{key}");
            let e = rt
                .elements()
                .into_iter()
                .find(|e| e.key.as_deref() == Some(key.as_str()) && !e.exiting)
                .unwrap_or_else(|| panic!("no {key}"));
            assert_eq!(e.label.as_deref(), Some(label));
            let b = e.rect;
            assert!(b[1] >= bottom - 0.5, "{key} overlaps the row above: {b:?}");
            assert!((b[0] - list[0]).abs() < 0.5 && (b[2] - list[2]).abs() < 0.5, "{key}");
            assert!(b[3] >= 44.0 - 0.5, "{key}: {b:?}");
            bottom = b[1] + b[3];
            let text = rt
                .elements()
                .into_iter()
                .find(|t| {
                    t.text.as_deref() == Some(label)
                        && !t.exiting
                        && t.rect[1] >= b[1] - 0.5
                        && t.rect[1] + t.rect[3] <= b[1] + b[3] + 0.5
                })
                .unwrap_or_else(|| panic!("{key}: no label"));
            assert!(!text.text_cut, "{key}: the label is cut");
            assert!(text.rect[0] + text.rect[2] <= b[0] + b[2] + 0.5, "{key}");
        }
    };
    let mut rt = crate::tests::opened_at((320.0, 700.0));
    with_store(&mut rt, "radio", false);
    let id = add_ai(&mut rt, "subject");
    tap(&mut rt, &format!("ai-settings-{}", id.0));
    rt.frame(1.0);
    check(&rt, "ai-refine", Refine::Off);
    tap(&mut rt, "ai-refine-two-pass-matting");
    rt.frame(1.0);
    assert_eq!(rt.state.settings.ai_refine, Refine::TwoPassMatting);
    check(&rt, "ai-refine", Refine::TwoPassMatting);

    rt.key(KeyEvent::from(Key::Escape));
    rt.frame(1.0 / 60.0);
    assert_eq!(rt.state.ai.popup, None);
    // On Settings' AI masks page, the Edge refinement row opens the same list in a dialog.
    rt.update(|s, _| {
        s.lib.screen = crate::library_ui::Screen::Settings;
        s.lib.settings.page = Some("ai");
    });
    rt.frame(1.0);
    assert_eq!(rt.state.lib.screen, crate::library_ui::Screen::Settings);
    tap(&mut rt, "settings-ai-refine");
    rt.frame(1.0);
    check(&rt, "settings-ai-refine", Refine::TwoPassMatting);
    tap(&mut rt, "settings-ai-refine-off");
    rt.frame(1.0);
    assert_eq!(rt.state.settings.ai_refine, Refine::Off);
    assert!(rt.find("settings-dialog").is_none(), "a pick closes the dialog");
    tap(&mut rt, "settings-ai-refine");
    rt.frame(1.0);
    check(&rt, "settings-ai-refine", Refine::Off);
}

/// The model dropdown shows the layer's model; it opens a list of the installed models,
/// where a row switches the layer to its model and closes the list.
#[test]
fn the_model_dropdown_switches_the_layers_model() {
    let mut rt = opened();
    with_store(&mut rt, "dropdown", false);
    install(&mut rt.state.ai, OTHER_ID, "Other");
    let id = add_ai(&mut rt, "subject");
    assert_eq!(ai_mask::model_of(&layer(&rt).params), MODEL_ID);
    let dropdown = format!("ai-model-dropdown-{}", id.0);
    tap(&mut rt, &dropdown);
    assert_eq!(rt.state.ai.popup, Some(Popup::Models(id)));
    assert!(rt.find("ai-models-menu").is_some());
    assert!(rt.find(&format!("ai-model-option-{MODEL_ID}")).is_some());
    tap(&mut rt, &format!("ai-model-option-{OTHER_ID}"));
    assert_eq!(ai_mask::model_of(&layer(&rt).params), OTHER_ID);
    assert_eq!(rt.state.ai.popup, None, "choosing closes the list");
    assert!(
        rt.state.bakes.running.is_empty(),
        "nothing runs until Make mask"
    );
    // The button toggles the list.
    tap(&mut rt, &dropdown);
    assert!(rt.state.ai.popup.is_some());
    rt.key(KeyEvent::from(Key::Escape));
    rt.frame(1.0 / 60.0);
    assert_eq!(rt.state.ai.popup, None);
    assert!(rt.state.masks.open(), "Back closed only the list");
}

/// A model's "…" menu offers Make default, which sets the default model, and Infer on,
/// which lists the targets its file runs on here (an ONNX file: the CPU alone, which stays
/// on).
#[test]
fn the_model_menu_makes_default_and_opens_infer_on() {
    let mut rt = opened();
    with_store(&mut rt, "more", false);
    install(&mut rt.state.ai, OTHER_ID, "Other");
    let id = add_ai(&mut rt, "subject");
    let more = |rt: &mut Rt| {
        tap(rt, &format!("ai-model-dropdown-{}", id.0));
        tap(rt, &format!("ai-model-more-{OTHER_ID}"));
        assert_eq!(rt.state.ai.popup, Some(Popup::More(id, OTHER_ID.into())));
    };
    more(&mut rt);
    assert!(rt.find("ai-infer-on").is_some());
    tap(&mut rt, "ai-make-default");
    assert_eq!(rt.state.settings.default_model.as_deref(), Some(OTHER_ID));
    assert_eq!(rt.state.ai.popup, None);
    assert_eq!(
        ai_mask::model_of(&layer(&rt).params),
        MODEL_ID,
        "the layer keeps its own model"
    );

    more(&mut rt);
    tap(&mut rt, "ai-infer-on");
    assert_eq!(rt.state.ai.popup, Some(Popup::InferOn(id, OTHER_ID.into())));
    assert!(rt.find("ai-target-cpu").is_some());
    assert!(rt.find("ai-target-gpu").is_none() && rt.find("ai-target-npu").is_none());
    tap(&mut rt, "ai-target-switch-cpu");
    let m = manifest_of(&rt, OTHER_ID);
    assert_eq!(
        targets(&rt.state, &m),
        [(Accelerator::Cpu, true)],
        "the last target stays on"
    );
}

/// A file's targets: the user's order and switches of the targets it can run on here,
/// those it lacks appended; a target turned off can't leave none on; a row moves.
#[test]
fn targets_keep_the_users_order_and_one_stays_on() {
    use Accelerator::*;
    let gpu_file = vec![(Gpu, true), (Cpu, true), (Npu, false)];
    assert_eq!(resolve(None, gpu_file.clone()), gpu_file);
    let stored = vec![(Npu, true), (Cpu, false)];
    assert_eq!(
        resolve(Some(&stored), gpu_file.clone()),
        [(Npu, true), (Cpu, false), (Gpu, true)]
    );
    // A target this device lacks is dropped; with none left on, the defaults come back.
    let no_npu = vec![(Gpu, true), (Cpu, true)];
    assert_eq!(
        resolve(Some(&stored), no_npu.clone()),
        [(Cpu, false), (Gpu, true)]
    );
    let only_npu = vec![(Npu, true), (Gpu, false), (Cpu, false)];
    assert_eq!(resolve(Some(&only_npu), no_npu.clone()), no_npu);

    let mut t = vec![(Gpu, true), (Cpu, false)];
    assert!(!toggle_target(&mut t, Gpu), "the last one on stays on");
    assert!(toggle_target(&mut t, Cpu));
    assert!(toggle_target(&mut t, Gpu));
    assert_eq!(t, [(Gpu, false), (Cpu, true)]);
    assert_eq!(enabled(&t), [Cpu]);
    let mut t = gpu_file;
    move_target(&mut t, 2, 0);
    assert_eq!(t, [(Npu, false), (Gpu, true), (Cpu, true)]);
}

/// A file's targets as set are saved with the app's settings, under the file's key.
#[test]
fn targets_are_saved_per_file() {
    let mut rt = opened();
    with_store(&mut rt, "targets-saved", false);
    edit_targets(&mut rt.state, MODEL_ID, |t| {
        t.push((Accelerator::Npu, false))
    });
    let m = manifest_of(&rt, MODEL_ID);
    let saved = rt.state.app_data.settings();
    assert_eq!(
        saved.ai_targets.get(&m.file_key()),
        Some(&vec![(Accelerator::Cpu, true), (Accelerator::Npu, false)])
    );
    // A target this file can't run on (here, the NPU) is not shown.
    assert_eq!(targets(&rt.state, &m), [(Accelerator::Cpu, true)]);
}

/// Settings lists an installed model with Remove, which deletes it.
#[test]
fn settings_lists_installed_models_and_removes_one() {
    let mut rt = rune::App::new(crate::tests::phone_app())
        .headless_runtime((390.0, 844.0), rune::Env::new(true, 3.0));
    with_store(&mut rt, "settings", false);
    // As loaded, so the test reaches no network.
    rt.state.ai.catalog = CatalogState::Loaded(Catalog {
        version: 1,
        models: Vec::new(),
    });
    tap(&mut rt, "library-settings");
    tap(&mut rt, "settings-cat-ai");
    // Its Default model dialog lists it.
    tap(&mut rt, "settings-ai-default");
    tap(&mut rt, &format!("settings-ai-default-{MODEL_ID}"));
    assert_eq!(rt.state.settings.default_model.as_deref(), Some(MODEL_ID));
    tap(&mut rt, &format!("settings-ai-remove-{MODEL_ID}"));
    assert!(rt.state.ai.subject_models().is_empty());
    assert!(rt.state.ai.store.as_ref().unwrap().installed().is_empty());
}

/// A bake answering for an older request of the layer (its model changed meanwhile) is
/// dropped; the latest one is taken.
#[test]
fn only_the_latest_bake_of_a_layer_is_taken() {
    let mut rt = opened();
    with_store(&mut rt, "latest", false);
    // Made by hand (not from the dialog, whose bake could land during a settle) so that both
    // requests are made before either answer is taken.
    let id = enter_mode_with_subject(&mut rt);
    let before = steps(&rt);
    bake(&mut rt.state, id);
    bake(&mut rt.state, id);
    bakes_land(&mut rt);
    assert!(!rt.state.bakes.running.contains_key(&id));
    let rec = rt.state.rec.as_ref().unwrap();
    assert!(matches!(
        rec.find(id).unwrap().params.value("bitmap"),
        Some(ParamValue::Blob(Some(_)))
    ));
    // The first request may still have run (the second replaced it only if still queued);
    // either way one mask landed.
    assert_eq!(steps(&rt), before + 1);
}

/// Settings' Default picks the model new layers use; a layer without an installed model of
/// its own runs the default, and keeps it once its mask lands.
#[test]
fn the_default_model_is_set_in_settings_and_used_by_layers_without_one() {
    let mut rt = opened();
    with_store(&mut rt, "default", false);
    assert_eq!(
        default_model(&rt.state),
        MODEL_ID,
        "the only installed model"
    );
    set_default(&mut rt.state, MODEL_ID);
    assert_eq!(rt.state.settings.default_model.as_deref(), Some(MODEL_ID));
    // A layer whose model is not installed (made before it was downloaded).
    let id = enter_mode_with_subject(&mut rt);
    rt.state.edit(Quality::Final, |rec| {
        let inst = rec.find_mut(id).unwrap();
        inst.params.set("model", ParamValue::Text(String::new()));
    });
    bake(&mut rt.state, id);
    assert!(rt.state.bakes.running.contains_key(&id), "it runs the default");
    bakes_land(&mut rt);
    let inst = rt.state.find_instance(id).unwrap();
    assert_eq!(ai_mask::model_of(&inst.params), MODEL_ID);
    assert!(matches!(
        inst.params.value("bitmap"),
        Some(ParamValue::Blob(Some(_)))
    ));
}

/// Settings' AI masks section ends with the performance test, ready to run.
#[test]
fn settings_offers_the_performance_test() {
    let mut rt = rune::App::new(crate::tests::phone_app())
        .headless_runtime((390.0, 844.0), rune::Env::new(true, 3.0));
    with_store(&mut rt, "bench-ui", true);
    rt.state.ai_bench = crate::ai_bench::Bench::new(Some(&std::env::temp_dir()));
    rt.state.ai.catalog = CatalogState::Loaded(Catalog {
        version: 1,
        models: Vec::new(),
    });
    tap(&mut rt, "library-settings");
    tap(&mut rt, "settings-cat-ai");
    assert!(rt.find("settings-ai-bench-run").is_some());
    assert!(rt.find("settings-ai-bench-remove").is_some(), "its files can be removed");
    assert!(!rt.state.ai_bench.busy());
}

/// An installed model whose catalog file differs (another format or build) offers Update;
/// one that matches offers only Remove.
#[test]
fn a_model_with_a_newer_catalog_file_offers_update() {
    for (extra, update) in [(1, true), (0, false)] {
        let mut rt = rune::App::new(crate::tests::phone_app())
            .headless_runtime((390.0, 844.0), rune::Env::new(true, 3.0));
        with_store(&mut rt, &format!("update-{extra}"), false);
        let entry: CatalogEntry = serde_json::from_value(serde_json::json!({
            "id": MODEL_ID, "name": "Brightness", "kind": "subject",
            "input": {"sizes": [32, 64]}, "output": {"activation": "sigmoid"},
            "url": "-", "sha256": SHA, "bytes": MODEL.len() + extra
        }))
        .unwrap();
        rt.state.ai.catalog = CatalogState::Loaded(Catalog {
            version: 1,
            models: vec![entry],
        });
        tap(&mut rt, "library-settings");
        tap(&mut rt, "settings-cat-ai");
        assert_eq!(
            rt.find(&format!("settings-ai-update-{MODEL_ID}")).is_some(),
            update
        );
        assert!(rt.find(&format!("settings-ai-remove-{MODEL_ID}")).is_some());
    }
}

/// Matting chosen with no matting model installed: Make mask says so in a toast and makes
/// the mask without matting, timed as a plain run.
#[test]
fn matting_without_a_matting_model_makes_the_mask_and_says_so() {
    let mut rt = opened();
    with_store(&mut rt, "no-matting", false);
    set_refine(&mut rt.state, Refine::Matting);
    let id = add_ai(&mut rt, "subject");
    tap(&mut rt, &format!("ai-make-{}", id.0));
    let toast = crate::tests::toast_text(&rt.state);
    assert!(
        toast.contains("No matting model") && toast.contains("Settings"),
        "{toast}"
    );
    assert_eq!(rt.state.ai.run.as_ref().unwrap().timing, MODEL_ID);
    bakes_land(&mut rt);
    assert!(baked(&rt), "the mask is made without matting");
}

/// With matting on, the mask settings list the installed matting files under Edge
/// refinement, the largest tiles marked until one is picked; a pick is saved and reaches
/// bakes. Without matting the list is hidden.
#[test]
fn the_matting_model_list_picks_the_file_bakes_run() {
    let mut rt = crate::tests::opened_at((320.0, 700.0));
    with_store(&mut rt, "matting-list", false);
    // Matting files are `.tflite`s, which only Android runs: list stand-ins in this
    // build's format.
    for (id, name, tile) in [("fba", "FBA (1024)", 1024), ("modnet", "MODNet (512)", 512)] {
        let mut manifest: Manifest = serde_json::from_str(&format!(
            r#"{{"id":"{id}","name":"{name}","kind":"matting","format":"tflite",
                "input":{{"sizes":[{tile}]}},"output":{{"channel":0}}}}"#
        ))
        .unwrap();
        manifest.format = prism_ml::Format::NATIVE;
        rt.state.ai.installed.push(Installed { manifest, bytes: 1 });
    }
    let id = add_ai(&mut rt, "subject");
    tap(&mut rt, &format!("ai-settings-{}", id.0));
    rt.frame(1.0);
    assert!(rt.find("ai-matting-list").is_none(), "hidden without matting");

    tap(&mut rt, "ai-refine-matting");
    rt.frame(1.0);
    fn find<'a>(v: &'a serde_json::Value, key: &str) -> Option<&'a serde_json::Value> {
        if v["key"] == key {
            return Some(v);
        }
        v["children"].as_array()?.iter().find_map(|c| find(c, key))
    }
    let checked = |rt: &Rt, key: &str| {
        let json = rt.accessibility_json();
        let node = find(&json, key).unwrap_or_else(|| panic!("no a11y node {key}"));
        node["states"].as_array().is_some_and(|s| s.iter().any(|v| v == "checked"))
    };
    assert!(checked(&rt, "ai-matting-fba") && !checked(&rt, "ai-matting-modnet"));
    let refine = crate::tests::element_rect(&rt, "ai-refine-list");
    let list = crate::tests::element_rect(&rt, "ai-matting-list");
    assert!(list[1] >= refine[1] + refine[3] - 0.5, "below Edge refinement");

    // The card scrolls: bring the row into it, as a finger would.
    for _ in 0..20 {
        let card = crate::tests::element_rect(&rt, "ai-dialog");
        let r = crate::tests::element_rect(&rt, "ai-matting-modnet");
        if r[1] + r[3] <= card[1] + card[3] - 12.0 {
            break;
        }
        rt.wheel_xy(card[0] + card[2] * 0.5, card[1] + card[3] * 0.5, 0.0, -100.0);
        rt.frame(1.0);
    }
    tap(&mut rt, "ai-matting-modnet");
    rt.frame(1.0);
    assert_eq!(rt.state.settings.ai_matting.as_deref(), Some("modnet"));
    assert!(checked(&rt, "ai-matting-modnet") && !checked(&rt, "ai-matting-fba"));
    assert_eq!(mask_models(&rt.state).unwrap().matting.as_deref(), Some("modnet"));

    // Settings' AI masks page shows the pick on its Matting model row, whose dialog picks
    // another.
    rt.key(KeyEvent::from(Key::Escape));
    rt.frame(1.0 / 60.0);
    rt.update(|s, _| {
        s.lib.screen = crate::library_ui::Screen::Settings;
        s.lib.settings.page = Some("ai");
    });
    rt.frame(1.0);
    let detail = rt
        .elements()
        .into_iter()
        .find(|e| e.key.as_deref() == Some("settings-ai-matting-detail") && !e.exiting)
        .and_then(|e| e.text);
    assert_eq!(detail.as_deref(), Some("MODNet (512)"));
    tap(&mut rt, "settings-ai-matting");
    rt.frame(1.0);
    assert!(checked(&rt, "settings-ai-matting-modnet"));
    tap(&mut rt, "settings-ai-matting-fba");
    rt.frame(1.0);
    assert_eq!(rt.state.settings.ai_matting.as_deref(), Some("fba"));
    assert_eq!(mask_models(&rt.state).unwrap().matting.as_deref(), Some("fba"));
}
