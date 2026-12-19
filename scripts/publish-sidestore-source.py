#!/usr/bin/env -S python3 -I
import argparse
import hashlib
import json
import os
import plistlib
import re
import subprocess
import tempfile
import zipfile
from pathlib import Path

ROOT = Path(__file__).resolve().parent.parent
REPOSITORY = "bitmvk/prism"
SOURCE_BRANCH = "sidestore"
SOURCE_FILE = "source.json"
ICON_FILE = "icon.png"
ICON = ROOT / "crates/prism-android/res-src/ios/icon-default.png"
HOSTED = f"https://raw.githubusercontent.com/{REPOSITORY}/{SOURCE_BRANCH}"
IPA_SUFFIX = "-ipad.ipa"
BUNDLE_PLIST = re.compile(r"Payload/[^/]+\.app/Info\.plist")
PRIVACY_KEY = re.compile(r"NS\w+UsageDescription")
BOT = {
    "GIT_AUTHOR_NAME": "github-actions[bot]",
    "GIT_AUTHOR_EMAIL": "41898282+github-actions[bot]@users.noreply.github.com",
}
BOT |= {key.replace("AUTHOR", "COMMITTER"): value for key, value in BOT.items()}


def run(*command, stdin=None, env=None):
    return subprocess.run(
        command, cwd=ROOT, input=stdin, env=os.environ | (env or {}), check=True, stdout=subprocess.PIPE
    ).stdout


def git(*arguments, **options):
    return run("git", *arguments, **options).decode().strip()


def ipa_asset(release):
    return next((asset for asset in release["assets"] if asset["name"].endswith(IPA_SUFFIX)), None)


def newest_ipad_release():
    pages = json.loads(run("gh", "api", "--paginate", "--slurp", f"repos/{REPOSITORY}/releases?per_page=100"))
    releases = [release for page in pages for release in page if not release["draft"] and ipa_asset(release)]
    return max(releases, key=lambda release: release["published_at"])


def read_ipa(asset):
    with tempfile.TemporaryDirectory() as directory:
        ipa = Path(directory) / "prism.ipa"
        run("curl", "-fsSL", "--retry", "3", "-o", str(ipa), asset["browser_download_url"])
        with zipfile.ZipFile(ipa) as bundle:
            [plist] = [name for name in bundle.namelist() if BUNDLE_PLIST.fullmatch(name)]
            info = plistlib.loads(bundle.read(plist))
        contents = ipa.read_bytes()
    return info, len(contents), hashlib.sha256(contents).hexdigest()


def source_for(release):
    asset = ipa_asset(release)
    info, size, sha256 = read_ipa(asset)
    return {
        "name": "Prism",
        "subtitle": "Photo editor for iPad",
        "iconURL": f"{HOSTED}/{ICON_FILE}",
        "website": f"https://github.com/{REPOSITORY}",
        "apps": [
            {
                "name": info["CFBundleDisplayName"],
                "bundleIdentifier": info["CFBundleIdentifier"],
                "developerName": REPOSITORY.split("/")[0],
                "subtitle": "Photo editor for iPad",
                "localizedDescription": "A photo editor with layers, masks and raw support.",
                "iconURL": f"{HOSTED}/{ICON_FILE}",
                "category": "photo-video",
                "appPermissions": {
                    "entitlements": [],
                    "privacy": {key: text for key, text in info.items() if PRIVACY_KEY.fullmatch(key)},
                },
                "versions": [
                    {
                        "version": info["CFBundleShortVersionString"],
                        "date": release["published_at"],
                        "localizedDescription": (release["body"] or "").replace("**", "").strip(),
                        "downloadURL": asset["browser_download_url"],
                        "size": size,
                        "sha256": sha256,
                        "minOSVersion": info["MinimumOSVersion"],
                    }
                ],
            }
        ],
        "news": [],
    }


def offered_version(source):
    return source["apps"][0]["versions"][0]


def numeric(version):
    return tuple(int(part) for part in version.split("."))


def refuse_an_update_sidestore_would_not_offer(published, source):
    before, after = offered_version(published), offered_version(source)
    if before["sha256"] != after["sha256"] and numeric(after["version"]) <= numeric(before["version"]):
        raise SystemExit(
            f"SideStore already has {before['version']} and would not offer {after['version']}: "
            "raise the numeric version in Cargo.toml and Info.plist, then release again"
        )


def publish(source):
    branch = f"refs/heads/{SOURCE_BRANCH}"
    parents = []
    if git("ls-remote", "origin", branch):
        git("fetch", "--quiet", "--depth=1", "origin", branch)
        parent = git("rev-parse", "FETCH_HEAD")
        refuse_an_update_sidestore_would_not_offer(json.loads(git("show", f"{parent}:{SOURCE_FILE}")), source)
        parents = ["-p", parent]
    text = json.dumps(source, indent=2, ensure_ascii=False) + "\n"
    source_blob = git("hash-object", "-w", "--stdin", stdin=text.encode())
    icon_blob = git("hash-object", "-w", str(ICON))
    entries = f"100644 blob {icon_blob}\t{ICON_FILE}\n100644 blob {source_blob}\t{SOURCE_FILE}\n"
    tree = git("mktree", stdin=entries.encode())
    if parents and tree == git("rev-parse", f"{parents[1]}^{{tree}}"):
        print("The SideStore source is already up to date")
        return
    message = f"Offer Prism {offered_version(source)['version']} in SideStore"
    commit = git("commit-tree", tree, *parents, "-m", message, env=BOT)
    git("push", "--quiet", "origin", f"{commit}:{branch}")
    print(f"{message}: {HOSTED}/{SOURCE_FILE}")


parser = argparse.ArgumentParser()
parser.add_argument("--print", action="store_true", dest="only_print")
arguments = parser.parse_args()
source = source_for(newest_ipad_release())
if arguments.only_print:
    print(json.dumps(source, indent=2, ensure_ascii=False))
else:
    publish(source)
