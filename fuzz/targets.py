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
fuzz_targets/<target>.rs whose documentation comment holds two lines:

  //! seeds: <glob> [<glob> ...]   files of the repository, from its root
  //! dictionary: <path>           a libFuzzer dictionary, from fuzz/

The seeds are the files the globs match that are at most MAX_LEN bytes, each
copied under the SHA-1 of its bytes, as libFuzzer names the inputs it keeps;
they are made from the fixtures each time, so that they follow them and
nothing is committed twice. libFuzzer then gives no input more than MAX_LEN
bytes (-max_len), treats an input that runs TIMEOUT seconds as a hang
(-timeout), and a single allocation above MALLOC_LIMIT_MB as an allocation
out of proportion to the input (-malloc_limit_mb).
"""

import hashlib
import json
import shutil
import sys
import tomllib
from pathlib import Path

FUZZ = Path(__file__).resolve().parent
ROOT = FUZZ.parent
MAX_LEN = 64 << 10
TIMEOUT = 10
MALLOC_LIMIT_MB = 256
RSS_LIMIT_MB = 2048


def targets() -> list:
    manifest = tomllib.loads((FUZZ / "Cargo.toml").read_text("utf-8"))
    return [b["name"] for b in manifest.get("bin", [])]


def header(target: str) -> dict:
    """The `seeds:` and `dictionary:` lines of a target's file."""
    source = FUZZ / "fuzz_targets" / f"{target}.rs"
    found = {}
    for line in source.read_text("utf-8").splitlines():
        if not line.startswith("//!"):
            continue
        key, _, value = line[3:].strip().partition(":")
        if key in ("seeds", "dictionary") and value.strip():
            found[key] = value.strip()
    if "seeds" not in found:
        sys.exit(f"{source}: no line '//! seeds: <glob> ...'")
    return found


def seeds(target: str) -> list:
    """The seed files of a target, in order."""
    found = []
    for pattern in header(target)["seeds"].split():
        found += [p for p in sorted(ROOT.glob(pattern))
                  if p.is_file() and p.stat().st_size <= MAX_LEN]
    if not found:
        sys.exit(f"{target}: its seeds match no file")
    return found


def options(target: str) -> list:
    """The libFuzzer options of a target."""
    found = [f"-max_len={MAX_LEN}", f"-timeout={TIMEOUT}",
             f"-malloc_limit_mb={MALLOC_LIMIT_MB}",
             f"-rss_limit_mb={RSS_LIMIT_MB}"]
    dictionary = header(target).get("dictionary")
    if dictionary:
        path = FUZZ / dictionary
        if not path.is_file():
            sys.exit(f"{target}: no dictionary {path}")
        found.append(f"-dict={path}")
    return found


def prepare(target: str) -> list:
    """Fills fuzz/corpus/<target> with the seeds; returns the options."""
    if target not in targets():
        sys.exit(f"{target}: not a target of fuzz/Cargo.toml")
    corpus = FUZZ / "corpus" / target
    if corpus.exists():
        shutil.rmtree(corpus)
    corpus.mkdir(parents=True)
    files = seeds(target)
    for path in files:
        data = path.read_bytes()
        (corpus / hashlib.sha1(data).hexdigest()).write_bytes(data)
    print(f"{target}: {len(files)} seeds in {corpus.relative_to(ROOT)}",
          file=sys.stderr)
    return options(target)


def check() -> None:
    """Every file of fuzz_targets/ is listed, and every target is whole."""
    listed = targets()
    files = sorted(p.stem for p in (FUZZ / "fuzz_targets").glob("*.rs"))
    if sorted(listed) != files:
        sys.exit(f"the targets of fuzz/Cargo.toml {sorted(listed)} are not "
                 f"the files of fuzz/fuzz_targets {files}")
    for target in listed:
        extra = " ".join(options(target)[4:]) or "no dictionary"
        print(f"{target}: {len(seeds(target))} seeds, {extra}")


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
