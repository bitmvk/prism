#!/usr/bin/env bash
# Packages the built-in tools as the default tool source (docs/plans/tool-sources-luau.md,
# section 8): one zip per tool and a tools.json index, in dist/tools/<version>/.
#
# Usage: scripts/package-tools.sh <version> [--upload]
#   <version>  the release, as in Cargo.toml and the tag without its `v` (0.10.150+grain)
#   --upload   uploads the zips and tools.json to the release `v<version>` (gh release
#              upload). Without it the script only builds them (a dry run).
#
# Run it without --upload before building the APK: it also writes
# crates/prism-tools/tools/revs.json, the revs the app compiles in for its built-ins
# (prism_tools::installed::builtin_rev), so the app doesn't offer its own tools as updates.
# Commit that file with the release. Run it again with --upload once the release exists.
#
# - Each zip holds a tool folder of crates/prism-tools/tools/ and the shared/ WGSL files its
#   shaders #include (includes resolve from the package root), so each zip stands alone.
#   Zips are stored uncompressed with fixed timestamps: the same files always make the same
#   bytes, so a zip's sha256 changes exactly when its content does.
# - rev: the previous release's rev (from its tools.json, `gh release download`), plus one
#   when the zip's sha256 changed; 1 for a tool new to the index.
# - requires.app: set to <version> for the tools listed in scripts/package-tools-hooks.txt
#   (built-ins whose Rust hooks changed in this release), and carried over from the previous
#   release otherwise, so an older app never pairs a newer package with its older hooks.
# - requires.package: the app's PACKAGE_VERSION (crates/prism-core/src/package.rs).
# - requires.luau: the Luau hook API of the tool's tool.luau, from `[luau] api` in its
#   tool.toml; null without one.
#
# Needs: python3, and gh (signed in) for the previous release and the upload.
set -euo pipefail

ROOT="$(cd "$(dirname "$0")/.." && pwd)"
VERSION=""
UPLOAD=0
while [ "$#" -gt 0 ]; do
  case "$1" in
    --upload) UPLOAD=1 ;;
    -*) echo "unknown argument: $1" >&2; exit 2 ;;
    *) [ -z "$VERSION" ] || { echo "one version only" >&2; exit 2; }; VERSION="$1" ;;
  esac
  shift
done
[ -n "$VERSION" ] || { echo "usage: scripts/package-tools.sh <version> [--upload]" >&2; exit 2; }

TAG="v$VERSION"
TOOLS="$ROOT/crates/prism-tools/tools"
OUT="$ROOT/dist/tools/$VERSION"
HOOKS="$ROOT/scripts/package-tools-hooks.txt"
PACKAGE_VERSION="$(sed -n 's/^pub const PACKAGE_VERSION: u32 = \([0-9]*\);/\1/p' "$ROOT/crates/prism-core/src/package.rs")"
[ -n "$PACKAGE_VERSION" ] || { echo "PACKAGE_VERSION not found" >&2; exit 1; }

rm -rf "$OUT"
mkdir -p "$OUT"
WORK="$(mktemp -d)"
trap 'rm -rf "$WORK"' EXIT

# The newest other release with a tools.json: its revs and requires.app carry over.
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

python3 -I - "$TOOLS" "$OUT" "$VERSION" "$TAG" "$PACKAGE_VERSION" "${PREV_INDEX:-}" "$HOOKS" <<'PY'
import hashlib, json, os, re, sys, tomllib, urllib.parse, zipfile

tools, out, version, tag, package_version, prev_path, hooks_path = sys.argv[1:8]
prev = {}
if prev_path:
    with open(prev_path) as f:
        prev = {t["id"]: t for t in json.load(f).get("tools", [])}
hooks = set()
if os.path.exists(hooks_path):
    with open(hooks_path) as f:
        hooks = {l.strip() for l in f if l.strip() and not l.startswith("#")}

INCLUDE = re.compile(r'^\s*#include\s+"([^"]+)"')

def norm(path):
    parts = [p for p in path.split("/") if p not in ("", ".")]
    if ".." in parts or not parts:
        sys.exit(f"bad include `{path}`")
    return "/".join(parts)

def manifest(text, key):
    m = re.search(rf'^{key}\s*=\s*"([^"]*)"', text, re.M)
    return m.group(1) if m else None

def package(folder):
    """The package's files: the folder's, plus the shared files its WGSL includes."""
    files = {}
    for dirpath, _, names in os.walk(folder):
        for n in names:
            path = os.path.join(dirpath, n)
            with open(path, "rb") as f:
                files[os.path.relpath(path, folder).replace(os.sep, "/")] = f.read()
    queue = [n for n in files if n.endswith(".wgsl")]
    while queue:
        for line in files[queue.pop()].decode().splitlines():
            m = INCLUDE.match(line)
            if not m:
                continue
            inc = norm(m.group(1))
            # `core/…` are the app's own WGSL modules (prism-core), never package files.
            if inc in files or inc.startswith("core/"):
                continue
            src = os.path.join(tools, inc)
            if not os.path.isfile(src):
                sys.exit(f"{folder}: #include `{inc}` not found")
            with open(src, "rb") as f:
                files[inc] = f.read()
            queue.append(inc)
    return files

def zip_bytes(files, path):
    """A stored zip of `files`, sorted, with fixed timestamps: the same files, the same bytes."""
    with zipfile.ZipFile(path, "w", zipfile.ZIP_STORED) as z:
        for name in sorted(files):
            info = zipfile.ZipInfo(name, date_time=(1980, 1, 1, 0, 0, 0))
            info.external_attr = 0o644 << 16
            z.writestr(info, files[name])
    with open(path, "rb") as f:
        return f.read()

entries, revs = [], {}
folders = sorted(
    d for d, _, names in os.walk(tools)
    if "tool.toml" in names and os.path.relpath(d, tools).split(os.sep)[0] != "shared"
)
for folder in folders:
    files = package(folder)
    toml = files["tool.toml"].decode()
    tid = manifest(toml, "id")
    if not tid or not tid.startswith("builtin."):
        sys.exit(f"{folder}: id `{tid}` is not a built-in id")
    luau = tomllib.loads(toml).get("luau", {}).get("api")
    if (luau is None) != ("tool.luau" not in files):
        sys.exit(f"{folder}: tool.luau and `[luau] api` in tool.toml go together")
    data = zip_bytes(files, os.path.join(out, f"{tid}.zip"))
    sha = hashlib.sha256(data).hexdigest()
    old = prev.get(tid)
    rev = 1 if old is None else old["rev"] + (old["sha256"] != sha)
    app = (old or {}).get("requires", {}).get("app")
    if tid in hooks:
        app = version
    requires = {"package": int(package_version), "luau": luau}
    if app:
        requires["app"] = app
    entry = {
        "id": tid,
        "rev": rev,
        "name": manifest(toml, "name"),
        "category": manifest(toml, "category"),
        "zip": "https://github.com/bitmvk/prism/releases/download/"
               f"{urllib.parse.quote(tag, safe='')}/{tid}.zip",
        "sha256": sha,
        "bytes": len(data),
        "requires": requires,
    }
    if entry["category"] is None:
        del entry["category"]
    entries.append(entry)
    revs[tid] = rev
    print(f"{tid}: rev {rev}{' (changed)' if old and old['sha256'] != sha else ''}, {len(data)} bytes")

unknown = hooks - set(revs)
if unknown:
    sys.exit(f"package-tools-hooks.txt names unknown tools: {', '.join(sorted(unknown))}")
index = {"format": 1, "name": "Prism built-ins", "namespace": "builtin", "tools": entries}
with open(os.path.join(out, "tools.json"), "w") as f:
    json.dump(index, f, indent=2)
    f.write("\n")
with open(os.path.join(tools, "revs.json"), "w") as f:
    json.dump(dict(sorted(revs.items())), f, indent=2)
    f.write("\n")
PY

echo "packaged $(ls "$OUT"/*.zip | wc -l) tools in $OUT"
if [ "$UPLOAD" = 1 ]; then
  gh release upload "$TAG" "$OUT"/*.zip "$OUT/tools.json" --clobber
  echo "uploaded to $TAG"
else
  echo "dry run: nothing uploaded (pass --upload to upload to $TAG)"
fi
