#!/usr/bin/env bash
set -euo pipefail

ROOT="$(cd "$(dirname "$0")/.." && pwd)"
APP="${CARGO_TARGET_DIR:-$ROOT/target}/ipa/iphonesimulator/Payload/Prism.app"
OUT="$ROOT/dist/simulator"
BUNDLE=app.prism.editor
SECONDS_THE_APP_MUST_STAY_UP=45
mkdir -p "$OUT"

IPAD="$(xcrun simctl list devices available | awk '/iPad Pro 11-inch|iPad Pro \(11/ {match($0, /[0-9A-F-]{36}/); print substr($0, RSTART, RLENGTH); exit}')"
[ -n "$IPAD" ] || { echo "no iPad simulator here" >&2; xcrun simctl list devices available >&2; exit 1; }
xcrun simctl bootstatus "$IPAD" -b
xcrun simctl install "$IPAD" "$APP"
xcrun simctl privacy "$IPAD" grant photos "$BUNDLE"
xcrun simctl addmedia "$IPAD" "$ROOT/crates/prism-android/res-src/play-store-512.png"
PID="$(xcrun simctl launch --stdout="$OUT/stdout.log" --stderr="$OUT/stderr.log" "$IPAD" "$BUNDLE" | awk '{print $NF}')"
STILL_UP=yes
for _ in $(seq "$SECONDS_THE_APP_MUST_STAY_UP"); do
  kill -0 "$PID" 2>/dev/null || { STILL_UP=no; break; }
  sleep 1
done
xcrun simctl io "$IPAD" screenshot "$OUT/library.png"
cat "$OUT/stdout.log" "$OUT/stderr.log"
cp "$HOME/Library/Logs/DiagnosticReports"/prism-ipad* "$OUT/" 2>/dev/null || true
[ "$STILL_UP" = yes ] || { echo "Prism didn't stay up" >&2; exit 1; }
