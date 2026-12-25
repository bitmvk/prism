use super::*;
use crate::app_tests::{assert_clear_of, element_rect, opened, settle, tap, texts, toggle_stack};
use crate::masks::tests::{Rt, temp_app_dir};
use prism_core::edit::{Instance, StackEntry};
use prism_core::tool::ToolId;
use prism_tools::installed::{Files, pack};
use std::collections::HashMap;

const PRISM_RELEASES: &str = "https://api.github.com/repos/bitmvk/prism-tools/releases?per_page=1";
const PRISM_INDEX: &str = "https://x.test/prism/tools.json";
const ANN_RELEASES: &str = "https://codeberg.org/api/v1/repos/ann/looks/releases?limit=1";
const ANN_INDEX: &str = "https://x.test/ann/tools.json";

fn grain_as(id: &str, name: &str) -> Files {
    let built_in = (prism_tools::catalogue::PACKAGES.iter())
        .find(|package| package.id == "bitmvk.grain")
        .expect("grain is a built-in tool");
    let mut files = built_in.files();
    let toml = String::from_utf8(files["tool.toml"].clone())
        .unwrap()
        .replace("id = \"bitmvk.grain\"", &format!("id = \"{id}\""))
        .replace("name = \"Grain\"", &format!("name = \"{name}\""));
    files.insert("tool.toml".into(), toml.into_bytes());
    files
}

fn web() -> HashMap<String, Vec<u8>> {
    let mut web = HashMap::new();
    let release = |index: &str| {
        format!(r#"[{{"assets":[{{"name":"tools.json","browser_download_url":"{index}"}}]}}]"#)
    };
    web.insert(PRISM_RELEASES.into(), release(PRISM_INDEX).into_bytes());
    web.insert(ANN_RELEASES.into(), release(ANN_INDEX).into_bytes());
    const RELEASED_AFTER_THE_BUNDLED_TOOLS: &str = "999.0.0";
    let entry = |web: &mut HashMap<String, Vec<u8>>, id: &str, name: &str, rev: u32| {
        let (zip, sha) = pack(&grain_as(id, name));
        let url = format!("https://x.test/{id}.zip");
        let json = format!(
            r#"{{"id":"{id}","rev":{rev},"name":"{name}","zip":"{url}","sha256":"{sha}","bytes":{},
               "requires":{{"package":{}}},"notes":"Finer grain.","released":"{RELEASED_AFTER_THE_BUNDLED_TOOLS}"}}"#,
            zip.len(),
            prism_core::package::PACKAGE_FORMAT
        );
        web.insert(url, zip);
        json
    };
    let grain = entry(&mut web, "bitmvk.grain", "Grain II", 2);
    let prism =
        format!(r#"{{"format":1,"name":"Prism Tools","namespace":"bitmvk","tools":[{grain}]}}"#);
    web.insert(PRISM_INDEX.into(), prism.into_bytes());
    let glow = entry(&mut web, "ann.glow", "Glow", 1);
    let ann = format!(r#"{{"format":1,"name":"Ann's looks","namespace":"ann","tools":[{glow}]}}"#);
    web.insert(ANN_INDEX.into(), ann.into_bytes());
    web
}

fn fake(web: HashMap<String, Vec<u8>>) -> Fetch {
    Arc::new(move |url, limit| match web.get(url) {
        Some(b) if b.len() as u64 <= limit => Ok(b.clone()),
        Some(_) => Err("too large".into()),
        None => Err(format!("404 {url}")),
    })
}

fn with_sources(rt: &mut Rt, name: &str, web: HashMap<String, Vec<u8>>) -> std::path::PathBuf {
    let dir = temp_app_dir(&format!("sources-{name}"));
    let mut sources = ToolSources::new(Some(&dir), &rt.state.wake);
    sources.fetch = fake(web);
    rt.state.sources = sources;
    dir
}

fn app() -> Rt {
    let mut rt = crate::app_hooks(crate::app_tests::phone_app())
        .headless_runtime((390.0, 844.0), rune::Env::new(true, 3.0));
    rt.frame(0.0);
    settle(&mut rt, "engine", |s| s.engine.get().is_some());
    rt
}

fn has(rt: &Rt, key: &str) -> bool {
    rt.elements()
        .into_iter()
        .any(|e| e.key.as_deref() == Some(key) && !e.exiting)
}

fn no_check_install_or_reload_running(s: &State) -> bool {
    s.sources.checking.is_empty()
        && s.sources.installing.is_empty()
        && !s.sources.reload.is_pending()
}

fn tool_name_loaded(s: &State, id: &str) -> Option<String> {
    let eng = s.engine.get()?;
    Some(eng.registry().tool(&ToolId::new(id))?.name.clone())
}

#[test]
fn a_check_offers_an_update_that_installs_and_reverts() {
    let mut rt = app();
    with_sources(&mut rt, "update", web());
    rt.update(|s, _| check_due(s));
    settle(&mut rt, "checked", no_check_install_or_reload_running);
    assert!(has_updates(&rt.state));
    rt.frame(1.0 / 60.0);
    assert!(
        has(&rt, crate::library_ui::keys::LIBRARY_SETTINGS_DOT),
        "a dot on Settings"
    );
    rt.update(|s, _| check_due(s));
    assert!(
        rt.state.sources.checking.is_empty(),
        "a check that ran just now is not due again"
    );

    tap(&mut rt, crate::library_ui::keys::LIBRARY_SETTINGS);
    assert!(
        texts(&rt).iter().any(|t| t.contains("1 update")),
        "{:?}",
        texts(&rt)
    );
    tap(&mut rt, "settings-cat-tools");
    assert!(has(&rt, "settings-source-0-updates"));
    tap(&mut rt, "settings-source-0-open");
    assert!(
        texts(&rt).iter().any(|t| t == "Finer grain."),
        "notes under an update"
    );
    assert!(has(
        &rt,
        crate::tool_sources_ui::keys::SETTINGS_SOURCE_UPDATE_ALL
    ));
    tap(&mut rt, "settings-tool-update-bitmvk.grain");
    settle(&mut rt, "installed", |s| {
        no_check_install_or_reload_running(s)
            && tool_name_loaded(s, "bitmvk.grain").as_deref() == Some("Grain II")
    });
    assert!(!has_updates(&rt.state));
    let p = rt
        .state
        .sources
        .store
        .as_ref()
        .unwrap()
        .get("bitmvk", "bitmvk.grain");
    assert_eq!(p.map(|p| p.rev), Some(2));

    rt.frame(1.0 / 60.0);
    tap(&mut rt, "settings-tool-revert-bitmvk.grain");
    settle(&mut rt, "reverted", |s| {
        no_check_install_or_reload_running(s)
            && tool_name_loaded(s, "bitmvk.grain").as_deref() == Some("Grain")
    });
    assert!(has_updates(&rt.state));

    rt.update(|s, _| install(s, DEFAULT_SOURCE, "bitmvk.grain"));
    settle(&mut rt, "installed again", |s| {
        no_check_install_or_reload_running(s)
            && tool_name_loaded(s, "bitmvk.grain").as_deref() == Some("Grain II")
    });
    rt.frame(1.0 / 60.0);
    assert!(!has(
        &rt,
        crate::tool_sources_ui::keys::SETTINGS_SOURCE_REMOVE
    ));
    rt.update(|s, _| remove(s, DEFAULT_SOURCE));
    assert!(rt.state.sources.source(DEFAULT_SOURCE).is_some());
    tap(&mut rt, "settings-source-on");
    settle(&mut rt, "unloaded", |s| {
        no_check_install_or_reload_running(s)
            && tool_name_loaded(s, "bitmvk.grain").as_deref() == Some("Grain")
    });
    assert!(!rt.state.sources.source(DEFAULT_SOURCE).unwrap().on);
}

#[test]
fn a_bad_download_is_refused_and_shown_on_its_row() {
    let mut rt = app();
    let mut w = web();
    w.insert(
        "https://x.test/bitmvk.grain.zip".into(),
        b"not a zip".to_vec(),
    );
    with_sources(&mut rt, "bad", w);
    rt.update(|s, _| check_due(s));
    settle(&mut rt, "checked", no_check_install_or_reload_running);
    rt.update(|s, _| install(s, DEFAULT_SOURCE, "bitmvk.grain"));
    settle(&mut rt, "refused", no_check_install_or_reload_running);
    let e = rt
        .state
        .sources
        .errors
        .get("bitmvk.grain")
        .expect("the error is kept");
    assert!(e.contains("damaged"), "{e}");
    assert_eq!(
        tool_name_loaded(&rt.state, "bitmvk.grain").as_deref(),
        Some("Grain")
    );
}

fn source_name(rt: &Rt) -> String {
    rt.state.sources.sources[0].name()
}

fn text_of(rt: &Rt, key: &str) -> String {
    rt.elements()
        .into_iter()
        .find(|e| e.key.as_deref() == Some(key) && !e.exiting)
        .and_then(|e| e.text)
        .unwrap_or_else(|| panic!("no text `{key}`"))
}

#[test]
fn a_source_row_shows_it_opens_and_its_page_leads_back_by_breadcrumb_on_a_phone() {
    use crate::settings_ui::keys;
    let mut rt = app();
    with_sources(&mut rt, "crumbs-phone", web());
    tap(&mut rt, crate::library_ui::keys::LIBRARY_SETTINGS);
    tap(&mut rt, "settings-cat-tools");
    assert!(has(&rt, &keys::chevron("settings-source-0-open")));
    assert!(
        !has(&rt, &keys::chevron("settings-source-0-switch")),
        "the switch beside it flips in place"
    );
    tap(&mut rt, "settings-source-0-open");
    let name = source_name(&rt);
    assert_eq!(text_of(&rt, keys::SETTINGS_TITLE), name);
    assert_eq!(
        text_of(&rt, &keys::crumb_label(&keys::settings_crumb_sub("tools"))),
        name
    );
    assert!(has(&rt, keys::SETTINGS_CRUMB_ROOT));
    tap(&mut rt, &keys::settings_crumb("tools"));
    assert!(has(&rt, "settings-source-0-open"));
    assert_eq!(text_of(&rt, keys::SETTINGS_TITLE), "Tool sources");
    tap(&mut rt, "settings-source-0-open");
    tap(&mut rt, keys::SETTINGS_CRUMB_ROOT);
    assert!(has(&rt, &keys::settings_cat("tools")), "back on the list");
}

fn settle_motion(rt: &mut Rt) {
    const FRAMES_FOR_ANY_SETTINGS_MOTION: usize = 90;
    for _ in 0..FRAMES_FOR_ANY_SETTINGS_MOTION {
        rt.frame(1.0 / 60.0);
    }
}

#[test]
fn a_category_crumb_keeps_its_key_and_place_when_a_sub_page_opens_under_it() {
    use crate::settings_ui::keys;
    let mut rt = app();
    with_sources(&mut rt, "crumbs-stable", web());
    tap(&mut rt, crate::library_ui::keys::LIBRARY_SETTINGS);
    tap(&mut rt, "settings-cat-tools");
    let tools = keys::settings_crumb("tools");
    let tools_label = keys::crumb_label(&tools);
    assert_eq!(text_of(&rt, &tools_label), "Tool sources");
    settle_motion(&mut rt);
    let before = element_rect(&rt, &tools);
    let root_before = element_rect(&rt, keys::SETTINGS_CRUMB_ROOT);

    tap(&mut rt, "settings-source-0-open");
    let name = source_name(&rt);
    assert_eq!(
        text_of(&rt, &tools_label),
        "Tool sources",
        "the category crumb keeps its own text instead of turning into the new page's"
    );
    settle_motion(&mut rt);
    let after = element_rect(&rt, &tools);
    assert!(
        (after[0] - before[0]).abs() < 0.5,
        "the category crumb stays put: {before:?} -> {after:?}"
    );
    assert_eq!(element_rect(&rt, keys::SETTINGS_CRUMB_ROOT), root_before);
    let sub = keys::settings_crumb_sub("tools");
    assert_eq!(text_of(&rt, &keys::crumb_label(&sub)), name);
    assert!(
        has(&rt, &keys::crumb_separator(&sub)),
        "the new crumb comes with its own separator"
    );
    assert!(
        element_rect(&rt, &sub)[0] > after[0],
        "the new crumb is added after the one it opened from"
    );

    tap(&mut rt, &tools);
    assert_eq!(text_of(&rt, &tools_label), "Tool sources");
    assert!(
        !has(&rt, &sub),
        "going back removes only the sub-page crumb"
    );
}

#[test]
fn the_add_source_dialog_stays_above_the_keyboard() {
    use crate::tool_sources_ui::keys;
    let mut rt = app();
    with_sources(&mut rt, "add-keyboard", web());
    let last_layout_window_h = 844.0;
    let keyboard = 330.0;
    rt.set_keyboard_inset(keyboard);
    tap(&mut rt, crate::library_ui::keys::LIBRARY_SETTINGS);
    tap(&mut rt, "settings-cat-tools");
    tap(&mut rt, keys::SETTINGS_SOURCES_ADD);
    assert_clear_of(
        &rt,
        &[
            "settings-dialog",
            "settings-dialog-title",
            keys::SETTINGS_SOURCES_FIELD,
            keys::SETTINGS_SOURCES_LOOK,
            "settings-dialog-cancel",
        ],
        last_layout_window_h,
        keyboard,
    );
}

#[test]
fn a_desktop_source_page_is_headed_by_its_name_under_a_breadcrumb_back_to_the_sources() {
    use crate::settings_ui::keys;
    let mut rt = app();
    with_sources(&mut rt, "crumbs-desk", web());
    rt.update(|s, _| crate::editor::set_layout(s, crate::Layout::Desktop));
    rt.set_viewport((1400.0, 900.0), 1.0);
    rt.frame(0.0);
    tap(&mut rt, crate::library_ui::keys::LIBRARY_SETTINGS);
    tap(&mut rt, "settings-cat-tools");
    assert_eq!(text_of(&rt, keys::SETTINGS_HEADING), "Tool sources");
    assert!(!has(&rt, keys::SETTINGS_CRUMBS));
    tap(&mut rt, "settings-source-0-open");
    let name = source_name(&rt);
    assert_eq!(text_of(&rt, keys::SETTINGS_HEADING), name);
    assert_eq!(
        text_of(&rt, &keys::crumb_label(&keys::settings_crumb_sub("tools"))),
        name
    );
    assert!(
        !has(&rt, keys::SETTINGS_CRUMB_ROOT),
        "the sidebar already stands for Settings"
    );
    tap(&mut rt, &keys::settings_crumb("tools"));
    assert_eq!(text_of(&rt, keys::SETTINGS_HEADING), "Tool sources");
    assert!(has(&rt, "settings-source-0-open"));
}

#[test]
fn escape_on_a_desktop_source_page_goes_back_to_the_sources_before_closing_settings() {
    use crate::settings_ui::keys;
    let mut rt = app();
    with_sources(&mut rt, "escape-desk", web());
    rt.update(|s, _| crate::editor::set_layout(s, crate::Layout::Desktop));
    rt.set_viewport((1400.0, 900.0), 1.0);
    rt.frame(0.0);
    tap(&mut rt, crate::library_ui::keys::LIBRARY_SETTINGS);
    tap(&mut rt, "settings-cat-tools");
    tap(&mut rt, "settings-source-0-open");
    assert_eq!(text_of(&rt, keys::SETTINGS_HEADING), source_name(&rt));
    rt.key(rune::KeyEvent::from(rune::Key::Escape));
    rt.frame(1.0 / 60.0);
    assert_eq!(text_of(&rt, keys::SETTINGS_HEADING), "Tool sources");
    assert!(crate::settings_ui::floats_over_the_screen(&rt.state));
    rt.key(rune::KeyEvent::from(rune::Key::Escape));
    rt.frame(1.0 / 60.0);
    assert!(!crate::settings_ui::is_open(&rt.state));
}

#[test]
fn adding_a_source_shows_its_tools_and_asks_once() {
    let mut rt = app();
    let dir = with_sources(&mut rt, "add", web());
    tap(&mut rt, crate::library_ui::keys::LIBRARY_SETTINGS);
    tap(&mut rt, "settings-cat-tools");
    tap(&mut rt, crate::tool_sources_ui::keys::SETTINGS_SOURCES_ADD);
    assert!(has(
        &rt,
        crate::tool_sources_ui::keys::SETTINGS_SOURCES_FIELD
    ));
    rt.update(|s, _| s.sources.field = TextEdit::new("https://codeberg.org/ann/looks"));
    tap(&mut rt, "settings-sources-look");
    settle(&mut rt, "looked up", |s| {
        matches!(s.sources.adding, Some(Adding::Found(..)))
    });
    rt.frame(1.0 / 60.0);
    assert!(
        has(&rt, "settings-sources-offer-ann.glow"),
        "its tools first"
    );
    assert!(
        texts(&rt)
            .iter()
            .any(|t| t == crate::tool_sources_ui::WARNING)
    );
    tap(&mut rt, "settings-sources-ok");
    assert!(
        matches!(rt.state.sources.adding, Some(Adding::Confirm(..))),
        "asks first"
    );
    tap(&mut rt, "settings-sources-ok");
    assert!(rt.state.sources.warned);
    let added = "codeberg.org/ann/looks";
    assert!(rt.state.sources.source(added).is_some_and(|s| s.on));
    assert_eq!(
        rt.state.lib.settings.source(),
        Some(added),
        "its page opens"
    );

    tap(&mut rt, "settings-tool-install-ann.glow");
    settle(&mut rt, "installed", |s| {
        no_check_install_or_reload_running(s)
            && tool_name_loaded(s, "ann.glow").as_deref() == Some("Glow")
    });
    assert!(dir.join("tools/ann/ann.glow/1/tool.toml").exists());

    let back = ToolSources::new(Some(&dir), &crate::jobs::AppWake::default());
    assert!(back.source(added).is_some() && back.warned);
    assert_eq!(back.names.get("ann.glow").map(String::as_str), Some("Glow"));
    assert!(
        back.tool_set()
            .registry(prism_core::DeviceLimits::MOBILE)
            .tool(&ToolId::new("ann.glow"))
            .is_some()
    );

    rt.update(|s, _| {
        open_add(s);
        s.sources.field = TextEdit::new("codeberg.org/ann/looks");
        look_up(s);
    });
    assert!(matches!(&rt.state.sources.adding, Some(Adding::Failed(m)) if m.contains("already")));
    rt.update(|s, _| {
        s.sources.field = TextEdit::new("https://x.test/ann/tools.json");
        look_up(s);
    });
    settle(&mut rt, "refused", |s| {
        matches!(s.sources.adding, Some(Adding::Failed(_)))
    });
    assert!(matches!(&rt.state.sources.adding, Some(Adding::Failed(m)) if m.contains("`ann`")));
    rt.update(|s, _| s.sources.adding = None);

    rt.update(|s, _| set_on(s, added, false));
    settle(&mut rt, "off", |s| {
        no_check_install_or_reload_running(s) && tool_name_loaded(s, "ann.glow").is_none()
    });
    rt.update(|s, _| set_on(s, added, true));
    settle(&mut rt, "on", |s| {
        no_check_install_or_reload_running(s) && tool_name_loaded(s, "ann.glow").is_some()
    });
    rt.frame(1.0 / 60.0);
    tap(
        &mut rt,
        crate::tool_sources_ui::keys::SETTINGS_SOURCE_REMOVE,
    );
    settle(&mut rt, "removed", |s| {
        no_check_install_or_reload_running(s) && tool_name_loaded(s, "ann.glow").is_none()
    });
    assert!(rt.state.sources.source(added).is_none());
    assert!(!dir.join("tools/ann").exists());
}

fn looked_up_ann(rt: &mut Rt) {
    tap(rt, crate::library_ui::keys::LIBRARY_SETTINGS);
    tap(rt, "settings-cat-tools");
    tap(rt, crate::tool_sources_ui::keys::SETTINGS_SOURCES_ADD);
    rt.update(|s, _| s.sources.field = TextEdit::new("https://codeberg.org/ann/looks"));
    tap(rt, crate::tool_sources_ui::keys::SETTINGS_SOURCES_LOOK);
    settle(rt, "looked up", |s| {
        matches!(s.sources.adding, Some(Adding::Found(..)))
    });
    rt.frame(1.0 / 60.0);
}

#[test]
fn back_from_the_trust_question_returns_to_the_preview_with_the_address_kept() {
    use crate::tool_sources_ui::keys;
    let mut rt = app();
    with_sources(&mut rt, "add-back", web());
    looked_up_ann(&mut rt);
    let found = rt.state.sources.adding.clone();
    tap(&mut rt, keys::SETTINGS_SOURCES_OK);
    assert!(matches!(rt.state.sources.adding, Some(Adding::Confirm(..))));
    assert!(
        has(&rt, keys::SETTINGS_SOURCES_PREVIEW),
        "shows what it trusts"
    );
    assert!(has(&rt, &keys::offer("ann.glow")));
    tap(&mut rt, crate::settings_ui::keys::SETTINGS_DIALOG_BACK);
    assert_eq!(rt.state.sources.adding, found, "back to the same preview");
    assert!(
        rt.state.lib.settings.dialog.is_some(),
        "the dialog stays open"
    );
    assert_eq!(
        rt.state.sources.field.text,
        "https://codeberg.org/ann/looks"
    );
    assert!(has(&rt, keys::SETTINGS_SOURCES_FIELD));
    assert!(has(&rt, &keys::offer("ann.glow")));
    assert!(!rt.state.sources.warned);
}

#[test]
fn retyping_the_address_after_a_look_up_offers_to_look_up_again_instead_of_adding() {
    use crate::tool_sources_ui::keys;
    let mut rt = app();
    with_sources(&mut rt, "add-retyped", web());
    looked_up_ann(&mut rt);
    assert!(has(&rt, keys::SETTINGS_SOURCES_OK));
    rt.update(|s, _| s.sources.field = TextEdit::new("codeberg.org/ann/other"));
    rt.frame(1.0 / 60.0);
    assert!(!has(&rt, keys::SETTINGS_SOURCES_OK));
    assert!(
        !has(&rt, keys::SETTINGS_SOURCES_PREVIEW),
        "the old preview is gone"
    );
    assert!(has(&rt, keys::SETTINGS_SOURCES_LOOK));
}

#[test]
fn a_dialog_without_choices_has_no_empty_choice_list() {
    let mut rt = app();
    with_sources(&mut rt, "add-no-list", web());
    tap(&mut rt, crate::library_ui::keys::LIBRARY_SETTINGS);
    tap(&mut rt, "settings-cat-tools");
    tap(&mut rt, crate::tool_sources_ui::keys::SETTINGS_SOURCES_ADD);
    assert!(!has(
        &rt,
        &crate::settings_ui::keys::list(crate::tool_sources_ui::keys::SETTINGS_SOURCES_ADD)
    ));
    assert!(!has(&rt, crate::settings_ui::keys::SETTINGS_DIALOG_BACK));
}

#[test]
fn an_index_this_app_cant_read_is_listed_greyed() {
    let mut rt = app();
    let mut w = web();
    w.insert(
        PRISM_INDEX.into(),
        br#"{"format":2,"name":"Future","namespace":"bitmvk"}"#.to_vec(),
    );
    with_sources(&mut rt, "future", w);
    rt.update(|s, _| check_due(s));
    settle(&mut rt, "checked", no_check_install_or_reload_running);
    tap(&mut rt, crate::library_ui::keys::LIBRARY_SETTINGS);
    tap(&mut rt, "settings-cat-tools");
    let detail = texts(&rt)
        .into_iter()
        .find(|t| t.contains("bitmvk/prism-tools"))
        .unwrap();
    assert!(
        detail.contains(crate::tool_sources_ui::NEEDS_NEWER),
        "{detail}"
    );
}

fn reopen_edited(
    rt: &mut Rt,
    change: impl FnOnce(&mut prism_core::edit::RecordEdit<'_>) + 'static,
) {
    rt.update(move |s, _| {
        let mut rec = s.session.doc.rec().expect("an open photo").clone();
        crate::app_tests::edit_behind_the_apps_back(&mut rec, change);
        s.session.doc.open(rec);
        s.render(crate::Quality::Final);
    });
}

fn add_instance(rt: &mut Rt, tool: &str) -> prism_core::InstanceId {
    let tool = tool.to_string();
    reopen_edited(rt, move |rec| {
        let id = rec.alloc_id();
        let inst = Instance::for_test(id, ToolId::new(&tool))
            .with_saved_params(|params| params.set("amount", 60.0f32));
        rec.push(prism_core::Place::Stack, StackEntry::Tool(inst));
    });
    rt.state
        .session
        .doc
        .rec()
        .unwrap()
        .stack()
        .last()
        .unwrap()
        .id()
}

#[test]
fn a_missing_tool_is_left_out_named_and_installed_from_its_source() {
    let mut rt = opened();
    with_sources(&mut rt, "missing", web());
    rt.update(|s, _| {
        open_add(s);
        s.sources.field = TextEdit::new("codeberg.org/ann/looks");
        look_up(s);
    });
    settle(&mut rt, "looked up", |s| {
        matches!(s.sources.adding, Some(Adding::Found(..)))
    });
    rt.update(|s, _| {
        s.sources.warned = true;
        add(s);
        s.lib.settings = Default::default();
    });
    let id = add_instance(&mut rt, "ann.glow");
    settle(&mut rt, "rendered", crate::app_tests::idle);
    assert_eq!(
        rt.state
            .engine
            .get()
            .unwrap()
            .skipped(rt.state.session.doc.rec().unwrap())
            .len(),
        1
    );
    toggle_stack(&mut rt);
    assert!(
        texts(&rt).iter().any(|t| t == "Glow (missing)"),
        "{:?}",
        texts(&rt)
    );

    rt.update(|s, _| s.open_export_panel());
    rt.frame(1.0 / 60.0);
    tap(&mut rt, "export-go");
    assert!(has(&rt, "export-missing"), "export asks first");
    assert!(
        texts(&rt)
            .iter()
            .any(|t| t == "1 tool is missing and will be left out.")
    );
    assert!(rt.state.export_form.is_open(), "nothing exported yet");
    rt.update(|s, _| {
        crate::export_ui::close(s);
    });
    rt.frame(1.0 / 60.0);

    tap(&mut rt, &crate::stack_panel::keys::stack_edit(id));
    assert!(has(&rt, "missing-dialog"));
    tap(&mut rt, "missing-install");
    settle(&mut rt, "installed", |s| {
        no_check_install_or_reload_running(s) && tool_name_loaded(s, "ann.glow").is_some()
    });
    settle(&mut rt, "rendered", crate::app_tests::idle);
    let s = &rt.state;
    assert!(
        s.engine
            .get()
            .unwrap()
            .skipped(s.session.doc.rec().unwrap())
            .is_empty()
    );
    rt.update(|s, _| s.sources.missing = None);
    rt.frame(1.0 / 60.0);
    assert!(!texts(&rt).iter().any(|t| t.contains("(missing)")));
}

#[test]
fn a_tool_older_than_the_edit_says_so_and_the_edit_keeps_it() {
    let mut rt = opened();
    let id = add_instance(&mut rt, "bitmvk.grain");
    reopen_edited(&mut rt, move |rec| {
        let inst = rec.find_mut(id).unwrap();
        *inst = inst.as_saved_at_version(9, |params| {
            params.set("future", 1.0f32);
        });
    });
    settle(&mut rt, "rendered", crate::app_tests::idle);
    toggle_stack(&mut rt);
    assert!(
        texts(&rt).iter().any(|t| t == "needs a newer Grain"),
        "{:?}",
        texts(&rt)
    );
    let rec = rt.state.session.doc.rec().cloned().unwrap();
    let saved =
        prism_core::edit::SavedRecord::from_json(&serde_json::to_vec(&rec).unwrap()).unwrap();
    let back = rt.state.engine.get().unwrap().admit(saved).unwrap();
    let inst = back.find(id).unwrap();
    assert_eq!(
        (
            inst.tool_version(),
            inst.params().at_as::<f32>(param_path!("future"))
        ),
        (9, Some(1.0))
    );
}

#[test]
fn an_install_asked_for_before_the_engine_exists_waits_for_the_devices_limits() {
    let mut rt = app();
    with_sources(&mut rt, "await-device", web());
    rt.update(|s, _| check_due(s));
    settle(&mut rt, "checked", no_check_install_or_reload_running);
    let eng = rt.state.engine.cloned().unwrap();
    rt.state.engine.lose();
    rt.update(|s, _| install(s, DEFAULT_SOURCE, "bitmvk.grain"));
    let installed = |s: &State| {
        s.sources
            .store
            .as_ref()
            .unwrap()
            .get("bitmvk", "bitmvk.grain")
    };
    assert!(
        installed(&rt.state).is_none(),
        "nothing is installed before the device's limits are known"
    );
    assert!(
        rt.state.sources.installing.contains("bitmvk.grain"),
        "the install shows as under way"
    );
    rt.update(|s, _| s.set_engine(eng.with_registry(eng.registry().clone())));
    settle(&mut rt, "installed on the device's limits", |s| {
        no_check_install_or_reload_running(s)
            && tool_name_loaded(s, "bitmvk.grain").as_deref() == Some("Grain II")
    });
    assert_eq!(installed(&rt.state).map(|p| p.rev), Some(2));
}

#[test]
fn a_builtin_installed_before_release_stamps_shows_as_the_builtin_that_runs() {
    let mut rt = app();
    let mut web = web();
    let unstamped = String::from_utf8(web[PRISM_INDEX].clone())
        .unwrap()
        .replace(r#","released":"999.0.0""#, "");
    web.insert(PRISM_INDEX.into(), unstamped.into_bytes());
    with_sources(&mut rt, "unstamped", web);
    rt.update(|s, _| check_due(s));
    settle(&mut rt, "checked", no_check_install_or_reload_running);
    rt.update(|s, _| install(s, DEFAULT_SOURCE, "bitmvk.grain"));
    settle(&mut rt, "installed", no_check_install_or_reload_running);
    let s = &rt.state;
    let src = s.sources.source(DEFAULT_SOURCE).unwrap();
    let entry = src.tools().iter().find(|e| e.id == "bitmvk.grain").unwrap();
    let status = status(s, src, entry);
    let store = s.sources.store.as_ref().unwrap();
    assert!(
        store.get(BUILTIN_NAMESPACE, "bitmvk.grain").is_some(),
        "the package is kept"
    );
    assert_eq!(status.have, Have::BuiltIn, "the built-in is what runs");
    assert_eq!(
        tool_name_loaded(s, "bitmvk.grain").as_deref(),
        Some("Grain")
    );
}

#[test]
fn a_pending_tool_dropped_because_its_place_is_gone_is_dropped_without_a_toast() {
    let mut rt = opened();
    let tone = |id| {
        Instance::for_test(
            prism_core::InstanceId::for_test(id),
            ToolId::new("bitmvk.tone"),
        )
    };
    rt.update(|s, _| tell_of_a_dropped_pending_tool(s, PendingDropped::ItsPlaceIsGone));
    assert_eq!(
        crate::app_tests::toast_text(&rt.state),
        "",
        "a place that is gone drops silently"
    );
    rt.update(|s, _| tell_of_a_dropped_pending_tool(s, PendingDropped::ItsToolIsGone(tone(900))));
    assert!(
        crate::app_tests::toast_text(&rt.state).contains("is no longer installed"),
        "a tool that is gone says so"
    );
}

#[test]
fn an_app_that_updates_from_the_old_tool_source_starts_on_prism_tools_alone() {
    let dir = temp_app_dir("sources-moved");
    let saved = |address: &str, namespace: &str, on: bool| {
        let index = Index {
            format: prism_tools::sources::INDEX_FORMAT,
            name: address.into(),
            namespace: namespace.into(),
            tools: Vec::new(),
        };
        Source {
            address: address.into(),
            on,
            index: Some(index),
            checked: Some(7),
        }
    };
    let opened_with = |sources: Vec<Source>| {
        let kept = Kept {
            sources,
            ..Kept::default()
        };
        std::fs::write(dir.join(SOURCES_FILE), serde_json::to_vec(&kept).unwrap()).unwrap();
        let sources = ToolSources::new(Some(&dir), &crate::jobs::AppWake::default()).sources;
        (sources.into_iter())
            .map(|s| (s.address, s.on))
            .collect::<Vec<_>>()
    };
    let old_copy = dir
        .join(TOOLS_DIR)
        .join(RETIRED_BUILTIN_NAMESPACE)
        .join("builtin.tone");
    std::fs::create_dir_all(&old_copy).unwrap();

    let old = |on| saved(FORMER_DEFAULT_SOURCE, RETIRED_BUILTIN_NAMESPACE, on);
    let ann = saved("codeberg.org/ann/looks", "ann", true);
    let ann_row = ("codeberg.org/ann/looks".to_string(), true);
    assert_eq!(
        opened_with(vec![old(true), ann.clone()]),
        [(DEFAULT_SOURCE.to_string(), true), ann_row.clone()]
    );
    assert!(
        !old_copy.exists(),
        "old copies of the built-ins are deleted"
    );
    assert_eq!(
        opened_with(vec![old(false)]),
        [(DEFAULT_SOURCE.to_string(), false)],
        "a default source switched off stays off"
    );
    let added_by_hand = saved(DEFAULT_SOURCE, BUILTIN_NAMESPACE, true);
    let noise_reduction = saved("bitmvk/prism-noise-reduction", BUILTIN_NAMESPACE, true);
    assert_eq!(
        opened_with(vec![old(true), ann, added_by_hand, noise_reduction]),
        [(DEFAULT_SOURCE.to_string(), true), ann_row],
        "one source publishes the built-in namespace"
    );
}

#[test]
fn a_bundled_tool_installed_before_it_was_bundled_shows_as_the_bundled_one() {
    let mut rt = app();
    let mut web = web();
    let before_the_bundle = String::from_utf8(web[PRISM_INDEX].clone())
        .unwrap()
        .replace("999.0.0", "0.1.0");
    web.insert(PRISM_INDEX.into(), before_the_bundle.into_bytes());
    with_sources(&mut rt, "before-bundle", web);
    rt.update(|s, _| check_due(s));
    settle(&mut rt, "checked", no_check_install_or_reload_running);
    rt.update(|s, _| install(s, DEFAULT_SOURCE, "bitmvk.grain"));
    settle(&mut rt, "installed", no_check_install_or_reload_running);
    let s = &rt.state;
    let src = s.sources.source(DEFAULT_SOURCE).unwrap();
    let status = status(s, src, &src.tools()[0]);
    assert_eq!(status.have, Have::BuiltIn);
    assert!(!status.can_revert, "the bundled copy already runs");
}

#[test]
fn the_source_page_and_the_update_dot_read_the_installed_tools_from_memory() {
    let mut rt = app();
    let dir = with_sources(&mut rt, "in-memory", web());
    rt.update(|s, _| check_due(s));
    settle(&mut rt, "checked", no_check_install_or_reload_running);
    rt.update(|s, _| install(s, DEFAULT_SOURCE, "bitmvk.grain"));
    settle(&mut rt, "installed", no_check_install_or_reload_running);
    std::fs::remove_dir_all(dir.join(TOOLS_DIR)).unwrap();
    let source = rt.state.sources.source(DEFAULT_SOURCE).unwrap();
    let grain = &source.tools()[0];
    assert_eq!(
        status(&rt.state, source, grain).have,
        Have::Installed(2),
        "the files are not looked at again until something changes them"
    );
}

fn an_install_ends_without_an_engine_that_can_start(asked_while_it_starts: bool) {
    let mut rt = app();
    with_sources(&mut rt, &format!("no-gpu-{asked_while_it_starts}"), web());
    rt.update(|s, _| check_due(s));
    settle(&mut rt, "checked", no_check_install_or_reload_running);
    rt.state.engine.lose();
    let ask = |rt: &mut Rt| rt.update(|s, _| install(s, DEFAULT_SOURCE, "bitmvk.grain"));
    if asked_while_it_starts {
        ask(&mut rt);
    }
    rt.update(|s, _| s.gpu_arrived(prism_core::testing::gpu(), false));
    if !asked_while_it_starts {
        ask(&mut rt);
    }
    assert!(rt.state.sources.installing.is_empty());
    assert_eq!(
        crate::app_tests::toast_text(&rt.state),
        crate::state::THE_GPU_IS_UNAVAILABLE
    );
}

#[test]
fn an_install_asked_for_after_the_engine_could_not_start_says_so() {
    an_install_ends_without_an_engine_that_can_start(false);
}

#[test]
fn an_install_waiting_for_an_engine_that_can_not_start_ends_and_says_so() {
    an_install_ends_without_an_engine_that_can_start(true);
}

#[test]
fn a_damaged_sources_file_is_set_aside_before_a_new_one_is_written() {
    let mut rt = app();
    let dir = with_sources(&mut rt, "lost-damaged", web());
    std::fs::create_dir_all(&dir).unwrap();
    std::fs::write(dir.join(SOURCES_FILE), b"the sources").unwrap();
    start_again_and_turn_the_default_source_off(&mut rt, &dir);
    let reads_the_new_one = ToolSources::new(Some(&dir), &rt.state.wake);
    assert!(!reads_the_new_one.sources[0].on);
    let aside = sources_set_aside_in(&dir);
    let [aside] = &aside[..] else {
        panic!("one file set aside: {aside:?}");
    };
    assert_eq!(std::fs::read(aside).unwrap(), b"the sources");
}

#[test]
fn a_sources_file_that_can_not_be_read_is_left_alone() {
    let mut rt = app();
    let dir = with_sources(&mut rt, "lost-unreadable", web());
    let sources = dir.join(SOURCES_FILE).join("sources");
    std::fs::create_dir_all(dir.join(SOURCES_FILE)).unwrap();
    std::fs::write(&sources, b"the sources").unwrap();
    start_again_and_turn_the_default_source_off(&mut rt, &dir);
    assert_eq!(std::fs::read(&sources).unwrap(), b"the sources");
    assert!(sources_set_aside_in(&dir).is_empty());
}

fn start_again_and_turn_the_default_source_off(rt: &mut Rt, dir: &Path) {
    rt.update(|s, _| {
        s.app_data = crate::app_data::AppData::load(Some(dir), &s.wake);
        s.sources = ToolSources::new(Some(dir), &s.wake);
        set_on(s, DEFAULT_SOURCE, false);
    });
    let failed = rt.state.app_data.writer.flush(0.0);
    assert!(failed.is_empty(), "{failed:?}");
}

fn sources_set_aside_in(dir: &Path) -> Vec<std::path::PathBuf> {
    std::fs::read_dir(dir)
        .unwrap()
        .map(|f| f.unwrap().path())
        .filter(|f| f.to_string_lossy().contains("tool-sources.json.corrupt-"))
        .collect()
}
