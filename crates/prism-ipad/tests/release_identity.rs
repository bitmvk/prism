const INFO_PLIST: &str = include_str!("../Info.plist");
const WORKSPACE_MANIFEST: &str = include_str!("../../../Cargo.toml");

fn plist_string(key: &str) -> &'static str {
    let after = INFO_PLIST
        .split_once(&format!("<key>{key}</key>"))
        .unwrap_or_else(|| panic!("Info.plist sets {key}"))
        .1;
    after
        .split_once("<string>")
        .and_then(|(_, rest)| rest.split_once("</string>"))
        .expect("the value is a string")
        .0
}

#[test]
fn the_bundle_names_the_numeric_part_of_the_workspace_version() {
    let numeric = env!("CARGO_PKG_VERSION").split('+').next().unwrap();
    assert_eq!(plist_string("CFBundleShortVersionString"), numeric);
    assert_eq!(plist_string("CFBundleVersion"), numeric);
}

#[test]
fn the_bundle_names_the_oldest_ios_the_workspace_builds_for() {
    let workspace: toml::Table = WORKSPACE_MANIFEST.parse().unwrap();
    let oldest = workspace["workspace"]["metadata"]["ios"]["deployment_target"]
        .as_str()
        .unwrap();
    assert_eq!(plist_string("MinimumOSVersion"), oldest);
}

#[test]
fn the_bundle_runs_the_binary_this_crate_builds() {
    assert_eq!(plist_string("CFBundleExecutable"), env!("CARGO_PKG_NAME"));
}
