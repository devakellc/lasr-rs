#!/usr/bin/env python3
"""Writes tests/golden/lax: the intervals of points that LASlib selects with
`.lax` files, for the tier 1 tests of the LAX reader (spec IO-48; plan
P1-10).

Run inside the reference image, through run.sh:

    tools/reference/run.sh lax            # write tests/golden/lax
    tools/reference/run.sh lax --check    # fail if a file would change

lax_intervals.cpp is compiled with the LASlib and the LASzip that lasR
vendors (/opt/lasr/src), with the compiler and the flags R built lasR with
but without USING_R, as pylasr is built. It opens a file as lasR opens it,
with a region, and prints the intervals lasR takes from the index.

The files, each with a table `<name>.txt`:

- lasR's fixtures that have an index: Example.las of tests/data/lasr, and,
  of the data directory, Megaplot, MixedConifer, Topography and the four
  `bcts` tiles;
- the four benchmark tiles of the data directory, and
  synthetic/defects/header_bounds_stale.las, which have none: lasR writes
  it, by its stage `write_lax`, in $LASR_RS_RUNS/lax, and it is kept here as
  `<name>.lax`.

A file that the data directory does not hold is left out, with a message,
and its files here are left alone: the nightly job has no benchmark tile.

A table holds, after comments:

    F <points> <xmin> <ymin> <xmax> <ymax>
    <asked> R <xmin> <ymin> <xmax> <ymax> <answer>
    <asked> C <x> <y> <radius> <answer>

F is the point count and the box of the header. <asked> is `lasr` for a
region as lasR asks for it, grown by its EPSILON of 1e-9, and `edge` for one
whose edges are exactly on cell lines, which lasR never asks for. <answer>
is `outside` when the region does not meet the box of the header (lasR then
reads nothing), else `<count> <n> <first>-<last> ...`: the number of points
LASlib reads in the region (-1: not counted, for the benchmark tiles) and the
n intervals, both ends included. Numbers read back exactly.

defects.txt says what lasR does with indexes that are damaged or do not fit
their file, made here from that of Topography.las: the outcome of a
`summarise` of a rectangle that holds 1,522 points; what it reads of two files
of different scales, with and without an index; and, for four odd indexes
of Example.las, the intervals LASlib selects.
"""

import argparse
import copy
import json
import os
import shutil
import struct
import subprocess
import sys
import tempfile
from concurrent.futures import ThreadPoolExecutor
from pathlib import Path

HERE = Path(__file__).resolve().parent
ROOT = HERE.parents[1]
OUTPUT = ROOT / "tests" / "golden" / "lax"
DATA = Path("/data")
RUNS = Path("/runs/lax")
VENDOR = Path("/opt/lasr/src/src/vendor")
EPSILON = 1e-9
HANG = 10  # seconds after which a run of lasR on 73,403 points has hung

TILES = [f"USGS_LPC_CA_NorthCoastRanges_B23_{n}" for n in (502378, 502379, 503378, 503379)]
# name, file, whether lasR writes the index, whether points are counted
FILES = (
    [("Example", ROOT / "tests/data/lasr/Example.las", False, True)]
    + [(n, DATA / f"lasr/{n}.las", False, True)
       for n in ("Megaplot", "MixedConifer", "Topography")]
    + [(f"bcts_{i}", DATA / f"lasr/bcts/bcts_{i}.laz", False, True) for i in range(1, 5)]
    + [("header_bounds_stale",
        ROOT / "tests/data/synthetic/defects/header_bounds_stale.las", True, True)]
    + [(n, DATA / f"benchmark/{n}.laz", True, False) for n in TILES]
)


def output(command: list) -> list:
    return subprocess.run(command, check=True, capture_output=True, text=True).stdout.split()


def compile_program(tmp: Path) -> Path:
    flags = [*output(["R", "CMD", "config", "CXX"]),
             *output(["R", "CMD", "config", "CXXFLAGS"]),
             "-w", "-DNDEBUG", "-DUSING_GDAL",
             *output(["pkg-config", "--cflags", "gdal"]),
             f"-I{VENDOR}", f"-I{VENDOR}/LASlib", f"-I{VENDOR}/LASzip"]
    sources = [HERE / "lax_intervals.cpp", *sorted((VENDOR / "LASlib").glob("*.cpp")),
               *sorted((VENDOR / "LASzip").glob("*.cpp"))]

    def build(source: Path) -> str:
        made = tmp / f"{source.stem}.o"
        subprocess.run([*flags, "-c", str(source), "-o", str(made)], check=True)
        return str(made)

    with ThreadPoolExecutor(min(8, os.cpu_count() or 1)) as pool:
        objects = list(pool.map(build, sources))
    exe = tmp / "lax_intervals"
    subprocess.run([flags[0], *objects, *output(["pkg-config", "--libs", "gdal"]),
                    "-o", str(exe)], check=True)
    return exe


def lasr(work: Path, files: list, stages: list, timeout=None):
    """Runs a pipeline: its result, or lasR's message, or None if it hangs."""
    pipeline = {
        "pipeline": [
            {"algoname": "build_catalog", "buffer": 0.0, "chunk": 0.0,
             "files": [str(f) for f in files], "filter": [],
             "independent_files": False, "output": "", "uid": "0"},
            *({"filter": [""], "output": "", "uid": str(i + 1), **s}
              for i, s in enumerate(stages))],
        "processing": {
            "buffer": 0.0, "chunk": 0.0, "independent_files": False, "log_file": "",
            "ncores": [1, 0], "profile_file": "", "progress": False,
            "progress_file": "", "strategy": "concurrent-points", "verbose": False},
    }
    path = work / "pipeline.json"
    path.write_text(json.dumps(pipeline), "utf-8")
    result = work / "result.json"
    try:
        done = subprocess.run(["lasr-run", str(path), "-o", str(result)],
                              capture_output=True, text=True, timeout=timeout)
    except subprocess.TimeoutExpired:
        return None
    if done.returncode:
        return done.stderr.strip().splitlines()[-1]
    return json.loads(result.read_text("utf-8"))


def reader(xmin, ymin, xmax, ymax) -> dict:
    return {"algoname": "reader", "xmin": [xmin], "ymin": [ymin],
            "xmax": [xmax], "ymax": [ymax]}


def write_index(name: str, las: Path) -> Path:
    """The file through a link in a directory of its own, where lasR writes
    its index."""
    work = RUNS / name
    shutil.rmtree(work, ignore_errors=True)
    work.mkdir(parents=True)
    link = work / las.name
    link.symlink_to(las)
    # A pipeline needs a reader; this one finds no file.
    lasr(work, [link], [{"algoname": "write_lax", "embedded": False, "overwrite": False},
                        reader(0.0, 0.0, 1.0, 1.0)])
    if not link.with_suffix(".lax").exists():
        raise SystemExit(f"lasR wrote no index for {las}")
    return link


def header(las: Path) -> tuple:
    with las.open("rb") as f:
        h = f.read(375)
    count, = struct.unpack_from("<I", h, 107)
    if h[25] == 4:
        count = max(count, struct.unpack_from("<Q", h, 247)[0])
    xmax, xmin, ymax, ymin = struct.unpack_from("<4d", h, 179)
    return count, xmin, ymin, xmax, ymax


def regions(box: tuple, lax: bytes, seed: int) -> list:
    """(asked, kind, numbers) for a file: its chunks, buffers, random and
    aligned boxes, circles."""
    xmin, ymin, xmax, ymax = box
    w, h = xmax - xmin, ymax - ymin
    levels, = struct.unpack_from("<I", lax, 24)
    tx0, tx1, ty0, ty1 = struct.unpack_from("<4f", lax, 36)
    cell = (tx1 - tx0) / 2**levels
    state = seed

    def random() -> float:
        nonlocal state
        state = (state * 6364136223846793005 + 1442695040888963407) % 2**64
        return (state >> 11) / 2**53

    out = []

    def rectangle(x0, y0, x1, y1, buffer=0.0):
        # LASio::query
        out.append(("lasr", "R", (x0 - buffer - EPSILON, y0 - buffer - EPSILON,
                                  x1 + buffer + EPSILON, y1 + buffer + EPSILON)))

    def circle(x, y, r, buffer=0.0):
        x0, x1, y0, y1 = x - r, x + r, y - r, y + r
        out.append(("lasr", "C", ((x0 + x1) / 2, (y0 + y1) / 2,
                                  (x1 - x0) / 2 + buffer + EPSILON)))

    rectangle(*box)
    for i in range(4):
        for j in range(4):
            rectangle(xmin + w * i / 4, ymin + h * j / 4,
                      xmin + w * (i + 1) / 4, ymin + h * (j + 1) / 4,
                      buffer=0.0 if (i + j) % 2 else cell / 3)
    # The buffer strips that the tiles around read.
    b = cell / 2
    rectangle(xmin - w, ymin, xmin, ymax, b)
    rectangle(xmax, ymin, xmax + w, ymax, b)
    rectangle(xmin, ymin - h, xmax, ymin, b)
    rectangle(xmin, ymax, xmax, ymax + h, b)
    rectangle(xmax, ymax, xmax + w, ymax + h, b)
    for i in range(16):
        x, y = xmin + w * random(), ymin + h * random()
        s = max(w, h) * 0.5 ** (1 + i / 2)
        rectangle(x, y, x + s * random(), y + s * random())
    # On cell lines: grown as lasR grows them, then exactly.
    for i in range(8):
        x = tx0 + cell * int((xmin + w * random() - tx0) / cell)
        y = ty0 + cell * int((ymin + h * random() - ty0) / cell)
        n = 1 + i % 3
        rectangle(x, y, x + n * cell, y + n * cell)
        out.append(("edge", "R", (x, y, x + n * cell, y + n * cell)))
    for i in range(12):
        circle(xmin + w * random(), ymin + h * random(),
               max(w, h) * 0.5 ** (1 + i / 2), buffer=0.0 if i % 3 else cell / 3)
    circle(xmin, ymin, w / 5)
    circle(xmax, (ymin + ymax) / 2, w / 7)
    circle((xmin + xmax) / 2, (ymin + ymax) / 2, w + h)
    # Beyond the box of the header.
    rectangle(xmax + 1, ymin, xmax + 2, ymax)
    circle(xmin - w, ymin - h, w / 3)
    return out


def ask(exe: Path, las: Path, asked: list, count: bool) -> list:
    text = "".join(f"{kind} {' '.join(map(repr, v))} {int(count)}\n" for _, kind, v in asked)
    done = subprocess.run([str(exe), str(las)], input=text, check=True,
                          capture_output=True, text=True)
    answers = done.stdout.splitlines()
    if len(answers) != len(asked):
        raise SystemExit(f"{las}: {len(answers)} answers for {len(asked)} regions")
    for a in answers:
        if a.startswith(("error", "none")):
            raise SystemExit(f"{las}: {a}")
    return answers


COMMENT = ("# The intervals of points LASlib selects with the .lax file of {}.\n"
           "# Written by tools/reference/lax.py, which describes the lines. Do not edit.\n")


def table(exe: Path, name: str, las: Path, count: bool, seed: int) -> bytes:
    points, *box = header(las)
    asked = regions(tuple(box), las.with_suffix(".lax").read_bytes(), seed)
    lines = [f"F {points} {' '.join(map(repr, box))}"]
    for (how, kind, v), answer in zip(asked, ask(exe, las, asked, count)):
        lines.append(f"{how} {kind} {' '.join(map(repr, v))} {answer}")
    return (COMMENT.format(las.name) + "\n".join(lines) + "\n").encode()


def cells(lax: bytes) -> list:
    """[index, points, [(first, last), ...]] of each cell, in file order."""
    n, = struct.unpack_from("<I", lax, 60)
    at, out = 64, []
    for _ in range(n):
        index, held, points = struct.unpack_from("<3I", lax, at)
        at += 12
        out.append([index, points, [struct.unpack_from("<2I", lax, at + 8 * k)
                                    for k in range(held)]])
        at += 8 * held
    return out


def index(head: bytes, found: list, version: int = 0) -> bytes:
    number = "Q" if version else "I"
    out = head[:52] + b"LASV" + struct.pack("<2I", version, len(found))
    for i, points, intervals in found:
        out += struct.pack(f"<2I{number}", i, len(intervals), points)
        out += b"".join(struct.pack(f"<2{number}", *x) for x in intervals)
    return out


def defects(exe: Path, tmp: Path) -> bytes:
    las = DATA / "lasr/Topography.las"
    good = las.with_suffix(".lax").read_bytes()
    found = cells(good)
    past = copy.deepcopy(found)
    for c in past:
        c[2][-1] = (c[2][-1][0], c[2][-1][1] + 1_000_000)
    shifted = struct.pack("<4f", 273300, 273620, 5274300, 5274620)
    cases = [
        ("no index", None),
        ("its own index", good),
        ("an empty file", b""),
        ("cut within the quadtree", good[:40]),
        ("cut within the intervals", good[:-10]),
        ("another signature", b"XXXX" + good[4:]),
        ("16 levels", good[:24] + struct.pack("<I", 16) + good[28:]),
        ("2^32 - 1 cells", good[:60] + b"\xff" * 4 + good[64:]),
        ("a cell beyond the tree", index(good, [[1365, 1, [(0, 0)]], *found])),
        ("a cell listed twice", index(good, [*found, found[0]])),
        ("version 2 of the intervals", index(good, found, 2)),
        ("the index of Megaplot.las", las.with_name("Megaplot.lax").read_bytes()),
        ("no cell", index(good, [])),
        ("every other cell left out", index(good, found[::2])),
        ("a tree 40 m to the south-west", good[:36] + shifted + good[52:]),
        ("intervals past the end of the points", index(good, past)),
    ]
    box = (273357.0, 5274357.0, 273400.0, 5274400.0)
    lines = []
    for name, lax in cases:
        work = tmp / "defect"
        shutil.rmtree(work, ignore_errors=True)
        work.mkdir()
        link = work / "Topography.las"
        link.symlink_to(las)
        if lax is not None:
            link.with_suffix(".lax").write_bytes(lax)
        r = lasr(work, [link], [reader(*box), {"algoname": "summarise", "iwbin": 50.0,
                                               "zwbin": 2.0}], timeout=HANG)
        if r is None:
            outcome = f"hangs (stopped after {HANG} s)"
        elif isinstance(r, str):
            outcome = r
        else:
            outcome = f"{find(r, 'npoints')} points"
        lines.append(f"{name}: {outcome}")

    lines += scales(tmp)

    # Four odd indexes, of which only the intervals are asked.
    example = ROOT / "tests/data/lasr/Example.las"
    head = example.with_suffix(".lax").read_bytes()
    _, *box = header(example)
    far = 2**32
    odd = [
        ("records beyond 2^32 (cells 3: 100-200, 4: 4294967301-4294967310)",
         index(head, [[3, 101, [(100, 200)]], [4, 10, [(far + 5, far + 14)]]], 1)),
        ("a cell without interval (cell 4)", index(head, [[4, 0, []]])),
        ("a cell above another (cells 0: 0-9, 4: 5000-5009)",
         index(head, [[0, 10, [(0, 9)]], [4, 10, [(5000, 5009)]]])),
        ("a cell above another (cells 4: 5000-5009, 0: 0-9)",
         index(head, [[4, 10, [(5000, 5009)]], [0, 10, [(0, 9)]]])),
    ]
    for name, lax in odd:
        work = tmp / "odd"
        shutil.rmtree(work, ignore_errors=True)
        work.mkdir()
        link = work / "Example.las"
        link.symlink_to(example)
        link.with_suffix(".lax").write_bytes(lax)
        answer, = ask(exe, link, [("lasr", "R", tuple(box))], False)
        lines.append(f"{name}: {answer}")
    return ("# What lasR does with .lax files that are damaged or do not fit their file.\n"
            "# Written by tools/reference/lax.py, which describes them. Do not edit.\n"
            + "\n".join(lines) + "\n").encode()


def scales(tmp: Path) -> list:
    """What lasR reads in a rectangle from two files of scales 0.25 and 0.01,
    whose points it converts to the scale of the first: the second has a
    point at x = 2.15, which becomes 2.25, on the west edge of the rectangle,
    and which its index puts in a cell that ends at 2.2."""
    def las(path: Path, scale: float, points: list) -> None:
        xs, ys = [p[0] for p in points], [p[1] for p in points]
        h = bytearray(227)
        h[0:4], h[24:26] = b"LASF", b"\x01\x02"
        struct.pack_into("<HII", h, 94, 227, 227, 0)
        struct.pack_into("<BHI", h, 104, 0, 20, len(points))
        struct.pack_into("<3d", h, 131, scale, scale, scale)
        struct.pack_into("<4d", h, 179, max(xs), min(xs), max(ys), min(ys))
        path.write_bytes(bytes(h) + b"".join(
            struct.pack("<3iH4BH", round(x / scale), round(y / scale), 0, 0,
                        0x11, 1, 0, 0, 0) for x, y in points))

    work = tmp / "scales"
    work.mkdir()
    coarse, fine = work / "coarse.las", work / "fine.las"
    las(coarse, 0.25, [(2.5, 1), (3, 1)])
    # The points of the first and the last cell are more than 1,000 records
    # apart, so that their intervals are not joined.
    las(fine, 0.01, [(2.15, 1), *[(1, 3)] * 1500, (2.5, 1)])
    head = (b"LASX" + bytes(4) + b"LASS" + bytes(4) + b"LASQ" + bytes(4)
            + struct.pack("<3I4f", 1, 0, 0, 0.2, 4.2, 0, 4))
    lines = []
    for name, lax in [
            ("without index", None),
            ("with one", index(head, [[1, 1, [(0, 0)]], [2, 1, [(1501, 1501)]],
                                      [3, 1500, [(1, 1500)]]]))]:
        if lax:
            fine.with_suffix(".lax").write_bytes(lax)
        r = lasr(work, [coarse, fine], [
            reader(2.25, 0.5, 3.0, 1.5),
            {"algoname": "summarise", "iwbin": 50.0, "zwbin": 2.0}])
        lines.append("a point that rounding to the scale of another file carries "
                     f"into the rectangle, {name}: {find(r, 'npoints')} points")
    return lines


def find(value, key: str):
    """The first value of a key in nested JSON."""
    if isinstance(value, dict):
        if key in value:
            return value[key]
        value = list(value.values())
    if isinstance(value, list):
        for v in value:
            r = find(v, key)
            if r is not None:
                return r
    return None


def main() -> int:
    parser = argparse.ArgumentParser(description=__doc__.splitlines()[0])
    parser.add_argument("--check", action="store_true",
                        help="change nothing, fail if a file would change")
    args = parser.parse_args()

    made, absent = {}, []
    with tempfile.TemporaryDirectory() as tmp:
        tmp = Path(tmp)
        exe = compile_program(tmp)
        for seed, (name, las, writes, count) in enumerate(FILES):
            if not las.exists():
                absent.append(name)
                continue
            if writes:
                las = write_index(name, las)
                made[f"{name}.lax"] = las.with_suffix(".lax").read_bytes()
            made[f"{name}.txt"] = table(exe, name, las, count, seed)
        if (DATA / "lasr/Topography.las").exists():
            made["defects.txt"] = defects(exe, tmp)
        else:
            absent.append("defects")
    for name in absent:
        print(f"{name}: left out, the data directory does not hold it")

    current = {p.name: p.read_bytes() for p in OUTPUT.glob("*") if p.is_file()}
    kept = {n for n in current if n.rsplit(".", 1)[0] in absent}
    if args.check:
        diff = sorted((made.keys() ^ current.keys()) - kept)
        diff += sorted(n for n in made.keys() & current.keys() if made[n] != current[n])
        if diff:
            print(f"{len(diff)} files of tests/golden/lax would change: "
                  + ", ".join(diff), file=sys.stderr)
            return 1
        print(f"tests/golden/lax up to date: {len(made)} files")
        return 0
    OUTPUT.mkdir(parents=True, exist_ok=True)
    for name in current.keys() - kept - made.keys():
        (OUTPUT / name).unlink()
    for name, content in made.items():
        (OUTPUT / name).write_bytes(content)
    print(f"tests/golden/lax written: {len(made)} files")
    return 0


if __name__ == "__main__":
    sys.exit(main())
