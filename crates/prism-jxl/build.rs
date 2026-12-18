use std::env;
use std::path::{Path, PathBuf};
use std::process::Command;

struct AndroidPins {
    ndk: String,
    min_api: i64,
}

fn android_pins_of_the_workspace(manifest: &Path) -> AndroidPins {
    let workspace_manifest = manifest.join("../../Cargo.toml");
    println!("cargo:rerun-if-changed={}", workspace_manifest.display());
    let text = std::fs::read_to_string(&workspace_manifest)
        .expect("prism-jxl is built inside the Prism workspace");
    let workspace: toml::Table = text.parse().expect("the workspace Cargo.toml parses");
    let android = &workspace["workspace"]["metadata"]["android"];
    AndroidPins {
        ndk: android["ndk"]
            .as_str()
            .expect("workspace.metadata.android.ndk is a version string")
            .to_string(),
        min_api: android["min_api"]
            .as_integer()
            .expect("workspace.metadata.android.min_api is an API level"),
    }
}

const OUT_DIR_DEPTH_BELOW_PROFILE_DIR: usize = 3;

const LIBJXL_PARTS_THE_BUILD_USES: [&str; 4] = [
    "libjxl/CMakeLists.txt",
    "libjxl/cmake",
    "libjxl/lib",
    "libjxl/third_party",
];

const CMAKE_CACHE: &str = "CMakeCache.txt";

fn main() {
    prism_lint::deny_comments_in_build_script(&["build.rs", "src", "shim", "Cargo.toml"]);
    let manifest = PathBuf::from(env::var("CARGO_MANIFEST_DIR").unwrap());
    let out = PathBuf::from(env::var("OUT_DIR").unwrap());
    let target = env::var("TARGET").unwrap();
    let os = env::var("CARGO_CFG_TARGET_OS").unwrap();
    let arch = env::var("CARGO_CFG_TARGET_ARCH").unwrap();
    for p in ["build.rs", "shim"]
        .into_iter()
        .chain(LIBJXL_PARTS_THE_BUILD_USES)
    {
        println!("cargo:rerun-if-changed={p}");
    }
    for v in [
        "CMAKE",
        "ANDROID_NDK_HOME",
        "ANDROID_NDK_ROOT",
        "ANDROID_HOME",
        "NUM_JOBS",
        "IPHONEOS_DEPLOYMENT_TARGET",
    ] {
        println!("cargo:rerun-if-env-changed={v}");
    }

    let cmake = env::var("CMAKE").unwrap_or_else(|_| "cmake".into());
    let build = cmake_build_dir_of_this_profile_and_target(&out);
    std::fs::create_dir_all(&build).unwrap();

    let mut cfg = Command::new(&cmake);
    cfg.arg("-S")
        .arg(manifest.join("shim"))
        .arg("-B")
        .arg(&build)
        .arg("-Wno-dev")
        .arg("-DCMAKE_BUILD_TYPE=Release")
        .arg("-DCMAKE_POSITION_INDEPENDENT_CODE=ON")
        .arg("-DBUILD_SHARED_LIBS=OFF")
        .arg("-DBUILD_TESTING=OFF");
    for off in [
        "TOOLS",
        "DOXYGEN",
        "MANPAGES",
        "BENCHMARK",
        "EXAMPLES",
        "JNI",
        "SJPEG",
        "OPENEXR",
        "TRANSCODE_JPEG",
        "JPEGLI",
        "TCMALLOC",
        "FUZZERS",
        "DEVTOOLS",
        "PLUGINS",
    ] {
        cfg.arg(format!("-DJPEGXL_ENABLE_{off}=OFF"));
    }
    cfg.arg("-DJPEGXL_ENABLE_SKCMS=ON")
        .arg("-DJPEGXL_BUNDLE_LIBPNG=OFF");
    let skipped_simd_targets: &[&str] = match (arch.as_str(), os.as_str()) {
        ("x86_64", _) => &["AVX3", "AVX3_DL", "AVX3_ZEN4", "AVX3_SPR"],
        ("aarch64", "android") => &["SVE", "SVE2", "SVE_256", "SVE2_128", "NEON", "NEON_BF16"],
        ("aarch64", _) => &["SVE", "SVE2", "SVE_256", "SVE2_128"],
        _ => &[],
    };
    for t in skipped_simd_targets {
        cfg.arg(format!("-DJPEGXL_ENABLE_HWY_{t}=OFF"));
    }
    if which("ninja").is_some() {
        cfg.arg("-G").arg("Ninja");
    }
    if os == "android" {
        let pins = android_pins_of_the_workspace(&manifest);
        let ndk = find_ndk(&target, &pins.ndk).unwrap_or_else(|| {
            panic!(
                "prism-jxl: no Android NDK found for {target}: set ANDROID_NDK_HOME or install \
                 NDK {}",
                pins.ndk
            )
        });
        let abi = match arch.as_str() {
            "aarch64" => "arm64-v8a",
            "x86_64" => "x86_64",
            "arm" => "armeabi-v7a",
            "x86" => "x86",
            a => panic!("prism-jxl: unsupported Android arch {a}"),
        };
        cfg.arg(format!(
            "-DCMAKE_TOOLCHAIN_FILE={}",
            ndk.join("build/cmake/android.toolchain.cmake").display()
        ))
        .arg(format!("-DANDROID_ABI={abi}"))
        .arg(format!("-DANDROID_PLATFORM=android-{}", pins.min_api))
        .arg("-DANDROID_STL=c++_static");
    }
    if os == "ios" {
        let deployment_target = env::var("IPHONEOS_DEPLOYMENT_TARGET")
            .expect("prism-jxl: IPHONEOS_DEPLOYMENT_TARGET names the oldest iOS to build for");
        let sdk = if target.ends_with("-sim") {
            "iphonesimulator"
        } else {
            "iphoneos"
        };
        cfg.arg("-DCMAKE_SYSTEM_NAME=iOS")
            .arg(format!("-DCMAKE_OSX_SYSROOT={sdk}"))
            .arg("-DCMAKE_SYSTEM_PROCESSOR=arm64")
            .arg("-DCMAKE_OSX_ARCHITECTURES=arm64")
            .arg(format!("-DCMAKE_OSX_DEPLOYMENT_TARGET={deployment_target}"));
    }
    configure_when_its_arguments_changed(&mut cfg, &cmake, &build);

    let jobs = env::var("NUM_JOBS").unwrap_or_else(|_| "4".into());
    run(
        Command::new(&cmake)
            .arg("--build")
            .arg(&build)
            .arg("--target")
            .arg("prism_jxl_shim")
            .arg("--parallel")
            .arg(jobs),
        &cmake,
    );

    for dir in [
        "",
        "libjxl/lib",
        "libjxl/third_party/highway",
        "libjxl/third_party/brotli",
    ] {
        println!(
            "cargo:rustc-link-search=native={}",
            build.join(dir).display()
        );
    }
    for lib in static_libs_dependents_first() {
        println!("cargo:rustc-link-lib=static={lib}");
    }
    match os.as_str() {
        "android" => {
            println!("cargo:rustc-link-lib=c++_static");
            println!("cargo:rustc-link-lib=c++abi");
        }
        "macos" | "ios" => println!("cargo:rustc-link-lib=c++"),
        "windows" => {}
        _ => println!("cargo:rustc-link-lib=stdc++"),
    }
}

fn configure_when_its_arguments_changed(cfg: &mut Command, cmake: &str, build: &Path) {
    let arguments: Vec<String> = std::iter::once(cfg.get_program())
        .chain(cfg.get_args())
        .map(|a| a.to_string_lossy().into_owned())
        .collect();
    let arguments = arguments.join("\n");
    let stamp = configure_stamp_beside(build);
    let configured = build.join(CMAKE_CACHE).is_file();
    if configured && std::fs::read_to_string(&stamp).is_ok_and(|last| last == arguments) {
        println!(
            "prism-jxl: CMake configure skipped, its arguments are those of {}",
            stamp.display()
        );
        return;
    }
    println!("prism-jxl: CMake configure runs");
    let _ = std::fs::remove_file(&stamp);
    run(cfg, cmake);
    std::fs::write(&stamp, arguments)
        .expect("prism-jxl: the configure stamp is written beside the build directory");
}

fn configure_stamp_beside(build: &Path) -> PathBuf {
    let mut name = build
        .file_name()
        .expect("the CMake build directory has a name")
        .to_os_string();
    name.push(".configure-arguments");
    build.with_file_name(name)
}

fn cmake_build_dir_of_this_profile_and_target(out_dir: &Path) -> PathBuf {
    out_dir
        .ancestors()
        .nth(OUT_DIR_DEPTH_BELOW_PROFILE_DIR)
        .map_or_else(|| out_dir.join("build"), |p| p.join("prism-jxl-cmake"))
}

fn static_libs_dependents_first() -> [&'static str; 8] {
    [
        "prism_jxl_shim",
        "jxl_threads",
        "jxl",
        "jxl_cms",
        "hwy",
        "brotlienc",
        "brotlidec",
        "brotlicommon",
    ]
}

fn run(cmd: &mut Command, cmake: &str) {
    let status = cmd.status().unwrap_or_else(|e| {
        panic!("prism-jxl: can't run {cmake} ({e}); CMake 3.16+ is needed to build libjxl")
    });
    assert!(status.success(), "prism-jxl: {cmd:?} failed ({status})");
}

fn which(bin: &str) -> Option<PathBuf> {
    env::split_paths(&env::var_os("PATH")?)
        .map(|d| d.join(bin))
        .find(|p| p.is_file())
}

fn find_ndk(target: &str, pinned_ndk_version: &str) -> Option<PathBuf> {
    let is_ndk = |p: &Path| p.join("build/cmake/android.toolchain.cmake").is_file();
    for v in ["ANDROID_NDK_HOME", "ANDROID_NDK_ROOT"] {
        if let Some(p) = env::var_os(v).map(PathBuf::from).filter(|p| is_ndk(p)) {
            return Some(p);
        }
    }
    let cc_var = format!("CC_{}", target.replace('-', "_"));
    println!("cargo:rerun-if-env-changed={cc_var}");
    if let Some(cc) = env::var_os(&cc_var).map(PathBuf::from)
        && let Some(p) = cc.ancestors().find(|a| is_ndk(a))
    {
        return Some(p.to_path_buf());
    }
    let sdk = env::var_os("ANDROID_HOME")
        .map(PathBuf::from)
        .or_else(|| env::var_os("HOME").map(|h| PathBuf::from(h).join("Android/Sdk")))?;
    Some(sdk.join("ndk").join(pinned_ndk_version)).filter(|p| is_ndk(p))
}
