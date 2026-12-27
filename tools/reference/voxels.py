#!/usr/bin/env python3
"""Writes tests/golden/voxels: what lasR's stages on voxels and cells keep,
classify and sort, for the tier 1 tests of the kernels of lasrust-algo (spec
FX-17 to FX-22).

Run inside the reference image, through run.sh:

    tools/reference/run.sh voxels            # write tests/golden/voxels
    tools/reference/run.sh voxels --check    # fail if a file would change

Each file `<cloud>.txt` holds a cloud and the results of the stages on it:

    A <scale> <offset x> <offset y> <offset z>
    P <x> <y> <z> <intensity> <class>    a point, its coordinates as stored
    S <stage, as JSON>                   what lasR ran
    K <hexadecimal>                      the points it kept, or gave class 18:
                                         the point i is bit i % 4 of the digit
                                         i / 4
    O <number> ...                       the order of the points of `sort`
    N <count>                            how many it kept, where which ones
                                         depends on its random numbers

The points are known in the output by their PointSourceID.
"""

import argparse
import json
import random
import struct
import subprocess
import sys
import tempfile
from pathlib import Path

HERE = Path(__file__).resolve().parent
ROOT = HERE.parents[1]
OUTPUT = ROOT / "tests" / "golden" / "voxels"
TOPOGRAPHY = Path("/data/lasr/Topography.las")
WHOLE = 2**31 - 1  # the shuffle_size of lasR's builders: one shuffle of all


def write_las(path: Path, scale: float, offset: tuple, points: list) -> None:
    """LAS 1.2, format 0."""
    records = b"".join(
        struct.pack("<iiiHBBbBH", x, y, z, i, 9, c, 0, 0, number)
        for number, (x, y, z, i, c) in enumerate(points))
    ends = []
    for axis in range(3):
        values = [offset[axis] + scale * p[axis] for p in points]
        ends += [max(values), min(values)]
    header = struct.pack(
        "<4sHHIHH8sBB32s32sHHHIIBHI5I3d3d6d", b"LASF", 0, 0, 0, 0, 0, b"", 1, 2,
        b"", b"voxels.py", 1, 2026, 227, 227, 0, 0, 20, len(points),
        len(points), 0, 0, 0, 0, scale, scale, scale, *offset, *ends)
    assert len(header) == 227
    path.write_bytes(header + records)


def read_las(path: Path) -> list:
    """The number and the class of each point of a file, in its order. lasR
    writes no file without points."""
    if not path.exists():
        return []
    las = path.read_bytes()
    start, = struct.unpack_from("<I", las, 96)
    form, size, count = struct.unpack_from("<BHI", las, 104)
    assert form == 0, form
    out = []
    for i in range(count):
        at = start + i * size
        out.append((struct.unpack_from("<H", las, at + 18)[0], las[at + 15] & 31))
    return out


def lasr(work: Path, stage: dict) -> list:
    out = work / "out.las"
    out.unlink(missing_ok=True)
    stages = [
        {"algoname": "build_catalog", "buffer": 0.0, "chunk": 0.0,
         "files": [str(work / "in.las")], "independent_files": False},
        {"algoname": "reader"}, stage,
        {"algoname": "write_las", "keep_buffer": False, "output": str(out)}]
    pipeline = {
        "pipeline": [{"filter": [""], "output": "", "uid": str(i), **s}
                     for i, s in enumerate(stages)],
        "processing": {
            "buffer": 0.0, "chunk": 0.0, "independent_files": False, "log_file": "",
            "ncores": [1, 0], "profile_file": "", "progress": False,
            "progress_file": "", "strategy": "concurrent-points", "verbose": False},
    }
    (work / "pipeline.json").write_text(json.dumps(pipeline), "utf-8")
    subprocess.run(["lasr-run", str(work / "pipeline.json"), "-o", str(work / "result.json")],
                   check=True)
    return read_las(out)


def topography() -> tuple:
    """The points of 48 m by 48 m of a fixture."""
    las = TOPOGRAPHY.read_bytes()
    start, = struct.unpack_from("<I", las, 96)
    _, size, count = struct.unpack_from("<BHI", las, 104)
    scale, _, _, *offset = struct.unpack_from("<6d", las, 131)
    xmin, ymin = (struct.unpack_from("<d", las, at)[0] for at in (187, 203))
    points = []
    for i in range(count):
        x, y, z, intensity, _, c = struct.unpack_from("<iiiHBB", las, start + i * size)
        east = offset[0] + scale * x - xmin
        north = offset[1] + scale * y - ymin
        if 100.3 < east < 148.3 and 100.3 < north < 148.3:
            points.append((x, y, z, intensity, c & 31))
    return scale, tuple(offset), points


def lines() -> tuple:
    """Around 0, half of the points on whole metres, and many at one place. The
    outermost points are on no line."""
    draw = random.Random(1)
    points = [(-1037, -1037, -537, 1, 1), (1037, 1037, 537, 1, 1)]
    for _ in range(1200):
        step = draw.choice([100, 50, 10, 1])
        x, y, z = (draw.randrange(-top // step, top // step + 1) * step
                   for top in (1000, 1000, 500))
        points.append((x, y, z, draw.randrange(5), draw.randrange(1, 4)))
        if draw.random() < 0.1:
            points.append((x, y, z, draw.randrange(5), 2))
    return 0.01, (0.0, 0.0, 0.0), points


def far() -> tuple:
    """Coordinates of 10⁷ in steps of 0.001. All points are near the middle of a
    voxel of 0.1, whose sides lasR does not always find in f64."""
    draw = random.Random(2)
    points = []
    for _ in range(800):
        x, y, z = (draw.randrange(0, top) * 100 + draw.randrange(20, 80)
                   for top in (12, 12, 6))
        points.append((x, y, z, draw.randrange(1000), draw.randrange(1, 4)))
    return 0.001, (10_000_000.0, -9_000_000.0, 100.0), points


def row() -> tuple:
    """A line of points 0.7 apart, the far end first."""
    return 0.01, (0.0, 0.0, 0.0), [(70 * i + 13, 7, 7, i, 1) for i in reversed(range(300))]


def stages(size: float) -> list:
    """The stages, for voxels and cells of about this size."""
    two = {"filter": ["Classification == 2"]}
    voxel = {"algoname": "sampling_voxel", "method": "random"}
    pixel = {"algoname": "sampling_pixel"}
    poisson = {"algoname": "sampling_poisson"}
    ivf = {"algoname": "classify_with_ivf", "class": 18}
    grid = {"algoname": "filter_grid"}
    out = []
    for res in (size, 2.5 * size):
        out += [
            {**voxel, "res": res, "shuffle_size": 0},
            {**voxel, "res": res, "shuffle_size": 0, **two},
            {**voxel, "res": res, "shuffle_size": WHOLE},
            {**pixel, "res": res, "method": "random", "shuffle_size": 0, "use_attribute": "Z"},
            {**pixel, "res": res, "method": "random", "shuffle_size": WHOLE, "use_attribute": "Z"},
            {**poisson, "distance": res, "shuffle_size": 0},
            {**poisson, "distance": res, "shuffle_size": 0, **two},
            {**poisson, "distance": res, "shuffle_size": WHOLE},
            {**grid, "res": res, "operator": "min"},
            {**grid, "res": res, "operator": "max"},
            {**grid, "res": res, "operator": "max", **two},
        ]
        out += [{**pixel, "res": res, "method": m, "shuffle_size": 0, "use_attribute": a}
                for m in ("min", "max") for a in ("Z", "Intensity")]
        out += [{**ivf, "res_x": res, "res_y": res, "res_z": z, "n": n}
                for z, n in ((res, 1), (res, 6), (2 * res, 20))]
        out.append({**ivf, "res_x": res, "res_y": 2 * res, "res_z": res, "n": 4, **two})
    return out + [{"algoname": "sort", "spatial": True}]


CLOUDS = {"topography": (topography, 4.0), "lines": (lines, 1.0), "far": (far, 0.1),
          "row": (row, 1.0)}


def table(cloud, size: float) -> str:
    scale, offset, points = cloud()
    text = [f"A {scale!r} " + " ".join(map(repr, offset))]
    text += ["P " + " ".join(map(str, p)) for p in points]
    with tempfile.TemporaryDirectory() as tmp:
        work = Path(tmp)
        write_las(work / "in.las", scale, offset, points)
        for stage in stages(size):
            text.append("S " + json.dumps(stage))
            found = lasr(work, stage)
            if stage["algoname"] == "sort":
                text.append("O " + " ".join(str(i) for i, _ in found))
            elif stage.get("shuffle_size") == WHOLE:
                text.append(f"N {len(found)}")
            else:
                chosen = [i for i, c in found
                          if stage["algoname"] != "classify_with_ivf" or c == 18]
                digits = [0] * -(-len(points) // 4)
                for i in chosen:
                    digits[i // 4] |= 1 << i % 4
                text.append("K " + "".join(f"{d:x}" for d in digits))
    return "\n".join(text) + "\n"


def main() -> int:
    parser = argparse.ArgumentParser(description=__doc__.splitlines()[0])
    parser.add_argument("--check", action="store_true",
                        help="change nothing, fail if a file would change")
    args = parser.parse_args()
    changed = False
    for name, (cloud, size) in CLOUDS.items():
        path = OUTPUT / f"{name}.txt"
        text = table(cloud, size)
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
