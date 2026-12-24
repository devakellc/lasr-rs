#!/usr/bin/env python3
"""Make tests/data/terrain/{west,east}.laz: two tiles of 80 by 80 m, side by side,
of lasR's Topography.las, a small cloud with ground, water and trees for whole
pipelines of the terrain stages (ST-10 to ST-20) on every machine.

    tools/reference/run.sh terrain           # write them, in the reference image
    tools/reference/run.sh terrain --check   # fail if they would change

The points keep their order and all their fields, the header its records, the CRS
among them; its counts and its box are those of the points. The line between the
tiles, x = 273,480, lies on one between cells, and a point on it is of the east.
"""

import struct
import subprocess
import sys
import tempfile
from pathlib import Path

ROOT = Path(__file__).resolve().parents[2]
SOURCE = Path("/data/lasr/Topography.las")
TARGET = ROOT / "tests" / "data" / "terrain"
SOUTH, SIDE = 5274400, 80
WEST = {"west": 273400, "east": 273480}


def tile(data: bytes, west: int) -> bytes:
    offset = struct.unpack_from("<I", data, 96)[0]
    length, count = struct.unpack_from("<HI", data, 105)
    scale, start = struct.unpack_from("<3d", data, 131), struct.unpack_from("<3d", data, 155)
    points, records, returns = [], [], [0] * 8
    for at in range(offset, offset + count * length, length):
        point = [v * s + o for v, s, o in zip(struct.unpack_from("<3i", data, at), scale, start)]
        if west <= point[0] < west + SIDE and SOUTH <= point[1] < SOUTH + SIDE:
            points.append(point)
            records.append(data[at:at + length])
            returns[data[at + 14] & 7] += 1
    head = bytearray(data[:offset])
    # The header of LAS 1.2 counts returns 1 to 5.
    struct.pack_into("<I5I", head, 107, len(points), *returns[1:6])
    for axis, values in enumerate(zip(*points)):
        struct.pack_into("<2d", head, 179 + 16 * axis, max(values), min(values))
    return bytes(head) + b"".join(records)


def main() -> int:
    data, status = SOURCE.read_bytes(), 0
    for name, west in WEST.items():
        with tempfile.TemporaryDirectory() as tmp:
            las, laz = Path(tmp) / "t.las", Path(tmp) / "t.laz"
            las.write_bytes(tile(data, west))
            subprocess.run(["laszip", "-i", str(las), "-o", str(laz)], check=True)
            made = laz.read_bytes()
        target = TARGET / f"{name}.laz"
        if "--check" in sys.argv[1:]:
            if not target.exists() or target.read_bytes() != made:
                print(f"{target.relative_to(ROOT)} would change", file=sys.stderr)
                status = 1
        else:
            TARGET.mkdir(exist_ok=True)
            target.write_bytes(made)
        print(f"{target.relative_to(ROOT)}: {len(made)} bytes")
    return status


if __name__ == "__main__":
    sys.exit(main())
