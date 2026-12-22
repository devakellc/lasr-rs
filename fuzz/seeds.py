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

  The fourth, `long_wkt_64k.las`, holds in an extended record a WKT of
  159,992 bytes, more than the 100,000 that are parsed (crs::MAX_PARSED_WKT,
  D75), of nodes in nodes: parsed, it would take 54 times its length. The
  seed `crs/long.wkt` is that text for the target `crs`, whose other seeds
  here, `crs/*.keys`, are the key directories of the synthetic fixtures. The
  fifth, `two_wkt_64k.las`, has a WKT in an ordinary record, which is the CRS,
  and one that is too long in an extended record, which is not.

  `budget_*` are not seeds: they cost the most memory for their size, of
  the files known, and the budgets of src/las.rs stand on them. The tests of
  the fuzz package run them. They take 10 to 30 ms a run under libFuzzer,
  against 1 ms for most seeds, and the inputs it makes of them would take
  most of its time.

Every LAS file opens, and its points read. They are made from the headers and
points of two synthetic fixtures, byte by byte.
"""

import struct
import sys
from pathlib import Path

ROOT = Path(__file__).resolve().parent.parent
SEEDS = ROOT / "fuzz" / "seeds"
SYNTHETIC = ROOT / "tests" / "data" / "synthetic"
FORMATS = SYNTHETIC / "formats"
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


def values_wkt(count: int) -> bytes:
    """A WKT node of `count` children of one digit, 2 bytes of text each."""
    return b"A[" + b"1," * (count - 1) + b"1]"


# 62 WKT nodes, each in the one before: 3 bytes of text each and a list of
# four children.
NESTED = b"A[" * 62 + b"1" + b"]" * 62


def key_directories() -> dict:
    """The GeoTIFF key directories of the CRS fixtures, by their names."""
    found = {}
    for path in sorted((SYNTHETIC / "crs").glob("*.las")):
        data = path.read_bytes()
        at = struct.unpack_from("<H", data, 94)[0]
        for _ in range(struct.unpack_from("<I", data, 100)[0]):
            record_id, length = struct.unpack_from("<HH", data, at + 18)
            keys = data[at + 54:at + 54 + length]
            if record_id == 34735 and keys not in found.values():
                found[f"crs/{path.stem}.keys"] = keys
            at += 54 + length
    return found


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
    long = b"A[" + (NESTED + b",") * 851 + b"1]"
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
        "long_wkt_64k.las": las(
            las14, [], 10, 0, [evlr(PROJECTION, 2112, long)]),
        "crs/long.wkt": long,
        "two_wkt_64k.las": las(
            las14, [vlr(PROJECTION, 2112, WKT)], 10, 0,
            [evlr(PROJECTION, 2112, WKT.ljust(100001, b" "))]),
        **key_directories(),
        # The most for its size: children one more than a power of two, so
        # that their list has just grown and its old block is still there.
        "crs/budget_values.wkt": values_wkt(16385),
        # The most of all that are parsed, in just under 100,000 bytes: the
        # same for the root, whose first children are nodes in nodes.
        "crs/budget_nodes.wkt":
            b"A[" + (NESTED + b",") * 183 + b"1," * (32768 - 183) + b"1]",
        "budget_descriptors.las": las(las12, descriptors(opaque), 1,
                                      len(opaque)),
        # Points that cost the most under that limit: records of 20 bytes
        # with 16 attributes of 8 bytes that read as 0.
        "budget_points.las": las(
            las12, descriptors(unbacked[:16]),
            (WINDOW - 227 - 54 - 16 * 192) // 20),
        "budget_wkt.las": las(
            las12, [vlr(PROJECTION, 2112, values_wkt(16385))], 1),
    }


def main() -> int:
    if sys.argv[1:] not in ([], ["--check"]):
        sys.exit(__doc__)
    made = seeds()
    if not sys.argv[1:]:
        (SEEDS / "crs").mkdir(parents=True, exist_ok=True)
        for name, data in made.items():
            (SEEDS / name).write_bytes(data)
    there = {p.relative_to(SEEDS).as_posix(): p.read_bytes()
             for p in SEEDS.rglob("*") if p.is_file()}
    wrong = sorted(n for n in made.keys() | there.keys()
                   if made.get(n) != there.get(n))
    if wrong:
        sys.exit(f"fuzz/seeds is not what fuzz/seeds.py writes: {wrong}")
    print(f"fuzz/seeds: {len(made)} files, "
          f"{sum(map(len, made.values()))} bytes")
    return 0


if __name__ == "__main__":
    sys.exit(main())
