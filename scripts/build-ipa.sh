#!/usr/bin/env bash
set -euo pipefail

[ "$(uname -s)" = Darwin ] || { echo "$(basename "$0") needs macOS with Xcode: Apple's iOS SDK and actool come with it" >&2; exit 1; }

ROOT="$(cd "$(dirname "$0")/.." && pwd)"
case "${1:-}" in
  "") TARGET=aarch64-apple-ios; SLICE=ios-arm64; PLATFORM=iphoneos ;;
  --simulator) TARGET=aarch64-apple-ios-sim; SLICE=ios-arm64-simulator; PLATFORM=iphonesimulator ;;
  *) echo "usage: scripts/build-ipa.sh [--simulator]" >&2; exit 2 ;;
esac
PROFILE=release
TARGET_DIR="${CARGO_TARGET_DIR:-$ROOT/target}"
PLIST="$ROOT/crates/prism-ipad/Info.plist"
ICONS="$ROOT/crates/prism-android/res-src/ios"

VERSION="$(awk -F'"' '/^version = / {print $2; exit}' "$ROOT/Cargo.toml")"
IPHONEOS_DEPLOYMENT_TARGET="$(awk -F'"' '/^deployment_target = / {print $2; exit}' "$ROOT/Cargo.toml")"
export IPHONEOS_DEPLOYMENT_TARGET

"$ROOT/scripts/fetch-litert-ios.sh" "$SLICE"
cargo build --locked --manifest-path "$ROOT/Cargo.toml" -p prism-ipad --profile "$PROFILE" --target "$TARGET"

STAGE="$TARGET_DIR/ipa/$PLATFORM"
APP="$STAGE/Payload/Prism.app"
rm -rf "$STAGE"
mkdir -p "$APP/Frameworks"
cp "$TARGET_DIR/$TARGET/$PROFILE/prism-ipad" "$APP/prism-ipad"
cp "$PLIST" "$APP/Info.plist"
for framework in CLiteRT LiteRtMetalAccelerator; do
  cp -R "$TARGET_DIR/litert/$SLICE/$framework.framework" "$APP/Frameworks/"
done

ICON_SET="$STAGE/Assets.xcassets/AppIcon.appiconset"
mkdir -p "$ICON_SET"
cp "$ICONS/icon-default.png" "$ICONS/icon-dark.png" "$ICONS/icon-tinted.png" "$ICON_SET/"
cat > "$ICON_SET/Contents.json" <<'JSON'
{
  "images": [
    {"filename": "icon-default.png", "idiom": "universal", "platform": "ios", "size": "1024x1024"},
    {"filename": "icon-dark.png", "idiom": "universal", "platform": "ios", "size": "1024x1024",
     "appearances": [{"appearance": "luminosity", "value": "dark"}]},
    {"filename": "icon-tinted.png", "idiom": "universal", "platform": "ios", "size": "1024x1024",
     "appearances": [{"appearance": "luminosity", "value": "tinted"}]}
  ],
  "info": {"author": "xcode", "version": 1}
}
JSON
xcrun actool "$STAGE/Assets.xcassets" --compile "$APP" --platform "$PLATFORM" \
  --target-device ipad --minimum-deployment-target "$IPHONEOS_DEPLOYMENT_TARGET" \
  --app-icon AppIcon --output-partial-info-plist "$STAGE/icon.plist"
/usr/libexec/PlistBuddy -c "Merge $STAGE/icon.plist" "$APP/Info.plist"
plutil -lint "$APP/Info.plist"

for framework in "$APP"/Frameworks/*.framework; do
  codesign --force --sign - --timestamp=none "$framework"
done
codesign --force --sign - --timestamp=none "$APP"
codesign --verify --deep --strict "$APP"

if [ "$PLATFORM" = iphonesimulator ]; then
  plutil -replace CFBundleSupportedPlatforms -json '["iPhoneSimulator"]' "$APP/Info.plist"
  codesign --force --sign - --timestamp=none "$APP"
  echo "Built $APP"
  exit 0
fi

mkdir -p "$ROOT/dist"
IPA="$ROOT/dist/prism-$VERSION-ipad.ipa"
rm -f "$IPA"
(cd "$STAGE" && zip -qry "$IPA" Payload)
echo "Built $IPA"
