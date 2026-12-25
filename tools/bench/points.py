#!/usr/bin/env python3
"""Whether two lists of LAS or LAZ files hold the same points, in the image of
tools/reference, whose LAStools decode them: for tools/bench/whole.py and terrain_time.py.

    python3 points.py WHAT OURS... -- THEIRS...

WHAT is `all`, or `but-z` for points whose heights differ by rounding. The line CHECK
has, for each list, the number of points, the sum of a hash of every record, which does
not depend on the order of the points or on the file that has them, and the sum of the
stored heights; and `same_points`, whether number and hash are the same. With `but-z`
the hash leaves the height out.
"""

import struct
import subprocess
import sys
from concurrent.futures import ThreadPoolExecutor

import numpy

PIECE = 1 << 20  # records
ODD = numpy.uint64(0x9E3779B97F4A7C15)
MIX = numpy.uint64(0xBF58476D1CE4E5B9)


def hashes(records: numpy.ndarray) -> numpy.ndarray:
    """One number for each row of bytes: its words, mixed one after the other."""
    rows, size = records.shape
    words = numpy.zeros((rows, -(-size // 8) * 8), "uint8")
    words[:, :size] = records
    words = words.view("<u8")
    found = numpy.zeros(rows, "uint64")
    for i in range(words.shape[1]):
        found = (found ^ words[:, i]) * ODD
        found ^= found >> numpy.uint64(29)
        found *= MIX
        found ^= found >> numpy.uint64(32)
    return found


def of_file(path: str, but_z: bool) -> tuple:
    """The scales and offsets, the format, and the number of points, their hash and heights."""
    with subprocess.Popen(["las2las", "-i", path, "-stdout", "-olas"], stdout=subprocess.PIPE,
                          stderr=subprocess.DEVNULL) as reader:
        head = reader.stdout.read(227)
        if head[25] >= 4:
            head += reader.stdout.read(148)
        start, form, size = struct.unpack("<I", head[96:100])[0], head[104] & 63, head[105] | head[106] << 8
        left = struct.unpack("<Q", head[247:255])[0] if head[25] >= 4 else struct.unpack("<I", head[107:111])[0]
        reader.stdout.read(start - len(head))
        count, total, heights = left, numpy.uint64(0), 0
        while left:
            piece = reader.stdout.read(min(PIECE, left) * size)
            if len(piece) < min(PIECE, left) * size:
                sys.exit(f"LAStools gave {left} points too few of {path}")
            records = numpy.frombuffer(piece, "uint8").reshape(-1, size).copy()
            left -= len(records)
            heights += int(records[:, 8:12].copy().view("<i4").sum(dtype="int64"))
            if but_z:
                records[:, 8:12] = 0
            total = total + hashes(records).sum(dtype="uint64")
        while reader.stdout.read(1 << 20):
            pass
    # As numbers: a program may write an offset of -0 as 0.
    return (struct.unpack("<6d", head[131:179]), form, size), count, int(total), heights


def main() -> None:
    what, at = sys.argv[1], sys.argv.index("--")
    numpy.seterr(over="ignore")
    fields, found = {}, []
    with ThreadPoolExecutor(8) as pool:
        for name, files in (("ours", sys.argv[2:at]), ("theirs", sys.argv[at + 1:])):
            each = list(pool.map(lambda path: of_file(path, what == "but-z"), files))
            count, total = sum(one[1] for one in each), sum(one[2] for one in each) % 2**64
            found.append(({one[0] for one in each}, count, total))
            fields |= {f"{name}_points": count, f"{name}_hash": f"{total:016x}",
                       f"{name}_z": sum(one[3] for one in each)}
    fields["same_points"] = "yes" if found[0] == found[1] and found[0][1] else "no"
    print("CHECK", *(f"{name}={value}" for name, value in fields.items()))


if __name__ == "__main__":
    main()
