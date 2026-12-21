use std::path::Path;

const WORKSPACE_MANIFEST: &str = include_str!("../../../Cargo.toml");

#[test]
fn every_workspace_member_runs_the_comment_lint_from_its_build_script() {
    let workspace: toml::Table = WORKSPACE_MANIFEST.parse().unwrap();
    let members = workspace["workspace"]["members"]
        .as_array()
        .expect("the workspace lists its members");
    assert!(!members.is_empty(), "the workspace has members");
    let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("../..");
    for member in members {
        let member = member.as_str().expect("a member is a path");
        let build_script = std::fs::read_to_string(root.join(member).join("build.rs"))
            .unwrap_or_else(|e| panic!("{member} has a build.rs that runs the comment lint: {e}"));
        assert!(
            build_script.contains("deny_comments_in_build_script("),
            "{member}/build.rs runs the comment lint"
        );
    }
}

#[test]
fn workspace_tests_contain_no_comments() {
    let workspace: toml::Table = WORKSPACE_MANIFEST.parse().unwrap();
    let members = workspace["workspace"]["members"]
        .as_array()
        .expect("the workspace lists its members");
    let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("../..");
    let test_dirs: Vec<_> = members
        .iter()
        .filter_map(|member| member.as_str())
        .map(|member| root.join(member).join("tests"))
        .filter(|dir| dir.is_dir())
        .collect();
    let comments = prism_lint::find_comments(&test_dirs);
    assert!(
        comments.is_empty(),
        "{}\n{comments:?}",
        prism_lint::NO_COMMENTS_RULE
    );
}
