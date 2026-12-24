#!/usr/bin/env python3
"""Counts the points of several LAS or LAZ files that lie in the box of another of
them, edges included, in the image of tools/reference: for tools/bench/engine.py.

    python3 doubled.py FILE...

lasR takes a chunk of a run by file as a closed box, so that a point on an edge where
two files touch is in both chunks; lasr-rs gives each point once (DM-20). The line
CHECK has the number of such points, one for each other box that holds it, the sums of
their stored coordinates and how many are of class 2. LAStools decodes the files, all
at once.
"""

import struct
import subprocess
import sys
from concurrent.futures import ThreadPoolExecutor

import numpy

PIECE = 1 << 20  # records


def head(path: str) -> list:
    with open(path, "rb") as file:
        return struct.unpack("<12d", file.read(227)[131:227])


def box(path: str, scaled: tuple) -> list:
    """The box of a file in stored units: west, east, south, north."""
    sx, sy, _, ox, oy, _, xmax, xmin, ymax, ymin, _, _ = head(path)
    if (sx, sy, ox, oy) != scaled:
        sys.exit("the files differ in scale or offset")
    return [round((v - o) / s) for v, o, s in ((xmin, ox, sx), (xmax, ox, sx), (ymin, oy, sy), (ymax, oy, sy))]


def doubled(path: str, boxes: list) -> list:
    """The points of a file in these boxes: their number, their sums, those of class 2."""
    with subprocess.Popen(["las2las", "-i", path, "-stdout", "-olas"], stdout=subprocess.PIPE,
                          stderr=subprocess.DEVNULL) as reader:
        begin = reader.stdout.read(227)
        if begin[25] >= 4:
            begin += reader.stdout.read(148)
        start, form, size = struct.unpack("<I", begin[96:100])[0], begin[104] & 63, begin[105] | begin[106] << 8
        left = struct.unpack("<I", begin[107:111])[0]
        if begin[25] >= 4:
            left = struct.unpack("<Q", begin[247:255])[0]
        reader.stdout.read(start - len(begin))
        at, bits = (16, 255) if form >= 6 else (15, 31)
        record = numpy.dtype({"names": ["x", "y", "z", "class"], "formats": ["<i4", "<i4", "<i4", "u1"],
                              "offsets": [0, 4, 8, at], "itemsize": size})
        found = numpy.zeros(5, "int64")
        while left:
            count = min(PIECE, left)
            piece = reader.stdout.read(count * size)
            if len(piece) < count * size:
                sys.exit(f"LAStools gave {left} points too few of {path}")
            left -= count
            points = numpy.frombuffer(piece, record)
            for west, east, south, north in boxes:
                held = points[(points["x"] >= west) & (points["x"] <= east)
                              & (points["y"] >= south) & (points["y"] <= north)]
                found += [len(held), *(int(held[axis].sum(dtype="int64")) for axis in "xyz"),
                          int((held["class"] & bits == 2).sum())]
        # Extended records follow the points.
        while reader.stdout.read(1 << 20):
            pass
    return found


def main() -> None:
    files = sys.argv[1:]
    first = head(files[0])
    boxes = [box(path, (first[0], first[1], first[3], first[4])) for path in files]
    others = [boxes[:i] + boxes[i + 1:] for i in range(len(files))]
    with ThreadPoolExecutor() as pool:
        count, x, y, z, ground = sum(pool.map(doubled, files, others))
    print(f"CHECK doubled={count} stored={x},{y},{z} doubled_ground={ground}")


if __name__ == "__main__":
    main()
