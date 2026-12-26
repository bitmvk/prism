import argparse
import sys
import zipfile
from pathlib import Path

HOMES = Path("/home")


def words_that_name_the_builder():
    home = Path.home()
    names = {f"{HOMES}/", f"{home}/"}
    if home.parent == HOMES:
        names.add(home.name)
    return sorted(name.lower() for name in names)


def times_found(word, content):
    return sum(content.count(word.encode(encoding)) for encoding in ("utf-8", "utf-16-le", "utf-16-be"))


def places_that_name_the_builder(apk):
    with zipfile.ZipFile(apk) as archive:
        parts = {name: name.encode() + b"\n" + archive.read(name) for name in archive.namelist()}
    parts["the APK file itself, with its signature"] = apk.read_bytes()
    lowercase_parts = {name: content.lower() for name, content in parts.items()}
    return [
        f"  {name}: {word!r}, {found} times"
        for name, content in lowercase_parts.items()
        for word in words_that_name_the_builder()
        if (found := times_found(word, content))
    ]


def main():
    arguments = argparse.ArgumentParser()
    arguments.add_argument("apk", type=Path)
    apk = arguments.parse_args().apk
    if places := places_that_name_the_builder(apk):
        sys.exit("\n".join([f"{apk} names who built it:", *places]))


if __name__ == "__main__":
    main()
