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

  `laz_*.laz` are for the target of the LAZ reader. Their chunks are zeros
  after the first point, which decode to the same point again and again,
  hundreds a byte: `laz_deep.laz` holds more points in a chunk than the body
  reaches into, in records long enough that keeping those before a range is
  seen, `laz_deep_no_table.laz` the same without a chunk table.
  `laz_table_past_64k.laz` has a chunk table longer than the 64 KiB that the
  reader asks for at once (file.rs, TABLE_READ): as the point data hold 20
  bytes at least for each chunk, no such file is shorter than 400 KB.
  `laz_extra_60000.laz` has more extra bytes a point than are read, and is
  refused: without the limit it takes 139 MB to read one point.
  `laz_counts_disagree.laz`, of one point, has a legacy count of 2: opening it
  reads its chunk table, whose models take more than all else of so small a
  file, so that it is the nearest here to the budget of opening.
  `laz_items_65535.laz`, whose LASzip record counts items that it does not
  hold, is refused before the crate `laz` makes room for them.

  `budget_*` are not seeds: they cost the most memory for their size, of
  the files known, and the budgets of src/las.rs stand on them. The tests of
  the fuzz package run them. They take 10 to 30 ms a run under libFuzzer,
  against 1 ms for most LAS seeds, and the inputs it makes of them would take
  most of its time. `budget_laz_extra.laz` has the most extra bytes a point
  that are read, and noise that meets the four scanner channels, for each of
  which the decoder makes its models; `budget_laz_units.laz` has the most
  chunks for its size.

  `ept/` holds those of the EPT reader. In `pages.json` the pages of a dataset
  follow one another, `;` between them, as the target reads them; no page of
  the fixtures points to more than one. `nodes.json` is long enough for a tree
  of its values to fail the budget. `budget_nodes.json`, `budget_pages.json`
  and `budget_only_pages.json` list the most nodes, pages or both for their
  size;
  `budget_text.json` and `budget_info_wkt.json` hold the WKT that costs the
  most to decode and to parse. In `info_schema_64k.json` most of the text is
  values that the reader passes over: a tree of them fails its budget.

  The `*.vpc` files are those of the target of virtual point clouds, and
  every one is read: every form of what is read; many values that are not,
  of which a tree takes 16 times the text and more; a WKT longer than those
  that are parsed; and, not seeds, the WKT and the features that cost the
  most.

  `s3_*.aws` are shared files of AWS, `s3_*.json` answers of a credential
  endpoint (IO-19), with keys made for this. `s3_names_64k.aws` has long names
  of a section and of a setting with thousands of short settings under them:
  its cost is out of proportion if any of them takes a copy of the long name.
  `budget_*.aws` and `budget_*.json` cost the most for their size, as above.

Every LAS and LAZ file opens, and its points read, but for the two that are
refused. They are made from the headers and points of two synthetic fixtures,
byte by byte, and the chunk tables with the arithmetic coder of LASzip (`Encoder`).
"""

import json
import random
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


class Model:
    """An adaptive model of LASzip's arithmetic coder
    (`ArithmeticModel::update` in arithmeticmodel.cpp)."""

    def __init__(self, symbols: int):
        self.count = [1] * symbols
        self.total, self.cycle = 0, symbols
        self.update()
        self.left = self.cycle = (symbols + 6) >> 1

    def update(self):
        self.total += self.cycle
        if self.total > 1 << 15:
            self.count = [(c + 1) >> 1 for c in self.count]
            self.total = sum(self.count)
        scale, low, self.start = (1 << 31) // self.total, 0, []
        for c in self.count:
            self.start.append((scale * low) >> 16)
            low += c
        self.left = self.cycle = min((5 * self.cycle) >> 2,
                                     (len(self.count) + 6) << 3)


class Encoder:
    """LASzip's arithmetic coder and its compressor of 32-bit integers
    (arithmeticencoder.cpp, integercompressor.cpp), for chunk tables."""

    def __init__(self, contexts: int):
        self.out, self.base, self.length = bytearray(), 0, (1 << 32) - 1
        self.k = [Model(33) for _ in range(contexts)]
        self.high = [Model(1 << min(k, 8)) for k in range(1, 33)]
        # The model of one bit: zeros, bits, bits to its update, its cycle.
        self.zeros, self.seen, self.left, self.cycle = 1, 2, 4, 4
        self.probability = 1 << 12

    def narrow(self, low: int, length: int):
        """The interval becomes the `length` from `low` in it."""
        self.base, self.length = self.base + low, length
        if self.base >> 32:
            self.base &= (1 << 32) - 1
            at = len(self.out) - 1
            while self.out[at] == 255:
                self.out[at] = 0
                at -= 1
            self.out[at] += 1
        while self.length < 1 << 24:
            self.out.append(self.base >> 24)
            self.base = (self.base << 8) & ((1 << 32) - 1)
            self.length = (self.length << 8) & ((1 << 32) - 1)

    def symbol(self, model: Model, s: int):
        if s == len(model.count) - 1:
            low = model.start[s] * (self.length >> 15)
            self.narrow(low, self.length - low)
        else:
            step = self.length >> 15
            low = model.start[s] * step
            self.narrow(low, model.start[s + 1] * step - low)
        model.count[s] += 1
        model.left -= 1
        if model.left == 0:
            model.update()

    def bits(self, n: int, value: int):
        if n > 19:
            step = self.length >> 16
            self.narrow((value & 0xFFFF) * step, step)
            n, value = n - 16, value >> 16
        step = self.length >> n
        self.narrow(value * step, step)

    def bit_0(self):
        """A bit 0 with its model (`ArithmeticBitModel::update`)."""
        self.narrow(0, self.probability * (self.length >> 13))
        self.zeros += 1
        self.left -= 1
        if self.left:
            return
        self.seen += self.cycle
        if self.seen > 1 << 13:
            self.seen, self.zeros = (self.seen + 1) >> 1, (self.zeros + 1) >> 1
            self.seen += self.zeros == self.seen
        self.probability = (self.zeros * ((1 << 31) // self.seen)) >> 18
        self.left = self.cycle = min((5 * self.cycle) >> 2, 64)

    def integer(self, before: int, value: int, context: int):
        c = (value - before + (1 << 31)) % (1 << 32) - (1 << 31)
        k = (-c if c <= 0 else c - 1).bit_length()
        self.symbol(self.k[context], k)
        if k == 0:
            # A bit with a model of its own, which keeps the first half of
            # the interval for 0: only a run of equal sizes is written here.
            assert c == 0
            self.bit_0()
        if k in (0, 32):
            return
        c = c - 1 if c >= 0 else c + (1 << k) - 1
        low = max(k - 8, 0)
        self.symbol(self.high[k - 1], c >> low)
        if low:
            self.bits(low, c & ((1 << low) - 1))

    def done(self) -> bytes:
        if self.length > 1 << 25:
            self.narrow(1 << 24, 1 << 23)
            return bytes(self.out) + bytes(3)
        self.narrow(1 << 23, 1 << 15)
        return bytes(self.out) + bytes(2)


def chunk_table(chunks: list, variable: bool) -> bytes:
    """The chunk table of these (points, bytes)."""
    encoder, before = Encoder(2), (0, 0)
    for chunk in chunks:
        if variable:
            encoder.integer(before[0], chunk[0], 0)
        encoder.integer(before[1], chunk[1], 1)
        before = chunk
    return struct.pack("<II", 0, len(chunks)) + encoder.done()


def laz(fixture: str, extra: int, chunk_size: int, points: int,
        chunks: list, table: bool = True) -> bytes:
    """A LAZ file of point format 0 or 6 with the header of a synthetic
    fixture, whose chunks are these (points, bytes); without `table`, that
    of a compressor that was interrupted."""
    layered = fixture.endswith("pdrf6.las")
    items = [(10, 30, 3), (14, extra, 3)] if layered else [(6, 20, 2),
                                                           (0, extra, 2)]
    items = items[:2 if extra else 1]
    record = struct.pack("<HHBBHIIqqH", 3 if layered else 2, 0, 3, 4, 3, 0,
                         chunk_size, -1, -1, len(items))
    record += b"".join(struct.pack("<HHH", *item) for item in items)
    out = bytearray(las(fixture, [vlr(b"laszip encoded", 22204, record)], 0,
                        extra))
    out[104] |= 0x80
    if layered:
        struct.pack_into("<Q", out, 247, points)
    else:
        struct.pack_into("<I", out, 107, points)
    start, data = len(out), b"".join(c[1] for c in chunks)
    end = start + 8 + len(data)
    out += struct.pack("<q", end if table else start) + data
    if table:
        out += chunk_table([(n, len(c)) for n, c in chunks],
                           chunk_size == 0xFFFFFFFF)
    return bytes(out)


def layered(points: int, extra: int, xy: bytes) -> bytes:
    """A layered chunk of format 6: a point of zeros raw, the count, the
    sizes of the layers, and the first alone, of the changes, X and Y."""
    return (bytes(30 + extra) + struct.pack("<II", points, len(xy))
            + bytes(4 * (8 + extra)) + xy)


def laz_seeds() -> dict:
    las12, las14 = "las1.2_pdrf0.las", "las1.4_pdrf6.las"
    random.seed(6)
    noise = random.randbytes(400)
    # Chunks of 20 or 22 bytes: a point raw and nothing, but for the first,
    # which holds the 10 points that the header counts. The points of the
    # others, any number, are what makes the table long.
    many = [(1000, bytes(64))] + [
        (random.randrange(1 << 31), bytes(20 + 2 * (i % 2)))
        for i in range(17_000)]
    long_table = laz(las12, 0, 0xFFFFFFFF, 10, many)
    assert len(chunk_table([(n, len(c)) for n, c in many], True)) > WINDOW
    items = bytearray(laz(las12, 0, 1000, 1, [(1, bytes(24))]))
    struct.pack_into("<H", items, 227 + 54 + 32, 65535)
    disagree = bytearray(laz(las14, 0, 1000, 1, [(1, layered(1, 0, bytes(8)))]))
    struct.pack_into("<I", disagree, 107, 2)
    return {
        "laz_deep.laz": laz(las14, 256, 200_000, 100_000, [
            (100_000, layered(100_000, 256, bytes(1024)))]),
        "laz_deep_no_table.laz": laz(las12, 0, 50_000, 120_000, [
            (0, bytes(8192))], table=False),
        "laz_table_past_64k.laz": long_table,
        "laz_items_65535.laz": bytes(items),
        "laz_counts_disagree.laz": bytes(disagree),
        "laz_extra_60000.laz": laz(las12, 60_000, 1000, 1, [
            (1, bytes(60_020 + 64))]),
        "budget_laz_extra.laz": laz(las14, 4096, 1000, 30, [
            (30, layered(30, 4096, noise))]),
        # One more chunk than a size at which the list of units grows.
        "budget_laz_units.laz": laz(las12, 0, 1, 8193, [
            (1, bytes(24))] * 8193),
    }


def ept_seeds() -> dict:
    # Keys of one digit a number, the shortest there are, then longer ones.
    keys = sorted(("%d-%d-%d-%d" % (d, x, y, z) for d in range(10)
                   for x in range(min(12, 2 ** d))
                   for y in range(min(12, 2 ** d))
                   for z in range(min(12, 2 ** d))), key=len)
    page = {
        # Pages below pages, two that lead to one, and a node in two of them.
        "pages": [{"0-0-0-0": 5, "1-0-0-0": -1, "1-1-1-1": -1, "2-1-1-1": 9},
                  {"1-0-0-0": 7, "2-0-0-0": -1, "2-1-1-1": 8},
                  {"1-1-1-1": 0, "2-3-3-3": 3},
                  {"2-0-0-0": 1e3, "31-0-0-536870911": 1}],
        # Long enough for a tree of it to fail the budget.
        "nodes": [dict.fromkeys(keys[:1500], 1)],
        # One more than a size at which the set of nodes grows.
        "budget_nodes": [dict.fromkeys(keys[:7169], 1)],
        "budget_pages": [{k: 1 if i % 2 else -1
                          for i, k in enumerate(keys[1:7171], 1)}],
        "budget_only_pages": [dict.fromkeys(keys[1:7170], -1)],
    }
    made = {f"ept/{name}.json": b";".join(
        json.dumps(p, separators=(",", ":")).encode() for p in pages)
        for name, pages in page.items()}
    least = {"dataType": "laszip", "bounds": [0, 0, 0, 1, 1, 1]}

    def info(more: dict) -> bytes:
        return json.dumps(least | more, separators=(",", ":")).encode()
    return made | {
        "ept/info_codes.json": info({
            "boundsConforming": [0.1, 0.2, 0.3, 0.5, 0.5, 0.5], "points": 1e3,
            "srs": {"authority": "EPSG", "horizontal": 26917,
                    "vertical": "5703", "wkt": ""}}),
        # A text whose every character is escaped, just past a size at which
        # the text it is decoded into grows.
        "ept/budget_text.json": info({
            "srs": {"wkt": "\"" * ((32 << 10) + 1)}}),
        "ept/budget_info_wkt.json": info({
            "srs": {"wkt": "A[" + "1," * 16384 + "1]"}}),
        # Values that are not read: a tree of them would hold 32 bytes for 2.
        "ept/info_schema_64k.json": info({"schema": [1] * (32 << 10)}),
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
    long = b"A[" + (NESTED + b",") * 851 + b"1]"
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
        **laz_seeds(),
        **ept_seeds(),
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
        (SEEDS / "ept").mkdir(parents=True, exist_ok=True)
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
