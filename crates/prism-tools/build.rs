use std::fmt::Write as _;
use std::path::{Path, PathBuf};

#[path = "build/package_files.rs"]
mod package_files;

use package_files::{MANIFEST_FILE, files_with_shared_modules, package_dirs, slash_path};

const TOOLS_REPO_DIR: &str = "../../prism-tools";
const TOOLS_DIR: &str = "tools";
const RELEASE_FILE: &str = "VERSION";
const MANIFEST_ID_KEY: &str = "id";
const CATALOGUE_FILE: &str = "catalogue.rs";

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
    package_files::parsed_manifest(manifest)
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
