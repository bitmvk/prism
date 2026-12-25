#!/usr/bin/env python3
import argparse
import pathlib
import re
import subprocess
import sys
import xml.etree.ElementTree as ET
import zlib

OUT = pathlib.Path(__file__).resolve().parent.parent / "crates/prism-tools/data/lensfun"
EXTRACT_NAME = "vignetting.lf.z"

DESCRIPTION = f"""\
Regenerates {EXTRACT_NAME} and SOURCE in crates/prism-tools/data/lensfun from a lensfun checkout.
Keeps only what the vignette correction tool reads: the cameras, and the lenses that have
`pa` vignetting calibrations."""
EPILOG = """\
get the checkout with:
  git clone --depth 1 https://github.com/lensfun/lensfun.git /tmp/lensfun

The lensfun data is CC BY-SA 3.0: keep crates/prism-tools/data/lensfun/README.md in sync."""

FORMAT_MAGIC = "PRISMLF1"
END_OF_TEXT_LINES = b"\0"
MOUNT_SEPARATOR = "|"
THOUSANDTHS = 1000
TEN_THOUSANDTHS = 10000
COLUMNS_IN_EXACT_THOUSANDTHS = ("focal", "aperture", "distance")
COLUMNS_ROUNDED_TO_TEN_THOUSANDTHS = ("k1", "k2", "k3")


def untranslated(el, tag):
    for c in el.findall(tag):
        if "lang" not in c.attrib and c.text:
            return " ".join(c.text.split())
    return None


def without_separators(s):
    return s.replace("\t", " ").replace("\n", " ")


LFLENS_GUESS_PARAMETERS_NAME_PATTERNS = [
    (re.compile(r"[^:]*?([0-9]+[0-9.]*)[-]?([0-9]+[0-9.]*)?(mm)\s+(f/|f|1/|1:)?([0-9.]+)(-[0-9.]+)?.*"), 1, 2, 5),
    (re.compile(r".*?1:([0-9.]+)[-]?([0-9.]+)?\s+([0-9.]+)[-]?([0-9.]+)?(mm)?.*"), 3, 4, 1),
    (re.compile(r".*?([0-9.]+)[-]?([0-9.]+)?[\s]*/[\s]*([0-9.]+)[-]?([0-9.]+)?.*"), 3, 4, 1),
]
NOT_A_LENS = ("adapter", "reducer", "booster", "extender", "converter", "magnifier")
EXTENDER = re.compile(r".*?[0-9](\.[0.9]+)?x.*")
CALIBRATED = ("distortion", "tca", "vignetting", "crop", "field_of_view")


def c_atof(s):
    m = re.match(r"[0-9]*\.?[0-9]*", s)
    try:
        return float(m.group(0))
    except ValueError:
        return 0.0


def lensfun_min_and_max_focal(lens, model):
    min_f = max_f = min_a = 0.0
    focal = lens.find("focal")
    if focal is not None:
        a = focal.attrib
        if "value" in a:
            min_f = max_f = c_atof(a["value"])
        min_f = c_atof(a.get("min", "")) or min_f
        max_f = c_atof(a.get("max", "")) or max_f
    aperture = lens.find("aperture")
    if aperture is not None:
        min_a = c_atof(aperture.attrib.get("min", aperture.attrib.get("value", "")))
    lo, hi = float("inf"), float("-inf")
    if (not min_a or not min_f) and not any(w in model for w in NOT_A_LENS) \
            and not EXTENDER.fullmatch(model):
        for pattern, i_min, i_max, _ in LFLENS_GUESS_PARAMETERS_NAME_PATTERNS:
            m = pattern.fullmatch(model)
            if m:
                if m.group(i_min) is not None:
                    lo = c_atof(m.group(i_min))
                if m.group(i_max) is not None:
                    hi = c_atof(m.group(i_max))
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


def exact_thousandths(s):
    v = round(float(s) * THOUSANDTHS)
    if abs(v - float(s) * THOUSANDTHS) > 1e-6:
        sys.exit(f"{s} has more than three decimals")
    return v


def zigzag_64_bit(n):
    return (n << 1) ^ (n >> 63)


def leb128_varint(n):
    assert n >= 0, "a varint holds an unsigned number, zigzag it first"
    out = bytearray()
    while True:
        b, n = n & 0x7F, n >> 7
        if n:
            out.append(b | 0x80)
        else:
            out.append(b)
            return out


def zigzag_varint_delta_column(values):
    out = bytearray()
    prev = 0
    for value in values:
        out += leb128_varint(zigzag_64_bit(value - prev))
        prev = value
    return out


def text_line(tag, *fields):
    return "\t".join([tag, *(without_separators(str(field)) for field in fields)])


def camera_line(maker, model, mount, crop, has_fixed_lens):
    return text_line("C", maker, model, mount, crop, int(has_fixed_lens))


def lens_calibration_set_line(maker, model, mounts, crop, min_focal, max_focal, entry_count):
    return text_line(
        "L",
        maker,
        model,
        MOUNT_SEPARATOR.join(mounts),
        crop,
        f"{min_focal:g}",
        f"{max_focal:g}",
        entry_count,
    )


def entry_row(vignetting):
    exact = [exact_thousandths(vignetting[name]) for name in COLUMNS_IN_EXACT_THOUSANDTHS]
    rounded = [
        round(float(vignetting.get(name, "0")) * TEN_THOUSANDTHS)
        for name in COLUMNS_ROUNDED_TO_TEN_THOUSANDTHS
    ]
    return exact + rounded


def extract_bytes(camera_lines, lens_lines, entries_in_lens_order):
    lines = [FORMAT_MAGIC] + camera_lines + lens_lines
    body = bytearray("".join(line + "\n" for line in lines).encode("utf-8"))
    body += END_OF_TEXT_LINES
    for column in zip(*entries_in_lens_order):
        body += zigzag_varint_delta_column(column)
    return bytes(body)


def parse_args():
    ap = argparse.ArgumentParser(
        description=DESCRIPTION,
        epilog=EPILOG,
        formatter_class=argparse.RawDescriptionHelpFormatter,
    )
    ap.add_argument("lensfun_checkout", type=pathlib.Path)
    return ap.parse_args()


def main():
    root = parse_args().lensfun_checkout
    db = root / "data/db"
    cameras, lenses, entries = [], [], []
    trees = [ET.parse(path).getroot() for path in sorted(db.glob("*.xml"))]
    interchangeable_mounts = {untranslated(m, "name") for tree in trees for m in tree.iter("mount")}
    for tree in trees:
        for cam in tree.iter("camera"):
            maker, model = untranslated(cam, "maker"), untranslated(cam, "model")
            mount = untranslated(cam, "mount")
            crop = untranslated(cam, "cropfactor")
            if maker and model and mount and crop:
                has_fixed_lens = mount not in interchangeable_mounts
                cameras.append(camera_line(maker, model, mount, crop, has_fixed_lens))
    for tree in trees:
        for lens in tree.iter("lens"):
            maker, model = untranslated(lens, "maker"), untranslated(lens, "model")
            mounts = [" ".join(m.text.split()) for m in lens.findall("mount") if m.text]
            crop = untranslated(lens, "cropfactor")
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
                min_f, max_f = lensfun_min_and_max_focal(lens, model)
                lenses.append(
                    lens_calibration_set_line(
                        maker, model, mounts, set_crop, min_f, max_f, len(rows)
                    )
                )
                entries += map(entry_row, rows)
    body = extract_bytes(cameras, lenses, entries)
    OUT.mkdir(parents=True, exist_ok=True)
    (OUT / EXTRACT_NAME).write_bytes(zlib.compress(body, 9))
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
        f"{len(body)} bytes, {(OUT / EXTRACT_NAME).stat().st_size} bytes compressed"
    )


if __name__ == "__main__":
    main()
