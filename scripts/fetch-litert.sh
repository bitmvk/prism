#!/usr/bin/env bash
# Downloads LiteRT's prebuilt runtime (Google's official binaries) for AI masks, checked
# against pinned sha256s, into target/litert/<platform>/. prism-ml loads them at run time:
# build-apk.sh packs the Android ones into the APK; prism-ml's tests use linux_x86_64's.
#
# Usage: scripts/fetch-litert.sh [android_arm64|android_x86_64|linux_x86_64]...  (default: all)
#
# Per platform: the runtime (libLiteRt.so), the GPU accelerator (OpenCL / OpenGL) on Android,
# and on arm64 the NPU vendors' dispatch libraries and on-device compiler plugins (MediaTek
# NeuroPilot, Google Tensor), which drive the NPU through the device's own vendor libraries.
set -euo pipefail

ROOT="$(cd "$(dirname "$0")/.." && pwd)"
OUT_ROOT="${CARGO_TARGET_DIR:-$ROOT/target}/litert"
BASE=https://storage.googleapis.com/litert/binaries

# platform  version  file  sha256
FILES="
android_arm64 2.4.1 libLiteRt.so b584dd9f6541ba0fea6141b8ada096ed3a9d7da8373c40bc6a1288bc852e33d5
android_arm64 2.4.1 libLiteRtClGlAccelerator.so 4247f093398c4bc2e1fc0a814145d2ca6831fe80a34e83b347c4fbe070e98c78
android_arm64 2.4.1 libLiteRtDispatch_MediaTek.so 3ee451bf2b24867f15b8b370acd9554659efc1a5811e6bc671985385ff9455d1
android_arm64 2.4.1 libLiteRtCompilerPlugin_MediaTek.so e9e3669ae53c45273750eb2b72aa2e6cad185fbe56e3203d081a254bedb605d6
android_arm64 2.4.1 libLiteRtDispatch_GoogleTensor.so 4ccdd4b3ea3442696350e2ab43d9a803cd4fe92ba397886b6145c6b3a914b1bd
android_arm64 2.4.1 libLiteRtCompilerPlugin_google_tensor.so a1749835caf8c05b914a1faadd5bd0ebc72aad8020fe627d11e2f244be39a0c8
android_x86_64 2.4.1 libLiteRt.so bb3e43bb958d178a3e4790037ab87f95efe1b3ae1fae8bee5871026030900c66
android_x86_64 2.4.1 libLiteRtClGlAccelerator.so 47024fefa846ee8c16568c900f2e99f16edc9b2b7ed2a03c476108dced18951b
linux_x86_64 2.4.1 libLiteRt.so 4c7e2a4d63b9c83d43bd89eeea5826cec38947763031881658a442a96fdc5e15
"

WANT=("$@")
[ ${#WANT[@]} -gt 0 ] || WANT=(android_arm64 android_x86_64 linux_x86_64)

echo "$FILES" | while read -r platform version file sha; do
  [ -n "$platform" ] || continue
  [[ " ${WANT[*]} " == *" $platform "* ]] || continue
  dest="$OUT_ROOT/$platform/$file"
  if [ -f "$dest" ] && echo "$sha  $dest" | sha256sum -c --status; then
    continue
  fi
  echo "Downloading LiteRT $version $platform/$file..."
  mkdir -p "$(dirname "$dest")"
  curl -sSfL -o "$dest.part" "$BASE/$version/$platform/$file"
  echo "$sha  $dest.part" | sha256sum -c --status || { echo "checksum mismatch: $platform/$file" >&2; exit 1; }
  mv "$dest.part" "$dest"
done
