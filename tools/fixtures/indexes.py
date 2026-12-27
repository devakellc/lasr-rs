#!/usr/bin/env python3
"""Make tests/data/indexes: two small clouds side by side, without a spatial index,
with the one that lasR makes and with a wrong one, for the cases of `write_lax`
(ST-37, IO-71).

    tools/reference/run.sh indexes           # write them, in the reference image
    tools/reference/run.sh indexes --check   # fail if they would change

`dense.laz` has 102,400 points in a square of 20 m from (1000, 2000), one block of
records for each of the four cells of 10 m: with fewer than 100,000 an index has one
cell and selects nothing. The points lie on a lattice, so that the file is small.
`sparse.las` has 400 points in the square to its east. The directories:

- `plain`: the files without an index;
- `lasr_beside`, `lasr_inside`: after `write_lax` of lasR, whose `embedded` puts the
  index into the LAZ file and writes that of a LAS file beside it;
- `wrong_beside`, `wrong_inside`: the same with the tree moved by one cell to the
  south-west, as if the index were that of another file: lasR loses points by it.

`own_beside` and `own_inside`, what lasrust writes, are not made here but by a test
(crates/lasrust-cli/tests/run.rs, `write_the_indexes`), which this script leaves alone.
"""

import shutil
import struct
import subprocess
import sys
import tempfile
from pathlib import Path

ROOT = Path(__file__).resolve().parents[2]
sys.path.insert(0, str(ROOT / "tools" / "reference"))
import lax  # noqa: E402

TARGET = ROOT / "tests" / "data" / "indexes"
STEP = 0.03125  # the scale: every coordinate is exact
CELL = 10


def las(points: list) -> bytes:
    """A LAS 1.2 file of format 0, whose points are X, Y, Z in steps and an
    intensity."""
    head = bytearray(227)
    head[0:4], head[24:26] = b"LASF", b"\x01\x02"
    head[26:58] = b"lasr-rs".ljust(32, b"\0")
    head[58:90] = b"tools/fixtures/indexes.py".ljust(32, b"\0")
    struct.pack_into("<HHHII", head, 90, 345, 2026, 227, 227, 0)
    struct.pack_into("<BHI5I", head, 104, 0, 20, len(points), len(points), 0, 0, 0, 0)
    struct.pack_into("<3d", head, 131, STEP, STEP, STEP)
    for axis in range(3):
        values = [p[axis] * STEP for p in points]
        struct.pack_into("<2d", head, 179 + 16 * axis, max(values), min(values))
    return bytes(head) + b"".join(
        struct.pack("<3iH4BH", x, y, z, i, 0b001001, 2, 0, 0, 0) for x, y, z, i in points)


def lattice(west: int, south: int, side: int, gap: int, block: int) -> list:
    """Points on a lattice in a square of `side` metres, every `gap` steps, row by row,
    half a gap from the edges."""
    n = round(side / STEP / gap)
    x, y = round(west / STEP), round(south / STEP)
    return [(x + gap * i + gap // 2, y + gap * j + gap // 2, 320 + 32 * block + j % 8, 100 * block)
            for j in range(n) for i in range(n)]


def moved(data: bytes) -> bytes:
    """The bytes with the tree of the index in them one cell to the south-west."""
    at = data.rindex(b"LASX")
    edges = [v - CELL for v in struct.unpack_from("<4f", data, at + 36)]
    return data[:at + 36] + struct.pack("<4f", *edges) + data[at + 52:]


def make(work: Path) -> None:
    plain = work / "plain"
    plain.mkdir()
    blocks = [(1000, 2000), (1010, 2000), (1000, 2010), (1010, 2010)]
    dense = [p for n, (x, y) in enumerate(blocks) for p in lattice(x, y, CELL, 2, n + 1)]
    with tempfile.TemporaryDirectory() as tmp:
        source = Path(tmp) / "t.las"
        source.write_bytes(las(dense))
        subprocess.run(["laszip", "-i", str(source), "-o", str(plain / "dense.laz")], check=True)
    (plain / "sparse.las").write_bytes(las(lattice(1020, 2000, 2 * CELL, 32, 5)))
    for name, embedded in [("beside", False), ("inside", True)]:
        good, wrong = work / f"lasr_{name}", work / f"wrong_{name}"
        shutil.copytree(plain, good)
        files = [good / "dense.laz", good / "sparse.las"]
        with tempfile.TemporaryDirectory() as tmp:
            done = lax.lasr(Path(tmp), files, [
                {"algoname": "write_lax", "embedded": embedded, "overwrite": False},
                lax.reader(0.0, 0.0, 1.0, 1.0)])
        if isinstance(done, str):
            raise SystemExit(done)
        shutil.copytree(good, wrong)
        for file in ["dense.laz" if embedded else "dense.lax", "sparse.lax"]:
            (wrong / file).write_bytes(moved((wrong / file).read_bytes()))


def main() -> int:
    status = 0
    with tempfile.TemporaryDirectory() as tmp:
        work = Path(tmp)
        make(work)
        for path in sorted(p for p in work.rglob("*") if p.is_file()):
            made, target = path.read_bytes(), TARGET / path.relative_to(work)
            if "--check" in sys.argv[1:]:
                if not target.exists() or target.read_bytes() != made:
                    print(f"{target.relative_to(ROOT)} would change", file=sys.stderr)
                    status = 1
            else:
                target.parent.mkdir(parents=True, exist_ok=True)
                target.write_bytes(made)
            print(f"{target.relative_to(ROOT)}: {len(made)} bytes")
    return status


if __name__ == "__main__":
    sys.exit(main())
