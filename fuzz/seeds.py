#!/usr/bin/env python3
"""The seeds of the fuzz targets that no fixture gives: fuzz/seeds/ (QR-8).

  seeds.py           write them
  seeds.py --check   fail if the committed files are not what this writes
                     (continuous integration)

The other seeds are the fixtures of tests/data. These are files that libFuzzer
does not find from those in a run of minutes, or at all.

  Two of the seeds, `*_64k.las`, reach past 64 KiB, what the reader asks for
  at once when it opens a file (las::HEADER_READ) and when it lists extended
  records (EVLR_WINDOW). In one the last variable-length records lie there.
  In the other the payload of an extended record ends there, beyond the first
  window, and the header of the next one starts there, which takes a second.

  The third, just below that size, holds as many extra-bytes descriptors
  without bytes, times points, as fit in it: without the limit
  las::MAX_ZERO_ATTRIBUTES its points take 34 bytes per byte of file.

  `form_*.lax` are the forms of an index (IO-48) that no fixture has: with
  intervals of 64 bits, some beyond record 2^32; with a quadtree without
  signature; and with a deep tree, whose cells are on every level.

  `budget_*` are not seeds: they cost the most memory for their size, of
  the files known, and the budgets of src/las.rs stand on them. The tests of
  the fuzz package run them. The LAS files take 10 to 30 ms a run under
  libFuzzer, against 1 ms for most seeds, and the inputs it makes of them
  would take most of its time.

Every LAS file opens, and its points read; they are made from the headers and
points of two synthetic fixtures, byte by byte. Every index is accepted.
"""

import struct
import sys
from pathlib import Path

ROOT = Path(__file__).resolve().parent.parent
SEEDS = ROOT / "fuzz" / "seeds"
FORMATS = ROOT / "tests" / "data" / "synthetic" / "formats"
WINDOW = 64 << 10
PROJECTION = b"LASF_Projection"
SPEC = b"LASF_Spec"
WKT = (b'PROJCS["fuzz",GEOGCS["g",DATUM["d",SPHEROID["s",6378137,298.257]],'
       b'PRIMEM["Greenwich",0],UNIT["degree",0.0174532925199433]],'
       b'UNIT["metre",1],AUTHORITY["EPSG","32617"]]')


def vlr(user: bytes, record_id: int, payload: bytes) -> bytes:
    return struct.pack("<H16sHH32s", 0, user, record_id, len(payload),
                       b"") + payload


def evlr(user: bytes, record_id: int, payload: bytes) -> bytes:
    return struct.pack("<H16sHQ32s", 0, user, record_id, len(payload),
                       b"") + payload


def descriptor(name: bytes, data_type: int, options: int = 0) -> bytes:
    """An extra-bytes descriptor (192 bytes)."""
    return struct.pack("<2xBB32s", data_type, options, name).ljust(192, b"\0")


def descriptors(made: list) -> list:
    """The descriptors as VLRs of at most 341, what a VLR can hold."""
    return [vlr(SPEC, 4, b"".join(made[i:i + 341]))
            for i in range(0, len(made), 341)]


def las(fixture: str, vlrs: list, points: int, extra: int = 0,
        evlrs: list = ()) -> bytes:
    """A file with the header of a synthetic fixture and its first point,
    `points` times, each with `extra` bytes more."""
    source = (FORMATS / fixture).read_bytes()
    header_size, start = struct.unpack_from("<HI", source, 94)
    length = struct.unpack_from("<H", source, 105)[0]
    out = bytearray(source[:header_size]) + b"".join(vlrs)
    struct.pack_into("<II", out, 96, len(out), len(vlrs))
    struct.pack_into("<HI", out, 105, length + extra, points)
    out += (source[start:start + length] + bytes(extra)) * points
    if header_size >= 375:
        struct.pack_into("<QIQ", out, 235, len(out) if evlrs else 0,
                         len(evlrs), points)
    return bytes(out + b"".join(evlrs))


def lax(levels: int, found: list, wide: bool = False, old: bool = False) -> bytes:
    """An index of these cells, (number, intervals with both ends), over a
    square of 64 m; each interval counts one point."""
    tree = b"" if old else b"LASQ" + struct.pack("<I", 0)
    out = [b"LASX", struct.pack("<I", 0), b"LASS", struct.pack("<I", 0), tree,
           struct.pack("<3I4f", levels, 0, 0, 0, 64, 0, 64),
           b"LASV", struct.pack("<2I", int(wide), len(found))]
    number = "Q" if wide else "I"
    for cell, intervals in found:
        out.append(struct.pack(f"<2I{number}", cell, len(intervals),
                               len(intervals)))
        out += [struct.pack(f"<2{number}", *i) for i in intervals]
    return b"".join(out)


def first_cell(level: int) -> int:
    """The number of the first cell of a level."""
    return (4**level - 1) // 3


def indexes() -> dict:
    far = 2**32
    few = [(1, [(0, 9), (2000, 2009)]), (9, [(10, 19)]), (10, [(20, 1999)])]
    # In each level the last quarter is cut again: the others are cells.
    deep = [(first_cell(level) + 4**level - 4 + q, [(3 * level + q,) * 2])
            for level in range(1, 16) for q in range(3)]
    return {
        # Up to the last record that an interval can end at.
        "form_wide.lax": lax(2, few + [(20, [(far - 5, far + 5),
                                             (2**64 - 9, 2**64 - 2)])],
                             wide=True),
        "form_old.lax": lax(2, few, old=True),
        "form_deep.lax": lax(15, deep),
        # One more than a power of two, at which the lists grow.
        "budget_cells.lax": lax(8, [(first_cell(8) + i, [])
                                    for i in range(4097)]),
        "budget_intervals.lax": lax(8, [(first_cell(8),
                                         [(2000 * i,) * 2 for i in range(4097)])]),
    }


def seeds() -> dict:
    las12, las14 = "las1.2_pdrf0.las", "las1.4_pdrf6.las"
    amplitude = descriptor(b"Amplitude", 3)
    # The most descriptors times points in 64 KiB: half the file each.
    unbacked = [descriptor(b"d%d" % i, 10) for i in range(170)]
    records = descriptors(unbacked)
    room = WINDOW - 227 - len(b"".join(records))
    # Opaque bytes, whose descriptor is kept, under names and descriptions
    # that are not UTF-8: each byte becomes three. Just past a size at which
    # the lists of the reader grow.
    opaque = [struct.pack("<2xBB32s124x32s", 0, 1,
                          b"%05d" % i + b"\xff" * 27, b"\xff" * 32)
              for i in range(376)]
    return {
        # A WKT across the 64 KiB, then the descriptor of the extra bytes.
        "records_past_64k.las": las(
            las12, [vlr(b"fuzz", 1, bytes(65000)),
                    vlr(PROJECTION, 2112, WKT.ljust(600, b" ")),
                    vlr(SPEC, 4, amplitude)], 10, 2),
        # The first window ends within the payload of the second record, and
        # the third starts beyond it.
        "extended_past_64k.las": las(
            las14, [], 10, 2,
            [evlr(b"fuzz", 1, bytes(65000)),
             evlr(PROJECTION, 2112, WKT.ljust(600, b" ")),
             evlr(SPEC, 4, amplitude)]),
        "zero_columns_64k.las": las(las12, records, room // 20),
        "budget_descriptors.las": las(las12, descriptors(opaque), 1,
                                      len(opaque)),
        # Points that cost the most under that limit: records of 20 bytes
        # with 16 attributes of 8 bytes that read as 0.
        "budget_points.las": las(
            las12, descriptors(unbacked[:16]),
            (WINDOW - 227 - 54 - 16 * 192) // 20),
        # A child of a WKT node in 2 bytes, one more than a power of two.
        "budget_wkt.las": las(
            las12, [vlr(PROJECTION, 2112, b"A[" + b"1," * 16384 + b"1]")], 1),
    }


def main() -> int:
    if sys.argv[1:] not in ([], ["--check"]):
        sys.exit(__doc__)
    made = seeds() | indexes()
    if not sys.argv[1:]:
        SEEDS.mkdir(exist_ok=True)
        for name, data in made.items():
            (SEEDS / name).write_bytes(data)
    there = {p.name: p.read_bytes() for p in SEEDS.glob("*")}
    wrong = sorted(n for n in made.keys() | there.keys()
                   if made.get(n) != there.get(n))
    if wrong:
        sys.exit(f"fuzz/seeds is not what fuzz/seeds.py writes: {wrong}")
    print(f"fuzz/seeds: {len(made)} files, "
          f"{sum(map(len, made.values()))} bytes")
    return 0


if __name__ == "__main__":
    sys.exit(main())
