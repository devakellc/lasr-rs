#!/usr/bin/env python3
"""Writes tests/golden/grid/cells.txt: grid alignment and cells computed by
lasR's own Grid (spec DM-28, DM-29), for the tier 1 test of lasrust-core.

Run inside the reference image, through run.sh:

    tools/reference/run.sh grid            # write tests/golden/grid/cells.txt
    tools/reference/run.sh grid --check    # fail if the file would change

grid_cases.cpp is compiled against src/LASRcore/Grid.cpp of lasR's source in
the image (/opt/lasr/src), with the compiler and the flags R built lasR with
(`R CMD config CXX` and `CXXFLAGS`), then run. The table holds no commit:
it changes only when lasR's results change.
"""

import argparse
import subprocess
import sys
import tempfile
from pathlib import Path

HERE = Path(__file__).resolve().parent
ROOT = HERE.parent.parent
OUTPUT = ROOT / "tests" / "golden" / "grid" / "cells.txt"


def r_config(name: str) -> list:
    out = subprocess.run(["R", "CMD", "config", name], check=True,
                         capture_output=True, text=True).stdout
    return out.split()


def table(lasr: Path) -> str:
    core = lasr / "src" / "LASRcore"
    with tempfile.TemporaryDirectory() as tmp:
        exe = Path(tmp) / "grid_cases"
        command = [*r_config("CXX"), *r_config("CXXFLAGS"), "-I", str(core),
                   str(HERE / "grid_cases.cpp"), str(core / "Grid.cpp"),
                   "-o", str(exe)]
        subprocess.run(command, check=True)
        return subprocess.run([str(exe)], check=True, capture_output=True,
                              text=True).stdout


def main() -> int:
    parser = argparse.ArgumentParser(description=__doc__.splitlines()[0])
    parser.add_argument("--check", action="store_true",
                        help="change nothing, fail if the file would change")
    parser.add_argument("--lasr", default="/opt/lasr/src",
                        help="lasR's source (default: the image's)")
    args = parser.parse_args()

    text = table(Path(args.lasr))
    grids = sum(line.startswith("G ") for line in text.splitlines())
    points = sum(line.startswith("P ") for line in text.splitlines())
    if args.check:
        current = OUTPUT.read_text("utf-8") if OUTPUT.exists() else None
        if current != text:
            print(f"{OUTPUT.relative_to(ROOT)} would change", file=sys.stderr)
            return 1
        print(f"{OUTPUT.relative_to(ROOT)} up to date: {grids} grids, "
              f"{points} points")
        return 0
    OUTPUT.parent.mkdir(parents=True, exist_ok=True)
    OUTPUT.write_text(text, "utf-8")
    print(f"{OUTPUT.relative_to(ROOT)} written: {grids} grids, {points} points")
    return 0


if __name__ == "__main__":
    sys.exit(main())
