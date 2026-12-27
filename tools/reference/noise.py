#!/usr/bin/env python3
"""Writes tests/golden/noise: the points that lasR's `classify_with_sor` and
`classify_with_ipf` classify, for the tests of the kernels of lasrust-algo (spec
FX-23, FX-24).

Run inside the reference image, through run.sh:

    tools/reference/run.sh noise            # write tests/golden/noise
    tools/reference/run.sh noise --check    # fail if a file would change

A line of `<cloud>.txt` is a stage and what it found:

    sor <k> <m> <class> <hexadecimal>
    ipf <radius> <n> <class> <hexadecimal>

`<class>` is `all`, or the one class whose points the reader kept: lasR's
filter of the stages themselves does something else (V301, V307). The
hexadecimal digits are the points found, among those read: the point i is bit
i % 4 of the digit i / 4. lasR was given the square of the radius of a line,
since it searches within the root of what it is given (V305).
"""

import argparse
import json
import struct
import subprocess
import sys
import tempfile
from pathlib import Path

ROOT = Path(__file__).resolve().parents[2]
OUTPUT = ROOT / "tests" / "golden" / "noise"
DATA = ROOT / "tests" / "data"
LARGE = Path("/data/lasr")
NOISE = 31  # A class that no point of the fixtures has.

SMALL = [("sor", 2, 1), ("sor", 8, 0), ("sor", 8, 1)]
WHOLE = [("sor", 2, 3), ("sor", 8, 1), ("sor", 8, 6), ("sor", 60, 2),
         ("ipf", 1.25, 2), ("ipf", 3.0, 6)]
CLOUDS = {
    "west": (DATA / "synthetic/edges/tiles/west.las",
             [(*s, "all") for s in [*SMALL, ("sor", 8, 2), ("ipf", 14.0, 1), ("ipf", 17.0, 2)]]),
    "window": (DATA / "synthetic/edges/window.las",
               [(*s, "all") for s in [*SMALL, ("ipf", 4.25, 5), ("ipf", 6.25, 9)]]),
    "extra_byte": (DATA / "lasr/extra_byte.las",
                   [(*s, "all") for s in [*SMALL, ("ipf", 1.5, 1), ("ipf", 3.0, 4)]]),
    "Topography": (LARGE / "Topography.las",
                   [(*s, c) for c in ("all", 2) for s in WHOLE]),
    "MixedConifer": (LARGE / "MixedConifer.las", [(*s, "all") for s in WHOLE]),
}


def classes(path: Path) -> list:
    """The class of each point of an uncompressed file, in its order."""
    las = path.read_bytes()
    start, = struct.unpack_from("<I", las, 96)
    form, size, count = struct.unpack_from("<BHI", las, 104)
    assert form < 6, form
    return [las[start + i * size + 15] & 31 for i in range(count)]


def lasr(work: Path, source: Path, name: str, a, b, only) -> str:
    stage = ({"algoname": "classify_with_sor", "k": a, "m": b} if name == "sor" else
             {"algoname": "classify_with_ipf", "radius": a * a, "n": b})
    out = work / "out.las"
    out.unlink(missing_ok=True)
    keep = "" if only == "all" else f"Classification == {only}"
    stages = [
        {"algoname": "build_catalog", "buffer": 0.0, "chunk": 0.0,
         "files": [str(source)], "independent_files": False},
        {"algoname": "reader", "filter": [keep]}, {**stage, "class": NOISE},
        {"algoname": "write_las", "keep_buffer": False, "output": str(out)}]
    # On one thread: lasR adds up the distances of sor in the order in which its
    # threads find them.
    pipeline = {
        "pipeline": [{"filter": [""], "output": "", "uid": str(i), **s}
                     for i, s in enumerate(stages)],
        "processing": {
            "buffer": 0.0, "chunk": 0.0, "independent_files": False, "log_file": "",
            "ncores": [1, 0], "profile_file": "", "progress": False,
            "progress_file": "", "strategy": "sequential", "verbose": False},
    }
    (work / "pipeline.json").write_text(json.dumps(pipeline), "utf-8")
    subprocess.run(["lasr-run", str(work / "pipeline.json"), "-o", str(work / "result.json")],
                   check=True)
    before = [c for c in classes(source) if only in ("all", c)]
    after = classes(out)
    assert NOISE not in before
    # The points are written in the order in which they were read.
    assert len(before) == len(after)
    assert all(new in (old, NOISE) for old, new in zip(before, after))
    digits = [0] * -(-len(after) // 4)
    for i, c in enumerate(after):
        if c == NOISE:
            digits[i // 4] |= 1 << i % 4
    print(f"{source.name}: {name} {a} {b} {only}: {after.count(NOISE)} of {len(after)}")
    return "".join(f"{d:x}" for d in digits)


def table(source: Path, stages: list) -> str:
    text = ["# What lasR classifies as noise, made by tools/reference/noise.py."]
    with tempfile.TemporaryDirectory() as tmp:
        for stage in stages:
            text.append(" ".join(map(str, stage)) + " " + lasr(Path(tmp), source, *stage))
    return "\n".join(text) + "\n"


def main() -> int:
    parser = argparse.ArgumentParser(description=__doc__.splitlines()[0])
    parser.add_argument("--check", action="store_true",
                        help="change nothing, fail if a file would change")
    args = parser.parse_args()
    changed = False
    for name, (source, stages) in CLOUDS.items():
        path = OUTPUT / f"{name}.txt"
        text = table(source, stages)
        same = path.exists() and path.read_text("utf-8") == text
        if args.check:
            changed |= not same
            print(f"{path.relative_to(ROOT)} {'up to date' if same else 'would change'}")
        else:
            path.write_text(text, "utf-8")
            print(f"{path.relative_to(ROOT)} written, {len(text)} bytes")
    return int(changed)


if __name__ == "__main__":
    sys.exit(main())
