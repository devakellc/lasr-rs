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

  `budget_*.las` are not seeds: they cost the most memory for their size, of
  the files known, and the budgets of src/las.rs stand on them. The tests of
  the fuzz package run them. They take 10 to 30 ms a run under libFuzzer,
  against 1 ms for most seeds, and the inputs it makes of them would take
  most of its time.

  The `*.vpc` files are those of the target of virtual point clouds, and
  every one is read: every form of what is read; many values that are not,
  of which a tree takes 16 times the text and more; a WKT longer than those
  that are parsed; and, not seeds, the WKT and the features that cost the
  most.

Every LAS file opens, and its points read. They are made from the headers and
points of two synthetic fixtures, byte by byte.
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


def feature(more: str, href: str = "a") -> str:
    """The shortest feature of a virtual point cloud, with more properties."""
    return ('{"type":"Feature","stac_version":"1.0","assets":{"":{"href":"'
            + href + '"}},"properties":{"pc:count":1,"proj:bbox":[0,0,1,1]'
            + more + "}}")


def vpc(features: list) -> bytes:
    return ('{"type":"FeatureCollection","features":[' + ",".join(features)
            + "]}").encode()


def clouds() -> dict:
    """Virtual point clouds (IO-46)."""
    wkt = WKT.decode().replace('"', '\\"')
    forms = [
        feature(',"proj:epsg":32617,"index:indexed":true,"proj:wkt2":"'
                + wkt + '"', "https://h.example/a.copc.laz?sig=1"),
        feature(',"proj:epsg":4326,"index:indexed":false,"datetime":null',
                "../b/./a.laz"),
        feature(',"proj:wkt2":"VERT_CS[\\"v\\"]","proj:epsg":4326', "s3://bkt/a"),
        feature(',"proj:wkt2":"nonsense"'),
        feature(',"proj:epsg":26917,"proj:code":"EPSG:3005"'),
        feature(',"proj:code":"ESRI:102001"'),
        # The last code that 32 bits hold, and the first that they do not.
        feature(',"proj:code":"EPSG:4294967295"'),
        feature(',"proj:code":"EPSG:4294967296"'),
        feature(',"proj:code":"EPSG:3005","proj:wkt2":null,"proj:epsg":0'),
        feature(',"proj:projjson":{"id":{"authority":"EPSG","code":3005}}'),
        '{"type":"Feature","stac_version":"1.1.0-rc.1","assets":{"b":{"href":'
        '"b","roles":["x","data"]},"a":{"href":"\\u0061","roles":["data"]}},'
        '"properties":{"pc:count":1e3,"proj:bbox":[0,0,-1.5,1,1,2e0]}}',
        '{"type":"Feature","stac_version":"1.0.0","assets":{"o":{"href":"o"},'
        '"data":{"href":"d"}},"properties":{"pc:count":0,"proj:bbox":[1,0]}}',
        # Assets of one name: the last counts, with or without the role.
        '{"type":"Feature","stac_version":"1.0","assets":{"b":{"href":"x",'
        '"roles":["data"]},"\\u0062":{"href":"y"},"c":{"href":"z","roles":'
        '["data"]}},"properties":{"pc:count":1,"proj:code":"EPSG:26917+5703"}}',
        '{"type":"Feature","stac_version":"1.0.0","assets":{"data":{"href":'
        '"d"}},"properties":{"datetime":7}}',
    ]
    # On its own, as the review found that it made the parser and the target
    # disagree.
    same_name = ('{"type":"Feature","stac_version":"1.0","assets":{"b":{"href":'
                 '"x","roles":["data"]},"b":{"href":"y"}},"properties":'
                 '{"pc:count":1,"proj:bbox":[0,0,1,1]}}')
    return {
        "vpc_same_name.vpc": vpc([same_name]),
        "vpc_forms.vpc": vpc(forms),
        "vpc_values_64k.vpc": vpc([feature(',"x":[' + "0," * 40000 + "0]")]),
        "vpc_wkt_200k.vpc": vpc(
            [feature(',"proj:wkt2":"' + wkt.replace(
                "UNIT[", "A[" + "1," * 100000 + "1],UNIT[", 1) + '"')]),
        # Both just past a power of two, at which the lists grow.
        "budget_features.vpc": vpc(
            ['{"type":"Feature","stac_version":"1.0","assets":{"":{"href":"a"}},'
             '"properties":{"proj:epsg":%d}}' % (i + 1) for i in range(513)]),
        "budget_wkt.vpc": vpc(
            [feature(',"proj:wkt2":"A[' + "1," * 16384 + '1]"')]),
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
    return clouds() | {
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
    made = seeds()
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
