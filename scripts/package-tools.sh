#!/usr/bin/env bash
set -euo pipefail
python3 -I -c 'import tomllib' 2>/dev/null || { echo "$(basename "$0") needs python3 3.11 or newer (it reads Cargo.toml with tomllib)" >&2; exit 1; }

usage() {
  cat <<'USAGE'
usage: scripts/package-tools.sh [--upload]
  --upload   uploads the zips and tools.json to the release `v<version>`, the version
             Cargo.toml names; without it the zips and tools.json are only written
Writes one zip per built-in tool, packed from the catalogue the prism-tools build scans out of
crates/prism-tools/tools, and a tools.json index to dist/tools/<version>/. A tool keeps the rev
and release of the previous index while its zip is unchanged; a changed zip takes the next rev
and this release. Needs cargo, python3, and gh (signed in) for the previous release's index and
the upload.
USAGE
}

ROOT="$(cd "$(dirname "$0")/.." && pwd)"
UPLOAD=0
while [ "$#" -gt 0 ]; do
  case "$1" in
    --upload) UPLOAD=1 ;;
    *) echo "unknown argument: $1" >&2; usage >&2; exit 2 ;;
  esac
  shift
done
VERSION="$(python3 -I -c 'import sys, tomllib; print(tomllib.load(open(sys.argv[1], "rb"))["workspace"]["package"]["version"])' "$ROOT/Cargo.toml")"

TAG="v$VERSION"
OUT="$ROOT/dist/tools/$VERSION"
PACKAGE_VERSION="$(sed -n 's/^pub const PACKAGE_VERSION: u32 = \([0-9]*\);/\1/p' "$ROOT/crates/prism-tools/src/sources.rs")"
[ -n "$PACKAGE_VERSION" ] || { echo "PACKAGE_VERSION not found" >&2; exit 1; }

rm -rf "$OUT"
mkdir -p "$OUT"
WORK="$(mktemp -d)"
trap 'rm -rf "$WORK"' EXIT

PREV_INDEX=""
if command -v gh >/dev/null; then
  for tag in $(gh release list --limit 30 --json tagName --jq '.[].tagName' 2>/dev/null || true); do
    [ "$tag" = "$TAG" ] && continue
    if gh release download "$tag" --pattern tools.json --dir "$WORK/prev" >/dev/null 2>&1; then
      PREV_INDEX="$WORK/prev/tools.json"
      echo "previous index: $tag"
      break
    fi
  done
fi
[ -n "$PREV_INDEX" ] || echo "no previous tools.json: every rev starts at 1"

cargo run --quiet --release --manifest-path "$ROOT/Cargo.toml" -p prism-tools --example package_builtins -- "$OUT" > "$WORK/packed.jsonl"

python3 -I - "$WORK/packed.jsonl" "$OUT" "$VERSION" "$TAG" "$PACKAGE_VERSION" "${PREV_INDEX:-}" <<'PY'
import json, os, sys, urllib.parse

packed_path, out, version, tag, package_version, prev_path = sys.argv[1:7]
EARLIEST_RELEASE = "0.0.0"
prev = {}
if prev_path:
    with open(prev_path) as f:
        prev = {t["id"]: t for t in json.load(f).get("tools", [])}

entries = []
with open(packed_path) as f:
    for line in f:
        tool = json.loads(line)
        tid = tool["id"]
        if not tid.startswith("builtin."):
            sys.exit(f"`{tid}` is not a built-in id")
        old = prev.get(tid)
        unchanged = old is not None and old["sha256"] == tool["sha256"]
        rev = old["rev"] if unchanged else (old["rev"] + 1 if old else 1)
        released = old.get("released", EARLIEST_RELEASE) if unchanged else version
        requires = {"package": int(package_version), "luau": tool["luau"]}
        app = (old or {}).get("requires", {}).get("app")
        if app:
            requires["app"] = app
        entry = {
            "id": tid,
            "rev": rev,
            "released": released,
            "name": tool["name"],
            "category": tool["category"],
            "zip": "https://github.com/bitmvk/prism/releases/download/"
                   f"{urllib.parse.quote(tag, safe='')}/{tid}.zip",
            "sha256": tool["sha256"],
            "bytes": tool["bytes"],
            "requires": requires,
        }
        if entry["category"] is None:
            del entry["category"]
        entries.append(entry)
        print(f"{tid}: rev {rev}{'' if unchanged or old is None else ' (changed)'}, released {released}, {tool['bytes']} bytes")

index = {"format": 1, "name": "Prism built-ins", "namespace": "builtin", "tools": entries}
with open(os.path.join(out, "tools.json"), "w") as f:
    json.dump(index, f, indent=2)
    f.write("\n")
PY

echo "packaged $(ls "$OUT"/*.zip | wc -l) tools in $OUT"
if [ "$UPLOAD" = 1 ]; then
  gh release upload "$TAG" "$OUT"/*.zip "$OUT/tools.json" --clobber
  echo "uploaded to $TAG"
else
  echo "dry run: nothing uploaded (pass --upload to upload to $TAG)"
fi
