use std::collections::BTreeMap;
use std::fmt::Write as _;
use std::path::{Path, PathBuf};

const TOOLS_REPO_DIR: &str = "../../prism-tools";
const TOOLS_DIR: &str = "tools";
const RELEASE_FILE: &str = "VERSION";
const MANIFEST_FILE: &str = "tool.toml";
const MANIFEST_ID_KEY: &str = "id";
const SHARED_MODULES_DIR: &str = "shared";
const APP_CORE_MODULES_DIR: &str = "core";
const INCLUDE_DIRECTIVE: &str = "#include";
const CATALOGUE_FILE: &str = "catalogue.rs";
const PACKAGE_FILE_EXTENSIONS: [&str; 5] = ["toml", "wgsl", "luau", "svg", "png"];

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

fn main() {
    prism_lint::deny_comments_in_build_script(&[".", TOOLS_REPO_DIR]);
    let manifest_dir =
        PathBuf::from(std::env::var("CARGO_MANIFEST_DIR").expect("run from build.rs"));
    let repo = manifest_dir
        .join(TOOLS_REPO_DIR)
        .canonicalize()
        .expect("the prism-tools submodule lies at the root of the repo");
    let tools = repo.join(TOOLS_DIR);
    assert!(
        tools.is_dir(),
        "{} is missing: run `git submodule update --init`",
        tools.display()
    );
    println!("cargo::rerun-if-changed={}", tools.display());
    let mut source = format!(
        "pub const BUNDLED_RELEASE: &str = {:?};\n\npub static PACKAGES: &[Package] = &[\n",
        bundled_release(&repo.join(RELEASE_FILE))
    );
    for dir in package_dirs(&tools) {
        let files = files_with_shared_modules(&tools, &dir);
        let name = slash_path(
            dir.strip_prefix(&tools)
                .expect("a package lies under tools/"),
        );
        let id = manifest_id(&dir.join(MANIFEST_FILE));
        writeln!(
            source,
            "    Package {{\n        dir: {name:?},\n        id: {id:?},\n        files: &["
        )
        .unwrap();
        for (file, path) in files {
            writeln!(
                source,
                "            ({file:?}, include_bytes!({:?})),",
                path.display().to_string()
            )
            .unwrap();
        }
        writeln!(source, "        ],\n    }},").unwrap();
    }
    source.push_str("];\n");
    let out =
        PathBuf::from(std::env::var("OUT_DIR").expect("cargo sets OUT_DIR")).join(CATALOGUE_FILE);
    std::fs::write(out, source).expect("the catalogue is written to OUT_DIR");
}

fn bundled_release(file: &Path) -> String {
    println!("cargo::rerun-if-changed={}", file.display());
    let text = std::fs::read_to_string(file).unwrap_or_else(|e| panic!("{}: {e}", file.display()));
    text.trim().to_string()
}

fn manifest_id(manifest: &Path) -> String {
    let text =
        std::fs::read_to_string(manifest).unwrap_or_else(|e| panic!("{}: {e}", manifest.display()));
    let table: toml::Table = text
        .parse()
        .unwrap_or_else(|e| panic!("{}: {e}", manifest.display()));
    table
        .get(MANIFEST_ID_KEY)
        .and_then(toml::Value::as_str)
        .unwrap_or_else(|| {
            panic!(
                "{}: a built-in manifest states its `{MANIFEST_ID_KEY}`",
                manifest.display()
            )
        })
        .to_string()
}

fn package_dirs(tools: &Path) -> Vec<PathBuf> {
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

fn files_with_shared_modules(tools: &Path, package: &Path) -> BTreeMap<String, PathBuf> {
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
    let mut unread: Vec<PathBuf> = files.values().filter(|p| is_wgsl(p)).cloned().collect();
    while let Some(wgsl) = unread.pop() {
        let text =
            std::fs::read_to_string(&wgsl).unwrap_or_else(|e| panic!("{}: {e}", wgsl.display()));
        for include in included_modules(&text) {
            let first_dir = include.split('/').next().unwrap_or_default();
            if files.contains_key(&include) || first_dir == APP_CORE_MODULES_DIR {
                continue;
            }
            assert_eq!(
                first_dir,
                SHARED_MODULES_DIR,
                "{}: #include `{include}` is neither in the package nor a shared module",
                wgsl.display()
            );
            let module = tools.join(&include);
            assert!(
                module.is_file(),
                "{}: #include `{include}` not found",
                wgsl.display()
            );
            unread.push(module.clone());
            files.insert(include, module);
        }
    }
    files
}

fn included_modules(wgsl: &str) -> Vec<String> {
    wgsl.lines()
        .filter_map(|line| line.trim_start().strip_prefix(INCLUDE_DIRECTIVE))
        .filter_map(|rest| rest.trim().strip_prefix('"')?.split('"').next())
        .map(|path| {
            path.split('/')
                .filter(|p| !p.is_empty() && *p != ".")
                .collect::<Vec<_>>()
                .join("/")
        })
        .collect()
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

fn slash_path(path: &Path) -> String {
    path.components()
        .map(|c| c.as_os_str().to_string_lossy())
        .collect::<Vec<_>>()
        .join("/")
}
