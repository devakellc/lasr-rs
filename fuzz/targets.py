#!/usr/bin/env python3
"""The fuzz targets of fuzz/Cargo.toml, their seeds and their libFuzzer
options, for the job `fuzz` of .github/workflows/nightly.yml (QR-8).

  targets.py list               the targets, a JSON list on one line
  targets.py prepare <target>   fill fuzz/corpus/<target> with its seeds and
                                print the libFuzzer options of the target
  targets.py check              every file of fuzz_targets/ is a target, and
                                every target has its seeds and dictionary
                                (continuous integration, without Rust)

A target is a line of the `bin` list of fuzz/Cargo.toml and a file
fuzz_targets/<target>.rs whose documentation comment holds these lines, the
second only when it has a dictionary, the third when its inputs must be longer:

  //! seeds: <glob> [<glob> ...]   files of the repository, from its root
  //! dictionary: <path>           a libFuzzer dictionary, from fuzz/
  //! max_len: <KiB>               instead of MAX_LEN

The seeds are the files the globs match that are at most that long, each
copied under the SHA-1 of its bytes, as libFuzzer names the inputs it keeps:
the fixtures, and those of fuzz/seeds/ (seeds.py), which must all fit.

libFuzzer gives no input more than MAX_LEN bytes (-max_len): four times the
64 KiB that the reader of LAS files asks for at once, so that inputs reach
what it does beyond them. In a run of minutes it makes few that are longer
than the longest seed, so a size to be reached needs a seed of that size. A
target whose parser changes its way of reading beyond that length says its own
(max_len).

It treats an input that runs TIMEOUT seconds as a hang (-timeout), and stops
at a single allocation above MALLOC_LIMIT_MB (-malloc_limit_mb) or at more
than RSS_LIMIT_MB of memory in use (-rss_limit_mb). These two are absolute, a
thousand times the longest input and more: they keep the machine safe. What
is out of proportion to an input is for the budgets of the bodies
(src/budget.rs).
"""

import hashlib
import json
import re
import shutil
import sys
import tomllib
from pathlib import Path

FUZZ = Path(__file__).resolve().parent
ROOT = FUZZ.parent
MADE = FUZZ / "seeds"
MAX_LEN = 256 << 10
TIMEOUT = 10
MALLOC_LIMIT_MB = 256
RSS_LIMIT_MB = 2048
# An entry of a libFuzzer dictionary: printable text in quotes, where a
# backslash starts one of three escapes, with a name before it or none.
ENTRY = re.compile(r'(?:[^"#]+=\s*)?"(?:[ !#-\[\]-~]|\\[\\"]|\\x[0-9A-Fa-f]{2})+"')


def targets() -> list:
    """The names of the targets; each is the file of its name."""
    manifest = tomllib.loads((FUZZ / "Cargo.toml").read_text("utf-8"))
    names = []
    for b in manifest.get("bin", []):
        if b["path"] != f"fuzz_targets/{b['name']}.rs":
            sys.exit(f"fuzz/Cargo.toml: the target {b['name']} has the path "
                     f"{b['path']}, not fuzz_targets/{b['name']}.rs")
        names.append(b["name"])
    if not names:
        sys.exit("fuzz/Cargo.toml: no target")
    return names


def header(target: str) -> dict:
    """The `seeds:`, `dictionary:` and `max_len:` lines of a target's
    file."""
    source = FUZZ / "fuzz_targets" / f"{target}.rs"
    found = {}
    for line in source.read_text("utf-8").splitlines():
        line = line.strip()
        if not re.match(r"//[/!]?\s*(seeds?|dictionary|max_len)\b", line,
                        re.I):
            continue
        # A line that is nearly one of them would be a target without its
        # seeds or its dictionary, and nothing would say so.
        m = (re.fullmatch(r"//! (seeds|dictionary): (\S.*)", line)
             or re.fullmatch(r"//! (max_len): ([1-9][0-9]*)", line))
        if not m or m[1] in found:
            sys.exit(f"{source}: not one '//! seeds: <glob> ...', "
                     f"'//! dictionary: <path>' or '//! max_len: <KiB>': "
                     f"{line}")
        found[m[1]] = m[2]
    if "seeds" not in found:
        sys.exit(f"{source}: no line '//! seeds: <glob> ...'")
    return found


def max_len(target: str) -> int:
    """The most bytes of an input of a target."""
    kib = header(target).get("max_len")
    return int(kib) << 10 if kib else MAX_LEN


def seeds(target: str) -> tuple:
    """The seed files of a target, in order, and those that are too long."""
    found, long = [], []
    most = max_len(target)
    for pattern in header(target)["seeds"].split():
        files = [p for p in sorted(ROOT.glob(pattern)) if p.is_file()]
        fit = [p for p in files if p.stat().st_size <= most]
        if not fit:
            sys.exit(f"{target}: no file of at most {most} bytes matches "
                     f"its seeds {pattern}")
        found += fit
        long += [p for p in files if p not in fit]
    for p in long:
        if MADE in p.parents:
            sys.exit(f"{target}: the seed {p} is longer than {most} bytes")
    return found, long


def dictionary(target: str) -> Path | None:
    """The dictionary of a target, whose lines libFuzzer can read."""
    named = header(target).get("dictionary")
    if not named:
        return None
    path = FUZZ / named
    if not path.is_file():
        sys.exit(f"{target}: no dictionary {path}")
    for n, line in enumerate(path.read_text("utf-8").splitlines(), 1):
        line = line.strip()
        if line and not line.startswith("#") and not ENTRY.fullmatch(line):
            sys.exit(f"{path}:{n}: not an entry of a dictionary: {line}")
    return path


def options(target: str) -> list:
    """The libFuzzer options of a target."""
    found = [f"-max_len={max_len(target)}", f"-timeout={TIMEOUT}",
             f"-malloc_limit_mb={MALLOC_LIMIT_MB}",
             f"-rss_limit_mb={RSS_LIMIT_MB}"]
    path = dictionary(target)
    return found + ([f"-dict={path}"] if path else [])


def summary(target: str) -> str:
    """What a target runs from, on one line."""
    files, long = seeds(target)
    path = dictionary(target)
    return (f"{target}: {len(files)} seeds, {len(long)} files left out as "
            f"longer than {max_len(target)} bytes"
            + "".join(f" {p.relative_to(ROOT)}" for p in long)
            + (f", {path.relative_to(ROOT)}" if path else ", no dictionary"))


def prepare(target: str) -> list:
    """Fills fuzz/corpus/<target> with the seeds; returns the options."""
    if target not in targets():
        sys.exit(f"{target}: not a target of fuzz/Cargo.toml")
    corpus = FUZZ / "corpus" / target
    if corpus.exists():
        shutil.rmtree(corpus)
    corpus.mkdir(parents=True)
    for path in seeds(target)[0]:
        data = path.read_bytes()
        (corpus / hashlib.sha1(data).hexdigest()).write_bytes(data)
    print(summary(target), file=sys.stderr)
    return options(target)


def check() -> None:
    """Every file of fuzz_targets/ is listed, and every target is whole."""
    listed = targets()
    files = sorted(p.stem for p in (FUZZ / "fuzz_targets").glob("*.rs"))
    if sorted(listed) != files:
        sys.exit(f"the targets of fuzz/Cargo.toml {sorted(listed)} are not "
                 f"the files of fuzz/fuzz_targets {files}")
    for target in listed:
        print(summary(target))


def main() -> int:
    if sys.argv[1:] == ["list"]:
        print(json.dumps(targets()))
    elif len(sys.argv) == 3 and sys.argv[1] == "prepare":
        print(" ".join(prepare(sys.argv[2])))
    elif sys.argv[1:] == ["check"]:
        check()
    else:
        sys.exit(__doc__)
    return 0


if __name__ == "__main__":
    sys.exit(main())
