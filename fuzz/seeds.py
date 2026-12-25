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
  the files known, and the budgets of src/ stand on them. The tests of
  the fuzz package run them. The LAS and LAZ files take 10 to 30 ms a run under libFuzzer,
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

  `copc_*.laz` and `budget_copc_*.laz` are for the target of the COPC
  reader. `copc_pages_31_deep.laz` has a page at every depth a key can have,
  each reached from the one above it, as deep as a hierarchy can be.
  `budget_copc_nodes.laz` has the most nodes for its size, of one byte each,
  whose points do not decode, and `budget_copc_pages.laz` the most pages, of
  one entry each: what the reader keeps of a hierarchy is the largest beside
  them.

  `form_*.lax` are the forms of an index (IO-48) that no fixture has: with
  intervals of 64 bits, some beyond record 2^32; with a quadtree without
  signature; and with a deep tree, whose cells are on every level.

  `budget_*.tif` are GeoTIFF files (IO-59) that cost the most to open for their
  size: one with as many tags, one whose GeoTIFF keys, of all three kinds, are
  read from the same bytes; and one with a strip that a ZSTD block of 4 bytes
  unpacks to 128 KiB, whose frame says that its copies reach back 128 MiB.

  The `*.vpc` files are those of the target of virtual point clouds, and
  every one is read: every form of what is read; many values that are not,
  of which a tree takes 16 times the text and more; a WKT longer than those
  that are parsed; and, not seeds, the WKT and the features that cost the
  most.

  `s3_*.aws` are shared files of AWS, `s3_*.json` answers of a credential
  endpoint (IO-19), with keys made for this, `s3_*.xml` errors of S3 (IO-21). `s3_names_64k.aws` has long names
  of a section and of a setting with thousands of short settings under them:
  its cost is out of proportion if any of them takes a copy of the long name.
  `budget_*.aws` and `budget_*.json` cost the most for their size, as above.

  `filter_*.txt` and `metric_*.txt` are the texts of filters and the names of
  metrics, one a line; those named `refused` hold one that is no filter or no
  metric. `budget_*.txt` cost the most for their size.

Every LAS and LAZ file opens, and its points read, but for the two that are
refused and the budgets of the COPC reader, whose hierarchies only are read,
and every index is accepted. They are made from the headers and points
of two synthetic fixtures, byte by byte, and the chunk tables with the
arithmetic coder of LASzip (`Encoder`).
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


def tiff(tags: list, data: bytes) -> bytes:
    """A classic little-endian TIFF file of these tags, `(number, type, count,
    value)`, and `data` behind them, from where a value of None points."""
    end = 8 + 2 + 12 * len(tags) + 4
    out = b"II*\0" + struct.pack("<IH", 8, len(tags))
    for number, kind, count, value in tags:
        out += struct.pack("<HHII", number, kind, count, end if value is None else value)
    return out + bytes(4) + data


def rasters() -> dict:
    place = [(33550, 12, 2, None), (33922, 12, 6, None)]
    one = struct.pack("<6d", 1, 1, 1, 1, 1, 1)
    cell = [(256, 3, 1, 1), (257, 3, 1, 1), (258, 3, 1, 8), (273, 4, 1, 8),
            (279, 4, 1, 1), *place]
    keys = 65532
    strip = b"\x28\xb5\x2f\xfd\x00" + bytes([17 << 3])
    strip += (128 << 13 | 1 << 1 | 1).to_bytes(3, "little") + b"\x07"
    side = 2**30
    return {
        "budget_tags.tif": tiff(cell + [(1000 + i, 3, 1, 0) for i in range(16500)], one),
        "budget_keys.tif": tiff(
            cell + [(34735, 3, keys, None), (34736, 12, keys // 4, None),
                    (34737, 2, keys, None)],
            one + struct.pack("<4H", 1, 1, 0, keys // 4 - 1)
            + b"\x01" * (2 * keys)),
        "budget_strip.tif": tiff(
            [(256, 3, 1, 512), (257, 3, 1, 256), (258, 3, 1, 8), (259, 3, 1, 50000),
             (273, 4, 1, None), (279, 4, 1, len(strip)), (33550, 12, 2, 8 + 2 + 12 * 8 + 4 + 16),
             (33922, 12, 6, 8 + 2 + 12 * 8 + 4 + 16)],
            strip.ljust(16, b"\0") + one),
        # A tile that is not compressed, of 16 bands and 2^64 bytes: 0 in 64 bits.
        "refused_tile.tif": tiff(
            [(256, 4, 1, side), (257, 4, 1, side), (258, 3, 1, 8), (277, 3, 1, 16),
             (322, 4, 1, side), (323, 4, 1, side), (324, 4, 1, 8), (325, 4, 1, 100),
             *place],
            one),
    }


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

    def bit(self, one: int):
        """A bit with its model (`ArithmeticBitModel::update`)."""
        low = self.probability * (self.length >> 13)
        self.narrow(*((low, self.length - low) if one else (0, low)))
        self.zeros += not one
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
            self.bit(c)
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


def copc(count: int, pages: list, points: bytes) -> bytes:
    """A COPC file of `count` points with the header of a synthetic fixture,
    and these bytes as its points. Each page is a list of (key, offset, size, count), the root
    page first, one after the other after the points; the offset of a node
    counts from the first byte of the points, and that of a page, for a
    count of -1, is its number."""
    record = struct.pack("<HHBBHIIqqHHHH", 3, 0, 3, 4, 3, 0, 0xFFFFFFFF, -1,
                         -1, 1, 10, 30, 3)
    vlrs = [vlr(b"copc", 1, bytes(160)), vlr(b"laszip encoded", 22204, record)]
    out = bytearray(las("las1.4_pdrf6.las", vlrs, 0))
    out[104] |= 0x80
    first = len(out) + 8
    # An interrupted compressor: nothing here reads the chunk table.
    out += struct.pack("<q", len(out)) + points
    places, at = [], len(out) + 60
    for page in pages:
        places.append((at, 32 * len(page)))
        at += 32 * len(page)
    body = b"".join(
        struct.pack("<iiiiQii", *key, *places[offset], n) if n == -1
        else struct.pack("<iiiiQii", *key, first + offset, size, n)
        for page in pages for key, offset, size, n in page)
    struct.pack_into("<QIQ", out, 235, len(out), 1, count)
    struct.pack_into("<5dQQ2d", out, 375 + 54, 400_010, 3_000_010, 100, 16, 1,
                     *places[0], 0, 0)
    return bytes(out + evlr(b"copc", 1000, body))


def copc_seeds() -> dict:
    def node(i: int, depth: int = 13) -> tuple:
        return (depth, i, 0, 0)

    # One node at the bottom of 31 pages, of two points: the first raw, and
    # the changes of the second, zeros.
    chunk = layered(2, 0, bytes(8))
    chain = [[((d + 1, 0, 0, 0), d + 1, 0, -1)] for d in range(31)]
    chain.append([((31, 0, 0, 0), 0, len(chunk), 2)])
    room = (256 << 10) - 1000
    many, paged = room // 33, room // 65
    return {
        "copc_pages_31_deep.laz": copc(2, chain, chunk),
        "budget_copc_nodes.laz": copc(many, [
            [(node(i), i, 1, 1) for i in range(many)]], bytes(many)),
        "budget_copc_pages.laz": copc(paged, [
            [(node(i, 12), i + 1, 0, -1) for i in range(paged)]] + [
            [(node(i, 12), i, 1, 1)] for i in range(paged)], bytes(paged)),
    }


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
        **copc_seeds(),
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
        "s3_moved.xml": (
            b'<?xml version="1.0" encoding="UTF-8"?>\n<Error>'
            b"<Code>AuthorizationHeaderMalformed</Code><Message>The authorization"
            b" header is malformed; the region 'us-east-1' is wrong; expecting"
            b" 'eu-west-3'</Message><Region>eu-west-3</Region>"
            b"<RequestId>MADEUP</RequestId><HostId>made/up=</HostId></Error>"),
        "s3_range.xml": (
            b"<Error><Code>InvalidRange</Code><Message>m</Message>"
            b"<RangeRequested>bytes=100-</RangeRequested>"
            b"<ActualObjectSize>100</ActualObjectSize></Error>"),
        "s3_nested.xml": (
            b'\xef\xbb\xbf<!-- c --><Error xmlns="x"><a><Code>ExpiredToken</Code>'
            b"</a><b/><Code> SlowDown </Code></Error>"),
        # A region that would lead to another host.
        "s3_unknown_region.xml": (b"<Error><Code>Made</Code><Region>evil.example"
                                  b"/x</Region></Error>"),
        # What it says lies past what is read of it.
        "s3_past_64k.xml": (b"<Error><Message>" + b"<a>m</a>" * (WINDOW // 8)
                            + b"</Message><Code>SlowDown</Code></Error>"),
        # Objects of one member, one in the other.
        "budget_objects.json": (
            b'{"AccessKeyId":"A","SecretAccessKey":"S","x":['
            + deep * ((WINDOW - 50) // len(deep)) + b"0]}"),
    }


def name(i: int) -> str:
    """The i-th name of letters that are no alias (appendix A of the
    specification), the shortest first."""
    letters = "BCDEFHJKLMOPQSTUVWXYZbfhjlmqv"
    out = letters[i % len(letters)]
    while i >= len(letters):
        i = i // len(letters) - 1
        out += letters[i % len(letters)]
    return out


def filter_seeds() -> dict:
    """Filters and metrics, one a line (FX-1 to FX-12, FX-16)."""
    conditions = [
        "Z > 2.5", "Z >= 2.5", "z<2.5", "Z <= 2.5", "Intensity == 13",
        "i != 13", "class %in% 1 2 3", "Classification %out% 1 2 3",
        "Z %between% 1 4", "Z %between% 4 1", "Z %outside% 1 4",
        "|ScanAngle| < 6", "|a| %between% 3 12", "Withheld == 1",
        "t_x > 0", "t_x %in% -4.5 0.5 1.5", "foo < 1", "x > 500020",
        "Z < Inf", "t_x != 0.5", "t_x %out% 0.5",
        "r %in% " + " ".join(map(str, range(12)))]
    flags = [
        "-keep_first", "-keep_last", "-keep_single", "-keep_class 1 2",
        "-drop_class 7", "-keep_return 1 2", "-drop_return 3", "-keep_z 0 4",
        "-drop_z_below 1", "-drop_z_above 3.5", "-drop_withheld",
        "-drop_overlap", "-keep_scan_angle -1.5 0.03", "-keep_intensity 3 8",
        # At a value that points hold, in the cloud of the body.
        "-keep_intensity_above 5", "-keep_point_source 1 2",
        "-keep_point_source 1 -keep_point_source 2", "-drop_point_source 3",
        "-keep_class 1 -keep_class 2", "-drop_z_below -inf -drop_z_above .5e1",
        "-keep_class 1 -keep_first -keep_class 1", "-keep_every_nth 2",
        "-depth 3", "head 5"]
    metrics = ["max", "min", "p95", "above2.5", "mean", "z_median", "i_sd",
               "c_mode", "|a|_cv", "gps_time_min", "point_source_id_mode",
               "Z_sum", "r_count", "i_skew", "i_kurt", "t_x_p97.5", "foo_max",
               "t_x_mode", "t_x_mean", "z_p0", "z_p100", "z_above-1e-3",
               "|z|_min"]
    refused = [
        "Z > 5 & Z < 10", "Z %between% 1", "Z %in% 1  2", "Z = 5", "> 5",
        "Z > nan", "-keep_random_fraction 0.1", "-keep_class 40",
        "-keep_first 7", "-translate_z 5", "head 0", "head x > 5",
        "head 5\nhead 6", "-depth 1 -depth 2", "Z < 7 & Z >= -1",
        "0 < Z <= 5", "Z => 5", "-5 < Z <= 10"]
    names = ["z_p99_junk", "z_above820_5", "z_p", "z_p101", "_max", "Z_MAX",
             "", "z_max "]
    made = {
        "filter_both.txt": ["Z > -1.5", "-drop_class 7", "", "i != 3",
                            " -keep_class 1 2 3 -keep_class 4 5", "head 3"],
        # A list searched for each point.
        "filter_list_64k.txt": ["Z %in% " + " ".join(
            str(i / 100) for i in range(11000))],
        # One more than a power of two, at which the lists grow.
        "budget_filter_conditions.txt": ["B<1"] * 2049,
        "budget_filter_attributes.txt": [name(i) + "<1" for i in range(513)],
        "metric_names.txt": metrics,
        "budget_metric_attributes.txt": [name(i) + "_sd" for i in range(1025)],
    }
    # One a seed: several hold together, and keep few points or none, whatever
    # one of them does.
    made |= {f"filter_condition_{i:02}.txt": [t]
             for i, t in enumerate(conditions)}
    made |= {f"filter_flag_{i:02}.txt": [t] for i, t in enumerate(flags)}
    made |= {f"filter_refused_{i:02}.txt": [t] for i, t in enumerate(refused)}
    made |= {f"metric_name_{i:02}.txt": [t] for i, t in enumerate(metrics)}
    made |= {f"metric_refused_{i:02}.txt": [t] for i, t in enumerate(names)}
    return {n: "\n".join(t).encode() for n, t in made.items()}


# Every stage and every key that the reader of pipelines knows, a query of each
# kind, and one key that it does not know.
PIPELINE = b"""\
{"_comment": "made for the fuzz targets",
"processing": {"ncores": [2, 3], "strategy": "nested", "progress": false,
 "verbose": true, "buffer": 5.0, "chunk": 0, "independent_files": false,
 "progress_file": "p", "log_file": "l", "profile_file": "t"},
"pipeline": [
{"algoname": "build_catalog", "files": ["a.las", "s3://bucket/b.laz"],
 "buffer": 5.0, "chunk": 0.0, "noprocess": [false, true], "type": "files",
 "independent_files": false, "filter": [], "output": "", "uid": "c"},
{"algoname": "stop_if", "condition": "outside_bbox", "xmin": 0, "ymin": 1,
 "xmax": 2, "ymax": 3, "uid": "stage-3"},
{"algoname": "stop_if", "condition": "chunk_id_below", "index": 2},
{"algoname": "reader", "xcenter": [1.5, 2], "ycenter": [3, 4],
 "radius": [5, 6], "xmin": 7, "ymin": 8, "xmax": 9, "ymax": 1e1,
 "filter": ["-keep_first", "Z > 1", ""], "output": "", "uid": "r"},
{"algoname": "info", "unknown": [{"a": null}]},
{"algoname": "summarise", "zwbin": 1.5, "iwbin": 25, "metrics": ["z_max",
 "count"], "filter": "Classification == 2"},
{"algoname": "filter", "filter": ["Z %between% 1 2"]},
{"algoname": "edit_attribute", "attribute": "Classification", "value": 2.5},
{"algoname": "add_attribute", "data_type": "double", "name": "A\\u00e9",
 "description": "d", "scale": 0.01, "offset": -5},
{"algoname": "remove_attribute", "name": "A"},
{"algoname": "remove_attributes", "names": ["B", "C"]},
{"algoname": "keep_attributes", "keep": ["Intensity"]},
{"algoname": "add_rgb"}, {"algoname": "remove_rgb"},
{"algoname": "set_crs", "epsg": 26917, "wkt": "PROJCS[\\"x\\"]"},
{"algoname": "nothing", "read": true, "stream": true, "loop": false},
{"algoname": "rasterize", "res": 1, "window": 3.0, "method": ["max", "z_mean"],
 "default_value": -1, "output": "*.tif"},
{"algoname": "triangulate", "uid": "t", "max_edge": -12.5, "use_attribute": "Intensity",
 "filter": "Classification == 2"},
{"algoname": "rasterize", "connect": "t", "res": 2.5, "output": "dtm.tif",
 "uid": "d"},
{"algoname": "local_maximum", "ws": 5, "ws_lut": [2, 5.5], "ws_lut_min": 1,
 "ws_lut_step": 0.5, "min_height": 2.5, "use_attribute": "Intensity",
 "record_attributes": true, "store_in_attribute": "A", "uid": "tops"},
{"algoname": "region_growing", "connect1": "d", "connect2": "tops",
 "th_tree": 2, "th_seed": 0.45, "th_cr": 0.55, "max_cr": 20},
{"algoname": "load_raster", "file": "a.tif", "band": 2, "uid": "a"},
{"algoname": "write_cog", "connect": "a", "resampling": "Mode",
 "output": "c.tif"},
{"algoname": "load_matrix", "uid": "m", "check": false,
 "matrix": [1, 0, 0, 5.5, 0, 2, 0, -1, 0, 0, 1, 0, 0, 0, 0, 1]},
{"algoname": "transform_with", "connect": "m", "operator": "=",
 "bilinear": false, "store_in_attribute": "H"},
{"algoname": "write_las", "output": "{XMIN}.laz", "keep_buffer": true,
 "version": 4, "pdrf": 7.0, "gps_time_type": "week"},
{"algoname": "classify_with_ptd", "distance": 2, "angle": 30.5, "res": 10,
 "spacing": 0.25, "max_iter": 50, "class": 2, "rotation": 1, "buffer_size": 5,
 "filter": "Classification %out% 7 18"},
{"algoname": "classify_with_csf", "slope_smooth": true, "class_threshold": 0.3,
 "cloth_resolution": 1, "rigidness": 2, "iterations": 100, "time_step": 0.5,
 "class": 7, "filter": "ReturnNumber == 1"}]}
"""


def pipeline_seeds() -> dict:
    head = b'{"processing":{"files":["a"]},"pipeline":[{"algoname":"reader"'
    end = b"}]}"
    room = WINDOW - len(head) - len(end) - 40
    plain = [bytes([c]) for c in range(0x21, 0x7f) if c not in b'"\\|']
    tight = plain + [a + b for a in plain for b in plain]
    return {
        "every_key.pipeline": PIPELINE,
        # The types of attributes, and a name that is made and taken twice.
        "types.pipeline": head + b"}" + b"".join(
            b',{"algoname":"add_attribute","data_type":"%s","name":"%s",'
            b'"description":"","uid":"stage-1%s"}' % (kind, kind, b"_" * i)
            for i, kind in enumerate((b"uchar", b"char", b"ushort", b"short",
                                      b"uint", b"int", b"uint64", b"int64",
                                      b"float", b"double"))) + b"]}",
        "threads.pipeline": head.replace(
            b"{", b'{"processing":{"ncores":[0,2],"strategy":"nested"},',
            1).replace(b'"processing":{"files":["a"]},', b"", 1).replace(
                b'"nested"', b'"nested","files":["a"]') + end,
        # Values that lasR wraps, or skips.
        "refused_version.pipeline": (
            head + b'},{"algoname":"write_las","output":"a","version":260}'
            + b"]}"),
        # A filter on a stage that would ignore it.
        "refused_filter.pipeline": (
            head + b'},{"algoname":"add_rgb","filter":"Z > 1"}' + b"]}"),
        "refused_null.pipeline": head + b',"filter":["Z > 1",null]' + end,
        # The shortest stage, one more than a power of two.
        "budget_stages.pipeline": (head + b"}" + b',{"algoname":"info"}' * 2048
                                   + b"]}"),
        # A list of the shortest conditions, one more than a power of two, at
        # which a list that grows would go over the budget.
        "budget_texts.pipeline": (head + b',"filter":["e>1"'
                                  + b',"e>1"' * 8192 + b"]" + end),
        # The same of metrics, whose attributes are all different: names of one
        # or two characters, any that JSON writes as they are but the bar.
        "budget_metric_list.pipeline": (
            head + b'},{"algoname":"summarise","metrics":["sd"'
            + b"".join(b',"%s_sd"' % n for n in tight[:8192]) + b"]" + end),
        # One flag with a long list of numbers.
        "budget_flag_list.pipeline": (
            head + b',"filter":"-keep_point_source' + b" 1" * (room // 2 - 20)
            + b'"' + end),
        # Names whose characters are all shown as escapes, in an error and in a
        # warning.
        "refused_escapes.pipeline": (
            head + b'},{"algoname":"add_attribute","name":"a","description":"",'
            + b'"data_type":"%s"}]}' % ("\u202e" * 61).encode()),
        "escapes.pipeline": (
            head + b',"%s":0' % ("\u202e" * 61).encode() + end),
        # Metrics of attributes that are all different, each with its group.
        "budget_metrics.pipeline": (
            head + b'},{"algoname":"summarise","metrics":["sd"'
            + b"".join(b',"%s_sd"' % name(i).encode() for i in range(513))
            + b"]" + end),
        # Texts of one letter, for which there must be no room.
        "refused_texts.pipeline": (head + b',"filter":["a>1"'
                                   + b',"a"' * (room // 4) + b"]" + end),
        "refused_flag.pipeline": (
            head + b'},{"algoname":"summarise","filter":"-keep_first"}]}'),
        # No case of the corpus has the stage: it writes beside its inputs, which
        # are read-only there.
        "write_lax.pipeline": (
            head + b'},{"algoname":"write_lax","embedded":true,"overwrite":false}]}'),
        "budget_files.pipeline": head.replace(
            b'["a"]', b'["a"' + b',"a"' * 8192 + b"]") + end,
        # The shortest numbers of queries.
        "budget_queries.pipeline": head + b"".join(
            b',"%s":[%s]' % (key, b",".join([value] * 8193))
            for key, value in ((b"xcenter", b"0"), (b"ycenter", b"0"),
                               (b"radius", b"1"))) + end,
        # Elements of 2 bytes, wrong ones, where the reader wants a file and a
        # stage, which take 104 each.
        "refused_files.pipeline": head.replace(
            b'["a"]', b'["a"' + b",0" * 16384 + b"]") + end,
        "refused_stages.pipeline": head + b"}" + b",{}" * 16384 + b"]}",
        # Keys that the stage does not have, each a node of its map.
        "budget_keys.pipeline": head + fill(
            room, lambda i: b',"%x":0' % i) + end,
    }


def main() -> int:
    if sys.argv[1:] not in ([], ["--check"]):
        sys.exit(__doc__)
    made = (seeds() | indexes() | rasters() | s3_seeds() | filter_seeds()
            | pipeline_seeds())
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
