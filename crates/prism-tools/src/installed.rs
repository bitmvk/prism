//! Downloaded tool packages on disk, and the registry they join.
//!
//! A package is a zip of one tool folder ([`crate::sources::Entry::zip`]). [`verify`] checks
//! it before anything is written: its sha256 and size against the index, no absolute paths
//! or `..`, at most [`MAX_UNPACKED`] unpacked, no compiled shader binaries (packages ship
//! readable WGSL source), its `tool.toml` id the entry's, that it loads with its hooks (a
//! `tool.luau` must load, [`crate::attach_hooks`], and its `[luau] api` match the index's
//! `requires.luau`) and its shaders meet the shader contract, compile and take the loop budget
//! (`Registry::check`, see `docs/formats/tool-shaders.md`). [`Store`] keeps verified packages at
//! `<dir>/<namespace>/<id>/<rev>/` with a `current` file naming the rev in use. The rev it
//! replaced stays until the next install, so [`Store::revert`] has something to go back to.
//!
//! [`registry`] builds the registry the app runs: the compiled-in built-ins, then the
//! installed packages. A package of a built-in id with a newer params version or rev
//! ([`builtin_rev`]) replaces the compiled-in definition, hooks included: every tool gets
//! them from its own `tool.luau` ([`crate::attach_hooks`]).

use crate::sources::Entry;
use prism_core::package::PackageError;
use prism_core::registry::{DeviceLimits, Registry};
use prism_core::tool::{ToolDef, ToolId};
use sha2::{Digest, Sha256};
use std::collections::BTreeMap;
use std::io::Read;
use std::path::{Path, PathBuf};

/// Largest a package may be unpacked.
pub const MAX_UNPACKED: u64 = 4 << 20;

/// The file naming a package's rev in use.
const CURRENT: &str = "current";

/// The rev each compiled-in built-in was released as, by id: `tools/revs.json`, which
/// `scripts/package-tools.sh` writes when it works out the revs of a release.
const BUILTIN_REVS: &str = include_str!("../tools/revs.json");

/// The rev of compiled-in built-in `id` (0 when it isn't listed): the default source offers
/// it as an update only past this, and an installed package replaces it only past this.
pub fn builtin_rev(id: &str) -> u32 {
    static REVS: std::sync::OnceLock<BTreeMap<String, u32>> = std::sync::OnceLock::new();
    let revs = REVS.get_or_init(|| serde_json::from_str(BUILTIN_REVS).unwrap_or_default());
    revs.get(id).copied().unwrap_or(0)
}

/// Why a package wasn't installed.
#[derive(Debug, thiserror::Error, PartialEq, Eq)]
pub enum InstallError {
    #[error("the download is damaged (its size or checksum doesn't match)")]
    Checksum,
    #[error("the package is malformed: {0}")]
    Malformed(String),
    #[error("the package is larger than 4 MB unpacked")]
    TooLarge,
    #[error("the package holds tool `{found}`, not `{expected}`")]
    WrongId { expected: String, found: String },
    #[error("the tool doesn't load: {0}")]
    Invalid(String),
    #[error("Needs a newer Prism")]
    NeedsNewer,
    #[error("{0}")]
    Io(String),
}

impl From<std::io::Error> for InstallError {
    fn from(e: std::io::Error) -> Self {
        Self::Io(e.to_string())
    }
}

/// A package's files, by path from the package root.
pub type Files = BTreeMap<String, Vec<u8>>;

/// Checks a downloaded package `zip` against its index `entry` and unpacks it into memory:
/// see the module docs for the checks.
pub fn verify(entry: &Entry, zip: &[u8]) -> Result<Files, InstallError> {
    if zip.len() as u64 != entry.bytes {
        return Err(InstallError::Checksum);
    }
    let got: String = Sha256::digest(zip).iter().map(|b| format!("{b:02x}")).collect();
    if !got.eq_ignore_ascii_case(&entry.sha256) {
        return Err(InstallError::Checksum);
    }
    let files = unzip(zip)?;
    readable_source(&files)?;
    let def = load(&files)?;
    if def.id.0 != entry.id {
        return Err(InstallError::WrongId {
            expected: entry.id.clone(),
            found: def.id.0,
        });
    }
    let api = def.luau.as_ref().map(|l| l.api);
    if api != entry.requires.luau {
        let say = |v: Option<u32>| v.map_or("none".to_string(), |v| v.to_string());
        return Err(InstallError::Malformed(format!(
            "its Luau API ({}) isn't the index's ({})",
            say(api),
            say(entry.requires.luau)
        )));
    }
    Ok(files)
}

/// Unpacks `zip`: plain files at relative paths, no absolute paths, `..`, links or
/// backslashes, at most [`MAX_UNPACKED`] in all (counted as read, not as the zip claims).
pub fn unzip(zip: &[u8]) -> Result<Files, InstallError> {
    let bad = |e: &dyn std::fmt::Display| InstallError::Malformed(e.to_string());
    let mut archive = zip::ZipArchive::new(std::io::Cursor::new(zip)).map_err(|e| bad(&e))?;
    let mut files = Files::new();
    let mut total = 0u64;
    for i in 0..archive.len() {
        let mut f = archive.by_index(i).map_err(|e| bad(&e))?;
        let name = f.name().map_err(|e| bad(&e))?.to_string();
        if !safe_path(&name) {
            return Err(InstallError::Malformed(format!("unsafe path `{name}`")));
        }
        if f.is_dir() {
            continue;
        }
        if f.is_symlink() || !f.is_file() {
            return Err(InstallError::Malformed(format!("`{name}` isn't a plain file")));
        }
        let mut bytes = Vec::new();
        (&mut f)
            .take(MAX_UNPACKED - total + 1)
            .read_to_end(&mut bytes)
            .map_err(|e| bad(&e))?;
        total += bytes.len() as u64;
        if total > MAX_UNPACKED {
            return Err(InstallError::TooLarge);
        }
        files.insert(name.trim_end_matches('/').to_string(), bytes);
    }
    Ok(files)
}

/// Refuses compiled shader binaries: a package ships its shaders as readable WGSL source, so
/// anyone can read what a tool does before installing it (a rule of the package format,
/// `docs/formats/tool-shaders.md`). The engine only ever reads WGSL, so a binary could only be
/// dead weight or a sign of a package built for something else; it is refused by its
/// extension or its magic number (SPIR-V, DXBC, Metal libraries).
fn readable_source(files: &Files) -> Result<(), InstallError> {
    const EXTENSIONS: [&str; 8] = ["spv", "spirv", "dxil", "dxbc", "cso", "metallib", "air", "naga"];
    const MAGICS: [&[u8]; 4] = [
        &[0x03, 0x02, 0x23, 0x07], // SPIR-V, little-endian
        &[0x07, 0x23, 0x02, 0x03], // SPIR-V, big-endian
        b"DXBC",
        b"MTLB",
    ];
    for (name, bytes) in files {
        let ext = name.rsplit_once('.').map(|(_, e)| e.to_ascii_lowercase());
        let binary = ext.is_some_and(|e| EXTENSIONS.contains(&e.as_str()))
            || MAGICS.iter().any(|m| bytes.starts_with(m));
        if binary {
            return Err(InstallError::Malformed(format!(
                "`{name}` is a compiled shader; packages ship readable WGSL source"
            )));
        }
    }
    Ok(())
}

/// A zip entry name that stays inside the package: relative, `/`-separated, no `..`.
fn safe_path(name: &str) -> bool {
    !name.is_empty()
        && !name.starts_with('/')
        && !name.contains('\\')
        && !name.contains(':')
        && name
            .trim_end_matches('/')
            .split('/')
            .all(|p| !p.is_empty() && p != "." && p != "..")
}

/// Loads a package's tool from its `files` with its hooks ([`crate::attach_hooks`]), and
/// checks that it registers (its WGSL compiles). A `[luau] api` this build doesn't run is
/// [`InstallError::NeedsNewer`].
fn load(files: &Files) -> Result<ToolDef, InstallError> {
    let mut def = ToolDef::from_files(&|n| files.get(n).cloned()).map_err(|e| match e {
        PackageError::LuauApi(_) => InstallError::NeedsNewer,
        e => InstallError::Invalid(e.to_string()),
    })?;
    crate::attach_hooks(&mut def).map_err(InstallError::Invalid)?;
    Registry::new(DeviceLimits::MOBILE)
        .check(&def)
        .map_err(|e| InstallError::Invalid(e.to_string()))?;
    Ok(def)
}

/// An installed package.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Package {
    pub namespace: String,
    pub id: String,
    /// The rev in use.
    pub rev: u32,
    /// The newest kept rev older than `rev`: what Revert goes back to.
    pub previous: Option<u32>,
}

/// The installed packages under one folder (`<app data>/tools`).
#[derive(Clone, Debug)]
pub struct Store {
    dir: PathBuf,
}

impl Store {
    pub fn new(dir: impl Into<PathBuf>) -> Self {
        Self { dir: dir.into() }
    }

    pub fn dir(&self) -> &Path {
        &self.dir
    }

    fn tool_dir(&self, namespace: &str, id: &str) -> PathBuf {
        self.dir.join(namespace).join(id)
    }

    /// Every installed package, by namespace and id.
    pub fn installed(&self) -> Vec<Package> {
        let mut out = Vec::new();
        for ns in subdirs(&self.dir) {
            for id in subdirs(&self.dir.join(&ns)) {
                out.extend(self.get(&ns, &id));
            }
        }
        out
    }

    /// The installed package `id` of `namespace`.
    pub fn get(&self, namespace: &str, id: &str) -> Option<Package> {
        let dir = self.tool_dir(namespace, id);
        let rev = read_rev(&dir.join(CURRENT))?;
        dir.join(rev.to_string()).is_dir().then_some(())?;
        let previous = revs(&dir).into_iter().filter(|r| *r < rev).max();
        Some(Package {
            namespace: namespace.to_string(),
            id: id.to_string(),
            rev,
            previous,
        })
    }

    /// Checks `zip` ([`verify`]) and installs it as `entry`'s rev of `namespace`, in use from
    /// now on. The rev in use before stays as the one to revert to; older ones are deleted.
    /// A package that fails a check changes nothing.
    pub fn install(&self, namespace: &str, entry: &Entry, zip: &[u8]) -> Result<(), InstallError> {
        if !entry.runs_here() {
            return Err(InstallError::NeedsNewer);
        }
        let files = verify(entry, zip)?;
        let dir = self.tool_dir(namespace, &entry.id);
        std::fs::create_dir_all(&dir)?;
        let tmp = dir.join(format!(".{}.part", entry.rev));
        let _ = std::fs::remove_dir_all(&tmp);
        for (name, bytes) in &files {
            let path = tmp.join(name);
            if let Some(parent) = path.parent() {
                std::fs::create_dir_all(parent)?;
            }
            std::fs::write(path, bytes)?;
        }
        let target = dir.join(entry.rev.to_string());
        let _ = std::fs::remove_dir_all(&target);
        std::fs::rename(&tmp, &target)?;
        let before = read_rev(&dir.join(CURRENT));
        write_rev(&dir, entry.rev)?;
        for r in revs(&dir) {
            if r != entry.rev && Some(r) != before {
                let _ = std::fs::remove_dir_all(dir.join(r.to_string()));
            }
        }
        Ok(())
    }

    /// Goes back to package `id`'s previous rev ([`Package::previous`]), returning it. The
    /// newer rev stays on disk until the next install.
    pub fn revert(&self, namespace: &str, id: &str) -> Result<u32, InstallError> {
        let previous = (self.get(namespace, id).and_then(|p| p.previous))
            .ok_or_else(|| InstallError::Io(format!("`{id}` has no earlier version kept")))?;
        write_rev(&self.tool_dir(namespace, id), previous)?;
        Ok(previous)
    }

    /// Deletes installed package `id` (a built-in falls back to the compiled-in one).
    pub fn remove(&self, namespace: &str, id: &str) -> Result<(), InstallError> {
        match std::fs::remove_dir_all(self.tool_dir(namespace, id)) {
            Err(e) if e.kind() != std::io::ErrorKind::NotFound => Err(e.into()),
            _ => Ok(()),
        }
    }

    /// Deletes every package of `namespace` (its source was removed).
    pub fn remove_namespace(&self, namespace: &str) -> Result<(), InstallError> {
        match std::fs::remove_dir_all(self.dir.join(namespace)) {
            Err(e) if e.kind() != std::io::ErrorKind::NotFound => Err(e.into()),
            _ => Ok(()),
        }
    }

    /// Loads every installed package of the namespaces `on` accepts, with its hooks
    /// ([`crate::attach_hooks`]). A package that no longer loads is reported with why.
    pub fn load(&self, on: &dyn Fn(&str) -> bool) -> Vec<(Package, Result<ToolDef, String>)> {
        (self.installed().into_iter())
            .filter(|p| on(&p.namespace))
            .map(|p| {
                let dir = self.tool_dir(&p.namespace, &p.id).join(p.rev.to_string());
                let def = ToolDef::from_dir(&dir)
                    .map_err(|e| e.to_string())
                    .and_then(|mut d| {
                        if d.id.0 != p.id {
                            return Err(format!("holds tool `{}`", d.id));
                        }
                        crate::attach_hooks(&mut d)?;
                        Ok(d)
                    });
                (p, def)
            })
            .collect()
    }
}

/// The names of `dir`'s subfolders (not hidden ones), sorted.
fn subdirs(dir: &Path) -> Vec<String> {
    let mut out: Vec<String> = std::fs::read_dir(dir)
        .into_iter()
        .flatten()
        .filter_map(|e| e.ok())
        .filter(|e| e.file_type().is_ok_and(|t| t.is_dir()))
        .map(|e| e.file_name().to_string_lossy().into_owned())
        .filter(|n| !n.starts_with('.'))
        .collect();
    out.sort();
    out
}

/// The revs kept in a package's folder.
fn revs(dir: &Path) -> Vec<u32> {
    subdirs(dir).iter().filter_map(|n| n.parse().ok()).collect()
}

fn read_rev(path: &Path) -> Option<u32> {
    std::fs::read_to_string(path).ok()?.trim().parse().ok()
}

/// Makes `rev` the rev in use of the package in `dir` (through a temporary file, so a
/// failed write never leaves no rev).
fn write_rev(dir: &Path, rev: u32) -> Result<(), InstallError> {
    let tmp = dir.join(".current.tmp");
    std::fs::write(&tmp, rev.to_string())?;
    std::fs::rename(&tmp, dir.join(CURRENT))?;
    Ok(())
}

/// The registry the app runs: the compiled-in built-ins, then `installed` packages with their
/// revs (callbacks attached, [`Store::load`]). A package of a built-in id replaces the
/// compiled-in definition when its params `version` is newer, or the same with a newer rev
/// than [`builtin_rev`]; one the app shipped past is left out. Returns the packages that
/// didn't register, with why.
pub fn registry(
    limits: DeviceLimits,
    installed: Vec<(ToolDef, u32)>,
) -> (Registry, Vec<(ToolId, String)>) {
    let mut reg = Registry::new(limits);
    reg.install(&crate::Builtins)
        .expect("the built-in tools register");
    let mut errors = Vec::new();
    for (def, rev) in installed {
        let id = def.id.clone();
        let result = match reg.tool(&id).map(|d| d.version) {
            Some(v) if (def.version, rev) <= (v, builtin_rev(&id.0)) => continue,
            Some(_) => reg.replace_tool(def),
            None => reg.add_tool(def),
        };
        if let Err(e) = result {
            errors.push((id, e.to_string()));
        }
    }
    (reg, errors)
}

/// Packs `files` as a package zip (stored, uncompressed), with its sha256 in hex. For tests
/// and tools that build packages.
pub fn pack(files: &Files) -> (Vec<u8>, String) {
    use std::io::Write;
    let mut w = zip::ZipWriter::new(std::io::Cursor::new(Vec::new()));
    let opts = zip::write::SimpleFileOptions::default()
        .compression_method(zip::CompressionMethod::Stored);
    for (name, bytes) in files {
        w.start_file(name.as_str(), opts).expect("zip entry");
        w.write_all(bytes).expect("zip write");
    }
    let zip = w.finish().expect("zip").into_inner();
    let sha = Sha256::digest(&zip).iter().map(|b| format!("{b:02x}")).collect();
    (zip, sha)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::sources::Requires;
    use prism_core::package::PACKAGE_VERSION;

    /// `tools/revs.json` (written by `scripts/package-tools.sh`) names exactly the built-ins.
    #[test]
    fn revs_cover_every_builtin() {
        let revs: BTreeMap<String, u32> = serde_json::from_str(BUILTIN_REVS).unwrap();
        // Internal `core.` tools (the bitmap mask) aren't published, so they have no rev.
        let mut ids: Vec<String> = (crate::tools().into_iter().map(|t| t.id.0))
            .filter(|id| !id.starts_with("core."))
            .collect();
        ids.sort();
        assert_eq!(revs.keys().cloned().collect::<Vec<_>>(), ids);
        assert!(revs.values().all(|&r| r >= 1));
    }

    /// The zips of a `scripts/package-tools.sh` dry run pass [`verify`] against its index.
    /// Run with `PRISM_TOOLS_DIST=dist/tools/<version> cargo test -- --ignored`.
    #[test]
    #[ignore]
    fn packaged_zips_verify() {
        let dir = PathBuf::from(std::env::var("PRISM_TOOLS_DIST").unwrap());
        let index = crate::sources::Index::parse(&std::fs::read(dir.join("tools.json")).unwrap()).unwrap();
        assert!(!index.tools.is_empty());
        for e in &index.tools {
            let zip = std::fs::read(dir.join(format!("{}.zip", e.id))).unwrap();
            verify(e, &zip).unwrap_or_else(|err| panic!("{}: {err}", e.id));
        }
    }

    /// The built-in grain package's files, its name changed to `name` and its params version
    /// to `version`, so a test can tell it from the compiled-in one.
    fn grain(name: &str, version: u32) -> Files {
        let toml = include_str!("../tools/grain/tool.toml")
            .replace("name = \"Grain\"", &format!("name = \"{name}\""))
            .replace("version = 1", &format!("version = {version}"));
        Files::from([
            ("tool.toml".into(), toml.into_bytes()),
            ("icon.svg".into(), include_bytes!("../tools/grain/icon.svg").to_vec()),
            ("shader.wgsl".into(), include_bytes!("../tools/grain/shader.wgsl").to_vec()),
        ])
    }

    fn entry(id: &str, rev: u32, zip: &[u8], sha: &str) -> Entry {
        Entry {
            id: id.into(),
            rev,
            name: "Grain".into(),
            category: None,
            zip: format!("https://x/{id}.zip"),
            sha256: sha.into(),
            bytes: zip.len() as u64,
            requires: Requires {
                package: 1,
                luau: None,
                app: None,
            },
            notes: None,
        }
    }

    fn packed(files: &Files, rev: u32) -> (Vec<u8>, Entry) {
        let (zip, sha) = pack(files);
        let e = entry("builtin.grain", rev, &zip, &sha);
        (zip, e)
    }

    fn temp(name: &str) -> PathBuf {
        let d = std::env::temp_dir().join(format!("prism-installed-{name}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&d);
        d
    }

    #[test]
    fn a_good_package_verifies() {
        let (zip, e) = packed(&grain("Grain", 1), 1);
        let files = verify(&e, &zip).unwrap();
        assert!(files.contains_key("tool.toml"));
    }

    #[test]
    fn a_damaged_download_is_refused() {
        let (mut zip, e) = packed(&grain("Grain", 1), 1);
        let last = zip.len() - 1;
        zip[last] ^= 1;
        assert_eq!(verify(&e, &zip), Err(InstallError::Checksum));
        let (zip, mut e) = packed(&grain("Grain", 1), 1);
        e.bytes += 1;
        assert_eq!(verify(&e, &zip), Err(InstallError::Checksum));
    }

    #[test]
    fn paths_leaving_the_package_are_refused() {
        for bad in ["../evil.wgsl", "/etc/evil", "a/../../evil", "a\\evil", "C:/evil"] {
            let mut files = grain("Grain", 1);
            files.insert(bad.into(), b"x".to_vec());
            let (zip, e) = packed(&files, 1);
            assert!(
                matches!(verify(&e, &zip), Err(InstallError::Malformed(m)) if m.contains("unsafe path")),
                "{bad}"
            );
        }
    }

    #[test]
    fn compiled_shaders_are_refused() {
        let spirv = [0x03u8, 0x02, 0x23, 0x07, 0, 0, 1, 0].to_vec();
        for (name, bytes) in [("shader.spv", b"x".to_vec()), ("blob.bin", spirv)] {
            let mut files = grain("Grain", 1);
            files.insert(name.into(), bytes);
            let (zip, e) = packed(&files, 1);
            assert!(
                matches!(verify(&e, &zip), Err(InstallError::Malformed(m)) if m.contains("readable WGSL")),
                "{name}"
            );
        }
    }

    #[test]
    fn a_shader_outside_the_contract_is_refused() {
        let mut files = grain("Grain", 1);
        let shader = String::from_utf8(files["shader.wgsl"].clone()).unwrap();
        files.insert(
            "shader.wgsl".into(),
            format!("@group(1) @binding(7) var sneaky: texture_2d<f32>;\n{shader}").into_bytes(),
        );
        let (zip, e) = packed(&files, 1);
        assert!(
            matches!(verify(&e, &zip), Err(InstallError::Invalid(m)) if m.contains("may not declare bindings")),
        );
    }

    #[test]
    fn a_package_over_4_mb_unpacked_is_refused() {
        let mut files = grain("Grain", 1);
        files.insert("big.bin".into(), vec![0u8; MAX_UNPACKED as usize]);
        let (zip, e) = packed(&files, 1);
        assert_eq!(verify(&e, &zip), Err(InstallError::TooLarge));
    }

    #[test]
    fn a_package_of_another_tool_is_refused() {
        let (zip, sha) = pack(&grain("Grain", 1));
        let e = entry("builtin.other", 1, &zip, &sha);
        assert_eq!(
            verify(&e, &zip),
            Err(InstallError::WrongId {
                expected: "builtin.other".into(),
                found: "builtin.grain".into()
            })
        );
    }

    #[test]
    fn a_package_whose_wgsl_doesnt_compile_is_refused() {
        let mut files = grain("Grain", 1);
        files.insert("shader.wgsl".into(), b"fn apply(px: vec4f) -> nope {}".to_vec());
        let (zip, e) = packed(&files, 1);
        assert!(matches!(verify(&e, &zip), Err(InstallError::Invalid(_))));
    }

    /// [`grain`] with `tool.luau` hooks `luau` written against Luau API `api`.
    fn grain_luau(api: u32, luau: &str) -> Files {
        let mut files = grain("Grain", 1);
        let toml = files.get_mut("tool.toml").unwrap();
        toml.extend_from_slice(format!("\n[luau]\napi = {api}\n").as_bytes());
        files.insert("tool.luau".into(), luau.as_bytes().to_vec());
        files
    }

    const HALO: &str = "return { halo = function(p, ctx) return math.ceil(p.size * ctx.scale * 3) end }";

    #[test]
    fn a_package_with_luau_hooks_installs_and_runs_them() {
        let (zip, mut e) = packed(&grain_luau(1, HALO), 1);
        e.requires.luau = Some(1);
        e.requires.package = PACKAGE_VERSION;
        assert!(e.runs_here());
        let store = Store::new(temp("luau"));
        store.install("builtin", &e, &zip).unwrap();
        let loaded = store.load(&|_| true);
        let def = loaded[0].1.as_ref().unwrap();
        let p = def.default_params().with("size", 2.0f32);
        let ctx = prism_core::tool::Ctx::new(1.5, prism_core::geom::Size::new(10, 10), Default::default());
        assert_eq!((def.callbacks.halo.as_ref().unwrap())(&p, &ctx), 9);
        let _ = std::fs::remove_dir_all(store.dir());
    }

    #[test]
    fn a_luau_package_is_checked_against_its_index_entry_and_this_app() {
        // The index must state the package's Luau API.
        let (zip, e) = packed(&grain_luau(1, HALO), 1);
        assert!(matches!(verify(&e, &zip), Err(InstallError::Malformed(m)) if m.contains("Luau API")));
        // An API this app doesn't run.
        let next = prism_core::package::LUAU_API.end() + 1;
        let (zip, mut e) = packed(&grain_luau(next, HALO), 1);
        e.requires.luau = Some(next);
        assert_eq!(verify(&e, &zip), Err(InstallError::NeedsNewer));
        assert!(!e.runs_here());
        let store = Store::new(temp("luau-next"));
        assert_eq!(store.install("builtin", &e, &zip), Err(InstallError::NeedsNewer));
        // A script that doesn't load, and a tool.luau without [luau].
        let (zip, mut e) = packed(&grain_luau(1, "return { halo = 3 }"), 1);
        e.requires.luau = Some(1);
        assert!(matches!(verify(&e, &zip), Err(InstallError::Invalid(m)) if m.contains("not a function")));
        let mut files = grain("Grain", 1);
        files.insert("tool.luau".into(), HALO.as_bytes().to_vec());
        let (zip, e) = packed(&files, 1);
        assert!(matches!(verify(&e, &zip), Err(InstallError::Invalid(m)) if m.contains("[luau]")));
    }

    /// A built-in's package gets its hooks from its own `tool.luau`, which must load.
    #[test]
    fn a_builtins_hooks_come_from_its_tool_luau() {
        let files = |luau: &'static str| {
            move |n: &str| -> Option<Vec<u8>> {
                Some(match n {
                    "tool.toml" => include_bytes!("../tools/geometry/tool.toml").to_vec(),
                    "icon.svg" => include_bytes!("../tools/geometry/icon.svg").to_vec(),
                    "inverse.wgsl" => include_bytes!("../tools/geometry/inverse.wgsl").to_vec(),
                    "tool.luau" => luau.as_bytes().to_vec(),
                    _ => return None,
                })
            }
        };
        let luau = "return { inverse = function(p, ctx, pt) return vector.create(9, 9) end }";
        let mut geo = ToolDef::from_files(&files(luau)).unwrap();
        crate::attach_hooks(&mut geo).unwrap();
        let ctx = prism_core::tool::Ctx::new(1.0, prism_core::geom::Size::new(10, 10), Default::default());
        let pt = prism_core::geom::Pt::new(0.25, 0.25);
        let mapped = (geo.callbacks.inverse.as_ref().unwrap())(&geo.default_params(), &ctx, pt);
        assert_eq!(mapped, prism_core::geom::Pt::new(9.0, 9.0), "the package's own inverse");
        let mut broken = ToolDef::from_files(&files("return {")).unwrap();
        assert!(crate::attach_hooks(&mut broken).is_err());
    }

    /// `bake` in tool.toml needs a bake hook; with one, the mode applies.
    #[test]
    fn the_bake_key_needs_a_bake_hook() {
        use prism_core::tool::BakeMode;
        // A pixel tool with a blob param, `bake` (when given) and `luau` (when given).
        let grain = |bake: &str, luau: Option<&str>| {
            let table = if luau.is_some() { "[luau]\napi = 1\n" } else { "" };
            let toml = format!(
                "id = \"t.bake\"\nversion = 1\nname = \"T\"\nicon = \"i.svg\"\n{bake}\n{table}\n\
                 [kind]\ntype = \"pixel\"\nwgsl = \"s.wgsl\"\n\n\
                 [[params]]\nkey = \"m\"\nlabel = \"M\"\nkind = \"blob\"\n"
            );
            let luau = luau.map(str::to_string);
            ToolDef::from_files(&|n| match n {
                "tool.toml" => Some(toml.clone().into_bytes()),
                "i.svg" => Some(b"<svg/>".to_vec()),
                "s.wgsl" => Some(b"fn apply(px: vec4f, ctx: PixelCtx, p: Params) -> vec4f { return px; }".to_vec()),
                "tool.luau" => luau.clone().map(String::into_bytes),
                _ => None,
            })
            .unwrap()
        };
        let mut plain = grain("bake = \"manual\"", None);
        let e = crate::attach_hooks(&mut plain).unwrap_err();
        assert!(e.contains("needs `bake` in tool.luau"), "{e}");
        let mut auto = grain("", Some("return { bake = function() return {} end }"));
        crate::attach_hooks(&mut auto).unwrap();
        assert_eq!(auto.bake_mode(), Some(BakeMode::Auto), "auto by default");
        let mut manual = grain(
            "bake = \"manual\"",
            Some("return { bake = function() return {} end }"),
        );
        crate::attach_hooks(&mut manual).unwrap();
        assert_eq!(manual.bake_mode(), Some(BakeMode::Manual));
        // The AI mask's, declared manual in its tool.toml.
        let subject = crate::tools().into_iter().find(|d| d.id.0 == crate::ai_mask::SUBJECT);
        assert_eq!(subject.unwrap().bake_mode(), Some(BakeMode::Manual));
    }

    #[test]
    fn install_keeps_the_previous_rev_for_revert() {
        let dir = temp("revert");
        let store = Store::new(&dir);
        for rev in [3, 4, 5] {
            let (zip, e) = packed(&grain(&format!("Grain r{rev}"), 1), rev);
            store.install("builtin", &e, &zip).unwrap();
        }
        let p = store.get("builtin", "builtin.grain").unwrap();
        assert_eq!((p.rev, p.previous), (5, Some(4)));
        // Only the rev in use and the one before it are kept.
        assert!(!dir.join("builtin/builtin.grain/3").exists());
        assert_eq!(store.revert("builtin", "builtin.grain"), Ok(4));
        let p = store.get("builtin", "builtin.grain").unwrap();
        assert_eq!((p.rev, p.previous), (4, None));
        assert!(store.revert("builtin", "builtin.grain").is_err());
        let loaded = store.load(&|_| true);
        assert_eq!(loaded.len(), 1);
        assert_eq!(loaded[0].1.as_ref().unwrap().name, "Grain r4");
        assert!(store.load(&|ns| ns != "builtin").is_empty());
        // A failed install changes nothing.
        let (zip, e) = packed(&grain("Grain", 1), 6);
        assert!(store.install("builtin", &e, &zip[..zip.len() - 1]).is_err());
        assert_eq!(store.get("builtin", "builtin.grain").unwrap().rev, 4);
        store.remove_namespace("builtin").unwrap();
        assert!(store.installed().is_empty());
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn an_installed_builtin_replaces_the_compiled_in_one_and_keeps_its_callbacks() {
        let v2 = grain("Grain v2", 2);
        let def = ToolDef::from_files(&|n| v2.get(n).cloned()).unwrap();
        let (reg, errors) = registry(DeviceLimits::MOBILE, vec![(def, 1)]);
        assert!(errors.is_empty(), "{errors:?}");
        let g = reg.tool(&ToolId::new("builtin.grain")).unwrap();
        assert_eq!((g.name.as_str(), g.version), ("Grain v2", 2));

        // The same params version replaces it past the compiled-in rev only.
        let rev = builtin_rev("builtin.grain");
        assert!(rev >= 1);
        let v1 = grain("Grain r", 1);
        let same = || ToolDef::from_files(&|n| v1.get(n).cloned()).unwrap();
        let (reg, _) = registry(DeviceLimits::MOBILE, vec![(same(), rev)]);
        assert_eq!(reg.tool(&ToolId::new("builtin.grain")).unwrap().name, "Grain");
        let (reg, _) = registry(DeviceLimits::MOBILE, vec![(same(), rev + 1)]);
        assert_eq!(reg.tool(&ToolId::new("builtin.grain")).unwrap().name, "Grain r");

        // An older params version never replaces the compiled-in tool.
        let v0 = grain("Grain v0", 0);
        let old = ToolDef::from_files(&|n| v0.get(n).cloned()).unwrap();
        let (reg, _) = registry(DeviceLimits::MOBILE, vec![(old, 99)]);
        assert_eq!(reg.tool(&ToolId::new("builtin.grain")).unwrap().name, "Grain");

        // A downloaded geometry package gets its hooks from its tool.luau.
        let files = |n: &str| -> Option<Vec<u8>> {
            Some(match n {
                "tool.toml" => include_bytes!("../tools/geometry/tool.toml").to_vec(),
                "tool.luau" => include_bytes!("../tools/geometry/tool.luau").to_vec(),
                "icon.svg" => include_bytes!("../tools/geometry/icon.svg").to_vec(),
                "inverse.wgsl" => include_bytes!("../tools/geometry/inverse.wgsl").to_vec(),
                _ => return None,
            })
        };
        let mut geo = ToolDef::from_files(&files).unwrap();
        assert!(geo.callbacks.inverse.is_none());
        crate::attach_hooks(&mut geo).unwrap();
        let (reg, errors) = registry(DeviceLimits::MOBILE, vec![(geo, 99)]);
        assert!(errors.is_empty(), "{errors:?}");
        let g = reg.tool(&ToolId::new("builtin.geometry")).unwrap();
        assert!(g.callbacks.inverse.is_some() && g.callbacks.drag.is_some());
    }
}
