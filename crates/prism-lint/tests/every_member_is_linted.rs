use std::path::{Path, PathBuf};
use std::process::Command;

use prism_lint::{NO_COMMENTS_RULE, Syntax, WORKSPACE_PATHS_OUTSIDE_THE_CRATES, find_comments};

const WORKSPACE_MANIFEST: &str = include_str!("../../../Cargo.toml");
const VENDORED: &str = "crates/prism-jxl/libjxl/";
const TOOLS_SUBMODULE: &str = "prism-tools/";
const EXTENSIONS_WITHOUT_COMMENTS: [&str; 9] = [
    "json", "lock", "lut", "md", "onnx", "png", "tflite", "txt", "z",
];
const NAMES_WITHOUT_COMMENTS: [&str; 4] = ["LICENSE", "OLDEST_APP", "SOURCE", "VERSION"];

fn workspace_root() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("../..")
}

fn members() -> Vec<String> {
    let workspace: toml::Table = WORKSPACE_MANIFEST.parse().unwrap();
    let members: Vec<String> = workspace["workspace"]["members"]
        .as_array()
        .expect("the workspace lists its members")
        .iter()
        .map(|member| member.as_str().expect("a member is a path").to_string())
        .collect();
    assert!(!members.is_empty(), "the workspace has members");
    members
}

fn our_tracked_files() -> Vec<String> {
    let listing = Command::new("git")
        .args(["ls-files", "--recurse-submodules"])
        .current_dir(workspace_root())
        .output()
        .expect("git lists the tracked files");
    assert!(listing.status.success(), "git ls-files: {listing:?}");
    String::from_utf8(listing.stdout)
        .expect("tracked paths are UTF-8")
        .lines()
        .filter(|file| !file.starts_with(VENDORED))
        .map(str::to_string)
        .collect()
}

fn holds_no_comments(file: &Path) -> bool {
    let has = |name: Option<&std::ffi::OsStr>, known: &[&str]| {
        name.is_some_and(|name| known.iter().any(|k| name == *k))
    };
    has(file.extension(), &EXTENSIONS_WITHOUT_COMMENTS)
        || has(file.file_name(), &NAMES_WITHOUT_COMMENTS)
}

#[test]
fn every_workspace_member_runs_the_comment_lint_from_its_build_script() {
    for member in members() {
        let build_script = std::fs::read_to_string(workspace_root().join(&member).join("build.rs"))
            .unwrap_or_else(|e| panic!("{member} has a build.rs that runs the comment lint: {e}"));
        assert!(
            build_script.contains("deny_comments_in_build_script("),
            "{member}/build.rs runs the comment lint"
        );
    }
}

#[test]
fn every_tracked_file_type_is_linted_or_known_to_hold_no_comments() {
    let unknown: Vec<String> = our_tracked_files()
        .into_iter()
        .filter(|file| {
            let file = Path::new(file);
            Syntax::of(file).is_none() && !holds_no_comments(file)
        })
        .collect();
    assert!(
        unknown.is_empty(),
        "teach prism-lint the syntax of these files: {unknown:?}"
    );
}

#[test]
fn every_tracked_source_file_is_reached_by_a_build_script() {
    let mut linted_paths: Vec<String> = members();
    linted_paths.push(TOOLS_SUBMODULE.to_string());
    linted_paths.extend(
        WORKSPACE_PATHS_OUTSIDE_THE_CRATES.map(|path| path.trim_start_matches("../").to_string()),
    );
    let missed: Vec<String> = our_tracked_files()
        .into_iter()
        .filter(|file| Syntax::of(Path::new(file)).is_some())
        .filter(|file| !linted_paths.iter().any(|p| Path::new(file).starts_with(p)))
        .collect();
    assert!(missed.is_empty(), "no build script lints {missed:?}");
}

#[test]
fn no_tracked_file_holds_a_comment() {
    let files: Vec<PathBuf> = our_tracked_files()
        .iter()
        .map(|file| workspace_root().join(file))
        .filter(|file| Syntax::of(file).is_some())
        .collect();
    let comments = find_comments(&files);
    assert!(comments.is_empty(), "{NO_COMMENTS_RULE}\n{comments:#?}");
}
