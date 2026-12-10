//! Headless tests of tool sources: checks, the Settings pages, installs, Revert, adding and
//! removing a source, and edits with missing tools. A fake fetcher answers from a map of
//! URLs, so no test reaches the network.

use super::*;
use crate::masks::tests::{Rt, temp_app_dir};
use crate::tests::{opened, settle, tap, texts, toggle_stack};
use prism_core::edit::{Instance, StackEntry};
use prism_core::tool::ToolId;
use prism_tools::installed::{Files, pack};
use std::collections::HashMap;

const PRISM_RELEASES: &str = "https://api.github.com/repos/bitmvk/prism/releases?per_page=1";
const PRISM_INDEX: &str = "https://x.test/prism/tools.json";
const ANN_RELEASES: &str = "https://codeberg.org/api/v1/repos/ann/looks/releases?limit=1";
const ANN_INDEX: &str = "https://x.test/ann/tools.json";

/// The built-in grain package as tool `id` named `name`.
fn grain_as(id: &str, name: &str) -> Files {
    let toml = include_str!("../../prism-tools/tools/grain/tool.toml")
        .replace("id = \"builtin.grain\"", &format!("id = \"{id}\""))
        .replace("name = \"Grain\"", &format!("name = \"{name}\""));
    Files::from([
        ("tool.toml".into(), toml.into_bytes()),
        ("icon.svg".into(), include_bytes!("../../prism-tools/tools/grain/icon.svg").to_vec()),
        ("shader.wgsl".into(), include_bytes!("../../prism-tools/tools/grain/shader.wgsl").to_vec()),
    ])
}

/// A fake web: the releases lists and indexes of Prism's source and Ann's (Codeberg), and
/// the zips they list: Prism's `builtin.grain` at rev 2 ("Grain II"), Ann's `ann.glow`.
fn web() -> HashMap<String, Vec<u8>> {
    let mut web = HashMap::new();
    let release = |index: &str| format!(r#"[{{"assets":[{{"name":"tools.json","browser_download_url":"{index}"}}]}}]"#);
    web.insert(PRISM_RELEASES.into(), release(PRISM_INDEX).into_bytes());
    web.insert(ANN_RELEASES.into(), release(ANN_INDEX).into_bytes());
    let entry = |web: &mut HashMap<String, Vec<u8>>, id: &str, name: &str, rev: u32| {
        let (zip, sha) = pack(&grain_as(id, name));
        let url = format!("https://x.test/{id}.zip");
        let json = format!(
            r#"{{"id":"{id}","rev":{rev},"name":"{name}","zip":"{url}","sha256":"{sha}","bytes":{},
               "requires":{{"package":1,"luau":null}},"notes":"Finer grain."}}"#,
            zip.len()
        );
        web.insert(url, zip);
        json
    };
    let grain = entry(&mut web, "builtin.grain", "Grain II", 2);
    let prism = format!(r#"{{"format":1,"name":"Prism built-ins","namespace":"builtin","tools":[{grain}]}}"#);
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

/// Gives the app tool sources kept in a fresh folder, answered by `web`.
fn with_sources(rt: &mut Rt, name: &str, web: HashMap<String, Vec<u8>>) -> std::path::PathBuf {
    let dir = temp_app_dir(&format!("sources-{name}"));
    let mut sources = ToolSources::new(Some(&dir));
    sources.fetch = fake(web);
    if let Some(w) = rt.state.waker.clone() {
        sources.set_waker(w);
    }
    rt.state.sources = sources;
    dir
}

fn app() -> Rt {
    let mut rt = rune::App::new(crate::tests::phone_app())
        .headless_runtime((390.0, 844.0), rune::Env::new(true, 3.0));
    rt.frame(0.0);
    settle(&mut rt, "engine", |s| s.engine.is_some());
    rt
}

fn has(rt: &Rt, key: &str) -> bool {
    rt.elements()
        .into_iter()
        .any(|e| e.key.as_deref() == Some(key) && !e.exiting)
}

/// No check, install or reload under way.
fn quiet(s: &State) -> bool {
    s.sources.checking.is_empty() && s.sources.installing.is_empty() && !s.sources.reload.is_pending()
}

fn tool_name_loaded(s: &State, id: &str) -> Option<String> {
    let eng = s.engine.as_ref()?;
    Some(eng.registry().tool(&ToolId::new(id))?.name.clone())
}

#[test]
fn a_check_offers_an_update_that_installs_and_reverts() {
    let mut rt = app();
    with_sources(&mut rt, "update", web());
    rt.update(|s, _| check_due(s));
    settle(&mut rt, "checked", quiet);
    assert!(has_updates(&rt.state));
    rt.frame(1.0 / 60.0);
    assert!(has(&rt, "library-settings-dot"), "a dot on Settings");
    // A check that ran just now isn't due again.
    rt.update(|s, _| check_due(s));
    assert!(rt.state.sources.checking.is_empty());

    tap(&mut rt, "library-settings");
    assert!(texts(&rt).iter().any(|t| t.contains("1 update")), "{:?}", texts(&rt));
    tap(&mut rt, "settings-cat-tools");
    assert!(has(&rt, "settings-source-0-updates"));
    tap(&mut rt, "settings-source-0-open");
    assert!(texts(&rt).iter().any(|t| t == "Finer grain."), "notes under an update");
    assert!(has(&rt, "settings-source-update-all"));
    tap(&mut rt, "settings-tool-update-builtin.grain");
    settle(&mut rt, "installed", |s| {
        quiet(s) && tool_name_loaded(s, "builtin.grain").as_deref() == Some("Grain II")
    });
    assert!(!has_updates(&rt.state));
    // The compiled geometry hooks are untouched; the new grain is the package's.
    let p = rt.state.sources.store.as_ref().unwrap().get("builtin", "builtin.grain");
    assert_eq!(p.map(|p| p.rev), Some(2));

    // Revert goes back to the compiled-in grain.
    rt.frame(1.0 / 60.0);
    tap(&mut rt, "settings-tool-revert-builtin.grain");
    settle(&mut rt, "reverted", |s| {
        quiet(s) && tool_name_loaded(s, "builtin.grain").as_deref() == Some("Grain")
    });
    assert!(has_updates(&rt.state));

    // Turning the default source off unloads its package; it can't be removed.
    rt.update(|s, _| install(s, DEFAULT_SOURCE, "builtin.grain"));
    settle(&mut rt, "installed again", |s| {
        quiet(s) && tool_name_loaded(s, "builtin.grain").as_deref() == Some("Grain II")
    });
    rt.frame(1.0 / 60.0);
    assert!(!has(&rt, "settings-source-remove"));
    rt.update(|s, _| remove(s, DEFAULT_SOURCE));
    assert!(rt.state.sources.source(DEFAULT_SOURCE).is_some());
    tap(&mut rt, "settings-source-on");
    settle(&mut rt, "unloaded", |s| {
        quiet(s) && tool_name_loaded(s, "builtin.grain").as_deref() == Some("Grain")
    });
    assert!(!rt.state.sources.source(DEFAULT_SOURCE).unwrap().on);
}

#[test]
fn a_bad_download_is_refused_and_shown_on_its_row() {
    let mut rt = app();
    let mut w = web();
    w.insert("https://x.test/builtin.grain.zip".into(), b"not a zip".to_vec());
    with_sources(&mut rt, "bad", w);
    rt.update(|s, _| check_due(s));
    settle(&mut rt, "checked", quiet);
    rt.update(|s, _| install(s, DEFAULT_SOURCE, "builtin.grain"));
    settle(&mut rt, "refused", quiet);
    let e = rt.state.sources.errors.get("builtin.grain").expect("the error is kept");
    assert!(e.contains("damaged"), "{e}");
    assert_eq!(tool_name_loaded(&rt.state, "builtin.grain").as_deref(), Some("Grain"));
}

#[test]
fn adding_a_source_shows_its_tools_and_asks_once() {
    let mut rt = app();
    let dir = with_sources(&mut rt, "add", web());
    tap(&mut rt, "library-settings");
    tap(&mut rt, "settings-cat-tools");
    tap(&mut rt, "settings-sources-add");
    assert!(has(&rt, "settings-sources-field"));
    rt.update(|s, _| s.sources.field = TextEdit::new("https://codeberg.org/ann/looks"));
    tap(&mut rt, "settings-sources-look");
    settle(&mut rt, "looked up", |s| matches!(s.sources.adding, Some(Adding::Found(..))));
    rt.frame(1.0 / 60.0);
    assert!(has(&rt, "settings-sources-offer-ann.glow"), "its tools first");
    assert!(texts(&rt).iter().any(|t| t == crate::tool_sources_ui::WARNING));
    tap(&mut rt, "settings-sources-ok");
    assert!(matches!(rt.state.sources.adding, Some(Adding::Confirm(..))), "asks first");
    tap(&mut rt, "settings-sources-ok");
    assert!(rt.state.sources.warned);
    let added = "codeberg.org/ann/looks";
    assert!(rt.state.sources.source(added).is_some_and(|s| s.on));
    assert_eq!(rt.state.lib.settings.source.as_deref(), Some(added), "its page opens");

    tap(&mut rt, "settings-tool-install-ann.glow");
    settle(&mut rt, "installed", |s| {
        quiet(s) && tool_name_loaded(s, "ann.glow").as_deref() == Some("Glow")
    });
    assert!(dir.join("tools/ann/ann.glow/1/tool.toml").exists());

    // Kept: a new start reads the same sources, names and warning.
    let back = ToolSources::new(Some(&dir));
    assert!(back.source(added).is_some() && back.warned);
    assert_eq!(back.names.get("ann.glow").map(String::as_str), Some("Glow"));
    assert!(back.tool_set().registry().tool(&ToolId::new("ann.glow")).is_some());

    // The same address again, or another source of the same namespace, is refused.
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
    settle(&mut rt, "refused", |s| matches!(s.sources.adding, Some(Adding::Failed(_))));
    assert!(matches!(&rt.state.sources.adding, Some(Adding::Failed(m)) if m.contains("`ann`")));
    rt.update(|s, _| s.sources.adding = None);

    // Off unloads its tools; removing it deletes them.
    rt.update(|s, _| set_on(s, added, false));
    settle(&mut rt, "off", |s| quiet(s) && tool_name_loaded(s, "ann.glow").is_none());
    rt.update(|s, _| set_on(s, added, true));
    settle(&mut rt, "on", |s| quiet(s) && tool_name_loaded(s, "ann.glow").is_some());
    rt.frame(1.0 / 60.0);
    tap(&mut rt, "settings-source-remove");
    settle(&mut rt, "removed", |s| quiet(s) && tool_name_loaded(s, "ann.glow").is_none());
    assert!(rt.state.sources.source(added).is_none());
    assert!(!dir.join("tools/ann").exists());
}

#[test]
fn an_index_this_app_cant_read_is_listed_greyed() {
    let mut rt = app();
    let mut w = web();
    w.insert(PRISM_INDEX.into(), br#"{"format":2,"name":"Future","namespace":"builtin"}"#.to_vec());
    with_sources(&mut rt, "future", w);
    rt.update(|s, _| check_due(s));
    settle(&mut rt, "checked", quiet);
    tap(&mut rt, "library-settings");
    tap(&mut rt, "settings-cat-tools");
    let detail = texts(&rt).into_iter().find(|t| t.contains("bitmvk/prism")).unwrap();
    assert!(detail.contains(crate::tool_sources_ui::NEEDS_NEWER), "{detail}");
}

/// Adds an instance of tool `tool` (made from the grain built-in's) to the open photo's
/// stack.
fn add_instance(rt: &mut Rt, tool: &str) -> prism_core::InstanceId {
    let tool = tool.to_string();
    rt.update(move |s, _| {
        let rec = s.rec.as_mut().unwrap();
        let id = rec.alloc_id();
        let mut params = prism_core::Params::default();
        params.set("amount", 60.0f32);
        rec.stack.push(StackEntry::Tool(Instance {
            id,
            tool: ToolId::new(&tool),
            tool_version: 1,
            enabled: true,
            params,
            opacity: 1.0,
            blend: Default::default(),
            name: None,
        }));
        s.render(Quality::Final);
    });
    rt.state.rec.as_ref().unwrap().stack.last().unwrap().id()
}

#[test]
fn a_missing_tool_is_left_out_named_and_installed_from_its_source() {
    let mut rt = opened();
    with_sources(&mut rt, "missing", web());
    // The app knows Ann's source and the name of her tool, but hasn't installed it.
    rt.update(|s, _| {
        open_add(s);
        s.sources.field = TextEdit::new("codeberg.org/ann/looks");
        look_up(s);
    });
    settle(&mut rt, "looked up", |s| matches!(s.sources.adding, Some(Adding::Found(..))));
    rt.update(|s, _| {
        s.sources.warned = true;
        add(s);
        s.lib.settings = Default::default();
    });
    let id = add_instance(&mut rt, "ann.glow");
    settle(&mut rt, "rendered", crate::tests::idle);
    assert_eq!(rt.state.engine.as_ref().unwrap().skipped(rt.state.rec.as_ref().unwrap()).len(), 1);
    toggle_stack(&mut rt);
    assert!(texts(&rt).iter().any(|t| t == "Glow (missing)"), "{:?}", texts(&rt));

    // Export asks first.
    rt.update(|s, _| s.open_export_panel());
    rt.frame(1.0 / 60.0);
    tap(&mut rt, "export-go");
    assert!(has(&rt, "export-missing"));
    assert!(texts(&rt).iter().any(|t| t == "1 tool is missing and will be left out."));
    assert!(rt.state.export_panel.is_some(), "nothing exported yet");
    rt.update(|s, _| s.export_panel = None);
    rt.frame(1.0 / 60.0);

    tap(&mut rt, &format!("stack-edit-{}", id.0));
    assert!(has(&rt, "missing-dialog"));
    tap(&mut rt, "missing-install");
    settle(&mut rt, "installed", |s| quiet(s) && tool_name_loaded(s, "ann.glow").is_some());
    settle(&mut rt, "rendered", crate::tests::idle);
    let s = &rt.state;
    assert!(s.engine.as_ref().unwrap().skipped(s.rec.as_ref().unwrap()).is_empty());
    rt.update(|s, _| s.sources.missing = None);
    rt.frame(1.0 / 60.0);
    assert!(!texts(&rt).iter().any(|t| t.contains("(missing)")));
}

#[test]
fn a_tool_older_than_the_edit_says_so_and_the_edit_keeps_it() {
    let mut rt = opened();
    let id = add_instance(&mut rt, "builtin.grain");
    rt.update(move |s, _| {
        let inst = s.rec.as_mut().unwrap().find_mut(id).unwrap();
        inst.tool_version = 9;
        inst.params.set("future", 1.0f32);
        s.render(Quality::Final);
    });
    settle(&mut rt, "rendered", crate::tests::idle);
    toggle_stack(&mut rt);
    assert!(texts(&rt).iter().any(|t| t == "needs a newer Grain"), "{:?}", texts(&rt));
    // Saving keeps the instance and its params as they were.
    let rec = rt.state.rec.clone().unwrap();
    let back: prism_core::EditRecord =
        serde_json::from_str(&serde_json::to_string(&rec).unwrap()).unwrap();
    let inst = back.find(id).unwrap();
    assert_eq!((inst.tool_version, inst.params.get::<f32>("future")), (9, Some(1.0)));
}
