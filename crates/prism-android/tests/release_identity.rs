const ANDROID_MANIFEST: &str = include_str!("../AndroidManifest.xml");
const WORKSPACE_MANIFEST: &str = include_str!("../../../Cargo.toml");

fn manifest_attribute(name: &str) -> &'static str {
    let after = ANDROID_MANIFEST.split_once(&format!("{name}=\"")).unwrap_or_else(|| panic!("AndroidManifest.xml sets {name}")).1;
    after.split_once('"').expect("an attribute value is quoted").0
}

#[test]
fn the_android_manifest_names_the_version_of_the_workspace() {
    assert_eq!(manifest_attribute("android:versionName"), env!("CARGO_PKG_VERSION"));
}

#[test]
fn the_android_manifest_names_the_minimum_api_level_of_the_workspace() {
    let workspace: toml::Table = WORKSPACE_MANIFEST.parse().unwrap();
    let min_api = workspace["workspace"]["metadata"]["android"]["min_api"].as_integer().unwrap();
    assert_eq!(manifest_attribute("android:minSdkVersion"), min_api.to_string());
}
