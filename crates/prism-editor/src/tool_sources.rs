//! Tool sources in the editor: the sources the user added (`tool-sources.json` in the app's
//! folder), their indexes, the packages installed from them (`tools/`,
//! [`prism_tools::installed::Store`]) and the registry those make.
//!
//! - **Sources.** [`DEFAULT_SOURCE`] is always listed first; it can be turned off but not
//!   removed. Each source keeps its last index, so the app knows the tools it lists offline.
//! - **Checks** fetch a source's index on a worker ([`Jobs`], as model downloads do): when
//!   the app opens, at most every [`CHECK_EVERY`] ([`check_due`]), and on "Check now".
//!   Nothing updates on its own; a newer rev is offered as an update ([`status`]).
//! - **Installs** download a package, check it and keep it on a worker, then [`reload`]
//!   swaps in an engine with the new registry ([`ToolSet::registry`],
//!   [`prism_core::Engine::with_registry`]) so the open photo picks it up. Turning a source
//!   off or removing it reloads without its tools.
//! - **Names.** The app remembers every tool name it has seen ([`ToolSources::names`]), so an
//!   edit whose tool went missing still shows it by name ([`tool_name`]).
//!
//! All network access goes through [`ToolSources::fetch`]: the app's HTTP client
//! ([`prism_ml::fetch`]), or a fake under test.

use crate::jobs::Jobs;
use crate::{Quality, State, ToastKind};
use prism_core::{DeviceLimits, Engine, Registry};
use prism_tools::installed::{self, Package, Store};
use prism_tools::sources::{Address, BUILTIN_NAMESPACE, DEFAULT_SOURCE, Entry, Index};
use rune::{Latest, TextEdit, Waker};
use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::sync::Arc;

/// Where the sources are kept, in the app's folder.
const FILE: &str = "tool-sources.json";
/// Where installed packages live, in the app's folder.
const TOOLS_DIR: &str = "tools";
/// The least time between two automatic checks of a source, in seconds.
pub(crate) const CHECK_EVERY: u64 = 6 * 3600;
/// Largest releases listing or index read.
const LISTING_LIMIT: u64 = 4 << 20;

/// Downloads a URL into memory, refusing more than the given bytes.
pub(crate) type Fetch = Arc<dyn Fn(&str, u64) -> Result<Vec<u8>, String> + Send + Sync>;

/// The app's HTTP client, shared with the model catalog.
fn net() -> Fetch {
    Arc::new(|url, limit| prism_ml::fetch(url, limit).map_err(|e| e.to_string()))
}

/// One added source, as kept.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub(crate) struct Source {
    /// [`Address::text`].
    pub(crate) address: String,
    /// Its tools are loaded.
    pub(crate) on: bool,
    /// Its index as last fetched; `None` before the first check (the default source only:
    /// others are looked up before they are added).
    #[serde(default)]
    pub(crate) index: Option<Index>,
    /// When it was last checked, in Unix seconds.
    #[serde(default)]
    pub(crate) checked: Option<u64>,
}

impl Source {
    pub(crate) fn is_default(&self) -> bool {
        self.address == DEFAULT_SOURCE
    }

    /// The namespace of its tools: its index's (the default source's is `builtin` before
    /// its first check).
    pub(crate) fn namespace(&self) -> Option<&str> {
        match &self.index {
            Some(ix) if !ix.namespace.is_empty() => Some(&ix.namespace),
            _ => self.is_default().then_some(BUILTIN_NAMESPACE),
        }
    }

    /// Its name: its index's, else its address.
    pub(crate) fn name(&self) -> String {
        match &self.index {
            Some(ix) if !ix.name.is_empty() => ix.name.clone(),
            _ if self.is_default() => "Prism".into(),
            _ => self.address.clone(),
        }
    }

    /// The tools it lists, when this app reads its index.
    pub(crate) fn tools(&self) -> &[Entry] {
        self.index
            .as_ref()
            .filter(|ix| ix.readable())
            .map_or(&[], |ix| &ix.tools)
    }
}

/// What `tool-sources.json` holds.
#[derive(Default, Serialize, Deserialize)]
struct Kept {
    sources: Vec<Source>,
    #[serde(default)]
    names: BTreeMap<String, String>,
    #[serde(default)]
    warned: bool,
}

/// The Add source dialog, while it is open.
#[derive(Clone, Debug, PartialEq)]
pub(crate) enum Adding {
    /// The field is being typed in.
    Typing,
    /// The typed address's index is being fetched.
    Looking(String),
    /// Its index, shown before adding.
    Found(Address, Index),
    /// The one-time warning about other sources' tools, before adding.
    Confirm(Address, Index),
    /// Why the typed address can't be added.
    Failed(String),
}

pub(crate) struct ToolSources {
    /// `tool-sources.json`; `None` keeps nothing (no app folder).
    file: Option<PathBuf>,
    /// The installed packages; `None` when nothing can be kept.
    pub(crate) store: Option<Store>,
    /// The default source first.
    pub(crate) sources: Vec<Source>,
    /// Every tool name the app has seen, by id: a missing tool's last-known name.
    pub(crate) names: BTreeMap<String, String>,
    /// The warning about other sources' tools was confirmed once.
    pub(crate) warned: bool,
    pub(crate) fetch: Fetch,
    /// Index fetches, keyed `check:{address}`, or `lookup:{address}` for the Add dialog.
    checks: Jobs<Index>,
    /// Package downloads by tool id, one at a time.
    installs: Jobs<String>,
    /// Sources being checked, by address.
    pub(crate) checking: HashSet<String>,
    /// Why each source's last check failed, by address.
    pub(crate) failed: HashMap<String, String>,
    /// Tools being installed, by id.
    pub(crate) installing: HashSet<String>,
    /// Why each tool's last install failed, by id, shown on its row.
    pub(crate) errors: HashMap<String, String>,
    /// The Add source dialog's field.
    pub(crate) field: TextEdit,
    pub(crate) adding: Option<Adding>,
    /// The missing tool whose dialog is open in the editor, by instance.
    pub(crate) missing: Option<prism_core::InstanceId>,
    /// An engine with the new registry, built off the UI thread ([`reload`]).
    reload: Latest<Result<Arc<Engine>, String>>,
}

impl ToolSources {
    /// The sources kept under `app_dir`; without one, the default source in memory.
    pub(crate) fn new(app_dir: Option<&Path>) -> Self {
        let file = app_dir.map(|d| d.join(FILE));
        let kept: Kept = (file.as_ref())
            .and_then(|f| std::fs::read(f).ok())
            .and_then(|b| serde_json::from_slice(&b).ok())
            .unwrap_or_default();
        let mut sources = kept.sources;
        sources.retain(|s| Address::parse(&s.address).is_ok());
        if !sources.iter().any(Source::is_default) {
            sources.insert(
                0,
                Source {
                    address: DEFAULT_SOURCE.into(),
                    on: true,
                    index: None,
                    checked: None,
                },
            );
        }
        Self {
            file,
            store: app_dir.map(|d| Store::new(d.join(TOOLS_DIR))),
            sources,
            names: kept.names,
            warned: kept.warned,
            fetch: net(),
            checks: Jobs::new("prism-tool-check", 2),
            installs: Jobs::new("prism-tool-install", 1),
            checking: HashSet::new(),
            failed: HashMap::new(),
            installing: HashSet::new(),
            errors: HashMap::new(),
            field: TextEdit::default(),
            adding: None,
            missing: None,
            reload: Latest::default(),
        }
    }

    pub(crate) fn set_waker(&mut self, waker: Waker) {
        self.checks.set_waker(waker.clone());
        self.installs.set_waker(waker.clone());
        self.reload.set_waker(waker);
    }

    /// Keeps the sources, names and warning in `tool-sources.json`.
    fn save(&self) {
        let Some(file) = &self.file else { return };
        let kept = Kept {
            sources: self.sources.clone(),
            names: self.names.clone(),
            warned: self.warned,
        };
        let Ok(json) = serde_json::to_vec_pretty(&kept) else {
            return;
        };
        // Through a temporary file, so a failed write never leaves half a list.
        let tmp = file.with_extension("json.tmp");
        if let Err(e) = std::fs::write(&tmp, json).and_then(|()| std::fs::rename(&tmp, file)) {
            eprintln!("prism: can't keep the tool sources: {e}");
        }
    }

    pub(crate) fn source(&self, address: &str) -> Option<&Source> {
        self.sources.iter().find(|s| s.address == address)
    }

    fn source_mut(&mut self, address: &str) -> Option<&mut Source> {
        self.sources.iter_mut().find(|s| s.address == address)
    }

    /// The installed packages and namespaces the registry is built from.
    pub(crate) fn tool_set(&self) -> ToolSet {
        ToolSet {
            store: self.store.clone(),
            on: (self.sources.iter())
                .filter(|s| s.on)
                .filter_map(|s| s.namespace().map(str::to_string))
                .collect(),
        }
    }

    /// Remembers the names of `tools`, keeping them when they changed.
    fn learn<'a>(&mut self, tools: impl Iterator<Item = (&'a str, &'a str)>) {
        let mut changed = false;
        for (id, name) in tools {
            if self.names.get(id).map(String::as_str) != Some(name) {
                self.names.insert(id.to_string(), name.to_string());
                changed = true;
            }
        }
        if changed {
            self.save();
        }
    }
}

/// The installed packages of the sources that are on: what the registry is built from.
#[derive(Clone, Debug, Default)]
pub(crate) struct ToolSet {
    store: Option<Store>,
    /// The namespaces of the sources that are on.
    on: Vec<String>,
}

impl ToolSet {
    /// The built-ins, then the installed packages of the sources that are on
    /// ([`installed::registry`]). A package that no longer loads is left out.
    pub(crate) fn registry(&self) -> Registry {
        let packages = (self.store.as_ref())
            .map(|st| st.load(&|ns| self.on.iter().any(|n| n == ns)))
            .unwrap_or_default();
        let defs = (packages.into_iter())
            .filter_map(|(p, def)| match def {
                Ok(d) => Some((d, p.rev)),
                Err(e) => {
                    eprintln!("prism: tool package `{}` doesn't load: {e}", p.id);
                    None
                }
            })
            .collect();
        let (reg, errors) = installed::registry(DeviceLimits::MOBILE, defs);
        for (id, e) in errors {
            eprintln!("prism: tool package `{id}` doesn't register: {e}");
        }
        reg
    }
}

/// Now, in Unix seconds.
pub(crate) fn now() -> u64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_or(0, |d| d.as_secs())
}

// ── what a source offers ────────────────────────────────────────────

/// Where a listed tool stands here.
#[derive(Clone, Debug, PartialEq)]
pub(crate) struct Status {
    /// The installed package, if any.
    pub(crate) package: Option<Package>,
    /// The rev in use: the package's, or a compiled-in built-in's; `None` when not here.
    pub(crate) have: Option<u32>,
    /// This app can run the listed package.
    pub(crate) runs: bool,
    /// The listed rev is newer than the one in use.
    pub(crate) update: bool,
    /// Revert goes back to the previous rev, or for a built-in to the compiled-in one.
    pub(crate) can_revert: bool,
}

/// Where tool `e` of `source` stands.
pub(crate) fn status(s: &State, source: &Source, e: &Entry) -> Status {
    let ns = source.namespace().unwrap_or_default();
    let package = (s.sources.store.as_ref()).and_then(|st| st.get(ns, &e.id));
    let builtin = ns == BUILTIN_NAMESPACE && installed::builtin_rev(&e.id) > 0;
    let have = (package.as_ref().map(|p| p.rev))
        .or_else(|| builtin.then(|| installed::builtin_rev(&e.id)));
    let runs = e.runs_here();
    Status {
        update: runs && have.is_some_and(|h| e.rev > h),
        can_revert: package
            .as_ref()
            .is_some_and(|p| p.previous.is_some() || builtin),
        package,
        have,
        runs,
    }
}

/// How many of `source`'s tools have an update.
pub(crate) fn updates(s: &State, source: &Source) -> usize {
    (source.tools().iter())
        .filter(|e| status(s, source, e).update)
        .count()
}

/// Whether a source that is on has an update (the dot on the Settings button).
pub(crate) fn has_updates(s: &State) -> bool {
    (s.sources.sources.iter()).any(|src| src.on && updates(s, src) > 0)
}

/// The name of tool `id`: the loaded tool's, else the last one seen, else its id.
pub(crate) fn tool_name(s: &State, id: &str) -> String {
    let loaded = (s.engine.as_ref())
        .and_then(|e| e.registry().tool(&prism_core::tool::ToolId::new(id)).map(|d| d.name.clone()));
    loaded
        .or_else(|| s.sources.names.get(id).cloned())
        .unwrap_or_else(|| id.to_string())
}

/// The first source that is on and lists tool `id` in a package this app runs: its address.
pub(crate) fn source_listing(s: &State, id: &str) -> Option<String> {
    (s.sources.sources.iter())
        .filter(|src| src.on)
        .find(|src| src.tools().iter().any(|e| e.id == id && e.runs_here()))
        .map(|src| src.address.clone())
}

// ── checks ──────────────────────────────────────────────────────────

/// Fetches the index `address` names: through its forge's releases list, or as is.
fn fetch_index(fetch: &Fetch, address: &Address) -> Result<Index, String> {
    let releases = match address.releases_url() {
        Some(url) => Some(fetch(&url, LISTING_LIMIT)?),
        None => None,
    };
    let url = address.index_url(releases.as_deref())?;
    Index::parse(&fetch(&url, LISTING_LIMIT)?)
}

/// Queues a fetch of `address`'s index; `lookup` for the Add dialog.
fn queue_check(s: &mut State, address: &str, lookup: bool) {
    let Ok(parsed) = Address::parse(address) else {
        return;
    };
    let fetch = s.sources.fetch.clone();
    if !lookup {
        s.sources.checking.insert(address.to_string());
    }
    let key = format!("{}:{address}", if lookup { "lookup" } else { "check" });
    s.sources
        .checks
        .push_back(key, Box::new(move || fetch_index(&fetch, &parsed)));
}

/// Checks source `address` now.
pub(crate) fn check(s: &mut State, address: &str) {
    if !s.sources.checking.contains(address) {
        queue_check(s, address, false);
    }
}

/// Checks every source that is on ("Check now").
pub(crate) fn check_all(s: &mut State) {
    let on: Vec<String> = (s.sources.sources.iter())
        .filter(|src| src.on)
        .map(|src| src.address.clone())
        .collect();
    for a in on {
        check(s, &a);
    }
}

/// Checks the sources that are on and weren't checked in the last [`CHECK_EVERY`] (when the
/// app opens).
pub(crate) fn check_due(s: &mut State) {
    let now = now();
    let due: Vec<String> = (s.sources.sources.iter())
        .filter(|src| src.on && src.checked.is_none_or(|t| now.saturating_sub(t) >= CHECK_EVERY))
        .map(|src| src.address.clone())
        .collect();
    for a in due {
        check(s, &a);
    }
}

/// Takes a landed check of source `address`: its new index, unless its namespace now
/// clashes with another source's.
fn land_check(s: &mut State, address: String, index: Index) {
    let others: Vec<&str> = (s.sources.sources.iter())
        .filter(|src| src.address != address)
        .filter_map(Source::namespace)
        .collect();
    let default = address == DEFAULT_SOURCE;
    let clash = if default && index.readable() && index.namespace != BUILTIN_NAMESPACE {
        Some("Prism's own source must publish the built-in tools".to_string())
    } else {
        prism_tools::sources::namespace_conflict(&index.namespace, default, &others)
    };
    if let Some(why) = clash {
        s.sources.failed.insert(address, why);
        return;
    }
    s.sources.failed.remove(&address);
    s.sources
        .learn(index.tools.iter().map(|e| (e.id.as_str(), e.name.as_str())));
    if let Some(src) = s.sources.source_mut(&address) {
        src.index = Some(index);
        src.checked = Some(now());
    }
    s.sources.save();
}

// ── adding and removing ─────────────────────────────────────────────

/// Opens the Add source dialog, empty.
pub(crate) fn open_add(s: &mut State) {
    s.sources.field = TextEdit::default();
    s.sources.adding = Some(Adding::Typing);
}

/// The Add dialog's Look up: fetches the typed address's index, unless it is malformed or
/// already added.
pub(crate) fn look_up(s: &mut State) {
    let address = match Address::parse(&s.sources.field.text) {
        Ok(a) => a,
        Err(e) => {
            s.sources.adding = Some(Adding::Failed(e));
            return;
        }
    };
    let text = address.text();
    if s.sources.source(&text).is_some() || address.is_default() {
        s.sources.adding = Some(Adding::Failed("This source is already added".into()));
        return;
    }
    s.sources.adding = Some(Adding::Looking(text.clone()));
    queue_check(s, &text, true);
}

/// Takes a landed lookup into the Add dialog, if it is still the one it waits for.
fn land_lookup(s: &mut State, address: &str, r: Result<Index, String>) {
    if s.sources.adding != Some(Adding::Looking(address.to_string())) {
        return;
    }
    let Ok(parsed) = Address::parse(address) else {
        return;
    };
    let taken: Vec<&str> = (s.sources.sources.iter())
        .filter_map(Source::namespace)
        .collect();
    s.sources.adding = Some(match r {
        Err(e) => Adding::Failed(format!("Couldn't read its tools: {e}")),
        Ok(ix) => match prism_tools::sources::namespace_conflict(&ix.namespace, false, &taken) {
            Some(why) => Adding::Failed(why),
            None => Adding::Found(parsed, ix),
        },
    });
}

/// The Add dialog's Add: the first time, asks to confirm that other sources' tools run their
/// own code; then adds the source.
pub(crate) fn add(s: &mut State) {
    // An address typed since the lookup is looked up first.
    let typed = Address::parse(&s.sources.field.text).map(|a| a.text());
    if let Some(Adding::Found(a, _)) = &s.sources.adding
        && typed.as_ref() != Ok(&a.text())
    {
        return look_up(s);
    }
    match s.sources.adding.take() {
        Some(Adding::Found(a, ix)) if !s.sources.warned => {
            s.sources.adding = Some(Adding::Confirm(a, ix));
        }
        Some(Adding::Found(a, ix) | Adding::Confirm(a, ix)) => {
            s.sources.warned = true;
            add_source(s, a, ix);
        }
        other => s.sources.adding = other,
    }
}

/// Adds `address` with its looked-up `index`, on, and opens its page.
fn add_source(s: &mut State, address: Address, index: Index) {
    let text = address.text();
    s.sources
        .learn(index.tools.iter().map(|e| (e.id.as_str(), e.name.as_str())));
    s.sources.sources.push(Source {
        address: text.clone(),
        on: true,
        index: Some(index),
        checked: Some(now()),
    });
    s.sources.save();
    s.sources.adding = None;
    s.lib.settings.dialog = None;
    s.lib.settings.source = Some(text);
}

/// Turns source `address` on or off: its tools load or unload.
pub(crate) fn set_on(s: &mut State, address: &str, on: bool) {
    let Some(src) = s.sources.source_mut(address) else {
        return;
    };
    src.on = on;
    s.sources.save();
    reload(s);
    if on {
        check_due(s);
    }
}

/// Removes source `address` and deletes its tools. The default source stays.
pub(crate) fn remove(s: &mut State, address: &str) {
    let Some(src) = s.sources.source(address).filter(|src| !src.is_default()) else {
        return;
    };
    if let (Some(store), Some(ns)) = (&s.sources.store, src.namespace())
        && let Err(e) = store.remove_namespace(ns)
    {
        s.show_toast(format!("Couldn't delete its tools: {e}"), ToastKind::Error);
    }
    s.sources.sources.retain(|src| src.address != address);
    s.sources.save();
    s.lib.settings.source = None;
    reload(s);
}

// ── installs ────────────────────────────────────────────────────────

/// Downloads and installs tool `id` of source `address` on a worker; the registry reloads
/// when it lands.
pub(crate) fn install(s: &mut State, address: &str, id: &str) {
    let Some(store) = s.sources.store.clone() else {
        s.show_toast("Tools can't be kept on this device", ToastKind::Error);
        return;
    };
    let Some(src) = s.sources.source(address) else {
        return;
    };
    let (Some(ns), Some(entry)) = (src.namespace(), src.tools().iter().find(|e| e.id == id))
    else {
        return;
    };
    if s.sources.installing.contains(id) {
        return;
    }
    let (ns, entry) = (ns.to_string(), entry.clone());
    let fetch = s.sources.fetch.clone();
    s.sources.installing.insert(id.to_string());
    s.sources.errors.remove(id);
    s.sources.installs.push_back(
        id.to_string(),
        Box::new(move || {
            // One byte past the size it claims shows a mismatch.
            let zip = fetch(&entry.zip, entry.bytes + 1)?;
            store
                .install(&ns, &entry, &zip)
                .map_err(|e| e.to_string())?;
            Ok(entry.name)
        }),
    );
}

/// Installs every update of source `address`.
pub(crate) fn update_all(s: &mut State, address: &str) {
    let Some(src) = s.sources.source(address) else {
        return;
    };
    let ids: Vec<String> = (src.tools().iter())
        .filter(|e| status(s, src, e).update)
        .map(|e| e.id.clone())
        .collect();
    for id in ids {
        install(s, address, &id);
    }
}

/// Goes back from tool `id`'s rev in use: to the previous one kept, or for a built-in
/// without one, to the compiled-in tool.
pub(crate) fn revert(s: &mut State, address: &str, id: &str) {
    let (Some(store), Some(src)) = (s.sources.store.clone(), s.sources.source(address)) else {
        return;
    };
    let Some(ns) = src.namespace().map(str::to_string) else {
        return;
    };
    let r = match store.get(&ns, id) {
        Some(p) if p.previous.is_some() => store.revert(&ns, id).map(|_| ()),
        Some(_) => store.remove(&ns, id),
        None => return,
    };
    match r {
        Ok(()) => reload(s),
        Err(e) => s.show_toast(format!("Couldn't revert: {e}"), ToastKind::Error),
    }
}

// ── the registry ────────────────────────────────────────────────────

/// Builds an engine with the current tools ([`ToolSet::registry`]) off the UI thread; `poll`
/// swaps it in and renders again.
pub(crate) fn reload(s: &mut State) {
    let Some(eng) = s.engine.clone() else {
        return;
    };
    let set = s.sources.tool_set();
    s.sources.reload.request((), move |_| {
        crate::guard(
            move || Ok(Arc::new(eng.with_registry(set.registry()))),
            |e| e,
        )
    });
}

/// Remembers the names of `eng`'s tools.
pub(crate) fn learn_tools(s: &mut State, eng: &Engine) {
    s.sources
        .learn(eng.registry().tools().map(|d| (d.id.0.as_str(), d.name.as_str())));
}

/// Takes landed checks, installs and reloads, and toasts tool hook errors
/// ([`prism_tools::luau::take_errors`]). True when the view must be rebuilt.
pub(crate) fn poll(s: &mut State) -> bool {
    let mut changed = false;
    // A tool's Luau hooks failed (its first error this session, or they were turned off).
    let hook_errors = prism_tools::luau::take_errors();
    if !hook_errors.is_empty() {
        let msg: Vec<String> = hook_errors.iter().map(ToString::to_string).collect();
        s.show_toast(msg.join("\n"), ToastKind::Error);
        changed = true;
    }
    for (key, r) in s.sources.checks.take_done() {
        changed = true;
        let (kind, address) = key.split_once(':').unwrap_or(("check", &key));
        let address = address.to_string();
        if kind == "lookup" {
            land_lookup(s, &address, r);
            continue;
        }
        s.sources.checking.remove(&address);
        match r {
            Ok(index) => land_check(s, address, index),
            Err(e) => {
                s.sources.failed.insert(address, e);
            }
        }
    }
    let mut installed = false;
    for (id, r) in s.sources.installs.take_done() {
        changed = true;
        s.sources.installing.remove(&id);
        match r {
            Ok(name) => {
                installed = true;
                s.show_toast(format!("{name} is installed"), ToastKind::Info);
            }
            Err(e) => {
                s.show_toast(format!("Couldn't install the tool: {e}"), ToastKind::Error);
                s.sources.errors.insert(id, e);
            }
        }
    }
    if installed {
        reload(s);
    }
    if let Some(r) = s.sources.reload.take() {
        changed = true;
        match r {
            Ok(eng) => {
                s.rows_cache.set(None);
                s.set_engine(eng);
                if s.rec.is_some() {
                    s.render(Quality::Final);
                }
            }
            Err(e) => s.show_toast(format!("Couldn't load the tools: {e}"), ToastKind::Error),
        }
    }
    changed
}

#[cfg(test)]
#[path = "tool_sources_tests.rs"]
mod tests;
