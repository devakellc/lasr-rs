#!/usr/bin/env python3
"""Writes tests/golden/index/queries.txt: the neighbours of points and the
points of shapes that lasR's own indexes find (spec SX-1 to SX-5), for the tier 1
test of lasrust-algo.

Run inside the reference image, through run.sh:

    tools/reference/run.sh index           # write tests/golden/index/queries.txt
    tools/reference/run.sh index --check   # fail if the file would change

index_cases.cpp is compiled against nanoflann and src/LASRcore of lasR's source
in the image (/opt/lasr/src), with the compiler and the flags R built lasR with
(`R CMD config CXX` and `CXXFLAGS`), then run on fixtures of tests/data.
"""

import argparse
import subprocess
import sys
import tempfile
from pathlib import Path

HERE = Path(__file__).resolve().parent
ROOT = HERE.parent.parent
OUTPUT = ROOT / "tests" / "golden" / "index" / "queries.txt"
# Points on a 0.5 m grid, many at the same distance; scattered ones; steps of
# 1 mm far from the offset.
FIXTURES = ["synthetic/edges/window.las", "synthetic/edges/tiles/west.las",
            "lasr/extra_byte.las"]


def r_config(name: str) -> list:
    out = subprocess.run(["R", "CMD", "config", name], check=True,
                         capture_output=True, text=True).stdout
    return out.split()


def table(lasr: Path) -> str:
    core = lasr / "src" / "LASRcore"
    with tempfile.TemporaryDirectory() as tmp:
        exe = Path(tmp) / "index_cases"
        command = [*r_config("CXX"), *r_config("CXXFLAGS"), "-I", str(core),
                   "-I", str(core.parent / "vendor"),
                   "-I", str(core.parent / "LASRreaders"),
                   str(HERE / "index_cases.cpp"),
                   *(str(core / f"{name}.cpp")
                     for name in ("Grid", "GridPartition", "Grouper", "Shape")),
                   "-o", str(exe)]
        subprocess.run(command, check=True)
        return subprocess.run([str(exe), str(ROOT / "tests" / "data"), *FIXTURES],
                              check=True, capture_output=True, text=True).stdout


def main() -> int:
    parser = argparse.ArgumentParser(description=__doc__.splitlines()[0])
    parser.add_argument("--check", action="store_true",
                        help="change nothing, fail if the file would change")
    parser.add_argument("--lasr", default="/opt/lasr/src",
                        help="lasR's source (default: the image's)")
    args = parser.parse_args()

    text = table(Path(args.lasr))
    queries = sum(line[:1] in set("KSQCRT") for line in text.splitlines())
    if args.check:
        current = OUTPUT.read_text("utf-8") if OUTPUT.exists() else None
        if current != text:
            print(f"{OUTPUT.relative_to(ROOT)} would change", file=sys.stderr)
            return 1
        print(f"{OUTPUT.relative_to(ROOT)} up to date: {queries} queries")
        return 0
    OUTPUT.parent.mkdir(parents=True, exist_ok=True)
    OUTPUT.write_text(text, "utf-8")
    print(f"{OUTPUT.relative_to(ROOT)} written: {queries} queries")
    return 0


if __name__ == "__main__":
    sys.exit(main())
