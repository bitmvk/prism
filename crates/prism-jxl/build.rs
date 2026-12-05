//! Builds the vendored libjxl (encoder side, static) and Prism's shim with CMake, for the host
//! or, through the NDK's CMake toolchain file, for Android.
//!
//! Needs `cmake` (3.16+; `$CMAKE` overrides the binary) and a C/C++ compiler. Ninja is used
//! when it is on the PATH. For Android the NDK is found from `$ANDROID_NDK_HOME`,
//! `$ANDROID_NDK_ROOT`, the `CC_<target>` compiler's path, or else [`NDK_VERSION`] in
//! `$ANDROID_HOME/ndk` (default `~/Android/Sdk/ndk`), so two machines build the same library.
//!
//! The build is always Release: a debug libjxl would make every test export crawl. Being the
//! same for every Cargo profile variant, it is kept beside the profile's output
//! (`target/[<triple>/]<profile>/prism-jxl-cmake`) rather than in `OUT_DIR`, so a check, a test
//! and a clippy build of one target share one libjxl build instead of each making their own.

use std::env;
use std::path::{Path, PathBuf};
use std::process::Command;

/// The NDK used when the environment names none (as `scripts/build-apk.sh`).
const NDK_VERSION: &str = "29.0.14206865";

fn main() {
    let manifest = PathBuf::from(env::var("CARGO_MANIFEST_DIR").unwrap());
    let out = PathBuf::from(env::var("OUT_DIR").unwrap());
    let target = env::var("TARGET").unwrap();
    let os = env::var("CARGO_CFG_TARGET_OS").unwrap();
    let arch = env::var("CARGO_CFG_TARGET_ARCH").unwrap();
    for p in ["build.rs", "shim", "libjxl"] {
        println!("cargo:rerun-if-changed={p}");
    }
    for v in [
        "CMAKE",
        "ANDROID_NDK_HOME",
        "ANDROID_NDK_ROOT",
        "ANDROID_HOME",
        "NUM_JOBS",
    ] {
        println!("cargo:rerun-if-env-changed={v}");
    }

    let cmake = env::var("CMAKE").unwrap_or_else(|_| "cmake".into());
    // `OUT_DIR` is `<profile dir>/build/prism-jxl-<hash>/out`.
    let build = out
        .ancestors()
        .nth(3)
        .map_or_else(|| out.join("build"), |p| p.join("prism-jxl-cmake"));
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
    // Fewer SIMD variants: each one compiles the hot code again.
    let skip: &[&str] = match arch.as_str() {
        "x86_64" => &["AVX3", "AVX3_DL", "AVX3_ZEN4", "AVX3_SPR"],
        "aarch64" => &["SVE", "SVE2", "SVE_256", "SVE2_128"],
        _ => &[],
    };
    for t in skip {
        cfg.arg(format!("-DJPEGXL_ENABLE_HWY_{t}=OFF"));
    }
    if which("ninja").is_some() {
        cfg.arg("-G").arg("Ninja");
    }
    if os == "android" {
        let ndk = find_ndk(&target).unwrap_or_else(|| {
            panic!(
                "prism-jxl: no Android NDK found for {target}: set ANDROID_NDK_HOME or install \
                 NDK {NDK_VERSION}"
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
        .arg("-DANDROID_PLATFORM=android-26")
        .arg("-DANDROID_STL=c++_static");
    }
    run(&mut cfg, &cmake);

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

    for dir in ["", "libjxl/lib", "libjxl/third_party/highway", "libjxl/third_party/brotli"] {
        println!("cargo:rustc-link-search=native={}", build.join(dir).display());
    }
    // Dependents first: static libraries resolve left to right.
    for lib in [
        "prism_jxl_shim",
        "jxl_threads",
        "jxl",
        "jxl_cms",
        "hwy",
        "brotlienc",
        "brotlidec",
        "brotlicommon",
    ] {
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

/// The NDK root: from the environment, the target's C compiler path
/// (`<ndk>/toolchains/llvm/prebuilt/<host>/bin/...`), or the SDK's [`NDK_VERSION`].
fn find_ndk(target: &str) -> Option<PathBuf> {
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
    Some(sdk.join("ndk").join(NDK_VERSION)).filter(|p| is_ndk(p))
}
