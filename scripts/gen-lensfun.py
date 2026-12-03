#!/usr/bin/env python3
"""Regenerates crates/prism-tools/data/lensfun/vignetting.lf.z from a lensfun checkout.

Keeps only what the vignette correction tool reads: cameras (maker, model, mount, crop
factor) and lenses that have `pa` vignetting calibrations (maker, model, mounts, crop
factor, every vignetting entry). The output is one zlib stream holding:

    PRISMLF1\n
    C\t<maker>\t<model>\t<mount>\t<crop>\t<fixed>\n            one line per camera; fixed is 1
                                                             for a fixed-lens camera
    L\t<maker>\t<model>\t<mount|mount...>\t<crop>\t<min focal>\t<max focal>\t<count>\n
                                                             one line per lens calibration set;
                                                             the focal range is lensfun's
                                                             MinFocal/MaxFocal (see focal_range)
    \0
    six columns of `sum(count)` integers, in lens order: focal, aperture and distance
    (x1000, exact), k1, k2, k3 (x10000, rounded); each column stores zigzag LEB128 varints
    of the difference to the previous value.

Usage (the lensfun data is CC-BY-SA 3.0; keep data/lensfun/README.md in sync):

    git clone --depth 1 https://github.com/lensfun/lensfun.git /tmp/lensfun
    python3 -I scripts/gen-lensfun.py /tmp/lensfun
"""

import pathlib
import re
import subprocess
import sys
import xml.etree.ElementTree as ET
import zlib

OUT = pathlib.Path(__file__).resolve().parent.parent / "crates/prism-tools/data/lensfun"


def text(el, tag):
    """The element's untranslated child `tag` (no `lang` attribute), stripped."""
    for c in el.findall(tag):
        if "lang" not in c.attrib and c.text:
            return " ".join(c.text.split())
    return None


def clean(s):
    return s.replace("\t", " ").replace("\n", " ")


# lfLens::GuessParameters (libs/lensfun/lens.cpp): focal ranges in lens names, as
# (regex, min focal group, max focal group, min aperture group).
NAME_PATTERNS = [
    (re.compile(r"[^:]*?([0-9]+[0-9.]*)[-]?([0-9]+[0-9.]*)?(mm)\s+(f/|f|1/|1:)?([0-9.]+)(-[0-9.]+)?.*"), 1, 2, 5),
    (re.compile(r".*?1:([0-9.]+)[-]?([0-9.]+)?\s+([0-9.]+)[-]?([0-9.]+)?(mm)?.*"), 3, 4, 1),
    (re.compile(r".*?([0-9.]+)[-]?([0-9.]+)?[\s]*/[\s]*([0-9.]+)[-]?([0-9.]+)?.*"), 3, 4, 1),
]
NOT_A_LENS = ("adapter", "reducer", "booster", "extender", "converter", "magnifier")
EXTENDER = re.compile(r".*?[0-9](\.[0.9]+)?x.*")
CALIBRATED = ("distortion", "tca", "vignetting", "crop", "field_of_view")


def atof(s):
    """C `atof`: the longest leading number, 0 when there is none."""
    m = re.match(r"[0-9]*\.?[0-9]*", s)
    try:
        return float(m.group(0))
    except ValueError:
        return 0.0


def focal_range(lens, model):
    """lensfun's MinFocal / MaxFocal: the <focal> element, else the lens name and every
    calibration's focal lengths, as lfLens::GuessParameters does."""
    min_f = max_f = min_a = 0.0
    focal = lens.find("focal")
    if focal is not None:
        a = focal.attrib
        if "value" in a:
            min_f = max_f = atof(a["value"])
        min_f = atof(a.get("min", "")) or min_f
        max_f = atof(a.get("max", "")) or max_f
    aperture = lens.find("aperture")
    if aperture is not None:
        min_a = atof(aperture.attrib.get("min", aperture.attrib.get("value", "")))
    lo, hi = float("inf"), float("-inf")
    if (not min_a or not min_f) and not any(w in model for w in NOT_A_LENS) \
            and not EXTENDER.fullmatch(model):
        for pattern, i_min, i_max, _ in NAME_PATTERNS:
            m = pattern.fullmatch(model)
            if m:
                if m.group(i_min) is not None:
                    lo = atof(m.group(i_min))
                if m.group(i_max) is not None:
                    hi = atof(m.group(i_max))
                break
    if not min_a or not min_f:
        for cal in lens.findall("calibration"):
            for tag in CALIBRATED:
                for c in cal.findall(tag):
                    if "focal" in c.attrib:
                        f = float(c.attrib["focal"])
                        lo, hi = min(lo, f), max(hi, f)
    if lo != float("inf") and not min_f:
        min_f = lo
    if hi != float("-inf") and not max_f:
        max_f = hi
    if not max_f:
        max_f = min_f
    return min_f, max_f


def exact(s):
    """A focal length, aperture or distance x1000; these have at most three decimals."""
    v = round(float(s) * 1000)
    if abs(v - float(s) * 1000) > 1e-6:
        sys.exit(f"{s} has more than three decimals")
    return v


def zigzag(n):
    return (n << 1) ^ (n >> 63)


def varint(n):
    out = bytearray()
    while True:
        b, n = n & 0x7F, n >> 7
        if n:
            out.append(b | 0x80)
        else:
            out.append(b)
            return out


def main():
    if len(sys.argv) != 2:
        sys.exit(__doc__)
    root = pathlib.Path(sys.argv[1])
    db = root / "data/db"
    cameras, lenses, entries = [], [], []
    trees = [ET.parse(path).getroot() for path in sorted(db.glob("*.xml"))]
    # Interchangeable mounts are declared with <mount>; a fixed lens has a camera-specific one.
    declared = {text(m, "name") for tree in trees for m in tree.iter("mount")}
    for tree in trees:
        for cam in tree.iter("camera"):
            maker, model, mount = text(cam, "maker"), text(cam, "model"), text(cam, "mount")
            crop = text(cam, "cropfactor")
            if maker and model and mount and crop:
                fixed = int(mount not in declared)
                cameras.append(
                    f"C\t{clean(maker)}\t{clean(model)}\t{clean(mount)}\t{crop}\t{fixed}"
                )
    for tree in trees:
        for lens in tree.iter("lens"):
            maker, model = text(lens, "maker"), text(lens, "model")
            mounts = [" ".join(m.text.split()) for m in lens.findall("mount") if m.text]
            crop = text(lens, "cropfactor")
            if not (maker and model and mounts and crop):
                continue
            for cal in lens.findall("calibration"):
                rows = [
                    v.attrib
                    for v in cal.findall("vignetting")
                    if v.attrib.get("model") == "pa"
                ]
                if not rows:
                    continue
                set_crop = cal.attrib.get("cropfactor", crop)
                min_f, max_f = focal_range(lens, model)
                lenses.append(
                    f"L\t{clean(maker)}\t{clean(model)}\t{'|'.join(map(clean, mounts))}"
                    f"\t{set_crop}\t{min_f:g}\t{max_f:g}\t{len(rows)}"
                )
                for a in rows:
                    entries.append([exact(a["focal"]), exact(a["aperture"]), exact(a["distance"])]
                                   + [round(float(a.get(k, "0")) * 10000) for k in ("k1", "k2", "k3")])
    head = "\n".join(["PRISMLF1"] + cameras + lenses) + "\n"
    body = bytearray(head.encode("utf-8") + b"\0")
    for col in range(6):
        prev = 0
        for e in entries:
            body += varint(zigzag(e[col] - prev))
            prev = e[col]
    OUT.mkdir(parents=True, exist_ok=True)
    (OUT / "vignetting.lf.z").write_bytes(zlib.compress(bytes(body), 9))
    try:
        rev = subprocess.run(
            ["git", "-C", str(root), "log", "-1", "--format=%H %cs"],
            capture_output=True,
            text=True,
            check=True,
        ).stdout.strip()
    except (OSError, subprocess.CalledProcessError):
        rev = "unknown"
    (OUT / "SOURCE").write_text(f"lensfun/lensfun {rev}\n")
    print(
        f"{len(cameras)} cameras, {len(lenses)} lens sets, {len(entries)} vignetting entries; "
        f"{len(body)} bytes, {(OUT / 'vignetting.lf.z').stat().st_size} bytes compressed"
    )


if __name__ == "__main__":
    main()
