#!/usr/bin/env bash
set -euo pipefail
python3 -I -c 'import tomllib' 2>/dev/null || { echo "$(basename "$0") needs python3 3.11 or newer (it reads Cargo.toml with tomllib)" >&2; exit 1; }

USAGE="usage: scripts/build-apk.sh [--abi arm64-v8a|x86_64] [--keystore PATH] [--small|--fast]"

ROOT="$(cd "$(dirname "$0")/.." && pwd)"
ABI="arm64-v8a"
PROFILE="release-android"
KEYSTORE="${PRISM_KEYSTORE:-$HOME/.config/prism/prism-release.keystore}"
while [ "$#" -gt 0 ]; do
  case "$1" in
    --abi) shift; ABI="$1" ;;
    --keystore) shift; KEYSTORE="$1" ;;
    --small) PROFILE="release-android-small" ;;
    --fast) PROFILE="release-android-fast" ;;
    *) echo "unknown argument: $1 ($USAGE)" >&2; exit 2 ;;
  esac
  shift
done
case "$ABI" in
  arm64-v8a) TARGET="aarch64-linux-android" ;;
  x86_64) TARGET="x86_64-linux-android" ;;
  *) echo "unsupported ABI: $ABI" >&2; exit 2 ;;
esac

workspace_value() {
  python3 -I -c 'import sys, tomllib
value = tomllib.load(open(sys.argv[1], "rb"))
for key in sys.argv[2].split("."):
    value = value[key]
print(value)' "$ROOT/Cargo.toml" "$1"
}
VERSION="$(workspace_value workspace.package.version)"
PINNED_NDK_VERSION="$(workspace_value workspace.metadata.android.ndk)"
MIN_ANDROID_API="$(workspace_value workspace.metadata.android.min_api)"
MANIFEST="$ROOT/crates/prism-android/AndroidManifest.xml"
manifest_attribute() {
  awk -F'"' -v attribute="$1=" 'index($0, attribute) {print $2; exit}' "$MANIFEST"
}
MANIFEST_VERSION="$(manifest_attribute android:versionName)"
[ "$MANIFEST_VERSION" = "$VERSION" ] || { echo "AndroidManifest.xml versionName is $MANIFEST_VERSION, Cargo.toml says $VERSION" >&2; exit 1; }
MANIFEST_MIN_API="$(manifest_attribute android:minSdkVersion)"
[ "$MANIFEST_MIN_API" = "$MIN_ANDROID_API" ] || { echo "AndroidManifest.xml minSdkVersion is $MANIFEST_MIN_API, Cargo.toml says $MIN_ANDROID_API" >&2; exit 1; }

SDK="${ANDROID_HOME:-${ANDROID_SDK_ROOT:-$HOME/Android/Sdk}}"
NDK="${ANDROID_NDK_HOME:-$SDK/ndk/$PINNED_NDK_VERSION}"
[ -d "$NDK" ] || { echo "no NDK at $NDK: install NDK $PINNED_NDK_VERSION or set ANDROID_NDK_HOME" >&2; exit 2; }
PLATFORM_DIR="$(ls -1d "$SDK"/platforms/android-* | sort -V | tail -n 1)"
BUILD_TOOLS="$(ls -1d "$SDK"/build-tools/* | sort -V | tail -n 1)"
ANDROID_JAR="$PLATFORM_DIR/android.jar"
KOTLINC="$(command -v kotlinc || echo "$HOME/.local/share/kotlinc/bin/kotlinc")"
KOTLIN_LIB="$(cd "$(dirname "$KOTLINC")/.." && pwd)/lib"
KOTLIN_STDLIB="$KOTLIN_LIB/kotlin-stdlib.jar"
KOTLIN_COMPILER="$KOTLIN_LIB/kotlin-compiler.jar"
JETBRAINS_ANNOTATIONS="$KOTLIN_LIB/annotations-13.0.jar"
R8="$BUILD_TOOLS/lib/d8.jar"
for f in "$ANDROID_JAR" "$BUILD_TOOLS/aapt2" "$R8" "$KOTLINC" "$KOTLIN_STDLIB" "$KOTLIN_COMPILER" "$JETBRAINS_ANNOTATIONS"; do
  [ -e "$f" ] || { echo "missing: $f" >&2; exit 1; }
done

NDK_BIN="$NDK/toolchains/llvm/prebuilt/linux-x86_64/bin"
CC_PATH="$(ls -1 "$NDK_BIN/$TARGET$MIN_ANDROID_API"-clang 2>/dev/null || ls -1 "$NDK_BIN/$TARGET"*-clang | sort -V | tail -n 1)"
TARGET_ENV="${TARGET//-/_}"
TARGET_UPPER="$(printf '%s' "$TARGET_ENV" | tr '[:lower:]' '[:upper:]')"
export "CC_${TARGET_ENV}=$CC_PATH"
export "CXX_${TARGET_ENV}=$CC_PATH++"
export "CXXSTDLIB_${TARGET_ENV}=c++_static"
export "AR_${TARGET_ENV}=$NDK_BIN/llvm-ar"
export "CARGO_TARGET_${TARGET_UPPER}_LINKER=$CC_PATH"
COMPILER_RT_BUILTINS="$(ls -1 "$NDK"/toolchains/llvm/prebuilt/linux-x86_64/lib/clang/*/lib/linux/libclang_rt.builtins-"${TARGET%%-*}"-android.a | tail -n 1)"
if [ "$PROFILE" = "release-android-fast" ]; then
  SHARED_LIBRARY_SIZE_LINK_ARGS="-C link-arg=-Wl,--pack-dyn-relocs=android"
  ZIP_COMPRESS_LEVEL=1
else
  SHARED_LIBRARY_SIZE_LINK_ARGS="-C link-arg=-Wl,--pack-dyn-relocs=android -C link-arg=-Wl,--icf=safe"
  ZIP_COMPRESS_LEVEL=9
fi

PUBLIC_NAMES_WITH_THE_NARROWEST_FOLDER_LAST=(
  "$HOME=/builder"
  "$(rustc --print sysroot)=/rust"
  "${CARGO_HOME:-$HOME/.cargo}=/cargo"
  "$SDK=/android-sdk"
  "$NDK=/android-ndk"
  "$ROOT=/prism"
)
RUST_PATH_REMAPS="${PUBLIC_NAMES_WITH_THE_NARROWEST_FOLDER_LAST[*]/#/--remap-path-prefix=}"
C_PATH_REMAPS="${PUBLIC_NAMES_WITH_THE_NARROWEST_FOLDER_LAST[*]/#/-ffile-prefix-map=}"
export "CFLAGS_${TARGET_ENV}=$C_PATH_REMAPS"
export "CXXFLAGS_${TARGET_ENV}=$C_PATH_REMAPS"
export "CARGO_TARGET_${TARGET_UPPER}_RUSTFLAGS=-C link-arg=$COMPILER_RT_BUILTINS $SHARED_LIBRARY_SIZE_LINK_ARGS $RUST_PATH_REMAPS"

echo "Building prism-android $VERSION ($TARGET, $PROFILE)..."
cargo rustc --manifest-path "$ROOT/Cargo.toml" --target "$TARGET" -p prism-android --lib --profile "$PROFILE" --crate-type cdylib
SO="${CARGO_TARGET_DIR:-$ROOT/target}/$TARGET/$PROFILE/libprism_android.so"

STUBS="$NDK/toolchains/llvm/prebuilt/linux-x86_64/sysroot/usr/lib/$TARGET/$MIN_ANDROID_API"
NM="$NDK_BIN/llvm-nm"
MISSING="$(comm -23 \
  <("$NM" -D --undefined-only "$SO" | awk '$1=="U"{print $2}' | sed 's/@.*//' | sort -u) \
  <(for lib in $("$NDK_BIN/llvm-readelf" -d "$SO" | sed -n 's/.*NEEDED.*\[\(.*\)\]/\1/p'); do
      "$NM" -D --defined-only "$STUBS/$lib" | awk '{print $NF}' | sed 's/@.*//'
    done | sort -u))"
[ -z "$MISSING" ] || { echo "libprism_android.so needs symbols no linked system library has; Android refuses to load it:" >&2; echo "$MISSING" >&2; exit 1; }
LITERT_PLATFORM="android_${ABI/arm64-v8a/arm64}"
"$ROOT/scripts/fetch-litert.sh" "$LITERT_PLATFORM"
LITERT_DIR="${CARGO_TARGET_DIR:-$ROOT/target}/litert/$LITERT_PLATFORM"

RUNE_DIR="$(cargo metadata --manifest-path "$ROOT/Cargo.toml" --format-version 1 \
  | python3 -c 'import json,sys; m=json.load(sys.stdin); print(next(p["manifest_path"] for p in m["packages"] if p["name"]=="rune").rsplit("/",1)[0])')"
OUT="${CARGO_TARGET_DIR:-$ROOT/target}/android/$ABI"
CACHE="${CARGO_TARGET_DIR:-$ROOT/target}/android/cache"
rm -rf "$OUT" && mkdir -p "$OUT/dex" "$OUT/apk/lib/$ABI" "$CACHE"
hash_of_these_and_this_script() {
  { echo "$MIN_ANDROID_API"; sha256sum "$@" "$ROOT/scripts/build-apk.sh"; } | sha256sum | cut -c1-16
}
shopt -s globstar
KT_FILES=("$RUNE_DIR"/android/src/main/java/dev/rune/**/*.kt "$ROOT"/crates/prism-android/android/app/prism/editor/**/*.kt)
R8_KEEP="$ROOT/crates/prism-android/android/r8-keep.pro"
DEX_HASH="$(hash_of_these_and_this_script "$ANDROID_JAR" "$KOTLIN_STDLIB" "$KOTLIN_COMPILER" "$R8" "$R8_KEEP" "${KT_FILES[@]}")"
CACHED_DEX="$CACHE/classes-$DEX_HASH.dex"
if [ -f "$CACHED_DEX" ]; then
  echo "Using cached classes.dex ($DEX_HASH)..."
  cp "$CACHED_DEX" "$OUT/dex/classes.dex"
else
  echo "Compiling Rune's Kotlin host and Prism's activity..."
  "$KOTLINC" -cp "$ANDROID_JAR" -jvm-target 11 -d "$OUT/classes.jar" "${KT_FILES[@]}"
  java -cp "$R8" com.android.tools.r8.R8 --release --lib "$ANDROID_JAR" --classpath "$JETBRAINS_ANNOTATIONS" --min-api "$MIN_ANDROID_API" \
    --pg-conf "$R8_KEEP" --output "$OUT/dex" "$OUT/classes.jar" "$KOTLIN_STDLIB"
  cp "$OUT/dex/classes.dex" "$CACHED_DEX"
fi

mapfile -t RES_FILES < <(find "$ROOT/crates/prism-android/res" -type f | sort)
RES_HASH="$(hash_of_these_and_this_script "$ANDROID_JAR" "$BUILD_TOOLS/aapt2" "$MANIFEST" "${RES_FILES[@]}")"
CACHED_BASE_APK="$CACHE/base-$RES_HASH.apk"
if [ -f "$CACHED_BASE_APK" ]; then
  echo "Using cached resource APK ($RES_HASH)..."
  cp "$CACHED_BASE_APK" "$OUT/unaligned.apk"
else
  echo "Packaging resources..."
  "$BUILD_TOOLS/aapt2" compile --dir "$ROOT/crates/prism-android/res" -o "$OUT/res.zip"
  "$BUILD_TOOLS/aapt2" link -I "$ANDROID_JAR" --manifest "$MANIFEST" \
    -R "$OUT/res.zip" --auto-add-overlay -o "$OUT/unaligned.apk"
  cp "$OUT/unaligned.apk" "$CACHED_BASE_APK"
fi
cp "$OUT/dex/classes.dex" "$OUT/apk/classes.dex"
"$NDK_BIN/llvm-strip" --strip-all -o "$OUT/apk/lib/$ABI/libprism_android.so" "$SO"
cp "$LITERT_DIR"/*.so "$OUT/apk/lib/$ABI/"
mapfile -t LIBS < <(cd "$OUT/apk" && ls lib/"$ABI"/*.so)
python3 -I - "$OUT/unaligned.apk" "$OUT/apk" "$ZIP_COMPRESS_LEVEL" "${LIBS[@]}" <<'PY'
import sys, zipfile
apk, base, level, *libs = sys.argv[1:]
with zipfile.ZipFile(apk, "a", zipfile.ZIP_DEFLATED, compresslevel=int(level)) as z:
    for name in ("classes.dex", *libs):
        z.write(f"{base}/{name}", name)
PY
"$BUILD_TOOLS/zipalign" -f -p 4 "$OUT/unaligned.apk" "$OUT/aligned.apk"

if [ ! -f "$KEYSTORE" ]; then
  mkdir -p "$(dirname "$KEYSTORE")"
  keytool -genkeypair -noprompt -keystore "$KEYSTORE" -storepass prism-local -keypass prism-local \
    -alias prism -keyalg RSA -keysize 3072 -validity 10000 -dname "CN=Prism,O=Prism" >/dev/null 2>&1
  echo "Created signing key $KEYSTORE (back it up: updates need the same key)."
fi
mkdir -p "$ROOT/dist"
SIGNED="$OUT/signed.apk"
"$BUILD_TOOLS/apksigner" sign --ks "$KEYSTORE" --ks-pass pass:prism-local --key-pass pass:prism-local \
  --ks-key-alias prism --out "$SIGNED" "$OUT/aligned.apk"
"$BUILD_TOOLS/apksigner" verify "$SIGNED"
python3 -I "$ROOT/scripts/apk-without-its-builder.py" "$SIGNED"
APK="$ROOT/dist/prism-$VERSION-$ABI.apk"
mv "$SIGNED" "$APK"
mv "$SIGNED.idsig" "$APK.idsig"
echo "Built $APK ($(du -h "$APK" | cut -f1))"
