//! Headless tests of AI masks in the editor, with a tiny real model (prism-ml's
//! `brightness.onnx`: positive where the photo is bright) installed in a model store.

use super::*;
use crate::history::Dir;
use crate::masks::tests::{Rt, add, settled};
use crate::tests::{opened, settle, tap, toast_text};
use prism_ml::Manifest;
use rune::{Key, KeyEvent};

const MODEL: &[u8] = include_bytes!("../../prism-ml/tests/fixtures/brightness.onnx");
const SHA: &str = "5e162e658f4fc6e3806d5c8b0b8d8d727f95e13c0dd5b52b3f1408c777ed405f";
const MODEL_ID: &str = "test.brightness";

/// Gives the app a model store under a fresh folder, holding the test model unless `empty`.
fn with_store(rt: &mut Rt, name: &str, empty: bool) {
    let dir = std::env::temp_dir().join(format!("prism-ai-{}-{name}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    let mut ai = AiMasks::new(Some(&dir));
    if !empty {
        let m: Manifest = serde_json::from_str(&format!(
            r#"{{"id":"{MODEL_ID}","name":"Brightness","kind":"subject",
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
    if let Some(w) = rt.state.waker.clone() {
        ai.set_waker(w);
    }
    if let Some(eng) = rt.state.engine.clone() {
        eng.set_tool_data(ai_mask::MaskModels(ai.store.clone().unwrap()));
    }
    rt.state.ai = ai;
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
        l.source.params.set("model", ParamValue::Text(MODEL_ID.into()));
    };
    let tool = prism_core::ToolId::new(ty.tool);
    let (_, id) = crate::masks::create_mask_with(&mut rt.state, &tool, init).unwrap();
    settled(rt);
    id
}

fn baked(rt: &Rt) -> bool {
    matches!(layer(rt).params.value("bitmap"), Some(ParamValue::Blob(Some(_))))
}

fn steps(rt: &Rt) -> usize {
    rt.state.history.len(Dir::Undo)
}

fn bakes_land(rt: &mut Rt) {
    settle(rt, "bakes", |s| s.ai.baking.is_empty());
    settled(rt);
}

/// Background makes an inverted Subject layer with the installed model, which runs at once
/// and lands as its own step; Redo mask runs it again.
#[test]
fn background_finds_the_subject_at_once_inverted_and_redo_runs_it_again() {
    let mut rt = opened();
    with_store(&mut rt, "background", false);
    let before = steps(&rt);
    let id = add(&mut rt, "background");
    let l = mask_layer(&rt);
    assert!(l.invert, "Background is the inverted subject");
    assert_eq!(l.source.name.as_deref(), Some("Background"));
    assert_eq!(ai_mask::model_of(&l.source.params), MODEL_ID);
    bakes_land(&mut rt);
    assert!(baked(&rt), "the model's mask is kept in the layer");
    assert_eq!(steps(&rt), before + 2, "the new layer, then its mask as its own step");

    tap(&mut rt, &format!("ai-redo-{}", id.0));
    assert!(rt.state.ai.baking.contains_key(&id));
    bakes_land(&mut rt);
    assert!(baked(&rt));
    assert_eq!(steps(&rt), before + 2, "the same mask again is no new step");
}

/// Without an installed model a Subject layer is still made; it says why it is empty.
#[test]
fn without_a_model_the_layer_says_to_download_one() {
    let mut rt = opened();
    with_store(&mut rt, "none", true);
    let id = add(&mut rt, "subject");
    assert_eq!(ai_mask::model_of(&layer(&rt).params), "");
    assert!(rt.state.ai.baking.is_empty());
    assert!(toast_text(&rt.state).contains("Download"), "{}", toast_text(&rt.state));
    assert!(!baked(&rt));
    rt.frame(1.0 / 60.0);
    assert!(crate::tests::element_rect(&rt, &format!("ai-status-{}", id.0))[3] > 0.0);
}

/// The gear opens the layer's settings: a quality changes the layer and runs the model
/// again; Back closes the dialog.
#[test]
fn the_settings_dialog_changes_quality_and_runs_the_model_again() {
    let mut rt = opened();
    with_store(&mut rt, "dialog", false);
    let id = add(&mut rt, "subject");
    bakes_land(&mut rt);
    tap(&mut rt, &format!("ai-settings-{}", id.0));
    assert_eq!(rt.state.ai.dialog, Some(id));
    rt.frame(1.0 / 60.0);
    tap(&mut rt, "ai-quality-2");
    assert_eq!(
        ModelQuality::of(&layer(&rt).params),
        ModelQuality::Best,
        "the quality is the layer's"
    );
    assert!(rt.state.ai.baking.contains_key(&id), "and the model runs again");
    rt.key(KeyEvent::from(Key::Escape));
    rt.frame(1.0 / 60.0);
    assert_eq!(rt.state.ai.dialog, None);
    assert!(rt.state.masks.open(), "Back closed only the dialog");
    bakes_land(&mut rt);
    assert!(baked(&rt));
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
    assert!(!rt.state.ai.baking.contains_key(&id));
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
    assert_eq!(default_model(&rt.state), MODEL_ID, "the only installed model");
    set_default(&mut rt.state, MODEL_ID);
    assert_eq!(rt.state.settings.default_model.as_deref(), Some(MODEL_ID));
    // A layer whose model is not installed (made before it was downloaded).
    let id = enter_mode_with_subject(&mut rt);
    rt.state.edit(Quality::Final, |rec| {
        let inst = rec.find_mut(id).unwrap();
        inst.params.set("model", ParamValue::Text(String::new()));
    });
    bake(&mut rt.state, id);
    assert!(rt.state.ai.baking.contains_key(&id), "it runs the default");
    bakes_land(&mut rt);
    let inst = rt.state.find_instance(id).unwrap();
    assert_eq!(ai_mask::model_of(&inst.params), MODEL_ID);
    assert!(matches!(inst.params.value("bitmap"), Some(ParamValue::Blob(Some(_)))));
}
