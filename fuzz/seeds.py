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

Every LAS file opens, and its points read. They are made from the headers
and points of two synthetic fixtures, byte by byte.

  `s3_*.aws` are shared files of AWS, `s3_*.json` answers of a credential
  endpoint (IO-19), with keys made for this. `s3_names_64k.aws` has long names
  of a section and of a setting with thousands of short settings under them:
  its cost is out of proportion if any of them takes a copy of the long name.
  `budget_*.aws` and `budget_*.json` cost the most for their size, as above.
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


SHARED_FILE = b"""\
# made for the fuzz targets
[default]
region = us-east-2
aws_access_key_id = MADEUPID
aws_secret_access_key = made/up+key=
aws_session_token = made/up+token==

[profile dev]
sso_session = my-sso
services = local
s3 =
    max_concurrent_requests=10
    endpoint_url = http://localhost
[sso-session my-sso]
sso_region = us-east-1
[services local]
s3 =
  endpoint_url = http://localhost:9000
[profile "with space"]
credential_process = /bin/x --option
  continued
"""

ANSWER = (b'{"Code":"Success","LastUpdated":"2012-04-26T16:39:16Z",'
          b'"Type":"AWS-HMAC","AccessKeyId":"MADEUPID",'
          b'"SecretAccessKey":"made/up+key=","Token":"made/up+token==",'
          b'"Expiration":"2017-05-17T15:09:54.5+02:00","Other":[1,{"a":null}]}')


def fill(size: int, line) -> bytes:
    """line(0), line(1)... as long as they fit in `size` bytes."""
    out = bytearray()
    for i in range(size):
        more = line(i)
        if len(out) + len(more) > size:
            break
        out += more
    return bytes(out)


def s3_seeds() -> dict:
    long = b"a" * (WINDOW // 4)
    setting = lambda i: b"%x=\n" % i
    nested = lambda i: b" %x=\n" % i
    deep = b'{"":' * 120 + b"0" + b"}" * 120 + b","
    return {
        "s3_shared_file.aws": SHARED_FILE,
        "s3_windows.aws": b"\xef\xbb\xbf" + SHARED_FILE.replace(b"\n",
                                                                b"\r\n"),
        "s3_names_64k.aws": (b"[" + long + b"]\n" + fill(WINDOW // 4, setting)
                             + b"z" + long + b"=\n"
                             + fill(WINDOW // 4 - 8, nested)),
        # A node of a map for each section, and one for its nested setting.
        "budget_sections.aws": fill(WINDOW, lambda i: b"[%x]\na=\n b=\n" % i),
        "s3_answer.json": ANSWER,
        "s3_container.json": (b'{"AccessKeyId":"MADEUPID",'
                              b'"SecretAccessKey":"key","Token":"token",'
                              b'"Expiration":"2017-05-17T15:09:54Z"}'),
        # A token that goes on with a line end, which no header may hold.
        "s3_continued.aws": (b"[default]\naws_access_key_id = MADEUPID\n"
                             b"aws_secret_access_key = key\n"
                             b"aws_session_token = to\n  ken\n"),
        "s3_refused_line_end.json": ANSWER.replace(b"token==", b"to\\nken"),
        "s3_refused_failed.json": (b'{"Code" : "Failed", '
                                   b'"Message" : "\\u00e9"}'),
        # Objects of one member, one in the other.
        "budget_objects.json": (
            b'{"AccessKeyId":"A","SecretAccessKey":"S","x":['
            + deep * ((WINDOW - 50) // len(deep)) + b"0]}"),
    }


def main() -> int:
    if sys.argv[1:] not in ([], ["--check"]):
        sys.exit(__doc__)
    made = seeds() | s3_seeds()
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
