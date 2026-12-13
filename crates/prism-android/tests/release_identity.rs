const ANDROID_MANIFEST: &str = include_str!("../AndroidManifest.xml");
const WORKSPACE_MANIFEST: &str = include_str!("../../../Cargo.toml");

fn manifest_attribute(name: &str) -> &'static str {
    let after = ANDROID_MANIFEST
        .split_once(&format!("{name}=\""))
        .unwrap_or_else(|| panic!("AndroidManifest.xml sets {name}"))
        .1;
    after
        .split_once('"')
        .expect("an attribute value is quoted")
        .0
}

#[test]
fn the_android_manifest_names_the_version_of_the_workspace() {
    assert_eq!(
        manifest_attribute("android:versionName"),
        env!("CARGO_PKG_VERSION")
    );
}

#[test]
fn the_android_manifest_names_the_minimum_api_level_of_the_workspace() {
    let workspace: toml::Table = WORKSPACE_MANIFEST.parse().unwrap();
    let min_api = workspace["workspace"]["metadata"]["android"]["min_api"]
        .as_integer()
        .unwrap();
    assert_eq!(
        manifest_attribute("android:minSdkVersion"),
        min_api.to_string()
    );
}

#[cfg(unix)]
#[test]
fn the_release_scripts_stop_with_one_line_when_python_has_no_tomllib() {
    use std::os::unix::fs::PermissionsExt;
    let without_tomllib = std::env::temp_dir().join(format!(
        "prism-python-without-tomllib-{}",
        std::process::id()
    ));
    std::fs::create_dir_all(&without_tomllib).unwrap();
    let python = without_tomllib.join("python3");
    std::fs::write(&python, "#!/bin/sh\nexit 1\n").unwrap();
    std::fs::set_permissions(&python, std::fs::Permissions::from_mode(0o755)).unwrap();
    let path = format!(
        "{}:{}",
        without_tomllib.display(),
        std::env::var("PATH").unwrap()
    );
    for script in ["build-apk.sh", "package-tools.sh"] {
        let run = std::process::Command::new("bash")
            .arg(
                std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
                    .join("../../scripts")
                    .join(script),
            )
            .env("PATH", &path)
            .output()
            .unwrap();
        let said = String::from_utf8(run.stderr).unwrap();
        assert!(!run.status.success(), "{script} stops");
        assert_eq!(
            said.lines().collect::<Vec<_>>(),
            [format!(
                "{script} needs python3 3.11 or newer (it reads Cargo.toml with tomllib)"
            )],
            "{script} says why in one line"
        );
        assert!(run.stdout.is_empty(), "{script} did nothing else");
    }
    let _ = std::fs::remove_dir_all(&without_tomllib);
}
