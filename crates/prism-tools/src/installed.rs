use crate::sha256::sha256_of;
use crate::sources::{Entry, released_after_the_bundled_tools};
use prism_core::files::{Durability, move_into_place, remove_dir_if_there, write_atomic};
use prism_core::package::{PackageAge, PackageError};
use prism_core::poison;
use prism_core::registry::{DeviceLimits, Registry, ValidatedTool};
use prism_core::tool::{ToolDef, ToolId};
use std::collections::BTreeMap;
use std::io::Read;
use std::path::{Path, PathBuf};

pub const MAX_UNPACKED_BYTES: u64 = 4 << 20;

const CURRENT_REV_FILE: &str = "current";
const RELEASED_FILE: &str = ".released";
const REVERTED_WITHOUT_STALLING_THE_UI: Durability = Durability::LeftToTheSystem;

pub fn is_builtin(id: &str) -> bool {
    static IDS: std::sync::OnceLock<std::collections::BTreeSet<String>> =
        std::sync::OnceLock::new();
    IDS.get_or_init(|| {
        (crate::catalogue::PACKAGES.iter())
            .map(|p| p.id.to_string())
            .collect()
    })
    .contains(id)
}

fn supersedes_builtin(version: u32, builtin_version: u32, released: Option<&str>) -> bool {
    version > builtin_version
        || (version == builtin_version && released.is_some_and(released_after_the_bundled_tools))
}

pub fn outdates_the_bundled_copy(installed: &Package) -> bool {
    (installed.released.as_deref()).is_some_and(released_after_the_bundled_tools)
}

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
    #[error("{0}")]
    ForOtherApp(PackageAge),
    #[error("{0}")]
    Io(String),
}

impl From<std::io::Error> for InstallError {
    fn from(e: std::io::Error) -> Self {
        Self::Io(e.to_string())
    }
}

pub type Files = BTreeMap<String, Vec<u8>>;

fn verified(entry: &Entry, zip: &[u8]) -> Result<(Files, ValidatedTool), InstallError> {
    if zip.len() as u64 != entry.bytes {
        return Err(InstallError::Checksum);
    }
    if !sha256_of(zip).eq_ignore_ascii_case(&entry.sha256) {
        return Err(InstallError::Checksum);
    }
    let files = unzip(zip)?;
    refuse_compiled_shader_binaries(&files)?;
    let tool = load(&files)?;
    let def = tool.def();
    if def.id.0 != entry.id {
        return Err(InstallError::WrongId {
            expected: entry.id.clone(),
            found: def.id.0.clone(),
        });
    }
    Ok((files, tool))
}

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
            return Err(InstallError::Malformed(format!(
                "`{name}` isn't a plain file"
            )));
        }
        let mut bytes = Vec::new();
        (&mut f)
            .take(MAX_UNPACKED_BYTES - total + 1)
            .read_to_end(&mut bytes)
            .map_err(|e| bad(&e))?;
        total += bytes.len() as u64;
        if total > MAX_UNPACKED_BYTES {
            return Err(InstallError::TooLarge);
        }
        files.insert(name.trim_end_matches('/').to_string(), bytes);
    }
    Ok(files)
}

fn refuse_compiled_shader_binaries(files: &Files) -> Result<(), InstallError> {
    const EXTENSIONS: [&str; 8] = [
        "spv", "spirv", "dxil", "dxbc", "cso", "metallib", "air", "naga",
    ];
    const SPIRV_LITTLE_ENDIAN: &[u8] = &[0x03, 0x02, 0x23, 0x07];
    const SPIRV_BIG_ENDIAN: &[u8] = &[0x07, 0x23, 0x02, 0x03];
    const DXBC: &[u8] = b"DXBC";
    const METAL_LIBRARY: &[u8] = b"MTLB";
    const MAGICS: [&[u8]; 4] = [SPIRV_LITTLE_ENDIAN, SPIRV_BIG_ENDIAN, DXBC, METAL_LIBRARY];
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

fn load(files: &Files) -> Result<ValidatedTool, InstallError> {
    let mut def = ToolDef::from_files(&|n| files.get(n).cloned()).map_err(|e| match e {
        PackageError::OtherFormat { age, .. } => InstallError::ForOtherApp(age),
        e => InstallError::Invalid(e.to_string()),
    })?;
    crate::attach_hooks(&mut def).map_err(InstallError::Invalid)?;
    ValidatedTool::new(def).map_err(|e| InstallError::Invalid(e.to_string()))
}

type LoadedByRevDir = std::collections::HashMap<PathBuf, ValidatedTool>;

fn loaded_by_rev_dir() -> std::sync::MutexGuard<'static, LoadedByRevDir> {
    static LOADED: std::sync::OnceLock<std::sync::Mutex<LoadedByRevDir>> =
        std::sync::OnceLock::new();
    let loaded = LOADED.get_or_init(Default::default);
    poison::lock(loaded)
}

fn load_rev_dir(dir: &Path, id: &str) -> Result<ValidatedTool, String> {
    if let Some(tool) = loaded_by_rev_dir().get(dir) {
        return Ok(tool.clone());
    }
    let mut def = ToolDef::from_dir(dir).map_err(|e| e.to_string())?;
    if def.id.0 != id {
        return Err(format!("holds tool `{}`", def.id));
    }
    crate::attach_hooks(&mut def)?;
    let tool = ValidatedTool::new(def).map_err(|e| e.to_string())?;
    loaded_by_rev_dir().insert(dir.to_path_buf(), tool.clone());
    Ok(tool)
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Package {
    pub namespace: String,
    pub id: String,
    pub rev: u32,
    pub previous: Option<u32>,
    pub released: Option<String>,
}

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

    pub fn installed(&self) -> Vec<Package> {
        let mut out = Vec::new();
        for ns in subdirs(&self.dir) {
            for id in subdirs(&self.dir.join(&ns)) {
                out.extend(self.get(&ns, &id));
            }
        }
        out
    }

    pub fn get(&self, namespace: &str, id: &str) -> Option<Package> {
        let dir = self.tool_dir(namespace, id);
        let rev = read_rev(&dir.join(CURRENT_REV_FILE))?;
        dir.join(rev.to_string()).is_dir().then_some(())?;
        let previous = revs(&dir).into_iter().filter(|r| *r < rev).max();
        let released = std::fs::read_to_string(dir.join(rev.to_string()).join(RELEASED_FILE)).ok();
        Some(Package {
            namespace: namespace.to_string(),
            id: id.to_string(),
            rev,
            previous,
            released: released.map(|r| r.trim().to_string()),
        })
    }

    pub fn install(
        &self,
        namespace: &str,
        entry: &Entry,
        zip: &[u8],
        limits: DeviceLimits,
    ) -> Result<(), InstallError> {
        if let Some(age) = entry.unfit() {
            return Err(InstallError::ForOtherApp(age));
        }
        let (files, tool) = verified(entry, zip)?;
        tool.fits(limits)
            .map_err(|e| InstallError::Invalid(e.to_string()))?;
        let dir = self.tool_dir(namespace, &entry.id);
        std::fs::create_dir_all(&dir)?;
        let tmp = dir.join(format!(".{}.part", entry.rev));
        remove_dir_if_there(&tmp)?;
        for (name, bytes) in &files {
            write_atomic(&tmp.join(name), bytes, Durability::SyncedToDisk)?;
        }
        if let Some(released) = &entry.released {
            write_atomic(
                &tmp.join(RELEASED_FILE),
                released.as_bytes(),
                Durability::SyncedToDisk,
            )?;
        }
        let target = dir.join(entry.rev.to_string());
        let replaced = put_in_place_of_the_same_rev(&tmp, &target)?;
        loaded_by_rev_dir().insert(target, tool);
        remove_dir_if_there(&replaced)?;
        let before = read_rev(&dir.join(CURRENT_REV_FILE));
        for r in revs(&dir) {
            if r != entry.rev && Some(r) != before {
                remove_dir_if_there(&dir.join(r.to_string()))?;
            }
        }
        make_current(&dir, entry.rev, Durability::SyncedToDisk)?;
        Ok(())
    }

    pub fn revert(&self, namespace: &str, id: &str) -> Result<u32, InstallError> {
        let previous = (self.get(namespace, id).and_then(|p| p.previous))
            .ok_or_else(|| InstallError::Io(format!("`{id}` has no earlier version kept")))?;
        make_current(
            &self.tool_dir(namespace, id),
            previous,
            REVERTED_WITHOUT_STALLING_THE_UI,
        )?;
        Ok(previous)
    }

    pub fn remove(&self, namespace: &str, id: &str) -> Result<(), InstallError> {
        forget_loaded_under(&self.tool_dir(namespace, id));
        Ok(remove_dir_if_there(&self.tool_dir(namespace, id))?)
    }

    pub fn remove_namespace(&self, namespace: &str) -> Result<(), InstallError> {
        forget_loaded_under(&self.dir.join(namespace));
        Ok(remove_dir_if_there(&self.dir.join(namespace))?)
    }

    pub fn load(&self, on: &dyn Fn(&str) -> bool) -> Vec<(Package, Result<ValidatedTool, String>)> {
        (self.installed().into_iter())
            .filter(|p| on(&p.namespace))
            .map(|p| {
                let dir = self.tool_dir(&p.namespace, &p.id).join(p.rev.to_string());
                let tool = load_rev_dir(&dir, &p.id);
                (p, tool)
            })
            .collect()
    }
}

#[must_use = "the folder of the replaced files is removed by the caller"]
fn put_in_place_of_the_same_rev(new: &Path, target: &Path) -> std::io::Result<PathBuf> {
    let replaced = target.with_extension("replaced");
    remove_dir_if_there(&replaced)?;
    let replaces = target.exists();
    if replaces {
        std::fs::rename(target, &replaced)?;
    }
    if let Err(e) = move_into_place(new, target, Durability::SyncedToDisk) {
        if replaces {
            std::fs::rename(&replaced, target)?;
        }
        return Err(e);
    }
    Ok(replaced)
}

fn forget_loaded_under(dir: &Path) {
    loaded_by_rev_dir().retain(|rev_dir, _| !rev_dir.starts_with(dir));
}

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

fn revs(dir: &Path) -> Vec<u32> {
    subdirs(dir).iter().filter_map(|n| n.parse().ok()).collect()
}

fn read_rev(path: &Path) -> Option<u32> {
    std::fs::read_to_string(path).ok()?.trim().parse().ok()
}

fn make_current(dir: &Path, rev: u32, durability: Durability) -> std::io::Result<()> {
    let current = dir.join(CURRENT_REV_FILE);
    write_atomic(&current, rev.to_string().as_bytes(), durability)
}

pub fn registry(
    limits: DeviceLimits,
    installed: Vec<(ValidatedTool, Option<String>)>,
) -> (Registry, Vec<(ToolId, String)>) {
    let mut reg = Registry::new(limits);
    reg.install(&crate::Builtins)
        .expect("the built-in tools register");
    let mut errors = Vec::new();
    for (tool, released) in installed {
        let id = tool.def().id.clone();
        let result = match reg.tool(&id).map(|d| d.version) {
            Some(v) if !supersedes_builtin(tool.def().version, v, released.as_deref()) => continue,
            Some(_) => reg.replace(tool),
            None => reg.add(tool),
        };
        if let Err(e) = result {
            errors.push((id, e.to_string()));
        }
    }
    (reg, errors)
}

pub fn pack(files: &Files) -> (Vec<u8>, String) {
    use std::io::Write;
    let mut w = zip::ZipWriter::new(std::io::Cursor::new(Vec::new()));
    let opts =
        zip::write::SimpleFileOptions::default().compression_method(zip::CompressionMethod::Stored);
    for (name, bytes) in files {
        w.start_file(name.as_str(), opts).expect("zip entry");
        w.write_all(bytes).expect("zip write");
    }
    let zip = w.finish().expect("zip").into_inner();
    let sha = sha256_of(&zip);
    (zip, sha)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::sources::Requires;
    use prism_core::package::PACKAGE_FORMAT;
    use prism_core::tool::Caller;

    fn verify(entry: &Entry, zip: &[u8]) -> Result<Files, InstallError> {
        verified(entry, zip).map(|(files, _)| files)
    }

    #[test]
    fn every_catalogue_package_installs_as_published() {
        for package in crate::catalogue::PACKAGES {
            let packed = package.packed().unwrap();
            let e = entry(&packed.def.id.0, 1, &packed.zip, &packed.sha256);
            let files =
                verify(&e, &packed.zip).unwrap_or_else(|err| panic!("{}: {err}", package.dir));
            assert_eq!(
                files,
                package.files(),
                "{}: the zip holds exactly the catalogued files",
                package.dir
            );
            assert_eq!(
                pack(&files).1,
                packed.sha256,
                "{}: packing is reproducible",
                package.dir
            );
        }
    }

    const GRAIN_SHADER: &str = "develop.wgsl";

    fn grain(name: &str, version: u32) -> Files {
        let built_in = (crate::catalogue::PACKAGES.iter())
            .find(|package| package.id == "bitmvk.grain")
            .expect("grain is a built-in tool");
        let mut files = built_in.files();
        let toml = String::from_utf8(files["tool.toml"].clone())
            .unwrap()
            .replace("name = \"Grain\"", &format!("name = \"{name}\""))
            .replace("version = 1", &format!("version = {version}"));
        files.insert("tool.toml".into(), toml.into_bytes());
        files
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
                package: Some(PACKAGE_FORMAT),
                app: None,
            },
            notes: None,
            released: None,
        }
    }

    fn packed(files: &Files, rev: u32) -> (Vec<u8>, Entry) {
        let (zip, sha) = pack(files);
        let e = entry("bitmvk.grain", rev, &zip, &sha);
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
    fn a_rev_installed_again_replaces_its_files_or_leaves_them_as_they_were() {
        let dir = temp("same-rev");
        let (target, new) = (dir.join("1"), dir.join(".1.part"));
        for folder in [&target, &new] {
            std::fs::create_dir_all(folder).unwrap();
        }
        std::fs::write(target.join("old"), b"").unwrap();
        std::fs::write(new.join("new"), b"").unwrap();
        put_in_place_of_the_same_rev(&dir.join("missing"), &target).unwrap_err();
        assert!(target.join("old").exists(), "nothing took its place");
        let replaced = put_in_place_of_the_same_rev(&new, &target).unwrap();
        assert!(replaced.join("old").exists(), "removed only by the caller");
        remove_dir_if_there(&replaced).unwrap();
        assert!(target.join("new").exists() && !target.join("old").exists());
        assert_eq!(
            std::fs::read_dir(&dir).unwrap().count(),
            1,
            "only the new files are kept"
        );
        let _ = std::fs::remove_dir_all(&dir);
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
        for bad in [
            "../evil.wgsl",
            "/etc/evil",
            "a/../../evil",
            "a\\evil",
            "C:/evil",
        ] {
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
        let shader = String::from_utf8(files[GRAIN_SHADER].clone()).unwrap();
        files.insert(
            GRAIN_SHADER.into(),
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
        files.insert("big.bin".into(), vec![0u8; MAX_UNPACKED_BYTES as usize]);
        let (zip, e) = packed(&files, 1);
        assert_eq!(verify(&e, &zip), Err(InstallError::TooLarge));
    }

    #[test]
    fn a_package_of_another_tool_is_refused() {
        let (zip, sha) = pack(&grain("Grain", 1));
        let e = entry("bitmvk.other", 1, &zip, &sha);
        assert_eq!(
            verify(&e, &zip),
            Err(InstallError::WrongId {
                expected: "bitmvk.other".into(),
                found: "bitmvk.grain".into()
            })
        );
    }

    #[test]
    fn a_package_whose_wgsl_doesnt_compile_is_refused() {
        let mut files = grain("Grain", 1);
        files.insert(
            GRAIN_SHADER.into(),
            b"fn apply(px: vec4f) -> nope {}".to_vec(),
        );
        let (zip, e) = packed(&files, 1);
        assert!(matches!(verify(&e, &zip), Err(InstallError::Invalid(_))));
    }

    fn grain_luau(luau: &str) -> Files {
        let mut files = grain("Grain", 1);
        files.insert("tool.luau".into(), luau.as_bytes().to_vec());
        files
    }

    const STATUS: &str = "return { status = function(p, ctx) return `grain {math.ceil(p.size * ctx.render_px_per_source_px * 3)}` end }";

    #[test]
    fn a_package_with_luau_hooks_installs_and_runs_them() {
        let (zip, e) = packed(&grain_luau(STATUS), 1);
        assert!(e.runs_here());
        let store = Store::new(temp("luau"));
        store
            .install("bitmvk", &e, &zip, DeviceLimits::MOBILE)
            .unwrap();
        let loaded = store.load(&|_| true);
        let def = loaded[0].1.as_ref().unwrap().def();
        let p = def.default_params().with("size", 2.0f32);
        let ctx = prism_core::tool::Ctx::new(
            1.5,
            prism_core::geom::Size::new(10, 10),
            Default::default(),
        );
        assert_eq!(
            def.callbacks
                .status(Caller::Plan, &p, &ctx, None)
                .defined()
                .unwrap(),
            Some(Some("grain 9".into()))
        );
        let _ = std::fs::remove_dir_all(store.dir());
    }

    #[test]
    fn a_package_of_another_format_is_refused_by_its_index_entry_and_by_its_tool_toml_alike() {
        let (zip, e) = packed(&grain_luau(STATUS), 1);
        assert_eq!(verify(&e, &zip).map(drop), Ok(()));
        let mut newer = e.clone();
        newer.requires.package = Some(PACKAGE_FORMAT + 1);
        assert!(!newer.runs_here());
        let store = Store::new(temp("format-next"));
        let needs_newer = Err(InstallError::ForOtherApp(PackageAge::NeedsNewerApp));
        assert_eq!(
            store.install("bitmvk", &newer, &zip, DeviceLimits::MOBILE),
            needs_newer
        );
        let mut files = grain_luau(STATUS);
        let toml = String::from_utf8(files["tool.toml"].clone()).unwrap();
        let older = toml.replace(&format!("package = {PACKAGE_FORMAT}\n"), "");
        files.insert("tool.toml".into(), older.into_bytes());
        let (zip, e) = packed(&files, 1);
        assert_eq!(
            verify(&e, &zip),
            Err(InstallError::ForOtherApp(PackageAge::MadeForOlderApp)),
            "the index says current, the package says older"
        );
        let (zip, e) = packed(&grain_luau("return { status = 3 }"), 1);
        assert!(
            matches!(verify(&e, &zip), Err(InstallError::Invalid(m)) if m.contains("not a function"))
        );
    }

    #[test]
    fn a_builtins_hooks_come_from_its_tool_luau() {
        let files = |luau: &'static str| {
            move |n: &str| -> Option<Vec<u8>> {
                Some(match n {
                    "tool.toml" => {
                        include_bytes!("../../../prism-tools/tools/geometry/tool.toml").to_vec()
                    }
                    "icon.svg" => {
                        include_bytes!("../../../prism-tools/tools/geometry/icon.svg").to_vec()
                    }
                    "inverse.wgsl" => {
                        include_bytes!("../../../prism-tools/tools/geometry/inverse.wgsl").to_vec()
                    }
                    "tool.luau" => luau.as_bytes().to_vec(),
                    _ => return None,
                })
            }
        };
        let luau = "local function none() return {} end \
            return { inverse = function(p, ctx) return function(pt) return vector.create(9, 9) end end, \
            uncropped = none, cropping = none, framings = none, fill_blocked = function() return nil end }";
        let mut geo = ToolDef::from_files(&files(luau)).unwrap();
        crate::attach_hooks(&mut geo).unwrap();
        let ctx = prism_core::tool::Ctx::new(
            1.0,
            prism_core::geom::Size::new(10, 10),
            Default::default(),
        );
        let pt = prism_core::geom::Pt::new(0.25, 0.25);
        let mapped = geo
            .callbacks
            .inverse(Caller::Plan, &geo.default_params(), &ctx, pt)
            .defined()
            .unwrap()
            .unwrap();
        assert_eq!(
            mapped,
            prism_core::geom::Pt::new(9.0, 9.0),
            "the package's own inverse"
        );
        let mut broken = ToolDef::from_files(&files("return {")).unwrap();
        assert!(crate::attach_hooks(&mut broken).is_err());
    }

    #[test]
    fn the_bake_key_needs_a_bake_hook() {
        use prism_core::tool::BakeMode;
        let grain = |bake: &str, luau: Option<&str>| {
            let toml = prism_core::package::in_this_package_format(&format!(
                "id = \"t.bake\"\nversion = 1\nname = \"T\"\nicon = \"i.svg\"\n{bake}\n\n\
                 [kind]\ntype = \"pixel\"\nwgsl = \"s.wgsl\"\n\n\
                 [[params]]\nkey = \"m\"\nlabel = \"M\"\nkind = \"blob\"\n"
            ));
            let luau = luau.map(str::to_string);
            ToolDef::from_files(&|n| match n {
                "tool.toml" => Some(toml.clone().into_bytes()),
                "i.svg" => Some(b"<svg/>".to_vec()),
                "s.wgsl" => Some(
                    b"fn apply(px: vec4f, ctx: PixelCtx, p: Params) -> vec4f { return px; }"
                        .to_vec(),
                ),
                "tool.luau" => luau.clone().map(String::into_bytes),
                _ => None,
            })
            .unwrap()
        };
        let mut plain = grain("bake = \"manual\"", None);
        crate::attach_hooks(&mut plain).unwrap();
        let e = ValidatedTool::new(plain).map(drop).unwrap_err().to_string();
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
        let subject = crate::builtin(crate::ai_mask::SUBJECT).def();
        assert_eq!(
            subject.bake_mode(),
            Some(BakeMode::Manual),
            "the AI mask declares a manual bake"
        );
    }

    #[test]
    fn installing_one_tool_assembles_that_tools_shaders_only() {
        use prism_core::registry::shader_units_assembled_on_this_thread as assembled;
        crate::builtins();
        let store = Store::new(temp("assembled"));
        let before = assembled();
        let (reg, errors) = registry(DeviceLimits::MOBILE, Vec::new());
        assert!(errors.is_empty(), "{errors:?}");
        assert_eq!(
            assembled() - before,
            0,
            "the built-ins are validated once per process and shared"
        );
        assert_eq!(reg.tools().count(), crate::builtins().len() + 1);

        let before = assembled();
        let (zip, mut e) = packed(&grain("Grain r", 1), 1);
        e.released = Some("999.0.0".into());
        store
            .install("bitmvk", &e, &zip, DeviceLimits::MOBILE)
            .unwrap();
        assert_eq!(
            assembled() - before,
            3,
            "installing grain assembles its three passes"
        );

        let before = assembled();
        let reload = |store: &Store| {
            let installed = (store.load(&|_| true).into_iter())
                .map(|(p, tool)| (tool.unwrap(), p.released))
                .collect();
            registry(DeviceLimits::MOBILE, installed)
        };
        let (reg, errors) = reload(&store);
        assert!(errors.is_empty(), "{errors:?}");
        assert_eq!(
            reg.tool(&ToolId::new("bitmvk.grain")).unwrap().name,
            "Grain r"
        );
        reload(&store);
        assert_eq!(
            assembled() - before,
            0,
            "a reload after the install assembles nothing"
        );
        let _ = std::fs::remove_dir_all(store.dir());
    }

    #[test]
    fn a_package_is_installed_only_where_its_workgroups_fit() {
        let tiny = DeviceLimits {
            max_workgroup_invocations: 1,
        };
        let (zip, e) = packed(&grain("Grain", 1), 1);
        let store = Store::new(temp("limits"));
        let refused = store.install("bitmvk", &e, &zip, tiny).unwrap_err();
        assert!(
            matches!(&refused, InstallError::Invalid(m) if m.contains("limit 1")),
            "{refused:?}"
        );
        store
            .install("bitmvk", &e, &zip, DeviceLimits::MOBILE)
            .unwrap();
        let _ = std::fs::remove_dir_all(store.dir());
    }

    #[test]
    fn an_installed_package_remembers_the_release_that_shipped_it() {
        let dir = temp("released");
        let store = Store::new(&dir);
        let (zip, mut e) = packed(&grain("Grain", 1), 1);
        e.released = Some("0.10.200".into());
        store
            .install("bitmvk", &e, &zip, DeviceLimits::MOBILE)
            .unwrap();
        assert_eq!(
            store
                .get("bitmvk", "bitmvk.grain")
                .unwrap()
                .released
                .as_deref(),
            Some("0.10.200")
        );
        forget_loaded_under(&dir);
        let loaded = store.load(&|_| true);
        assert!(
            loaded[0].1.is_ok(),
            "the remembered release is not part of the package: {:?}",
            loaded[0].1.as_ref().err()
        );
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn install_keeps_the_previous_rev_for_revert() {
        let dir = temp("revert");
        let store = Store::new(&dir);
        for rev in [3, 4, 5] {
            let (zip, e) = packed(&grain(&format!("Grain r{rev}"), 1), rev);
            store
                .install("bitmvk", &e, &zip, DeviceLimits::MOBILE)
                .unwrap();
        }
        let p = store.get("bitmvk", "bitmvk.grain").unwrap();
        assert_eq!((p.rev, p.previous), (5, Some(4)));
        assert!(
            !dir.join("bitmvk/bitmvk.grain/3").exists(),
            "only the rev in use and the one before it are kept"
        );
        assert_eq!(store.revert("bitmvk", "bitmvk.grain"), Ok(4));
        let p = store.get("bitmvk", "bitmvk.grain").unwrap();
        assert_eq!((p.rev, p.previous), (4, None));
        assert!(store.revert("bitmvk", "bitmvk.grain").is_err());
        let loaded = store.load(&|_| true);
        assert_eq!(loaded.len(), 1);
        assert_eq!(loaded[0].1.as_ref().unwrap().def().name, "Grain r4");
        assert!(store.load(&|ns| ns != "bitmvk").is_empty());
        let (zip, e) = packed(&grain("Grain", 1), 6);
        assert!(
            store
                .install("bitmvk", &e, &zip[..zip.len() - 1], DeviceLimits::MOBILE)
                .is_err()
        );
        assert_eq!(
            store.get("bitmvk", "bitmvk.grain").unwrap().rev,
            4,
            "a failed install changes nothing"
        );
        store.remove_namespace("bitmvk").unwrap();
        assert!(store.installed().is_empty());
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn an_installed_builtin_replaces_the_compiled_in_one_only_when_released_after_the_bundled_tools()
     {
        let named = |name: &str| {
            let files = grain(name, 1);
            ToolDef::from_files(&|n| files.get(n).cloned()).unwrap()
        };
        let loaded = |released: Option<&str>| {
            let tool = ValidatedTool::new(named("Grain r")).unwrap();
            let (reg, errors) = registry(
                DeviceLimits::MOBILE,
                vec![(tool, released.map(str::to_string))],
            );
            assert!(errors.is_empty(), "{errors:?}");
            reg.tool(&ToolId::new("bitmvk.grain")).unwrap().name.clone()
        };
        assert_eq!(loaded(Some("999.0.0")), "Grain r");
        for older_or_same in [
            Some(crate::catalogue::BUNDLED_RELEASE),
            Some("0.0.1"),
            Some("not a version"),
            None,
        ] {
            assert_eq!(loaded(older_or_same), "Grain", "{older_or_same:?}");
        }

        let mut v2 = grain("Grain v2", 2);
        let toml = String::from_utf8(v2["tool.toml"].clone()).unwrap() + "\n";
        v2.insert("tool.toml".into(), toml.into_bytes());
        v2.insert(
            "tool.luau".into(),
            b"return { migrate = { [1] = function(p) return {} end } }".to_vec(),
        );
        let mut def = ToolDef::from_files(&|n| v2.get(n).cloned()).unwrap();
        crate::attach_hooks(&mut def).unwrap();
        let (reg, errors) = registry(
            DeviceLimits::MOBILE,
            vec![(ValidatedTool::new(def).unwrap(), None)],
        );
        assert!(errors.is_empty(), "{errors:?}");
        let g = reg.tool(&ToolId::new("bitmvk.grain")).unwrap();
        assert_eq!(
            (g.name.as_str(), g.version),
            ("Grain v2", 2),
            "a newer schema version replaces it whenever released"
        );

        let geometry = crate::catalogue::PACKAGES
            .iter()
            .find(|p| p.dir == "geometry")
            .unwrap();
        let mut geo = geometry.def().unwrap();
        assert!(!geo.callbacks.defines(prism_core::tool::Hook::Inverse));
        crate::attach_hooks(&mut geo).unwrap();
        let (reg, errors) = registry(
            DeviceLimits::MOBILE,
            vec![(ValidatedTool::new(geo).unwrap(), Some("999.0.0".into()))],
        );
        assert!(errors.is_empty(), "{errors:?}");
        let g = reg.tool(&ToolId::new("bitmvk.geometry")).unwrap();
        assert!(
            g.callbacks.defines(prism_core::tool::Hook::Inverse)
                && g.callbacks.defines(prism_core::tool::Hook::Drag)
        );
    }
}
