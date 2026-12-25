use super::*;
use crate::app_tests::{LinesUp, hangs_below, opened, settle, tap};
use crate::history::Dir;
use crate::masks::tests::{Rt, settled};
use prism_core::host::ModelId;
use prism_ml::{InstallError, Manifest, MlError, Target};
use rune::{Key, KeyEvent};

const MODEL: &[u8] = include_bytes!("../../../prism-ml/tests/fixtures/brightness.onnx");
const SHA: &str = "5e162e658f4fc6e3806d5c8b0b8d8d727f95e13c0dd5b52b3f1408c777ed405f";
const MODEL_ID: &str = "test.brightness";

const OTHER_ID: &str = "test.other";

fn subject_manifest(id: &str, name: &str) -> Manifest {
    serde_json::from_str(&format!(
        r#"{{"id":"{id}","name":"{name}","kind":"subject",
            "input":{{"sizes":[32,64]}},"output":{{"activation":"sigmoid"}}}}"#
    ))
    .unwrap()
}

fn put_in_store(store: &ModelStore, m: &Manifest) {
    let mut src = MODEL;
    let none = AtomicBool::new(false);
    store
        .install_from(m, SHA, &mut src, MODEL.len() as u64, &|_, _| {}, &none)
        .unwrap();
}

fn install(s: &mut State, id: &str, name: &str) {
    put_in_store(s.ai.store.as_ref().unwrap(), &subject_manifest(id, name));
    replace_the_installed_models(s);
}

fn with_store(rt: &mut Rt, name: &str, empty: bool) {
    let dir = std::env::temp_dir().join(format!("prism-ai-{}-{name}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    let ai = AiMasks::new(Some(&dir), &rt.state.wake);
    rt.state.ai = ai;
    if !empty {
        install(&mut rt.state, MODEL_ID, "Brightness");
    }
    replace_the_installed_models(&mut rt.state);
}

fn manifest_of(rt: &Rt, id: &'static str) -> Manifest {
    rt.state
        .ai
        .installed_model(&ModelId::new(id))
        .unwrap()
        .manifest
        .clone()
}

fn layer(rt: &Rt) -> prism_core::edit::Instance {
    let id = rt.state.masks.open_layer().expect("a layer is selected");
    rt.state.find_instance(id).unwrap().clone()
}

fn mask_layer(rt: &Rt) -> prism_core::edit::MaskLayer {
    crate::masks::current_layer(&rt.state).unwrap().1.clone()
}

fn enter_mode_with_subject(rt: &mut Rt) -> InstanceId {
    crate::masks::tests::enter_mode(rt);
    let ty = crate::masks::AI_LAYER_TYPES[0];
    let init = |eng: &prism_core::Engine, rec: &mut prism_core::edit::RecordEdit<'_>, id| {
        rec.find_mut(id)
            .unwrap()
            .params_checked_on_drop(eng.registry())
            .set("model", ParamValue::Text(MODEL_ID.into()));
    };
    let tool = prism_core::ToolId::new(ty.tool);
    let (_, id) = crate::masks::create_mask_with(&mut rt.state, &tool, init).unwrap();
    settled(rt);
    id
}

fn baked(rt: &Rt) -> bool {
    matches!(
        layer(rt).params().at(param_path!("bitmap")),
        Some(ParamValue::Blob(Some(_)))
    )
}

fn steps(rt: &Rt) -> usize {
    rt.state.session.doc.history().len(Dir::Undo)
}

fn bakes_land(rt: &mut Rt) {
    settle(rt, "bakes", |s| s.bakes.running.is_empty());
    settled(rt);
}

fn add_ai(rt: &mut Rt, key: &str) -> InstanceId {
    crate::masks::tests::enter_mode(rt);
    tap(rt, crate::masks::keys::MASK_NEW);
    settled(rt);
    tap(rt, &crate::masks::keys::mask_type(&key));
    settled(rt);
    rt.state.masks.open_layer().expect("a layer is selected")
}

fn overlay_peak(rt: &Rt) -> u8 {
    let (_, _, rgba) = crate::masks::overlay_rgba(&rt.state).expect("the overlay shows");
    rgba.as_chunks::<4>()
        .0
        .iter()
        .map(|p| p[3])
        .max()
        .unwrap_or(0)
}

#[test]
fn background_waits_for_make_mask_then_runs_its_model() {
    let mut rt = opened();
    with_store(&mut rt, "background", false);
    let before = steps(&rt);
    let id = add_ai(&mut rt, "background");
    let l = mask_layer(&rt);
    assert!(l.invert, "Background is the inverted subject");
    assert_eq!(l.source.name(), Some("Background"));
    assert_eq!(
        ai_mask::model_of(l.source.params())
            .as_ref()
            .map(ModelId::as_str),
        Some(MODEL_ID)
    );
    assert!(
        rt.state.bakes.running.is_empty() && rt.state.ai.run.is_none(),
        "nothing runs yet"
    );
    assert!(!baked(&rt));
    assert_eq!(overlay_peak(&rt), 0, "it selects nothing before its mask");

    tap(&mut rt, &crate::ai_masks::keys::ai_make(id));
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
        rt.state
            .app_data
            .model_secs(&crate::bakes::BakeTiming::Mask {
                model: MODEL_ID.into(),
                two_pass: false,
                matting: None
            })
            .is_some(),
        "the run is timed"
    );

    tap(&mut rt, &crate::ai_masks::keys::ai_make(id));
    assert!(rt.state.ai.run.is_some());
    let req = &rt.state.bakes.running[&id];
    assert!(req.expected_secs.is_some(), "the second run shows progress");
    bakes_land(&mut rt);
    assert_eq!(steps(&rt), before + 2, "the same mask again is no new step");
}

#[test]
fn the_run_spinner_steps_only_while_a_stage_runs_on_the_gpu() {
    let mut rt = opened();
    with_store(&mut rt, "spinner-follows-the-gpu", false);
    let id = add_ai(&mut rt, "subject");
    bake(&mut rt.state, id);
    let started = rt.state.bakes.running[&id].started_clock;
    let mut pace_at = |gpu_in_use: bool, secs_into_run: f64| {
        pace_the_run_spinner_by(
            &mut rt.state,
            gpu_in_use,
            started + secs_into_run,
            &mut rune::Tx::default(),
        );
        let run = rt.state.ai.run.as_ref().expect("the run goes on");
        (run.pace.mode(), run.pace.smooth_shot())
    };
    use crate::spinner::SpinnerMode::{Smooth, Stepped};
    let (subject_on_the_npu, matting_on_the_gpu, subject_on_the_gpu, matting_on_the_cpu) = (
        pace_at(false, 4.0),
        pace_at(true, 4.5),
        pace_at(true, 9.0),
        pace_at(false, 9.5),
    );
    assert_eq!(subject_on_the_npu.0, Smooth);
    assert_eq!(
        matting_on_the_gpu,
        (Stepped, subject_on_the_npu.1),
        "the prism morphs from where the light left it"
    );
    assert_eq!(
        subject_on_the_gpu,
        (Stepped, subject_on_the_npu.1),
        "ticks never turn the prism"
    );
    assert_eq!(
        matting_on_the_cpu,
        (Stepped, subject_on_the_npu.1),
        "once the GPU-busy animation starts, the run stays stepped without spinning again"
    );
    assert!(
        run_dialog(&rt.state, [0.0; 2]).is_some(),
        "the dialog draws every mode"
    );
}

#[test]
fn cancel_stops_the_run() {
    let mut rt = opened();
    with_store(&mut rt, "cancel-run", false);
    let id = add_ai(&mut rt, "subject");
    bake(&mut rt.state, id);
    assert!(
        run_dialog(&rt.state, [0.0; 2]).is_some(),
        "the progress dialog shows"
    );
    assert!(cancel_run(&mut rt.state));
    assert!(rt.state.ai.run.is_none() && rt.state.bakes.running.is_empty());
    for _ in 0..20 {
        crate::app_tests::frame_and_let_jobs_land(&mut rt, 1.0 / 60.0);
    }
    assert!(!baked(&rt));
}

#[test]
fn a_new_ai_layer_takes_the_default_model_without_asking() {
    let mut rt = opened();
    with_store(&mut rt, "no-dialog", false);
    install(&mut rt.state, OTHER_ID, "Other");
    set_default(&mut rt.state, &ModelId::new(OTHER_ID));
    crate::masks::tests::enter_mode(&mut rt);
    let before = steps(&rt);
    tap(&mut rt, crate::masks::keys::MASK_NEW);
    settled(&mut rt);
    tap(&mut rt, "mask-type-subject");
    settled(&mut rt);
    assert!(
        rt.find(crate::masks::keys::MASK_PICKER).is_none(),
        "the type sheet closed"
    );
    assert!(
        rt.elements()
            .iter()
            .all(|e| e.role != "dialog" || e.exiting),
        "no dialog asks which model"
    );
    assert_eq!(steps(&rt), before + 1, "the layer is made at once");
    assert_eq!(
        ai_mask::model_of(layer(&rt).params())
            .as_ref()
            .map(ModelId::as_str),
        Some(OTHER_ID)
    );

    add_ai(&mut rt, "background");
    assert_eq!(
        ai_mask::model_of(layer(&rt).params())
            .as_ref()
            .map(ModelId::as_str),
        Some(OTHER_ID)
    );
    assert_eq!(steps(&rt), before + 2);

    crate::masks::add_layer(
        &mut rt.state,
        &prism_core::ToolId::new(SUBJECT),
        prism_core::edit::Combine::Add,
    );
    settled(&mut rt);
    assert_eq!(
        ai_mask::model_of(layer(&rt).params())
            .as_ref()
            .map(ModelId::as_str),
        Some(OTHER_ID)
    );
    assert_eq!(mask_layer(&rt).source.name(), Some("Subject"));
}

#[test]
fn without_a_model_the_layer_says_to_download_one() {
    let mut rt = opened();
    with_store(&mut rt, "none", true);
    let id = add_ai(&mut rt, "subject");
    assert_eq!(ai_mask::model_of(layer(&rt).params()), None);
    assert!(rt.state.bakes.running.is_empty());
    assert!(problem_of(&rt.state, id).unwrap().contains("download"));
    assert!(!baked(&rt));
    rt.frame(1.0 / 60.0);
    assert!(crate::app_tests::element_rect(&rt, &crate::ai_masks::keys::ai_status(id))[3] > 0.0);
}

#[test]
fn the_settings_dialog_changes_quality() {
    let mut rt = opened();
    with_store(&mut rt, "dialog", false);
    let id = add_ai(&mut rt, "subject");
    tap(&mut rt, &crate::ai_masks::keys::ai_settings(id));
    assert_eq!(rt.state.ai.popup, Some(Popup::Settings(id)));
    rt.frame(1.0 / 60.0);
    tap(&mut rt, "ai-refine-two-pass");
    assert_eq!(rt.state.settings.ai_refine, Refine::TwoPass);
    tap(&mut rt, "ai-quality-2");
    assert_eq!(
        ai_mask::quality_of(layer(&rt).params()),
        MlQuality::Best,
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

#[test]
fn edge_refinement_is_a_radio_list_that_fits_a_narrow_phone() {
    const ROWS: [(&str, &str, Refine); 4] = [
        ("off", "Off", Refine::Off),
        ("two-pass", "2 passes", Refine::TwoPass),
        ("matting", "Matting", Refine::Matting),
        (
            "two-pass-matting",
            "2 passes + matting",
            Refine::TwoPassMatting,
        ),
    ];
    fn find<'a>(v: &'a rune::rune_json::Value, key: &str) -> Option<&'a rune::rune_json::Value> {
        if v["key"] == key {
            return Some(v);
        }
        v["children"].as_array()?.iter().find_map(|c| find(c, key))
    }
    let check = |rt: &Rt, prefix: &str, chosen: Refine| {
        let list = crate::app_tests::element_rect(rt, &crate::settings_ui::keys::list(prefix));
        let json = rt.accessibility_json();
        let group =
            find(&json, &crate::settings_ui::keys::list(prefix)).expect("the list's a11y node");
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
            assert!(
                (b[0] - list[0]).abs() < 0.5 && (b[2] - list[2]).abs() < 0.5,
                "{key}"
            );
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
    let mut rt = crate::app_tests::opened_at((320.0, 700.0));
    with_store(&mut rt, "radio", false);
    let id = add_ai(&mut rt, "subject");
    tap(&mut rt, &crate::ai_masks::keys::ai_settings(id));
    rt.frame(1.0);
    check(&rt, "ai-refine", Refine::Off);
    tap(&mut rt, "ai-refine-two-pass-matting");
    rt.frame(1.0);
    assert_eq!(rt.state.settings.ai_refine, Refine::TwoPassMatting);
    check(&rt, "ai-refine", Refine::TwoPassMatting);

    rt.key(KeyEvent::from(Key::Escape));
    rt.frame(1.0 / 60.0);
    assert_eq!(rt.state.ai.popup, None);
    rt.update(|s, _| {
        s.lib.show(crate::library_ui::Screen::Settings);
        s.lib.settings.open_page("ai");
    });
    rt.frame(1.0);
    assert_eq!(rt.state.lib.screen(), crate::library_ui::Screen::Settings);
    tap(&mut rt, "settings-ai-refine");
    rt.frame(1.0);
    check(&rt, "settings-ai-refine", Refine::TwoPassMatting);
    tap(&mut rt, "settings-ai-refine-off");
    rt.frame(1.0);
    assert_eq!(rt.state.settings.ai_refine, Refine::Off);
    assert!(
        rt.find("settings-dialog").is_none(),
        "a pick closes the dialog"
    );
    tap(&mut rt, "settings-ai-refine");
    rt.frame(1.0);
    check(&rt, "settings-ai-refine", Refine::Off);
}

#[test]
fn the_model_dropdown_switches_the_layers_model() {
    let mut rt = opened();
    with_store(&mut rt, "dropdown", false);
    install(&mut rt.state, OTHER_ID, "Other");
    let id = add_ai(&mut rt, "subject");
    assert_eq!(
        ai_mask::model_of(layer(&rt).params())
            .as_ref()
            .map(ModelId::as_str),
        Some(MODEL_ID)
    );
    let dropdown = crate::ai_masks::keys::ai_model_dropdown(id);
    tap(&mut rt, &dropdown);
    assert_eq!(rt.state.ai.popup, Some(Popup::Models(id)));
    assert!(rt.find("ai-models-menu").is_some());
    assert!(
        rt.find(&crate::ai_masks::keys::ai_model_option(&ModelId::new(
            MODEL_ID
        )))
        .is_some()
    );
    tap(
        &mut rt,
        &crate::ai_masks::keys::ai_model_option(&ModelId::new(OTHER_ID)),
    );
    assert_eq!(
        ai_mask::model_of(layer(&rt).params())
            .as_ref()
            .map(ModelId::as_str),
        Some(OTHER_ID)
    );
    assert_eq!(rt.state.ai.popup, None, "choosing closes the list");
    assert!(
        rt.state.bakes.running.is_empty(),
        "nothing runs until Make mask"
    );
    tap(&mut rt, &dropdown);
    assert!(rt.state.ai.popup.is_some());
    rt.key(KeyEvent::from(Key::Escape));
    rt.frame(1.0 / 60.0);
    assert_eq!(rt.state.ai.popup, None);
    assert!(rt.state.masks.open(), "Back closed only the list");
}

#[test]
fn the_model_menu_makes_default_and_opens_infer_on() {
    let mut rt = opened();
    with_store(&mut rt, "more", false);
    install(&mut rt.state, OTHER_ID, "Other");
    let id = add_ai(&mut rt, "subject");
    let more = |rt: &mut Rt| {
        tap(rt, &crate::ai_masks::keys::ai_model_dropdown(id));
        tap(
            rt,
            &crate::ai_masks::keys::ai_model_more(&ModelId::new(OTHER_ID)),
        );
        assert_eq!(rt.state.ai.popup, Some(Popup::More(id, OTHER_ID.into())));
    };
    more(&mut rt);
    assert!(rt.find("ai-infer-on").is_some());
    tap(&mut rt, "ai-make-default");
    assert_eq!(
        rt.state
            .settings
            .default_model
            .as_ref()
            .map(ModelId::as_str),
        Some(OTHER_ID)
    );
    assert_eq!(rt.state.ai.popup, None);
    assert_eq!(
        ai_mask::model_of(layer(&rt).params()),
        Some(MODEL_ID.into()),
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
        [Target::on(Accelerator::Cpu)],
        "the last target stays on"
    );
}

#[test]
fn targets_keep_the_users_order_and_one_stays_on() {
    use Accelerator::*;
    let gpu_file = vec![Target::on(Gpu), Target::on(Cpu), Target::off(Npu)];
    assert_eq!(resolve(None, gpu_file.clone()), gpu_file);
    let stored = vec![Target::on(Npu), Target::off(Cpu)];
    assert_eq!(
        resolve(Some(&stored), gpu_file.clone()),
        [Target::on(Npu), Target::off(Cpu), Target::on(Gpu)]
    );
    let no_npu = vec![Target::on(Gpu), Target::on(Cpu)];
    assert_eq!(
        resolve(Some(&stored), no_npu.clone()),
        [Target::off(Cpu), Target::on(Gpu)]
    );
    let only_npu = vec![Target::on(Npu), Target::off(Gpu), Target::off(Cpu)];
    assert_eq!(resolve(Some(&only_npu), no_npu.clone()), no_npu);

    let mut t = vec![Target::on(Gpu), Target::off(Cpu)];
    assert!(!toggle_target(&mut t, Gpu), "the last one on stays on");
    assert!(toggle_target(&mut t, Cpu));
    assert!(toggle_target(&mut t, Gpu));
    assert_eq!(t, [Target::off(Gpu), Target::on(Cpu)]);
    assert_eq!(enabled(&t), [Cpu]);
    let mut t = gpu_file;
    move_target(&mut t, 2, 0);
    assert_eq!(t, [Target::off(Npu), Target::on(Gpu), Target::on(Cpu)]);
}

#[test]
fn targets_are_saved_per_file() {
    let mut rt = opened();
    with_store(&mut rt, "targets-saved", false);
    edit_targets(&mut rt.state, &ModelId::new(MODEL_ID), |t| {
        t.push(Target::off(Accelerator::Npu))
    });
    let m = manifest_of(&rt, MODEL_ID);
    let saved = rt.state.app_data.settings();
    assert_eq!(
        saved.ai_targets.get(&m.file()),
        Some(&vec![
            Target::on(Accelerator::Cpu),
            Target::off(Accelerator::Npu)
        ])
    );
    assert_eq!(targets(&rt.state, &m), [Target::on(Accelerator::Cpu)]);
}

#[test]
fn settings_lists_installed_models_and_removes_one() {
    let mut rt = crate::app_hooks(crate::app_tests::phone_app())
        .headless_runtime((390.0, 844.0), rune::Env::new(true, 3.0));
    with_store(&mut rt, "settings", false);
    rt.state.ai.catalog = CatalogState::Loaded(Catalog {
        version: 1,
        models: Vec::new(),
    });
    tap(&mut rt, crate::library_ui::keys::LIBRARY_SETTINGS);
    tap(&mut rt, "settings-cat-ai");
    tap(&mut rt, crate::ai_masks::keys::SETTINGS_AI_DEFAULT);
    tap(
        &mut rt,
        &crate::ai_masks::keys::settings_ai_default(&ModelId::new(MODEL_ID)),
    );
    assert_eq!(
        rt.state
            .settings
            .default_model
            .as_ref()
            .map(ModelId::as_str),
        Some(MODEL_ID)
    );
    tap(
        &mut rt,
        &crate::ai_masks::keys::settings_ai_remove(&ModelId::new(MODEL_ID)),
    );
    assert!(rt.state.ai.subject_models().is_empty());
    assert!(rt.state.ai.store.as_ref().unwrap().installed().is_empty());
}

#[test]
fn only_the_latest_bake_of_a_layer_is_taken() {
    let mut rt = opened();
    with_store(&mut rt, "latest", false);
    let id = enter_mode_with_subject(&mut rt);
    let before = steps(&rt);
    bake(&mut rt.state, id);
    bake(&mut rt.state, id);
    bakes_land(&mut rt);
    assert!(!rt.state.bakes.running.contains_key(&id));
    let rec = rt.state.session.doc.rec().unwrap();
    assert!(matches!(
        rec.find(id).unwrap().params().at(param_path!("bitmap")),
        Some(ParamValue::Blob(Some(_)))
    ));
    assert_eq!(steps(&rt), before + 1);
}

#[test]
fn the_default_model_is_set_in_settings_and_used_by_layers_without_one() {
    let mut rt = opened();
    with_store(&mut rt, "default", false);
    assert_eq!(
        default_model(&rt.state),
        Some(MODEL_ID.into()),
        "the only installed model"
    );
    set_default(&mut rt.state, &ModelId::new(MODEL_ID));
    assert_eq!(
        rt.state
            .settings
            .default_model
            .as_ref()
            .map(ModelId::as_str),
        Some(MODEL_ID)
    );
    let id = enter_mode_with_subject(&mut rt);
    let eng = rt.state.engine.cloned().unwrap();
    rt.state.apply(Change::COMPLETED, |rec| {
        let inst = rec.find_mut(id).unwrap();
        inst.params_checked_on_drop(eng.registry())
            .set("model", ParamValue::Text(String::new()));
    });
    bake(&mut rt.state, id);
    assert!(
        rt.state.bakes.running.contains_key(&id),
        "it runs the default"
    );
    bakes_land(&mut rt);
    let inst = rt.state.find_instance(id).unwrap();
    assert_eq!(
        ai_mask::model_of(inst.params())
            .as_ref()
            .map(ModelId::as_str),
        Some(MODEL_ID)
    );
    assert!(matches!(
        inst.params().at(param_path!("bitmap")),
        Some(ParamValue::Blob(Some(_)))
    ));
}

#[test]
fn settings_offers_the_performance_test() {
    let mut rt = crate::app_hooks(crate::app_tests::phone_app())
        .headless_runtime((390.0, 844.0), rune::Env::new(true, 3.0));
    with_store(&mut rt, "bench-ui", true);
    rt.state.ai_bench = crate::ai_bench::Bench::new(Some(&std::env::temp_dir()), &rt.state.wake);
    rt.state.ai.catalog = CatalogState::Loaded(Catalog {
        version: 1,
        models: Vec::new(),
    });
    tap(&mut rt, crate::library_ui::keys::LIBRARY_SETTINGS);
    tap(&mut rt, "settings-cat-ai");
    assert!(
        rt.find(crate::ai_bench::keys::SETTINGS_AI_BENCH_RUN)
            .is_some()
    );
    assert!(
        rt.find(crate::ai_bench::keys::SETTINGS_AI_BENCH_REMOVE)
            .is_some(),
        "its files can be removed"
    );
    assert!(!rt.state.ai_bench.busy());
}

#[test]
fn a_model_this_device_cannot_run_is_dimmed_once_with_its_download_disabled_inside() {
    let mut rt = crate::app_hooks(crate::app_tests::phone_app())
        .headless_runtime((390.0, 844.0), rune::Env::new(true, 3.0));
    with_store(&mut rt, "cannot-run", false);
    let other_format = match prism_ml::Format::NATIVE {
        prism_ml::Format::Onnx => "tflite",
        prism_ml::Format::Tflite => "onnx",
    };
    let entry: CatalogEntry = serde_json::from_value(serde_json::json!({
        "id": "elsewhere", "name": "Elsewhere", "kind": "subject", "format": other_format,
        "input": {"sizes": [32, 64]}, "output": {"activation": "sigmoid"},
        "url": "-", "sha256": SHA, "bytes": 1
    }))
    .unwrap();
    rt.state.ai.catalog = CatalogState::Loaded(Catalog {
        version: 1,
        models: vec![entry],
    });
    tap(&mut rt, crate::library_ui::keys::LIBRARY_SETTINGS);
    tap(&mut rt, "settings-cat-ai");
    crate::app_tests::settle(&mut rt, "the page shown", crate::app_tests::idle);
    rt.frame(1.0);
    rt.frame(1.0);
    let opacity_of = |key: &str| {
        rt.elements()
            .into_iter()
            .find(|e| e.key.as_deref() == Some(key))
            .map(|e| e.opacity)
            .expect(key)
    };
    assert_eq!(
        opacity_of("settings-ai-model-elsewhere"),
        crate::UNAVAILABLE_OPACITY,
        "the row is dimmed"
    );
    assert_eq!(
        opacity_of("settings-ai-download-elsewhere"),
        crate::UNAVAILABLE_OPACITY,
        "the button inside, not twice"
    );
    let before = rt
        .state
        .ai
        .download_progress(&ModelId::new("elsewhere"))
        .is_some();
    tap(&mut rt, "settings-ai-download-elsewhere");
    assert_eq!(
        rt.state
            .ai
            .download_progress(&ModelId::new("elsewhere"))
            .is_some(),
        before,
        "and it does not download"
    );
}

#[test]
fn a_model_with_a_newer_catalog_file_offers_update() {
    for (extra, update) in [(1, true), (0, false)] {
        let mut rt = crate::app_hooks(crate::app_tests::phone_app())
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
        tap(&mut rt, crate::library_ui::keys::LIBRARY_SETTINGS);
        tap(&mut rt, "settings-cat-ai");
        assert_eq!(
            rt.find(&crate::ai_masks::keys::settings_ai_update(&ModelId::new(
                MODEL_ID
            )))
            .is_some(),
            update
        );
        assert!(
            rt.find(&crate::ai_masks::keys::settings_ai_remove(&ModelId::new(
                MODEL_ID
            )))
            .is_some()
        );
    }
}

#[test]
fn matting_without_a_matting_model_makes_the_mask_and_says_so() {
    let mut rt = opened();
    with_store(&mut rt, "no-matting", false);
    set_refine(&mut rt.state, Refine::Matting);
    let id = add_ai(&mut rt, "subject");
    tap(&mut rt, &crate::ai_masks::keys::ai_make(id));
    let toast = crate::app_tests::toast_text(&rt.state);
    assert!(
        toast.contains("No matting model") && toast.contains("Settings"),
        "{toast}"
    );
    assert_eq!(
        rt.state.bakes.running[&id].ask.timing,
        crate::bakes::BakeTiming::Mask {
            model: MODEL_ID.into(),
            two_pass: false,
            matting: None
        }
    );
    bakes_land(&mut rt);
    assert!(baked(&rt), "the mask is made without matting");
}

fn engine_ml_settings(rt: &Rt) -> prism_core::host::MlSettings {
    rt.state
        .engine
        .get()
        .expect("an engine")
        .host_data()
        .ml_settings()
}

#[test]
fn a_made_mask_goes_stale_when_a_setting_its_bake_read_changes_and_not_otherwise() {
    let mut rt = opened();
    with_store(&mut rt, "stale-setting", false);
    let id = add_ai(&mut rt, "subject");
    tap(&mut rt, &crate::ai_masks::keys::ai_make(id));
    bakes_land(&mut rt);
    assert!(baked(&rt));
    let freshness = |rt: &Rt| {
        let s = &rt.state;
        let eng = s.engine.get().unwrap();
        let inst = s.find_instance(id).unwrap();
        s.bakes.freshness(
            eng.registry().tool(inst.tool()).unwrap(),
            inst,
            &eng.host_data(),
        )
    };
    assert_eq!(freshness(&rt), crate::bakes::Freshness::Current);
    set_matting(&mut rt.state, &ModelId::new("modnet"));
    assert_eq!(
        freshness(&rt),
        crate::bakes::Freshness::Current,
        "matting is off, so the bake never read its model"
    );
    set_refine(&mut rt.state, Refine::TwoPass);
    assert_eq!(
        freshness(&rt),
        crate::bakes::Freshness::Stale,
        "the bake read the second pass setting"
    );
    set_refine(&mut rt.state, Refine::Off);
    assert_eq!(
        freshness(&rt),
        crate::bakes::Freshness::Current,
        "back to the settings it was made with"
    );
}

#[test]
fn the_matting_model_list_picks_the_file_bakes_run() {
    let mut rt = crate::app_tests::opened_at((320.0, 700.0));
    with_store(&mut rt, "matting-list", false);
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
    tap(&mut rt, &crate::ai_masks::keys::ai_settings(id));
    rt.frame(1.0);
    assert!(
        rt.find("ai-matting-list").is_none(),
        "hidden without matting"
    );

    tap(&mut rt, "ai-refine-matting");
    rt.frame(1.0);
    fn find<'a>(v: &'a rune::rune_json::Value, key: &str) -> Option<&'a rune::rune_json::Value> {
        if v["key"] == key {
            return Some(v);
        }
        v["children"].as_array()?.iter().find_map(|c| find(c, key))
    }
    let checked = |rt: &Rt, key: &str| {
        let json = rt.accessibility_json();
        let node = find(&json, key).unwrap_or_else(|| panic!("no a11y node {key}"));
        node["states"]
            .as_array()
            .is_some_and(|s| s.iter().any(|v| v == "checked"))
    };
    assert!(checked(&rt, "ai-matting-fba") && !checked(&rt, "ai-matting-modnet"));
    let refine = crate::app_tests::element_rect(&rt, "ai-refine-list");
    let list = crate::app_tests::element_rect(&rt, "ai-matting-list");
    assert!(
        list[1] >= refine[1] + refine[3] - 0.5,
        "below Edge refinement"
    );

    for _ in 0..20 {
        let card = crate::app_tests::element_rect(&rt, "ai-dialog");
        let r = crate::app_tests::element_rect(&rt, "ai-matting-modnet");
        if r[1] + r[3] <= card[1] + card[3] - 12.0 {
            break;
        }
        rt.wheel_xy(
            card[0] + card[2] * 0.5,
            card[1] + card[3] * 0.5,
            0.0,
            -100.0,
        );
        rt.frame(1.0);
    }
    tap(&mut rt, "ai-matting-modnet");
    rt.frame(1.0);
    assert_eq!(
        rt.state.settings.ai_matting.as_ref().map(ModelId::as_str),
        Some("modnet")
    );
    assert!(checked(&rt, "ai-matting-modnet") && !checked(&rt, "ai-matting-fba"));
    assert_eq!(
        engine_ml_settings(&rt)
            .matting_model
            .as_ref()
            .map(ModelId::as_str),
        Some("modnet")
    );

    rt.key(KeyEvent::from(Key::Escape));
    rt.frame(1.0 / 60.0);
    rt.update(|s, _| {
        s.lib.show(crate::library_ui::Screen::Settings);
        s.lib.settings.open_page("ai");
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
    assert_eq!(
        rt.state.settings.ai_matting.as_ref().map(ModelId::as_str),
        Some("fba")
    );
    assert_eq!(
        engine_ml_settings(&rt)
            .matting_model
            .as_ref()
            .map(ModelId::as_str),
        Some("fba")
    );
}

fn freshness_of(rt: &Rt, id: InstanceId) -> crate::bakes::Freshness {
    let s = &rt.state;
    let eng = s.engine.get().unwrap();
    let inst = s.find_instance(id).unwrap();
    s.bakes.freshness(
        eng.registry().tool(inst.tool()).unwrap(),
        inst,
        &eng.host_data(),
    )
}

#[test]
fn a_downloaded_model_that_an_auto_bake_would_now_choose_makes_the_bake_due_without_an_edit() {
    use crate::bakes::tests as bakes;
    let mut rt = bakes::with_tools(vec![bakes::vignette(false)]);
    with_store(&mut rt, "model-arrives", false);
    let id = bakes::add(&mut rt, bakes::VIGNETTE);
    bakes::frames(&mut rt, 2.0 * crate::bakes::AUTO_BAKE_HOLD_STILL_SECS);
    bakes_land(&mut rt);
    assert!(
        bakes::blob(&rt, id, "subject").is_some(),
        "baked with the one model installed"
    );
    const CHOSEN_FIRST_BY_NAME: &str = "test.aardvark";
    let (store, arriving) = (
        rt.state.ai.store.clone().unwrap(),
        subject_manifest(CHOSEN_FIRST_BY_NAME, "Aardvark"),
    );
    rt.state.ai.downloads.push_back(
        CHOSEN_FIRST_BY_NAME.into(),
        Box::new(move || {
            put_in_store(&store, &arriving);
            Ok(Ok(()))
        }),
    );
    settle(&mut rt, "the bake asked again", |s| {
        s.bakes.running.contains_key(&id) || s.bakes.failed(id).is_some()
    });
}

#[test]
fn removing_the_subject_model_a_mask_was_made_with_makes_the_mask_stale() {
    let mut rt = opened();
    with_store(&mut rt, "removed-model", false);
    install(&mut rt.state, OTHER_ID, "Other");
    let id = add_ai(&mut rt, "subject");
    tap(&mut rt, &crate::ai_masks::keys::ai_make(id));
    bakes_land(&mut rt);
    assert!(baked(&rt));
    assert_eq!(freshness_of(&rt, id), crate::bakes::Freshness::Current);
    remove_model(&mut rt.state, &ModelId::new(MODEL_ID));
    assert_eq!(
        freshness_of(&rt, id),
        crate::bakes::Freshness::Stale,
        "its model is gone while another remains"
    );
}

struct ListsCounted {
    store: Arc<ModelStore>,
    lists: std::sync::atomic::AtomicUsize,
}

impl ai_mask::MaskRunner for ListsCounted {
    fn input_size(&self, model: &ModelId, quality: MlQuality) -> Option<u32> {
        self.store.input_size(model, quality)
    }

    fn run(
        &self,
        model: &ModelId,
        quality: MlQuality,
        image: &prism_core::tool::CpuImage,
        working: &prism_core::color::WorkingSpace,
    ) -> Result<ai_mask::MlMask, String> {
        ai_mask::MaskRunner::run(&*self.store, model, quality, image, working)
    }

    fn subject_models(&self) -> Vec<ModelId> {
        self.lists.fetch_add(1, Ordering::SeqCst);
        ai_mask::MaskRunner::subject_models(&*self.store)
    }

    fn matting_models(&self) -> Vec<ai_mask::MattingModel> {
        self.lists.fetch_add(1, Ordering::SeqCst);
        ai_mask::MaskRunner::matting_models(&*self.store)
    }
}

#[test]
fn building_a_bake_panel_reads_no_model_directory() {
    use crate::bakes::tests as bakes;
    let mut rt = bakes::with_tools(vec![bakes::vignette(true)]);
    with_store(&mut rt, "panel-reads-no-disk", false);
    let id = bakes::add(&mut rt, bakes::VIGNETTE_MANUAL);
    bakes::open_panel(&mut rt, bakes::VIGNETTE_MANUAL);
    tap(&mut rt, &crate::bakes::keys::bake(id));
    bakes_land(&mut rt);
    let counted = Arc::new(ListsCounted {
        store: rt.state.ai.store.clone().unwrap(),
        lists: Default::default(),
    });
    let models = MaskModels::new(counted.clone()).with_settings(ml_settings(&rt.state));
    rt.state.change_the_engines_host_data(
        |_, eng, key| eng.set_ml(Some(Arc::new(models)), key),
        |_| {},
    );
    let listed_for_the_snapshot = counted.lists.load(Ordering::SeqCst);
    let eng = rt.state.engine.cloned().unwrap();
    rt.state.apply(crate::Change::COMPLETED, |rec| {
        rec.find_mut(id)
            .unwrap()
            .params_checked_on_drop(eng.registry())
            .set("amount", 10.0f32)
    });
    settled(&mut rt);
    assert!(
        rt.find(&crate::bakes::keys::bake_status(id)).is_some(),
        "the panel shows the bake's status"
    );
    assert_eq!(freshness_of(&rt, id), crate::bakes::Freshness::Current);
    assert_eq!(
        counted.lists.load(Ordering::SeqCst),
        listed_for_the_snapshot,
        "view builds read the snapshot, not the store"
    );
}

#[test]
fn a_change_to_the_installed_models_or_their_settings_moves_the_engine_epoch() {
    let mut rt = opened();
    let before = rt.state.engine.epoch();
    with_store(&mut rt, "epoch", false);
    let installed = rt.state.engine.epoch();
    assert_ne!(
        installed, before,
        "installing a model changes what the engine draws"
    );
    set_default(&mut rt.state, &ModelId::new(MODEL_ID));
    assert_ne!(
        rt.state.engine.epoch(),
        installed,
        "a new default model changes what the engine draws"
    );
}

#[test]
fn a_cancelled_download_or_a_removal_that_changes_nothing_moves_no_epoch_and_renders_nothing() {
    let mut rt = opened();
    with_store(&mut rt, "unchanged", false);
    settle(&mut rt, "installed", crate::app_tests::idle);
    let epoch = rt.state.engine.epoch();
    let drawn = rt.state.session.doc.drawn_version();
    rt.state.ai.downloads.push_back(
        OTHER_ID.into(),
        Box::new(|| {
            Ok(Err(InstallError::BeforeTheInstalledModelWasTouched(
                MlError::Cancelled,
            )))
        }),
    );
    settle(&mut rt, "cancelled download", |s| !s.ai.downloads.busy());
    remove_model(&mut rt.state, &ModelId::new(OTHER_ID));
    assert_eq!(
        rt.state.engine.epoch(),
        epoch,
        "the engine was given the models it already runs"
    );
    assert_eq!(
        rt.state.session.doc.drawn_version(),
        drawn,
        "nothing is drawn again"
    );
}

fn host_data_generation(rt: &Rt) -> u64 {
    rt.state
        .engine
        .get()
        .expect("an engine")
        .host_data()
        .generation()
}

#[test]
fn updating_a_model_under_the_same_id_hands_the_engine_the_new_models() {
    let mut rt = opened();
    with_store(&mut rt, "same-id-update", false);
    let before = host_data_generation(&rt);
    install(&mut rt.state, MODEL_ID, "Brightness");
    assert!(
        host_data_generation(&rt) > before,
        "the re-installed file reaches the engine though its id is the same"
    );
}

#[test]
fn a_settings_change_that_picks_the_same_models_leaves_the_engines_host_data_alone() {
    let mut rt = opened();
    with_store(&mut rt, "same-choice", false);
    let before = host_data_generation(&rt);
    let refine = rt.state.settings.ai_refine;
    set_refine(&mut rt.state, refine);
    assert_eq!(host_data_generation(&rt), before);
}

#[test]
fn a_download_that_fails_its_checksum_moves_no_epoch_and_renders_nothing() {
    let mut rt = opened();
    with_store(&mut rt, "bad-checksum", false);
    settle(&mut rt, "installed", crate::app_tests::idle);
    let epoch = rt.state.engine.epoch();
    let drawn = rt.state.session.doc.drawn_version();
    let generation = host_data_generation(&rt);
    rt.state.ai.downloads.push_back(
        MODEL_ID.into(),
        Box::new(|| {
            Ok(Err(InstallError::BeforeTheInstalledModelWasTouched(
                MlError::Checksum,
            )))
        }),
    );
    settle(&mut rt, "failed download", |s| !s.ai.downloads.busy());
    assert!(
        rt.state
            .ai
            .installed_model(&ModelId::new(MODEL_ID))
            .is_some(),
        "the installed model stays listed"
    );
    assert_eq!(
        host_data_generation(&rt),
        generation,
        "the engine is not handed its models again"
    );
    assert_eq!(rt.state.engine.epoch(), epoch);
    assert_eq!(
        rt.state.session.doc.drawn_version(),
        drawn,
        "nothing is drawn again"
    );
}

#[test]
fn an_install_that_fails_after_the_old_model_is_gone_leaves_neither_the_app_nor_the_engine_with_it()
{
    let mut rt = opened();
    with_store(&mut rt, "failed-swap", false);
    settle(&mut rt, "installed", crate::app_tests::idle);
    let has_it = |rt: &Rt| {
        let eng = rt.state.engine.get().expect("an engine");
        let host_data = eng.host_data();
        let ml = host_data.ml().expect("the engine was given the models");
        prism_core::host::MlKind::ALL
            .into_iter()
            .any(|kind| ml.models(kind).iter().any(|m| m.as_str() == MODEL_ID))
    };
    assert!(has_it(&rt), "the engine runs the installed model");
    let store = rt.state.ai.store.clone().unwrap();
    store.remove(&ModelId::new(MODEL_ID)).unwrap();
    rt.state.ai.downloads.push_back(
        MODEL_ID.into(),
        Box::new(|| {
            Ok(Err(InstallError::AfterTheInstalledModelWasRemoved(
                MlError::Io(std::io::Error::other("No space left on device")),
            )))
        }),
    );
    settle(&mut rt, "failed download", |s| !s.ai.downloads.busy());
    assert!(
        rt.state
            .ai
            .installed_model(&ModelId::new(MODEL_ID))
            .is_none(),
        "the app no longer lists a model whose files are gone"
    );
    assert!(!has_it(&rt), "the engine is handed what the store holds");
}

fn desk_ai(name: &str) -> (Rt, InstanceId) {
    let mut rt = crate::app_tests::opened_at((1440.0, 900.0));
    rt.update(|s, _| crate::editor::set_layout(s, crate::Layout::Desktop));
    rt.frame(1.0);
    settle(&mut rt, "idle", crate::app_tests::idle);
    with_store(&mut rt, name, false);
    install(&mut rt.state, OTHER_ID, "Other");
    let step = |rt: &mut Rt, key: &str| {
        tap(rt, key);
        settle(rt, "idle", crate::app_tests::idle);
        rt.frame(1.0);
    };
    step(&mut rt, "desk-tab-masks");
    step(&mut rt, "desk-mask-new");
    let mask = rt.state.masks.open_mask().expect("the new mask is open");
    step(&mut rt, &crate::desktop::keys::desk_mask_add(mask));
    step(
        &mut rt,
        &format!("desk-popup-item-{}", crate::masks::AI_LAYER_TYPES[0].key),
    );
    let id = rt
        .state
        .masks
        .open_layer()
        .expect("the subject part is open");
    (rt, id)
}

fn shown_now(rt: &Rt, key: &str) -> bool {
    rt.elements()
        .iter()
        .any(|e| e.key.as_deref() == Some(key) && !e.exiting)
}

fn escape(rt: &mut Rt) {
    rt.key(KeyEvent::from(Key::Escape));
    rt.frame(1.0 / 60.0);
}

#[test]
fn on_the_desktop_the_model_picker_drops_down_under_its_button_without_dimming_the_editor() {
    let (mut rt, id) = desk_ai("desk-models");
    let dropdown = crate::ai_masks::keys::ai_model_dropdown(id);
    tap(&mut rt, &dropdown);
    assert_eq!(rt.state.ai.popup, Some(Popup::Models(id)));
    rt.frame(1.0);
    hangs_below(&rt, "ai-models-menu", &dropdown, LinesUp::Start);
    assert!(!shown_now(&rt, "ai-models-menu-scrim"), "no scrim");
    assert!(!shown_now(&rt, "ai-models-menu-close"), "no close button");
    let other = ModelId::new(OTHER_ID);
    assert_eq!(
        crate::app_tests::element_rect(&rt, &keys::ai_model_option(&other))[3],
        crate::dropdown::ROW_H
    );
    tap(&mut rt, &keys::ai_model_option(&other));
    assert_eq!(ai_mask::model_of(layer(&rt).params()), Some(other.clone()));
    assert_eq!(rt.state.ai.popup, None, "choosing closes the list");

    tap(&mut rt, &dropdown);
    escape(&mut rt);
    assert_eq!(rt.state.ai.popup, None, "Escape closes the list");
    assert!(rt.state.masks.open(), "and only the list");
}

#[test]
fn on_the_desktop_more_and_infer_on_open_in_the_dropdown_and_step_back_to_the_models() {
    let (mut rt, id) = desk_ai("desk-more");
    let dropdown = crate::ai_masks::keys::ai_model_dropdown(id);
    let other = ModelId::new(OTHER_ID);
    tap(&mut rt, &dropdown);
    tap(&mut rt, &keys::ai_model_more(&other));
    assert_eq!(rt.state.ai.popup, Some(Popup::More(id, other.clone())));
    rt.frame(1.0);
    hangs_below(&rt, "ai-model-menu", &dropdown, LinesUp::Start);
    assert!(!shown_now(&rt, "ai-model-menu-scrim"));
    tap(&mut rt, "ai-model-menu-back");
    assert_eq!(
        rt.state.ai.popup,
        Some(Popup::Models(id)),
        "back to the list"
    );

    tap(&mut rt, &keys::ai_model_more(&other));
    tap(&mut rt, "ai-infer-on");
    assert_eq!(rt.state.ai.popup, Some(Popup::InferOn(id, other.clone())));
    rt.frame(1.0);
    hangs_below(&rt, "ai-targets", &dropdown, LinesUp::EitherEdge);
    assert!(shown_now(&rt, "ai-targets-list"));
    assert!(shown_now(&rt, "ai-target-switch-cpu"));
    tap(&mut rt, "ai-targets-back");
    assert_eq!(rt.state.ai.popup, Some(Popup::More(id, other.clone())));
    tap(&mut rt, "ai-make-default");
    assert_eq!(rt.state.settings.default_model, Some(other));
    assert_eq!(rt.state.ai.popup, None);
}

#[test]
fn on_the_desktop_mask_settings_open_under_the_gear_and_a_click_outside_closes_them() {
    let (mut rt, id) = desk_ai("desk-settings");
    let gear = crate::ai_masks::keys::ai_settings(id);
    tap(&mut rt, &gear);
    assert_eq!(rt.state.ai.popup, Some(Popup::Settings(id)));
    rt.frame(1.0);
    hangs_below(&rt, "ai-dialog", &gear, LinesUp::End);
    assert!(!shown_now(&rt, "ai-dialog-scrim"));
    tap(&mut rt, "ai-refine-two-pass");
    assert_eq!(rt.state.settings.ai_refine, Refine::TwoPass);
    assert_eq!(
        rt.state.ai.popup,
        Some(Popup::Settings(id)),
        "it stays open"
    );

    let [x, y, w, h] = crate::app_tests::element_rect(&rt, "ai-dialog");
    let (ox, oy) = (x - 40.0, y + h + 40.0);
    assert!(ox > 0.0 && oy < 900.0 && w > 0.0);
    rt.pointer_down(ox, oy);
    rt.pointer_up(ox, oy);
    rt.frame(1.0 / 60.0);
    assert_eq!(rt.state.ai.popup, None, "a click outside closes them");
    assert!(rt.state.masks.open());
}
