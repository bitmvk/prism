#!/usr/bin/env bash
set -euo pipefail

SLICE="${1:-ios-arm64}"
case "$SLICE" in
  ios-arm64|ios-arm64-simulator) ;;
  *) echo "usage: scripts/fetch-litert-ios.sh [ios-arm64|ios-arm64-simulator]" >&2; exit 2 ;;
esac

ROOT="$(cd "$(dirname "$0")/.." && pwd)"
OUT="${CARGO_TARGET_DIR:-$ROOT/target}/litert/$SLICE"
VERSION=2.4.1
BASE="https://github.com/google-ai-edge/LiteRT/releases/download/v$VERSION"

PINNED_FRAMEWORKS="
CLiteRT e75ec6718f308ee131186f00bcf40d88e9d95d8926f9d9f52fa6edc9d9f43c68
LiteRtMetalAccelerator eb984375967dac4be077b5d0c008342d8ac987875af71a90d75829738b163ea9
"

mkdir -p "$OUT"
echo "$PINNED_FRAMEWORKS" | while read -r framework sha; do
  [ -n "$framework" ] || continue
  zip="$OUT/$framework-$VERSION.xcframework.zip"
  if ! { [ -f "$zip" ] && echo "$sha  $zip" | shasum -a 256 -c - >/dev/null 2>&1; }; then
    echo "Downloading LiteRT $VERSION $framework..."
    curl -sSfL -o "$zip.part" "$BASE/$framework.xcframework.zip"
    echo "$sha  $zip.part" | shasum -a 256 -c - >/dev/null || { echo "checksum mismatch: $framework" >&2; exit 1; }
    mv "$zip.part" "$zip"
  fi
  rm -rf "${OUT:?}/$framework.framework"
  unpacked="$(mktemp -d)"
  unzip -q "$zip" "$framework.xcframework/$SLICE/*" -d "$unpacked"
  mv "$unpacked/$framework.xcframework/$SLICE/$framework.framework" "$OUT/"
  rm -rf "$unpacked"
done
