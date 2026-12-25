#!/usr/bin/env python3
"""Writes tests/data/raster: the GeoTIFF files that the corpus loads
(`load_raster`, plan P3-1), with the Python standard library alone.

    python3 tools/fixtures/rasters.py           # write the files
    python3 tools/fixtures/rasters.py --check   # fail if one would change

All lie over lasR's Topography.las, in its CRS (EPSG:2949), with cells of 10 m
of `f32`, uncompressed, in strips of 8 rows, the bands one after the other.
Neighbouring cells hold other values, so that a value tells its cell:

- `topo_10m.tif`: one band, its origin on a multiple of 10 m, the no-data value
  -9999 in a block of 3 by 3 cells;
- `topo_10m_beside.tif`: two bands, the origin 4 m east and north of such a
  multiple, no no-data value;
- `topo_10m_wide.tif`: one band of 58 by 58 cells, 14 more than the file of points
  on each side and as those of `topo_10m.tif` on multiples of 10 m, no no-data value.
"""

import argparse
import struct
import sys
from pathlib import Path

OUTPUT = Path(__file__).resolve().parents[2] / "tests" / "data" / "raster"
WIDTH, HEIGHT, SIZE, ROWS = 32, 32, 10.0, 8
WIDE = 58
WEST, NORTH = 273340.0, 5274660.0
NODATA = -9999.0

SHORT, LONG, DOUBLE, ASCII = 3, 4, 12, 2


def height(band: int, row: int, col: int) -> float:
    """A slope with steps: quarters, exact in f32."""
    return 790.0 + 100.0 * band + (row * 7 + col * 3) % 101 * 0.25


def geotiff(bands: list, west: float, north: float, nodata) -> bytes:
    """A little-endian classic TIFF of bands of rows of values."""
    height, width = len(bands[0]), len(bands[0][0])
    parts = [[v for r in band[i:i + ROWS] for v in r]
             for band in bands for i in range(0, height, ROWS)]
    strips = [struct.pack(f"<{len(part)}f", *part) for part in parts]
    # Version 1.1.0: a projected CRS, cells as areas, the code of the CRS.
    keys = [1, 1, 0, 3, 1024, 0, 1, 1, 1025, 0, 1, 1, 3072, 0, 1, 2949]
    n = len(bands)
    tags = [
        (256, SHORT, [width]), (257, SHORT, [height]), (258, SHORT, [32] * n),
        (259, SHORT, [1]), (262, SHORT, [1]), (273, LONG, None),
        (277, SHORT, [n]), (278, SHORT, [ROWS]),
        (279, LONG, [len(s) for s in strips]), (284, SHORT, [2]),
        *([(338, SHORT, [0] * (n - 1))] if n > 1 else []),
        (339, SHORT, [3] * n), (33550, DOUBLE, [SIZE, SIZE, 0.0]),
        (33922, DOUBLE, [0.0, 0.0, 0.0, west, north, 0.0]),
        (34735, SHORT, keys),
        *([(42113, ASCII, f"{nodata:g}\0".encode())] if nodata is not None else []),
    ]
    code = {SHORT: "H", LONG: "I", DOUBLE: "d"}

    def packed(kind, values):
        if kind == ASCII:
            return values, len(values)
        return struct.pack(f"<{len(values)}{code[kind]}", *values), len(values)

    data_at = 8 + 2 + 12 * len(tags) + 4
    beyond = b""
    entries = []
    # The offsets of the strips are known once the size of everything before is.
    size = sum((len(p) + 1) // 2 * 2 for kind, values in
               [(k, v if v is not None else [0] * len(strips)) for _, k, v in tags]
               for p in [packed(kind, values)[0]] if len(p) > 4)
    first = data_at + size
    offsets = [first + sum(len(s) for s in strips[:i]) for i in range(len(strips))]
    for tag, kind, values in tags:
        payload, count = packed(kind, values if values is not None else offsets)
        if len(payload) <= 4:
            field = payload.ljust(4, b"\0")
        else:
            field = struct.pack("<I", data_at + len(beyond))
            beyond += payload + b"\0" * (len(payload) % 2)
        entries.append(struct.pack("<HHI", tag, kind, count) + field)
    assert len(beyond) == size
    head = b"II" + struct.pack("<HIH", 42, 8, len(tags)) + b"".join(entries) + bytes(4)
    return head + beyond + b"".join(strips)


def files() -> dict:
    def band(b):
        return [[height(b, r, c) for c in range(WIDTH)] for r in range(HEIGHT)]
    holes = band(0)
    for r in range(16, 19):
        for c in range(9, 12):
            holes[r][c] = NODATA
    wide = [[height(0, r, c) for c in range(WIDE)] for r in range(WIDE)]
    beside = (WIDE - WIDTH) // 2 * SIZE
    return {
        "topo_10m.tif": geotiff([holes], WEST, NORTH, NODATA),
        "topo_10m_beside.tif": geotiff([band(1), band(2)], WEST + 4, NORTH + 4, None),
        "topo_10m_wide.tif": geotiff([wide], WEST - beside, NORTH + beside, None),
    }


def main() -> int:
    parser = argparse.ArgumentParser(description=__doc__.splitlines()[0])
    parser.add_argument("--check", action="store_true", help="change nothing")
    args = parser.parse_args()
    made = files()
    found = {p.name: p.read_bytes() for p in OUTPUT.glob("*")} if OUTPUT.exists() else {}
    if args.check:
        wrong = sorted(n for n in made.keys() | found.keys() if made.get(n) != found.get(n))
        if wrong:
            print("differ: " + ", ".join(wrong), file=sys.stderr)
            return 1
        print(f"{len(made)} files up to date")
        return 0
    OUTPUT.mkdir(parents=True, exist_ok=True)
    for name, data in made.items():
        (OUTPUT / name).write_bytes(data)
    print(f"wrote {len(made)} files")
    return 0


if __name__ == "__main__":
    sys.exit(main())
