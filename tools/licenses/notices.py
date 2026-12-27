#!/usr/bin/env python3
"""The notices of the third-party code in the binary (D13, QR-12).

    tools/licenses/notices.py            write crates/lasrust-cli/licenses/notices.txt
    tools/licenses/notices.py --check    fail when that file is not what it would write

`lasrust version --licenses` prints the part of the file that is true of the binary:
which crates it holds depends on the system and on the feature `remote`. They come
from `cargo tree`, which says what is linked, without what only builds or tests;
where their sources are comes from `cargo metadata`; and the texts are the files of
these sources that are named like a license, every one of them.

It fails when a crate has no such file: then its text has to come from somewhere
else, which this script must learn. Whether a license is allowed is for `cargo deny`
to say (QR-14). After a change of `Cargo.lock`, run it and commit what it writes.

The format: `@crate <name> <version>`, then lines of `license`, `source`, `on` (`all`,
or the binaries that hold it) and `texts` (numbers); `@text <number>`, then the text.
"""

import json
import re
import subprocess
import sys
from pathlib import Path

ROOT = Path(__file__).resolve().parents[2]
NOTICES = ROOT / "crates/lasrust-cli/licenses/notices.txt"
# The platforms of QR-9, by the names that the program has for them.
TARGETS = {
    "linux-x86_64": "x86_64-unknown-linux-gnu",
    "linux-aarch64": "aarch64-unknown-linux-gnu",
    "macos-aarch64": "aarch64-apple-darwin",
    "windows-x86_64": "x86_64-pc-windows-msvc",
}
FEATURES = {"": ["--no-default-features"], "+remote": []}
LICENSE = re.compile(r"(licen[sc]e|copying|copyright|notice|unlicense)([-._].*)?", re.IGNORECASE)
# Not a text: code whose name begins so.
CODE = {".rs", ".c", ".h", ".py", ".go", ".sh", ".toml", ".pl", ".html"}


def cargo(*arguments):
    done = subprocess.run(
        ["cargo", "--color", "never", *arguments], cwd=ROOT, check=True, stdout=subprocess.PIPE
    )
    return done.stdout.decode()


def linked(target, flags):
    """The crates that a binary holds, as (name, version)."""
    tree = cargo(
        *("tree", "--locked", "--package", "lasrust-cli", "--target", target, *flags),
        *("--edges", "normal,no-proc-macro", "--prefix", "none", "--format", "{p}"),
    )
    found = set()
    for line in tree.splitlines():
        # `name v1.2.3`, with `(<directory>)` for a crate of the workspace and `(*)`
        # for one that was listed before.
        words = line.removesuffix(" (*)").split()
        if len(words) == 2:
            found.add((words[0], words[1].removeprefix("v")))
        elif words and not words[0].startswith("lasrust-"):
            sys.exit(f"a crate that is not of crates.io: {words[0]}")
    return found


def texts_of(directory):
    """The license files of the sources of a crate, by their names."""
    files = sorted(
        path
        for path in directory.rglob("*")
        if path.is_file() and LICENSE.fullmatch(path.name) and path.suffix not in CODE
    )
    texts = []
    for path in files:
        text = path.read_bytes().decode("utf-8", "replace").removeprefix("\ufeff")
        # The same text with other ends of lines is one text.
        lines = [line.rstrip() for line in text.replace("\r\n", "\n").split("\n")]
        text = "\n".join(lines).strip("\n")
        if any(line.startswith("@") for line in lines):
            sys.exit(f"{path.name}: a line starts with `@`, which the format uses")
        if text.strip() and text not in texts:
            texts.append(text)
    return texts


def written():
    metadata = json.loads(cargo("metadata", "--locked", "--format-version", "1"))
    packages = {(p["name"], p["version"]): p for p in metadata["packages"]}
    held = {
        system + feature: linked(target, flags)
        for system, target in TARGETS.items()
        for feature, flags in FEATURES.items()
    }
    numbers = {}
    out, faults = [], []
    for name, version in sorted(set().union(*held.values())):
        package = packages[name, version]
        texts = texts_of(Path(package["manifest_path"]).parent)
        if not texts:
            faults.append(f"{name} {version} has no license text")
        if not package["license"]:
            faults.append(f"{name} {version} names no license")
        on = [binary for binary, crates in held.items() if (name, version) in crates]
        out += [
            f"@crate {name} {version}",
            f"license {package['license']}",
            f"source https://crates.io/crates/{name}/{version}",
            f"on {'all' if len(on) == len(held) else ' '.join(on)}",
            "texts " + " ".join(str(numbers.setdefault(t, len(numbers) + 1)) for t in texts),
        ]
    if faults:
        sys.exit("\n".join(faults))
    for text, number in numbers.items():
        out += [f"@text {number}", text]
    return "\n".join(out) + "\n"


def main():
    check = sys.argv[1:] == ["--check"]
    if sys.argv[1:] and not check:
        sys.exit(__doc__)
    text = written()
    if not check:
        NOTICES.parent.mkdir(exist_ok=True)
        NOTICES.write_text(text, encoding="utf-8", newline="\n")
    elif not NOTICES.is_file() or NOTICES.read_text(encoding="utf-8") != text:
        sys.exit(
            f"{NOTICES.relative_to(ROOT)} is stale: run tools/licenses/notices.py and "
            "commit what it writes"
        )


if __name__ == "__main__":
    main()
