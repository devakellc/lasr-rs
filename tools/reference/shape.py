#!/usr/bin/env python3
"""Writes tests/golden/shape: what lasR's `svd` gives points, for the test of the
kernel of lasrust-algo (spec FX-35).

Run inside the reference image, through run.sh:

    tools/reference/run.sh shape            # write tests/golden/shape
    tools/reference/run.sh shape --check    # fail if a file would change

`<cloud>.txt` starts with `every <n>`: it has the points 0, n, 2n and so on. A line
`k <k> r <radius>` starts a run of the stage, and each line after it is a point: the
attributes of NAMES in their order, each the eight hexadecimal digits of its `f32`.
lasR was given the square of the radius, since it searches within the root of what it
is given (V305).
"""

import argparse
import json
import struct
import subprocess
import sys
import tempfile
from pathlib import Path

ROOT = Path(__file__).resolve().parents[2]
OUTPUT = ROOT / "tests" / "golden" / "shape"
WEST = ROOT / "tests/data/synthetic/edges/tiles/west.las"
# A row of `coeff` is an axis, a column the direction of a value.
NAMES = [f"coeff{axis}{value}" for value in range(3) for axis in range(3)] + [
    "lambda1", "lambda2", "lambda3", "anisotropy", "planarity", "sphericity",
    "linearity", "omnivariance", "curvature", "eigensum", "inclination"]
# Every 100th point of the second is 377 lines a run.
CLOUDS = {
    "west": (WEST, 1, [(8, 0.0), (0, 20.0), (6, 20.0)]),
    "MixedConifer": (Path("/data/lasr/MixedConifer.las"), 100, [(10, 0.0), (0, 1.0)]),
}

# The bytes of the types 1 to 10 of an extra attribute.
SIZES = dict(zip(range(1, 11), [1, 1, 2, 2, 4, 4, 8, 8, 4, 8]))


def records(path: Path) -> tuple:
    """The records of an uncompressed file, and where its extra attributes are."""
    las = path.read_bytes()
    head, start, vlrs = struct.unpack_from("<HII", las, 94)
    size, count = struct.unpack_from("<HI", las, 105)
    names, at = [], head
    for _ in range(vlrs):
        ident, length = struct.unpack_from("<HH", las, at + 18)
        if las[at + 2:at + 10] == b"LASF_Spe" and ident == 4:
            for one in range(at + 54, at + 54 + length, 192):
                names.append((las[one + 4:one + 36].rstrip(b"\0").decode(),
                              SIZES[las[one + 2]]))
        at += 54 + length
    # They are the last of a record, those of the source before those of the stage.
    places, place = {}, size
    for name, length in reversed(names):
        place -= length
        places[name] = place
    return [las[start + i * size:start + (i + 1) * size] for i in range(count)], places


def lasr(work: Path, source: Path, every: int, k: int, radius: float) -> list:
    out = work / "out.las"
    out.unlink(missing_ok=True)
    stages = [
        {"algoname": "build_catalog", "buffer": 0.0, "chunk": 0.0,
         "files": [str(source)], "independent_files": False},
        {"algoname": "reader"},
        {"algoname": "svd", "k": k, "r": radius * radius, "features": "*",
         "always_up": False},
        {"algoname": "write_las", "keep_buffer": False, "output": str(out)}]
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
    return lines(out, every)


def lines(out: Path, every: int) -> list:
    points, places = records(out)
    # Every not a number is one here.
    form = lambda b: "nan" if b[2] & 0x80 and b[3] & 0x7f == 0x7f else b[::-1].hex()
    return [" ".join(form(point[places[name]:places[name] + 4]) for name in NAMES)
            for point in points[::every]]


def main() -> int:
    parser = argparse.ArgumentParser(description=__doc__.splitlines()[0])
    parser.add_argument("--check", action="store_true",
                        help="change nothing, fail if a file would change")
    args = parser.parse_args()
    changed = False
    for name, (source, every, runs) in CLOUDS.items():
        text = ["# What lasR's svd gives, made by tools/reference/shape.py.", f"every {every}"]
        with tempfile.TemporaryDirectory() as tmp:
            for k, radius in runs:
                text += [f"k {k} r {radius}", *lasr(Path(tmp), source, every, k, radius)]
        path = OUTPUT / f"{name}.txt"
        text = "\n".join(text) + "\n"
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
