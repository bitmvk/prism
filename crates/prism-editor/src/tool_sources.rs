mod installed_tools;

use crate::jobs::Jobs;
use crate::kept_file::KeptFile;
use crate::session::PendingDropped;
use crate::state::{EngineIs, THE_GPU_IS_UNAVAILABLE};
use crate::{State, ToastKind};
use installed_tools::InstalledTools;
use prism_core::files::{Durability, write_atomic};
use prism_core::package::PackageAge;
use prism_core::tool::RETIRED_BUILTIN_NAMESPACE;
use prism_core::{DeviceLimits, Engine, Registry};
use prism_tools::installed::{self, Package, Store};
use prism_tools::sources::{
    Address, BUILTIN_NAMESPACE, DEFAULT_SOURCE, Entry, Index, released_after_the_bundled_tools,
};
use rune::TextEdit;
use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::sync::Arc;

const SOURCES_FILE: &str = "tool-sources.json";
const TOOLS_DIR: &str = "tools";
const FORMER_DEFAULT_SOURCE: &str = "bitmvk/prism";
pub(crate) const CHECK_EVERY_SECS: u64 = 6 * 3600;
const LISTING_LIMIT_BYTES: u64 = 4 << 20;

pub(crate) type Fetch = Arc<dyn Fn(&str, u64) -> Result<Vec<u8>, String> + Send + Sync>;

fn net() -> Fetch {
    Arc::new(|url, limit| prism_ml::fetch(url, limit).map_err(|e| e.to_string()))
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub(crate) struct Source {
    pub(crate) address: String,
    pub(crate) on: bool,
    #[serde(default)]
    pub(crate) index: Option<Index>,
    #[serde(default)]
    pub(crate) checked: Option<u64>,
}

impl Source {
    pub(crate) fn is_default(&self) -> bool {
        self.address == DEFAULT_SOURCE
    }

    pub(crate) fn namespace(&self) -> Option<&str> {
        match &self.index {
            Some(ix) if !ix.namespace.is_empty() => Some(&ix.namespace),
            _ => self.is_default().then_some(BUILTIN_NAMESPACE),
        }
    }

    pub(crate) fn name(&self) -> String {
        match &self.index {
            Some(ix) if !ix.name.is_empty() => ix.name.clone(),
            _ if self.is_default() => "Prism".into(),
            _ => self.address.clone(),
        }
    }

    pub(crate) fn tools(&self) -> &[Entry] {
        self.index
            .as_ref()
            .filter(|ix| ix.readable())
            .map_or(&[], |ix| &ix.tools)
    }
}

#[derive(Default, Serialize, Deserialize)]
struct Kept {
    sources: Vec<Source>,
    #[serde(default)]
    names: BTreeMap<String, String>,
    #[serde(default)]
    warned: bool,
}

#[derive(Clone, Debug, PartialEq)]
pub(crate) enum Adding {
    Typing,
    Looking(String),
    Found(Address, Index),
    Confirm(Address, Index),
    Failed(String),
}

pub(crate) struct ToolSources {
    file: Option<PathBuf>,
    pub(crate) store: Option<InstalledTools>,
    pub(crate) sources: Vec<Source>,
    pub(crate) names: BTreeMap<String, String>,
    pub(crate) warned: bool,
    pub(crate) fetch: Fetch,
    checks: Jobs<String, Index>,
    installs: Jobs<String, String>,
    pub(crate) checking: HashSet<String>,
    pub(crate) failed: HashMap<String, String>,
    pub(crate) installing: HashSet<String>,
    awaiting_device: Vec<(String, String)>,
    pub(crate) errors: HashMap<String, String>,
    pub(crate) field: TextEdit,
    pub(crate) adding: Option<Adding>,
    pub(crate) missing: Option<prism_core::InstanceId>,
    reload: crate::jobs::Background<Result<prism_core::engine::KeyedEngine, String>>,
    pub(crate) warning: Option<String>,
}

impl ToolSources {
    pub(crate) fn in_flight(&self) -> bool {
        self.checks.busy() || self.installs.busy() || self.reload.in_flight()
    }

    pub(crate) fn new(app_dir: Option<&Path>, wake: &crate::jobs::AppWake) -> Self {
        let mut file = app_dir.map(|d| d.join(SOURCES_FILE));
        let (kept, warning) = match file.as_deref().map(KeptFile::read) {
            None | Some(KeptFile::Missing) => (Kept::default(), None),
            Some(KeptFile::Read(kept)) => (kept, None),
            Some(KeptFile::Unread(unread)) => {
                file = file.filter(|_| unread.a_new_one_may_take_its_place());
                (Kept::default(), Some(unread.warning("tool source list")))
            }
        };
        let mut store = app_dir.map(|d| InstalledTools::read_from(d.join(TOOLS_DIR)));
        if let Some(tools) = &mut store
            && let Err(e) = tools.change(|store| store.remove_namespace(RETIRED_BUILTIN_NAMESPACE))
        {
            eprintln!("prism: old copies of the built-in tools can't be deleted: {e}");
        }
        Self {
            file,
            store,
            sources: led_by_the_default_source(kept.sources),
            names: kept.names,
            warned: kept.warned,
            fetch: net(),
            checks: wake.pool("prism-tool-check", 2),
            installs: wake.pool("prism-tool-install", 1),
            checking: HashSet::new(),
            failed: HashMap::new(),
            installing: HashSet::new(),
            awaiting_device: Vec::new(),
            errors: HashMap::new(),
            field: TextEdit::default(),
            adding: None,
            missing: None,
            reload: wake.background(),
            warning,
        }
    }

    fn kept(&self) -> Option<(PathBuf, Kept)> {
        let kept = Kept {
            sources: self.sources.clone(),
            names: self.names.clone(),
            warned: self.warned,
        };
        Some((self.file.clone()?, kept))
    }

    pub(crate) fn source(&self, address: &str) -> Option<&Source> {
        self.sources.iter().find(|s| s.address == address)
    }

    fn source_mut(&mut self, address: &str) -> Option<&mut Source> {
        self.sources.iter_mut().find(|s| s.address == address)
    }

    pub(crate) fn tool_set(&self) -> ToolSet {
        ToolSet {
            store: self.store.as_ref().map(InstalledTools::store_for_a_worker),
            on: (self.sources.iter())
                .filter(|s| s.on)
                .filter_map(|s| s.namespace().map(str::to_string))
                .collect(),
        }
    }

    fn learn<'a>(&mut self, tools: impl Iterator<Item = (&'a str, &'a str)>) -> bool {
        let mut changed = false;
        for (id, name) in tools {
            if self.names.get(id).map(String::as_str) != Some(name) {
                self.names.insert(id.to_string(), name.to_string());
                changed = true;
            }
        }
        changed
    }
}

#[derive(Clone, Debug, Default)]
pub(crate) struct ToolSet {
    store: Option<Store>,
    on: Vec<String>,
}

impl ToolSet {
    pub(crate) fn registry(&self, limits: DeviceLimits) -> Registry {
        let packages = (self.store.as_ref())
            .map(|st| st.load(&|ns| self.on.iter().any(|n| n == ns)))
            .unwrap_or_default();
        let defs = (packages.into_iter())
            .filter_map(|(p, def)| match def {
                Ok(d) => Some((d, p.released)),
                Err(e) => {
                    eprintln!("prism: tool package `{}` doesn't load: {e}", p.id);
                    None
                }
            })
            .collect();
        let (reg, errors) = installed::registry(limits, defs);
        for (id, e) in errors {
            eprintln!("prism: tool package `{id}` doesn't register: {e}");
        }
        crate::icons::draw_ahead_the_icons_of(reg.tools());
        reg
    }
}

fn led_by_the_default_source(mut kept: Vec<Source>) -> Vec<Source> {
    let former = kept.iter().find(|s| s.address == FORMER_DEFAULT_SOURCE);
    let default = (kept.iter().find(|s| s.is_default()).cloned()).unwrap_or(Source {
        address: DEFAULT_SOURCE.into(),
        on: former.is_none_or(|f| f.on),
        index: None,
        checked: None,
    });
    kept.retain(|s| {
        Address::parse(&s.address).is_ok()
            && ![DEFAULT_SOURCE, FORMER_DEFAULT_SOURCE].contains(&s.address.as_str())
            && s.namespace() != Some(BUILTIN_NAMESPACE)
    });
    kept.insert(0, default);
    kept
}

fn keep(s: &mut State) {
    let Some((file, kept)) = s.sources.kept() else {
        return;
    };
    s.app_data.writer.write(
        crate::settings_writer::SettingsFile::ToolSources,
        move || {
            let json = serde_json::to_vec_pretty(&kept).map_err(|e| e.to_string())?;
            write_atomic(&file, &json, Durability::SyncedToDisk).map_err(|e| e.to_string())
        },
    );
}

pub(crate) fn now() -> u64 {
    crate::test_seam::wall_clock_secs().cast_unsigned()
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Have {
    Nothing,
    BuiltIn,
    Installed(u32),
}

#[derive(Clone, Debug, PartialEq)]
pub(crate) struct Status {
    pub(crate) package: Option<Package>,
    pub(crate) have: Have,
    pub(crate) unfit: Option<PackageAge>,
    pub(crate) update: bool,
    pub(crate) can_revert: bool,
}

pub(crate) fn status(s: &State, source: &Source, e: &Entry) -> Status {
    let ns = source.namespace().unwrap_or_default();
    let package = (s.sources.store.as_ref()).and_then(|st| st.get(ns, &e.id));
    let builtin = ns == BUILTIN_NAMESPACE && installed::is_builtin(&e.id);
    let have = match (&package, builtin) {
        (Some(p), true) if !installed::outdates_the_bundled_copy(p) => Have::BuiltIn,
        (Some(p), _) => Have::Installed(p.rev),
        (None, true) => Have::BuiltIn,
        (None, false) => Have::Nothing,
    };
    let unfit = e.unfit();
    let newer = match have {
        Have::Installed(rev) => e.rev > rev,
        Have::BuiltIn => e
            .released
            .as_deref()
            .is_some_and(released_after_the_bundled_tools),
        Have::Nothing => false,
    };
    Status {
        update: unfit.is_none() && newer,
        can_revert: matches!(have, Have::Installed(_))
            && (builtin || package.as_ref().is_some_and(|p| p.previous.is_some())),
        package,
        have,
        unfit,
    }
}

pub(crate) fn updates(s: &State, source: &Source) -> usize {
    (source.tools().iter())
        .filter(|e| status(s, source, e).update)
        .count()
}

pub(crate) fn has_updates(s: &State) -> bool {
    (s.sources.sources.iter()).any(|src| src.on && updates(s, src) > 0)
}

pub(crate) fn tool_name(s: &State, id: &str) -> String {
    let loaded = (s.engine.get()).and_then(|e| {
        e.registry()
            .tool(&prism_core::tool::ToolId::new(id))
            .map(|d| d.name.clone())
    });
    loaded
        .or_else(|| s.sources.names.get(id).cloned())
        .unwrap_or_else(|| id.to_string())
}

pub(crate) fn source_listing(s: &State, id: &str) -> Option<String> {
    (s.sources.sources.iter())
        .filter(|src| src.on)
        .find(|src| src.tools().iter().any(|e| e.id == id && e.runs_here()))
        .map(|src| src.address.clone())
}

fn fetch_index(fetch: &Fetch, address: &Address) -> Result<Index, String> {
    let releases = match address.releases_url() {
        Some(url) => Some(fetch(&url, LISTING_LIMIT_BYTES)?),
        None => None,
    };
    let url = address.index_url(releases.as_deref())?;
    Index::parse(&fetch(&url, LISTING_LIMIT_BYTES)?)
}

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

pub(crate) fn check(s: &mut State, address: &str) {
    if !s.sources.checking.contains(address) {
        queue_check(s, address, false);
    }
}

pub(crate) fn tell_of_a_dropped_pending_tool(s: &mut State, dropped: PendingDropped) {
    let PendingDropped::ItsToolIsGone(dropped) = dropped else {
        return;
    };
    let name = (s.engine.get())
        .and_then(|was| was.registry().tool(dropped.tool()))
        .map_or(dropped.tool().to_string(), |def| {
            crate::tool_row::tool_label(def).to_string()
        });
    s.toast_what_happened(
        format!("{name} is no longer installed, so it was not added"),
        ToastKind::Info,
    );
}

pub(crate) fn check_all(s: &mut State) {
    let on: Vec<String> = (s.sources.sources.iter())
        .filter(|src| src.on)
        .map(|src| src.address.clone())
        .collect();
    for a in on {
        check(s, &a);
    }
}

pub(crate) fn check_due(s: &mut State) {
    let now = now();
    let due: Vec<String> = (s.sources.sources.iter())
        .filter(|src| {
            src.on
                && src
                    .checked
                    .is_none_or(|t| now.saturating_sub(t) >= CHECK_EVERY_SECS)
        })
        .map(|src| src.address.clone())
        .collect();
    for a in due {
        check(s, &a);
    }
}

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
    keep(s);
}

pub(crate) fn open_add(s: &mut State) {
    s.sources.field = TextEdit::default();
    s.sources.adding = Some(Adding::Typing);
}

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

pub(crate) fn retyped_since_found(s: &State) -> bool {
    let Some(Adding::Found(found, _)) = &s.sources.adding else {
        return false;
    };
    Address::parse(&s.sources.field.text).map(|a| a.text()) != Ok(found.text())
}

pub(crate) fn back_to_preview(s: &mut State) {
    s.sources.adding = match s.sources.adding.take() {
        Some(Adding::Confirm(a, ix)) => Some(Adding::Found(a, ix)),
        other => other,
    };
}

pub(crate) fn add(s: &mut State) {
    if retyped_since_found(s) {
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
    keep(s);
    s.sources.adding = None;
    s.lib.settings.dialog = None;
    s.lib
        .settings
        .open_sub_page(crate::settings_ui::SubPage::Source(text));
}

pub(crate) fn set_on(s: &mut State, address: &str, on: bool) {
    let Some(src) = s.sources.source_mut(address) else {
        return;
    };
    src.on = on;
    keep(s);
    reload(s);
    if on {
        check_due(s);
    }
}

pub(crate) fn remove(s: &mut State, address: &str) {
    let Some(src) = s.sources.source(address).filter(|src| !src.is_default()) else {
        return;
    };
    let namespace = src.namespace().map(str::to_string);
    if let (Some(tools), Some(ns)) = (&mut s.sources.store, namespace)
        && let Err(e) = tools.change(|store| store.remove_namespace(&ns))
    {
        s.toast_what_happened(format!("Couldn't delete its tools: {e}"), ToastKind::Error);
    }
    s.sources.sources.retain(|src| src.address != address);
    keep(s);
    s.lib.settings.close_sub_page();
    reload(s);
}

pub(crate) fn install(s: &mut State, address: &str, id: &str) {
    let Some(store) = s
        .sources
        .store
        .as_ref()
        .map(InstalledTools::store_for_a_worker)
    else {
        s.toast_what_happened("Tools can't be kept on this device", ToastKind::Error);
        return;
    };
    let Some(src) = s.sources.source(address) else {
        return;
    };
    let (Some(ns), Some(entry)) = (src.namespace(), src.tools().iter().find(|e| e.id == id)) else {
        return;
    };
    if s.sources.installing.contains(id) {
        return;
    }
    if s.engine.is() == EngineIs::CannotStart {
        s.toast_what_happened(THE_GPU_IS_UNAVAILABLE, ToastKind::Error);
        return;
    }
    let (ns, entry) = (ns.to_string(), entry.clone());
    s.sources.installing.insert(id.to_string());
    let Some(limits) = s.engine.get().map(|eng| eng.registry().limits()) else {
        s.sources
            .awaiting_device
            .push((address.to_string(), id.to_string()));
        return;
    };
    let fetch = s.sources.fetch.clone();
    s.sources.errors.remove(id);
    s.sources.installs.push_back(
        id.to_string(),
        Box::new(move || {
            let zip = fetch(&entry.zip, entry.bytes + 1)?;
            store
                .install(&ns, &entry, &zip, limits)
                .map_err(|e| e.to_string())?;
            Ok(entry.name)
        }),
    );
}

pub(crate) fn install_those_awaiting_the_device(s: &mut State) {
    for (address, id) in std::mem::take(&mut s.sources.awaiting_device) {
        s.sources.installing.remove(&id);
        install(s, &address, &id);
    }
}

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

pub(crate) fn revert(s: &mut State, address: &str, id: &str) {
    let Some(ns) = s
        .sources
        .source(address)
        .and_then(|src| src.namespace())
        .map(str::to_string)
    else {
        return;
    };
    let Some(tools) = &mut s.sources.store else {
        return;
    };
    let r = match tools.get(&ns, id) {
        Some(p) if p.previous.is_some() => tools.change(|store| store.revert(&ns, id).map(|_| ())),
        Some(_) => tools.change(|store| store.remove(&ns, id)),
        None => return,
    };
    match r {
        Ok(()) => reload(s),
        Err(e) => s.toast_what_happened(format!("Couldn't revert: {e}"), ToastKind::Error),
    }
}

pub(crate) fn reload(s: &mut State) {
    let Some(eng) = s.engine.cloned() else {
        return;
    };
    let set = s.sources.tool_set();
    s.sources.reload.request(move || {
        crate::guard(
            move || Ok(eng.with_registry(set.registry(eng.registry().limits()))),
            |e| e,
        )
    });
}

#[cfg(test)]
pub(crate) fn reload_to(s: &mut State, reloaded: prism_core::engine::KeyedEngine) {
    s.sources.reload.request(move || Ok(reloaded));
}

pub(crate) fn learn_tools(s: &mut State, eng: &Engine) {
    if s.sources.learn(
        eng.registry()
            .tools()
            .map(|d| (d.id.0.as_str(), d.name.as_str())),
    ) {
        keep(s);
    }
}

pub(crate) fn poll(s: &mut State) -> crate::needs::Needs {
    let mut changed = false;
    s.report_contexts_not_followed(Vec::new());
    let hook_failures = s.hook_failures.borrow_mut().take_unshown();
    if !hook_failures.is_empty() {
        s.toast_what_happened(hook_failures.join("\n"), ToastKind::Error);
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
    let installs_done = s.sources.installs.take_done();
    if !installs_done.is_empty()
        && let Some(tools) = &mut s.sources.store
    {
        tools.reread();
    }
    for (id, r) in installs_done {
        changed = true;
        s.sources.installing.remove(&id);
        match r {
            Ok(name) => {
                installed = true;
                s.toast_what_happened(format!("{name} is installed"), ToastKind::Info);
            }
            Err(e) => {
                s.toast_what_happened(format!("Couldn't install the tool: {e}"), ToastKind::Error);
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
                crate::masks::finish_gesture_where_it_is(s);
                s.end_drags();
                if let Some(dropped) = s.follow_a_tool_reload(eng) {
                    tell_of_a_dropped_pending_tool(s, dropped);
                }
            }
            Err(e) => {
                s.toast_what_happened(format!("Couldn't load the tools: {e}"), ToastKind::Error)
            }
        }
    }
    crate::needs::Needs::rebuild_if(changed)
}

#[cfg(test)]
mod tests;
