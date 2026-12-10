#!/usr/bin/env bash
# Builds a signed release APK of the Prism Android app without Gradle
# (adapted from Rune's scripts/android-run.sh, plus app resources and a stable signing key).
#
# Usage: scripts/build-apk.sh [--abi arm64-v8a|x86_64] [--keystore PATH]
# Needs: ANDROID_HOME (platform + build-tools + ndk), kotlinc on PATH or in
# ~/.local/share/kotlinc, and the Rust target for the ABI (`rustup target add ...`).
set -euo pipefail

ROOT="$(cd "$(dirname "$0")/.." && pwd)"
ABI="arm64-v8a"
KEYSTORE="${PRISM_KEYSTORE:-$HOME/.config/prism/prism-release.keystore}"
while [ "$#" -gt 0 ]; do
  case "$1" in
    --abi) shift; ABI="$1" ;;
    --keystore) shift; KEYSTORE="$1" ;;
    *) echo "unknown argument: $1" >&2; exit 2 ;;
  esac
  shift
done
case "$ABI" in
  arm64-v8a) TARGET="aarch64-linux-android" ;;
  x86_64) TARGET="x86_64-linux-android" ;;
  *) echo "unsupported ABI: $ABI" >&2; exit 2 ;;
esac

SDK="${ANDROID_HOME:-${ANDROID_SDK_ROOT:-$HOME/Android/Sdk}}"
# A pinned NDK, so two machines build the same app (crates/prism-jxl/build.rs pins the same).
NDK_VERSION=29.0.14206865
NDK="${ANDROID_NDK_HOME:-$SDK/ndk/$NDK_VERSION}"
[ -d "$NDK" ] || { echo "no NDK at $NDK: install NDK $NDK_VERSION or set ANDROID_NDK_HOME" >&2; exit 2; }
PLATFORM_DIR="$(ls -1d "$SDK"/platforms/android-* | sort -V | tail -n 1)"
BUILD_TOOLS="$(ls -1d "$SDK"/build-tools/* | sort -V | tail -n 1)"
ANDROID_JAR="$PLATFORM_DIR/android.jar"
KOTLINC="$(command -v kotlinc || echo "$HOME/.local/share/kotlinc/bin/kotlinc")"
KOTLIN_STDLIB="$(cd "$(dirname "$KOTLINC")/.." && pwd)/lib/kotlin-stdlib.jar"
for f in "$ANDROID_JAR" "$BUILD_TOOLS/aapt2" "$BUILD_TOOLS/d8" "$KOTLINC" "$KOTLIN_STDLIB"; do
  [ -e "$f" ] || { echo "missing: $f" >&2; exit 1; }
done

NDK_BIN="$NDK/toolchains/llvm/prebuilt/linux-x86_64/bin"
CC_PATH="$(ls -1 "$NDK_BIN/$TARGET"26-clang 2>/dev/null || ls -1 "$NDK_BIN/$TARGET"*-clang | sort -V | tail -n 1)"
TARGET_ENV="${TARGET//-/_}"
TARGET_UPPER="$(printf '%s' "$TARGET_ENV" | tr '[:lower:]' '[:upper:]')"
export "CC_${TARGET_ENV}=$CC_PATH"
# Luau (prism-luau) is C++, linked with the static libc++ as prism-jxl is (the APK ships no
# libc++_shared.so).
export "CXX_${TARGET_ENV}=$CC_PATH++"
export "CXXSTDLIB_${TARGET_ENV}=c++_static"
export "AR_${TARGET_ENV}=$NDK_BIN/llvm-ar"
export "CARGO_TARGET_${TARGET_UPPER}_LINKER=$CC_PATH"
# Rust links with -nodefaultlibs, so clang leaves out its builtins (compiler-rt). Luau's
# arm64 native code needs one of them (`__clear_cache`, after writing code); without the
# archive the .so builds but fails to load on the phone.
BUILTINS="$(ls -1 "$NDK"/toolchains/llvm/prebuilt/linux-x86_64/lib/clang/*/lib/linux/libclang_rt.builtins-"${TARGET%%-*}"-android.a | tail -n 1)"
export "CARGO_TARGET_${TARGET_UPPER}_RUSTFLAGS=-C link-arg=$BUILTINS"

VERSION="$(awk -F'"' '/android:versionName=/{print $2; exit}' "$ROOT/crates/prism-android/AndroidManifest.xml")"
echo "Building prism-android $VERSION ($TARGET, release)..."
cargo build --manifest-path "$ROOT/Cargo.toml" --target "$TARGET" -p prism-android --lib --release
# Cargo builds into $CARGO_TARGET_DIR when it is set (prism-local sets one per worktree).
SO="${CARGO_TARGET_DIR:-$ROOT/target}/$TARGET/release/libprism_android.so"

# Every symbol the .so needs must be in a system library it links (NEEDED), or Android
# refuses to load it at launch. Checked against the NDK's stubs for the minimum API (26).
STUBS="$NDK/toolchains/llvm/prebuilt/linux-x86_64/sysroot/usr/lib/$TARGET/26"
NM="$NDK_BIN/llvm-nm"
MISSING="$(comm -23 \
  <("$NM" -D --undefined-only "$SO" | awk '$1=="U"{print $2}' | sed 's/@.*//' | sort -u) \
  <(for lib in $("$NDK_BIN/llvm-readelf" -d "$SO" | sed -n 's/.*NEEDED.*\[\(.*\)\]/\1/p'); do
      "$NM" -D --defined-only "$STUBS/$lib" | awk '{print $NF}' | sed 's/@.*//'
    done | sort -u))"
[ -z "$MISSING" ] || { echo "libprism_android.so needs symbols no linked system library has:" >&2; echo "$MISSING" >&2; exit 1; }

# LiteRT for AI masks (prism-ml loads it at run time): runtime, GPU accelerator and NPU
# dispatch libraries, all packed beside libprism_android.so.
LITERT_PLATFORM="android_${ABI/arm64-v8a/arm64}"
"$ROOT/scripts/fetch-litert.sh" "$LITERT_PLATFORM"
LITERT_DIR="${CARGO_TARGET_DIR:-$ROOT/target}/litert/$LITERT_PLATFORM"

# Rune's Kotlin host (RuneActivity / RuneView), from the pinned Rune checkout.
RUNE_DIR="$(cargo metadata --manifest-path "$ROOT/Cargo.toml" --format-version 1 \
  | python3 -c 'import json,sys; m=json.load(sys.stdin); print(next(p["manifest_path"] for p in m["packages"] if p["name"]=="rune").rsplit("/",1)[0])')"
OUT="${CARGO_TARGET_DIR:-$ROOT/target}/android/$ABI"
rm -rf "$OUT" && mkdir -p "$OUT/dex" "$OUT/apk/lib/$ABI"
echo "Compiling Rune's Kotlin host and Prism's activity..."
"$KOTLINC" -cp "$ANDROID_JAR" -jvm-target 11 -nowarn -d "$OUT/classes.jar" "$RUNE_DIR"/android/src/main/java/dev/rune/*.kt \
  "$ROOT"/crates/prism-android/android/app/prism/editor/*.kt
"$BUILD_TOOLS/d8" --release --lib "$ANDROID_JAR" --min-api 26 --output "$OUT/dex" "$OUT/classes.jar" "$KOTLIN_STDLIB"

echo "Packaging..."
"$BUILD_TOOLS/aapt2" compile --dir "$ROOT/crates/prism-android/res" -o "$OUT/res.zip"
"$BUILD_TOOLS/aapt2" link -I "$ANDROID_JAR" --manifest "$ROOT/crates/prism-android/AndroidManifest.xml" \
  -R "$OUT/res.zip" --auto-add-overlay -o "$OUT/unaligned.apk"
cp "$OUT/dex/classes.dex" "$OUT/apk/classes.dex"
cp "$SO" "$OUT/apk/lib/$ABI/libprism_android.so"
cp "$LITERT_DIR"/*.so "$OUT/apk/lib/$ABI/"
LIBS=$(cd "$OUT/apk" && ls lib/"$ABI"/*.so)
# shellcheck disable=SC2086
python3 -I - "$OUT/unaligned.apk" "$OUT/apk" $LIBS <<'PY'
import sys, zipfile
apk, base, *libs = sys.argv[1:]
with zipfile.ZipFile(apk, "a", zipfile.ZIP_DEFLATED) as z:
    for name in ("classes.dex", *libs):
        z.write(f"{base}/{name}", name)
PY
"$BUILD_TOOLS/zipalign" -f -p 4 "$OUT/unaligned.apk" "$OUT/aligned.apk"

# A stable key outside the repo, so later builds install as updates.
if [ ! -f "$KEYSTORE" ]; then
  mkdir -p "$(dirname "$KEYSTORE")"
  keytool -genkeypair -noprompt -keystore "$KEYSTORE" -storepass prism-local -keypass prism-local \
    -alias prism -keyalg RSA -keysize 3072 -validity 10000 -dname "CN=Prism,O=Prism" >/dev/null 2>&1
  echo "Created signing key $KEYSTORE (back it up: updates need the same key)."
fi
mkdir -p "$ROOT/dist"
APK="$ROOT/dist/prism-$VERSION-$ABI.apk"
"$BUILD_TOOLS/apksigner" sign --ks "$KEYSTORE" --ks-pass pass:prism-local --key-pass pass:prism-local \
  --ks-key-alias prism --out "$APK" "$OUT/aligned.apk"
"$BUILD_TOOLS/apksigner" verify "$APK"
echo "Built $APK ($(du -h "$APK" | cut -f1))"
