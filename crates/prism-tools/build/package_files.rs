use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

pub const MANIFEST_FILE: &str = "tool.toml";
const KIND_TABLE: &str = "kind";
const WGSL_FILE_KEY: &str = "wgsl";
const SHARED_MODULES_DIR: &str = "shared";
const APP_CORE_MODULES_DIR: &str = "core";
const INCLUDE_DIRECTIVE: &str = "#include";
const PACKAGE_FILE_EXTENSIONS: [&str; 5] = ["toml", "wgsl", "luau", "svg", "png"];

struct NamedModule {
    name: String,
    named_in: PathBuf,
}

fn assert_a_package_file(path: &Path) {
    let extension = path
        .extension()
        .and_then(|e| e.to_str())
        .unwrap_or_default();
    assert!(
        PACKAGE_FILE_EXTENSIONS.contains(&extension),
        "{} is not a tool package file: a package holds only {PACKAGE_FILE_EXTENSIONS:?} files",
        path.display()
    );
}

pub fn package_dirs(tools: &Path) -> Vec<PathBuf> {
    let mut found = Vec::new();
    let mut pending = vec![tools.to_path_buf()];
    while let Some(dir) = pending.pop() {
        if dir.join(MANIFEST_FILE).is_file() {
            found.push(dir);
            continue;
        }
        for sub in sorted_entries(&dir).into_iter().filter(|p| p.is_dir()) {
            if sub != tools.join(SHARED_MODULES_DIR) {
                pending.push(sub);
            }
        }
    }
    found.sort();
    found
}

pub fn files_with_shared_modules(tools: &Path, package: &Path) -> BTreeMap<String, PathBuf> {
    let mut files = BTreeMap::new();
    let mut pending = vec![package.to_path_buf()];
    while let Some(dir) = pending.pop() {
        for entry in sorted_entries(&dir) {
            if entry.is_dir() {
                pending.push(entry);
            } else {
                assert_a_package_file(&entry);
                files.insert(
                    slash_path(
                        entry
                            .strip_prefix(package)
                            .expect("a file lies in its package"),
                    ),
                    entry,
                );
            }
        }
    }
    let mut named = modules_named_by(&package.join(MANIFEST_FILE));
    named.extend((files.values().filter(|p| is_wgsl(p))).flat_map(|p| modules_included_by(p)));
    while let Some(NamedModule { name, named_in }) = named.pop() {
        let first_dir = name.split('/').next().unwrap_or_default();
        if files.contains_key(&name) || first_dir == APP_CORE_MODULES_DIR {
            continue;
        }
        assert_eq!(
            first_dir,
            SHARED_MODULES_DIR,
            "{}: `{name}` is neither in the package nor a shared module",
            named_in.display()
        );
        let module = tools.join(&name);
        assert!(
            module.is_file(),
            "{}: `{name}` not found",
            named_in.display()
        );
        named.extend(modules_included_by(&module));
        files.insert(name, module);
    }
    files
}

fn modules_named_by(manifest: &Path) -> Vec<NamedModule> {
    fn walk<'t>(value: &'t toml::Value, wgsl: &mut Vec<&'t str>) {
        match value {
            toml::Value::Table(table) => {
                for (key, value) in table {
                    match value {
                        toml::Value::String(file) if key == WGSL_FILE_KEY => wgsl.push(file),
                        _ => walk(value, wgsl),
                    }
                }
            }
            toml::Value::Array(items) => items.iter().for_each(|item| walk(item, wgsl)),
            _ => {}
        }
    }
    let table = parsed_manifest(manifest);
    let mut wgsl = Vec::new();
    if let Some(kind) = table.get(KIND_TABLE) {
        walk(kind, &mut wgsl);
    }
    (wgsl.into_iter())
        .map(|file| NamedModule {
            name: path_from_the_package_root(file),
            named_in: manifest.to_path_buf(),
        })
        .collect()
}

pub fn parsed_manifest(manifest: &Path) -> toml::Table {
    read(manifest)
        .parse()
        .unwrap_or_else(|e| panic!("{}: {e}", manifest.display()))
}

fn read(file: &Path) -> String {
    std::fs::read_to_string(file).unwrap_or_else(|e| panic!("{}: {e}", file.display()))
}

fn modules_included_by(wgsl: &Path) -> Vec<NamedModule> {
    read(wgsl)
        .lines()
        .filter_map(|line| line.trim_start().strip_prefix(INCLUDE_DIRECTIVE))
        .filter_map(|rest| rest.trim().strip_prefix('"')?.split('"').next())
        .map(|path| NamedModule {
            name: path_from_the_package_root(path),
            named_in: wgsl.to_path_buf(),
        })
        .collect()
}

fn path_from_the_package_root(path: &str) -> String {
    path.split('/')
        .filter(|p| !p.is_empty() && *p != ".")
        .collect::<Vec<_>>()
        .join("/")
}

fn is_wgsl(path: &Path) -> bool {
    path.extension().is_some_and(|e| e == "wgsl")
}

fn sorted_entries(dir: &Path) -> Vec<PathBuf> {
    let mut entries: Vec<PathBuf> = std::fs::read_dir(dir)
        .unwrap_or_else(|e| panic!("{}: {e}", dir.display()))
        .map(|e| e.expect("a readable directory entry").path())
        .filter(|p| {
            !p.file_name()
                .is_some_and(|n| n.to_string_lossy().starts_with('.'))
        })
        .collect();
    entries.sort();
    entries
}

pub fn slash_path(path: &Path) -> String {
    path.components()
        .map(|c| c.as_os_str().to_string_lossy())
        .collect::<Vec<_>>()
        .join("/")
}
