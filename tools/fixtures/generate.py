#!/usr/bin/env python3
"""Generate the synthetic point cloud fixtures of lasrust (plan P0-3, VF-7).

The generator writes tests/data/synthetic/:

  formats/    one small LAS file per valid pair of LAS version and point format
  defects/    header defects a tolerant reader must survive (IO-24)
  crs/        one small file stored with each kind of CRS record (DM-35, DM-36)
  extrabytes/ extra-bytes descriptors of every type (DM-3)
  edges/      tiles that share an edge, points on cell lines, negative
              coordinates (DM-20, DM-21, DM-28, DM-29)
  pdrf6/      one point format 6 dataset stored as LAS, LAZ, COPC and EPT
              (VF-4, IO-29, IO-32 to IO-42)
  las15/      that dataset as LAS 1.5, LAS and LAZ, made by LAStools (IO-22,
              D14)
  MANIFEST.json  every file with its purpose, the requirements it serves, its
              header facts, its SHA-256 and what PDAL reads from it

Everything the generator writes itself is built byte by byte with the standard
library: a fixed seed, a fixed creation date, no timestamps, so two runs give
the same bytes. LAZ compression and COPC are done by PDAL, the LAS 1.5 files
and the LAZ files in small chunks by LAStools (las2las, laszip), which must be
on PATH for a full run, as they are in the reference image
(tools/reference/run.sh fixtures); the EPT octree, its tiles (before
compression), ept.json and the hierarchy are made here.

Usage:
  generate.py           write every fixture, run PDAL and LAStools to make
                        their files and PDAL to validate, write MANIFEST.json
  generate.py --check   regenerate the files the generator writes itself into a
                        temporary directory and fail if they differ from the
                        committed ones; the files PDAL and LAStools made are
                        only checked against the SHA-256 of the manifest.
                        Needs neither.
  generate.py --no-pdal rewrite the generator's own files and keep the files
                        PDAL and LAStools made and the PDAL facts of the
                        committed manifest; fails if those would be stale
"""

import argparse
import hashlib
import json
import shutil
import struct
import subprocess
import sys
import tempfile
from pathlib import Path

REPO = Path(__file__).resolve().parents[2]
OUT_DIR = REPO / "tests" / "data" / "synthetic"
MANIFEST = "MANIFEST.json"

SEED = 20261211
# Fixed header identity of every file the generator writes. The creation date
# is a constant (day 345 of 2026, the day P0-3 was written), never "today".
CREATION_DOY, CREATION_YEAR = 345, 2026
# The name that lasrust had: it is in the bytes of the committed files (D484).
SYSTEM_ID = "lasr-rs synthetic fixtures"
SOFTWARE_ID = "lasr-rs tools/fixtures"
# Project GUID: data 1 (u32), data 2 (u16), data 3 (u16), data 4 (8 bytes).
GUID = struct.pack("<IHH8s", 0x6C617372, 0x2D72, 0x7300, b"fixtures")


# ---------------------------------------------------------------------------
# Deterministic pseudo-random numbers
# ---------------------------------------------------------------------------


class Rng:
    """SplitMix64. Python's own `random` is stable in practice, but this
    keeps every byte independent of the Python version. Only integers come
    out of it: no float function whose last bit could differ between
    platforms (math.sin and friends) is used for anything stored."""

    MASK = (1 << 64) - 1

    def __init__(self, seed):
        self.state = seed & self.MASK

    def next(self):
        self.state = (self.state + 0x9E3779B97F4A7C15) & self.MASK
        z = self.state
        z = ((z ^ (z >> 30)) * 0xBF58476D1CE4E5B9) & self.MASK
        z = ((z ^ (z >> 27)) * 0x94D049BB133111EB) & self.MASK
        return z ^ (z >> 31)

    def int(self, lo, hi):
        """An integer in [lo, hi], both included."""
        return lo + self.next() % (hi - lo + 1)

    def bit(self):
        return self.next() & 1

    def chance(self, num, den):
        return self.next() % den < num


# ---------------------------------------------------------------------------
# LAS point records
# ---------------------------------------------------------------------------

# Size in bytes of the record of each point format, without extra bytes.
FORMAT_SIZE = {0: 20, 1: 28, 2: 26, 3: 34, 4: 57, 5: 63,
               6: 30, 7: 36, 8: 38, 9: 59, 10: 67}
HAS_GPS = {1, 3, 4, 5, 6, 7, 8, 9, 10}
HAS_RGB = {2, 3, 5, 7, 8, 10}
HAS_NIR = {8, 10}
HAS_WAVE = {4, 5, 9, 10}

# Point formats each LAS version defines.
VERSION_FORMATS = {
    (1, 0): range(0, 2),
    (1, 1): range(0, 2),
    (1, 2): range(0, 4),
    (1, 3): range(0, 6),
    (1, 4): range(0, 11),
}


def point(**fields):
    """A point as a dict. X, Y and Z are the stored integers; `scan_angle`
    is the stored value too (degrees as i8 for formats 0 to 5, units of
    0.006 degree as i16 for formats 6 to 10)."""
    p = dict(x=0, y=0, z=0, intensity=0, return_number=1, number_of_returns=1,
             scan_direction=0, edge=0, classification=0, synthetic=0,
             keypoint=0, withheld=0, overlap=0, scanner_channel=0,
             scan_angle=0, user_data=0, point_source_id=0, gps_time=0.0,
             red=0, green=0, blue=0, nir=0, wave=(0, 0, 0, 0.0, 0.0, 0.0, 0.0),
             extra=b"")
    unknown = set(fields) - set(p)
    assert not unknown, unknown
    p.update(fields)
    return p


def pack_point(fmt, p):
    """The bytes of one point record of format `fmt`."""
    if fmt <= 5:
        # Legacy formats: return number and number of returns have 3 bits
        # each; the classification byte holds a 5-bit class and the
        # synthetic, keypoint and withheld flags (LAS 1.1 and later; LAS 1.0
        # gives the byte no structure, LASlib reads it the same way).
        returns = (p["return_number"] & 7) | (p["number_of_returns"] & 7) << 3
        returns |= p["scan_direction"] << 6 | p["edge"] << 7
        cls = (p["classification"] & 31) | p["synthetic"] << 5
        cls |= p["keypoint"] << 6 | p["withheld"] << 7
        out = struct.pack("<iiiHBBbBH", p["x"], p["y"], p["z"], p["intensity"],
                          returns, cls, p["scan_angle"], p["user_data"],
                          p["point_source_id"])
        if fmt in HAS_GPS:
            out += struct.pack("<d", p["gps_time"])
        if fmt in HAS_RGB:
            out += struct.pack("<HHH", p["red"], p["green"], p["blue"])
    else:
        # Formats 6 to 10: 4 bits each for return number and number of
        # returns; a flag byte with synthetic, keypoint, withheld, overlap,
        # the 2-bit scanner channel, scan direction and edge of flight line;
        # a full classification byte; user data, then the scan angle as i16
        # (unlike formats 0 to 5, where the i8 angle comes first); GPS time
        # is part of the base record.
        returns = (p["return_number"] & 15) | (p["number_of_returns"] & 15) << 4
        flags = p["synthetic"] | p["keypoint"] << 1 | p["withheld"] << 2
        flags |= p["overlap"] << 3 | (p["scanner_channel"] & 3) << 4
        flags |= p["scan_direction"] << 6 | p["edge"] << 7
        out = struct.pack("<iiiHBBBBhHd", p["x"], p["y"], p["z"],
                          p["intensity"], returns, flags, p["classification"],
                          p["user_data"], p["scan_angle"],
                          p["point_source_id"], p["gps_time"])
        if fmt in HAS_RGB:
            out += struct.pack("<HHH", p["red"], p["green"], p["blue"])
        if fmt in HAS_NIR:
            out += struct.pack("<H", p["nir"])
    if fmt in HAS_WAVE:
        # Wave packet: descriptor index (0 = no waveform), byte offset to the
        # waveform data, packet size, return point location, x(t), y(t), z(t).
        out += struct.pack("<BQIffff", *p["wave"])
    assert len(out) == FORMAT_SIZE[fmt], (fmt, len(out))
    return out + p["extra"]


# ---------------------------------------------------------------------------
# LAS files
# ---------------------------------------------------------------------------


def text(value, size):
    """A fixed-size, NUL-padded ASCII field."""
    raw = value.encode("ascii")
    assert len(raw) <= size, value
    return raw + b"\0" * (size - len(raw))


def vlr(user_id, record_id, payload, description="", version_minor=4):
    """A variable length record: a 54-byte header then the payload. LAS 1.0
    calls the first two bytes the record signature and wants 0xAABB; later
    versions call them reserved and want 0."""
    reserved = 0xAABB if version_minor == 0 else 0
    head = struct.pack("<H16sHH32s", reserved, text(user_id, 16), record_id,
                       len(payload), text(description, 32))
    return head + payload


def evlr(user_id, record_id, payload, description=""):
    """An extended variable length record (LAS 1.4): a 60-byte header with a
    64-bit payload length, then the payload. EVLRs follow the points."""
    head = struct.pack("<H16sHQ32s", 0, text(user_id, 16), record_id,
                       len(payload), text(description, 32))
    return head + payload


def scaled(stored, scale, offset):
    """The coordinate of a stored integer: offset + scale * stored, in f64,
    as DM-13 and DM-16 define it."""
    return offset + scale * stored


def bounds_of(points, scale, offset):
    """[minx, miny, minz, maxx, maxy, maxz] of the points, as f64 values."""
    if not points:
        return [0.0] * 6
    lo = [min(p[a] for p in points) for a in "xyz"]
    hi = [max(p[a] for p in points) for a in "xyz"]
    return ([scaled(lo[i], scale[i], offset[i]) for i in range(3)]
            + [scaled(hi[i], scale[i], offset[i]) for i in range(3)])


def build_las(version, fmt, points, scale, offset, *, vlrs=(), evlrs=(),
              file_source_id=0, wkt_bit=False, extra_size=0, week_time=False,
              defects=None):
    """Build a LAS file. Returns (bytes, facts).

    `vlrs` and `evlrs` are payload tuples (user_id, record_id, payload,
    description). `defects` overrides header fields after they are computed,
    to make the files of IO-24: legacy_count, count (64-bit, LAS 1.4),
    record_length, vlr_count, header_bounds, and cut_tail (bytes removed from
    the end of the file).
    """
    defects = dict(defects or {})
    major, minor = version
    assert major == 1 and fmt in VERSION_FORMATS[version], (version, fmt)
    header_size = {0: 227, 1: 227, 2: 227, 3: 235, 4: 375}[minor]
    record_length = FORMAT_SIZE[fmt] + extra_size
    for p in points:
        assert len(p["extra"]) == extra_size

    vlr_bytes = b"".join(vlr(*v, version_minor=minor) for v in vlrs)
    offset_to_points = header_size + len(vlr_bytes)
    point_bytes = b"".join(pack_point(fmt, p) for p in points)
    assert len(point_bytes) == record_length * len(points)
    evlr_bytes = b"".join(evlr(*e) for e in evlrs)
    assert not evlrs or minor >= 4, "EVLRs need LAS 1.4"

    count = len(points)
    by_return = [0] * 15
    for p in points:
        if 1 <= p["return_number"] <= 15:
            by_return[p["return_number"] - 1] += 1
    # Legacy (32-bit) counts. In LAS 1.4 they must be 0 for formats 6 to 10,
    # and only returns 1 to 5 have a legacy slot.
    if minor >= 4 and fmt >= 6:
        legacy_count, legacy_by_return = 0, [0] * 5
    else:
        legacy_count, legacy_by_return = count, by_return[:5]

    # Global encoding (LAS 1.2 and later): bit 0 set means adjusted standard
    # GPS time, bit 4 (LAS 1.4) means the CRS is WKT, which formats 6 to 10
    # require. Bits 1 and 2 (waveform data internal or external) stay unset:
    # these files carry wave packet fields but no waveform data.
    # `week_time` leaves bit 0 unset: GPS week time.
    global_encoding = 0
    if minor >= 2 and not week_time:
        global_encoding |= 1
    if minor >= 4 and (wkt_bit or fmt >= 6):
        global_encoding |= 16

    bounds = bounds_of(points, scale, offset)
    header_bounds = defects.pop("header_bounds", bounds)
    legacy_count = defects.pop("legacy_count", legacy_count)
    count64 = defects.pop("count", count)
    record_length_field = defects.pop("record_length", record_length)
    vlr_count = defects.pop("vlr_count", len(vlrs))
    cut_tail = defects.pop("cut_tail", 0)
    assert not defects, defects

    h = bytearray(b"LASF")
    if minor == 0:
        h += struct.pack("<I", 0)  # LAS 1.0: four reserved bytes
    else:
        # LAS 1.1 has a reserved u16 where 1.2 puts the global encoding.
        h += struct.pack("<HH", file_source_id,
                         global_encoding if minor >= 2 else 0)
    h += GUID
    h += struct.pack("<BB", major, minor)
    h += text(SYSTEM_ID, 32) + text(SOFTWARE_ID, 32)
    h += struct.pack("<HHHIIBHI", CREATION_DOY, CREATION_YEAR, header_size,
                     offset_to_points, vlr_count, fmt, record_length_field,
                     legacy_count)
    h += struct.pack("<5I", *legacy_by_return)
    h += struct.pack("<3d", *scale) + struct.pack("<3d", *offset)
    minx, miny, minz, maxx, maxy, maxz = header_bounds
    h += struct.pack("<6d", maxx, minx, maxy, miny, maxz, minz)
    if minor >= 3:
        h += struct.pack("<Q", 0)  # start of waveform data packet record
    if minor >= 4:
        start_of_evlrs = offset_to_points + len(point_bytes) if evlrs else 0
        h += struct.pack("<QIQ", start_of_evlrs, len(evlrs), count64)
        h += struct.pack("<15Q", *by_return)
    assert len(h) == header_size

    data = bytes(h) + vlr_bytes + point_bytes + evlr_bytes
    held = count
    if cut_tail:
        assert not evlrs
        data = data[:-cut_tail]
        held = (len(point_bytes) - cut_tail) // record_length
    facts = {
        "las_version": f"{major}.{minor}",
        "point_format": fmt,
        # The complete records the file holds, whatever the header says.
        "point_count": held,
        "bounds": bounds_of(points[:held], scale, offset),
        "scale": list(scale),
        "offset": list(offset),
    }
    if held != count or \
            legacy_count != (0 if minor >= 4 and fmt >= 6 else count) or \
            (minor >= 4 and count64 != count):
        facts["header_point_count"] = {"legacy": legacy_count}
        if minor >= 4:
            facts["header_point_count"]["64bit"] = count64
    if header_bounds != facts["bounds"]:
        facts["header_bounds"] = list(header_bounds)
    return data, facts


def parse_header(data):
    """Read back the facts the manifest needs from a LAS or LAZ header and
    its records. Used on the PDAL-made files and as a self-check."""
    assert data[:4] == b"LASF"
    minor = data[25]
    header_size, offset_to_points, n_vlrs = struct.unpack_from("<HII", data, 94)
    # Bits 6 and 7 of the format byte flag LAZ compression.
    fmt = data[104] & 0x3F
    legacy_count = struct.unpack_from("<I", data, 107)[0]
    scale = list(struct.unpack_from("<3d", data, 131))
    offset = list(struct.unpack_from("<3d", data, 155))
    maxx, minx, maxy, miny, maxz, minz = struct.unpack_from("<6d", data, 179)
    count = legacy_count
    records = []
    pos = header_size
    for _ in range(n_vlrs):
        if pos + 54 > offset_to_points:
            break  # fewer records than the header counts (LASlib stops too)
        user = data[pos + 2:pos + 18].rstrip(b"\0").decode("ascii", "replace")
        rid, length = struct.unpack_from("<HH", data, pos + 18)
        records.append((user, rid, data[pos + 54:pos + 54 + length]))
        pos += 54 + length
    if minor >= 4:
        evlr_start, n_evlrs, count = struct.unpack_from("<QIQ", data, 235)
        pos = evlr_start
        for _ in range(n_evlrs if evlr_start else 0):
            user = data[pos + 2:pos + 18].rstrip(b"\0").decode("ascii",
                                                                 "replace")
            rid, length = struct.unpack_from("<HQ", data, pos + 18)
            records.append((user, rid, data[pos + 60:pos + 60 + length]))
            pos += 60 + length
    return {
        "las_version": f"1.{minor}",
        "point_format": fmt,
        "point_count": count,
        "bounds": [minx, miny, minz, maxx, maxy, maxz],
        "scale": scale,
        "offset": offset,
        "records": records,
    }


# ---------------------------------------------------------------------------
# CRS records
# ---------------------------------------------------------------------------

# WKT strings as GDAL 3.8.4 writes them (gdalsrsinfo -o wkt1 / wkt2_2019),
# kept as constants so that no CRS database is needed.
WKT1_26917 = (
    'PROJCS["NAD83 / UTM zone 17N",GEOGCS["NAD83",DATUM["North_American_Datum'
    '_1983",SPHEROID["GRS 1980",6378137,298.257222101,AUTHORITY["EPSG","7019"]'
    '],AUTHORITY["EPSG","6269"]],PRIMEM["Greenwich",0,AUTHORITY["EPSG","8901"]'
    '],UNIT["degree",0.0174532925199433,AUTHORITY["EPSG","9122"]],AUTHORITY["E'
    'PSG","4269"]],PROJECTION["Transverse_Mercator"],PARAMETER["latitude_of_or'
    'igin",0],PARAMETER["central_meridian",-81],PARAMETER["scale_factor",0.9996'
    '],PARAMETER["false_easting",500000],PARAMETER["false_northing",0],UNIT["m'
    'etre",1,AUTHORITY["EPSG","9001"]],AXIS["Easting",EAST],AXIS["Northing",NO'
    'RTH],AUTHORITY["EPSG","26917"]]'
)

# NAD83 / UTM zone 17N + NAVD88 height (EPSG:26917+5703). A compound CRS
# built from two codes has no code of its own: only its parts do.
WKT1_COMPOUND = (
    'COMPD_CS["NAD83 / UTM zone 17N + NAVD88 height",' + WKT1_26917 + ',VERT_C'
    'S["NAVD88 height",VERT_DATUM["North American Vertical Datum 1988",2005,AU'
    'THORITY["EPSG","5103"]],UNIT["metre",1,AUTHORITY["EPSG","9001"]],AXIS["Gr'
    'avity-related height",UP],AUTHORITY["EPSG","5703"]]]'
)

# The same compound CRS in WKT 2 (ISO 19162:2019), without the USAGE nodes
# GDAL adds (they hold long area descriptions and no code).
WKT2_COMPOUND = (
    'COMPOUNDCRS["NAD83 / UTM zone 17N + NAVD88 height",PROJCRS["NAD83 / UTM z'
    'one 17N",BASEGEOGCRS["NAD83",DATUM["North American Datum 1983",ELLIPSOID['
    '"GRS 1980",6378137,298.257222101,LENGTHUNIT["metre",1]]],PRIMEM["Greenwic'
    'h",0,ANGLEUNIT["degree",0.0174532925199433]],ID["EPSG",4269]],CONVERSION['
    '"UTM zone 17N",METHOD["Transverse Mercator",ID["EPSG",9807]],PARAMETER["L'
    'atitude of natural origin",0,ANGLEUNIT["degree",0.0174532925199433],ID["E'
    'PSG",8801]],PARAMETER["Longitude of natural origin",-81,ANGLEUNIT["degree'
    '",0.0174532925199433],ID["EPSG",8802]],PARAMETER["Scale factor at natural'
    ' origin",0.9996,SCALEUNIT["unity",1],ID["EPSG",8805]],PARAMETER["False ea'
    'sting",500000,LENGTHUNIT["metre",1],ID["EPSG",8806]],PARAMETER["False nor'
    'thing",0,LENGTHUNIT["metre",1],ID["EPSG",8807]]],CS[Cartesian,2],AXIS["(E'
    ')",east,ORDER[1],LENGTHUNIT["metre",1]],AXIS["(N)",north,ORDER[2],LENGTHU'
    'NIT["metre",1]],ID["EPSG",26917]],VERTCRS["NAVD88 height",VDATUM["North A'
    'merican Vertical Datum 1988"],CS[vertical,1],AXIS["gravity-related height'
    ' (H)",up,LENGTHUNIT["metre",1]],ID["EPSG",5703]]]'
)


def committed_wkt(name):
    """A WKT string of tests/data/wkt, as GDAL 3.8.4 wrote it (origins in
    tests/data/README.md)."""
    return (REPO / "tests" / "data" / "wkt" / name).read_text("utf-8")


# The codes of the parts of a compound EPSG code, as the WKT of the EPSG
# table of lasrust (crs-definitions 0.6.0) gives them. DM-36 takes the codes
# of the parts of a compound WKT whose root carries such a code and whose
# parts carry none from there (decision D29).
TABLE_COMPOUND_PARTS = {7415: (28992, 5709)}

# The files whose part codes come from that table: PDAL reads them without.
PDAL_PARTS_WITHOUT_CODES = {"crs/wkt2_compound_root_code.las"}

# The files whose WKT is too long for GDAL (D75): PDAL finds no CRS in them.
PDAL_WITHOUT_CRS = {"crs/wkt_evlr_long.las"}


def wkt_record(wkt):
    """Payload of the OGC coordinate system WKT record (LASF_Projection,
    2112): the string with its terminating NUL."""
    return ("LASF_Projection", 2112, wkt.encode("utf-8") + b"\0", "OGC WKT")


def wkt_codes(wkt):
    """The EPSG codes DM-36 extracts from a WKT 1 or WKT 2 string: the code of
    the root object, and of its horizontal and vertical parts. A small
    bracket walker, used to describe the PDAL-made files and to check the
    constants above."""
    def parse(s, i):
        # Returns (keyword, [children], end). Children are nodes or tokens.
        j = i
        while s[j] not in "[(":
            j += 1
        keyword, j = s[i:j].strip(), j + 1
        children = []
        while True:
            while s[j] in " ,":
                j += 1
            if s[j] in "])":
                return (keyword, children), j + 1
            if s[j] == '"':
                k = s.index('"', j + 1)
                while k + 1 < len(s) and s[k + 1] == '"':  # "" escapes a quote
                    k = s.index('"', k + 2)
                children.append(s[j + 1:k])
                j = k + 1
            else:
                k = j
                while s[k] not in ",])[(":
                    k += 1
                if s[k] in "[(":
                    node, j = parse(s, j)
                    children.append(node)
                else:
                    children.append(s[j:k].strip())
                    j = k

    def code(node):
        for child in node[1]:
            if isinstance(child, tuple) and child[0] in ("AUTHORITY", "ID") \
                    and child[1][0] == "EPSG":
                return int(child[1][1])
        return None

    root, _ = parse(wkt, 0)
    horizontal = vertical = None
    if root[0] in ("COMPD_CS", "COMPOUNDCRS"):
        for child in root[1]:
            if isinstance(child, tuple):
                if child[0] in ("VERT_CS", "VERTCRS", "VERTICALCRS"):
                    vertical = code(child)
                elif horizontal is None:
                    horizontal = code(child)
    elif root[0] in ("VERT_CS", "VERTCRS", "VERTICALCRS"):
        vertical = code(root)
    else:
        horizontal = code(root)
    parts = TABLE_COMPOUND_PARTS.get(code(root))
    if parts and root[0] in ("COMPD_CS", "COMPOUNDCRS"):
        horizontal = horizontal or parts[0]
        vertical = vertical or parts[1]
    return {"root": code(root), "horizontal": horizontal, "vertical": vertical}


def geokeys(keys, doubles=(), ascii_params=""):
    """The GeoTIFF key records: GeoKeyDirectoryTag (34735), and when needed
    GeoDoubleParamsTag (34736) and GeoAsciiParamsTag (34737).

    `keys` maps a key id to a short value, or to ("double", index) or
    ("ascii", offset, count) for values stored in the other two records.
    The directory starts with version 1, revision 1.0 and the key count,
    then one (key, location, count, value) entry per key, sorted by key."""
    entries = []
    for key in sorted(keys):
        value = keys[key]
        if isinstance(value, tuple) and value[0] == "double":
            entries.append((key, 34736, 1, value[1]))
        elif isinstance(value, tuple) and value[0] == "ascii":
            entries.append((key, 34737, value[2], value[1]))
        else:
            entries.append((key, 0, 1, value))
    words = [1, 1, 0, len(entries)]
    for entry in entries:
        words.extend(entry)
    directory = struct.pack(f"<{len(words)}H", *words)
    records = [("LASF_Projection", 34735, directory, "GeoKeyDirectoryTag")]
    if doubles:
        records.append(("LASF_Projection", 34736,
                        struct.pack(f"<{len(doubles)}d", *doubles),
                        "GeoDoubleParamsTag"))
    if ascii_params:
        records.append(("LASF_Projection", 34737,
                        ascii_params.encode("ascii") + b"\0",
                        "GeoAsciiParamsTag"))
    return records


# GeoTIFF key ids (GeoTIFF 1.1, OGC 19-008).
GT_MODEL_TYPE, GT_RASTER_TYPE, GT_CITATION = 1024, 1025, 1026
GEOGRAPHIC_TYPE, GEOG_DATUM, GEOG_ANGULAR_UNITS = 2048, 2050, 2054
GEOG_ELLIPSOID, GEOG_SEMI_MAJOR, GEOG_INV_FLATTENING = 2056, 2057, 2059
PROJECTED_CS_TYPE, PROJECTION, PROJ_COORD_TRANS = 3072, 3074, 3075
PROJ_LINEAR_UNITS, PROJ_NAT_ORIGIN_LONG, PROJ_NAT_ORIGIN_LAT = 3076, 3080, 3081
PROJ_FALSE_EASTING, PROJ_FALSE_NORTHING, PROJ_SCALE_AT_NAT_ORIGIN = \
    3082, 3083, 3092
VERTICAL_CS_TYPE, VERTICAL_UNITS = 4096, 4099
USER_DEFINED = 32767


# ---------------------------------------------------------------------------
# Extra bytes
# ---------------------------------------------------------------------------

# Extra-bytes data types 1 to 10: struct code, size, kind of the "anytype"
# fields (no data, min, max): u64 for unsigned, i64 for signed, f64 for float.
EB_TYPES = {1: ("B", 1, "Q"), 2: ("b", 1, "q"), 3: ("H", 2, "Q"),
            4: ("h", 2, "q"), 5: ("I", 4, "Q"), 6: ("i", 4, "q"),
            7: ("Q", 8, "Q"), 8: ("q", 8, "q"), 9: ("f", 4, "d"),
            10: ("d", 8, "d")}
EB_RANGE = {1: (0, 255), 2: (-128, 127), 3: (0, 65535), 4: (-32768, 32767),
            5: (0, 2**32 - 1), 6: (-2**31, 2**31 - 1), 7: (0, 2**64 - 1),
            8: (-2**63, 2**63 - 1)}
EB_NO_DATA, EB_MIN, EB_MAX, EB_SCALE, EB_OFFSET = 1, 2, 4, 8, 16


def eb_base_type(data_type):
    """The element type and count of a descriptor type. Types 11 to 20 are
    deprecated 2-element arrays of types 1 to 10, types 21 to 30 3-element
    arrays."""
    if 1 <= data_type <= 10:
        return data_type, 1
    if 11 <= data_type <= 30:
        return (data_type - 1) % 10 + 1, 2 if data_type <= 20 else 3
    raise ValueError(data_type)


def eb_size(data_type, options):
    if data_type == 0:
        return options  # type 0: the options field holds the byte count
    base, n = eb_base_type(data_type)
    return EB_TYPES[base][1] * n


def eb_descriptor(data_type, name, options=0, no_data=0, minimum=0, maximum=0,
                  scale=0.0, offset=0.0, description=""):
    """One 192-byte extra-bytes descriptor (LASF_Spec record 4): reserved
    (2), data type, options, name (32), unused (4), no data, min and max as
    three 8-byte "anytype" slots each, scale and offset as three f64 each,
    description (32). Only the first slot is used except for the deprecated
    array types."""
    if data_type == 0:
        anytype = "Q"
        n = 1
    else:
        base, n = eb_base_type(data_type)
        anytype = EB_TYPES[base][2]

    def slots(value):
        return struct.pack(f"<{n}{anytype}", *([value] * n)) + \
            b"\0" * (8 * (3 - n))

    def f64s(value):
        return struct.pack(f"<{n}d", *([value] * n)) + b"\0" * (8 * (3 - n))

    out = struct.pack("<2sBB32s4s", b"\0\0", data_type, options,
                      text(name, 32), b"\0" * 4)
    out += slots(no_data) + slots(minimum) + slots(maximum)
    out += f64s(scale) + f64s(offset) + text(description, 32)
    assert len(out) == 192
    return out


def eb_value(data_type, rng, i):
    """Raw value number `i` of an attribute: the extremes first, then
    pseudo-random values over the whole range of the type."""
    if data_type in EB_RANGE:
        lo, hi = EB_RANGE[data_type]
        if i < 3:
            return (lo, hi, 0)[i]
        return rng.int(lo, hi)
    # Floats: multiples of 1/8 (f32) or 1/1024 (f64), exactly representable.
    if data_type == 9:
        return (-1048576.0, 1048575.875, 0.0)[i] if i < 3 else \
            rng.int(-2**23, 2**23) / 8
    return (-1e15, 1e15, 0.0)[i] if i < 3 else rng.int(-2**52, 2**52) / 1024


# ---------------------------------------------------------------------------
# Fixtures
# ---------------------------------------------------------------------------


class Fixtures:
    """The files of one run: those the generator writes (`files`), those PDAL
    makes from them (`pdal_jobs`) and those LAStools makes from them
    (`lastools_jobs`), each with its manifest entry."""

    def __init__(self):
        self.files = {}      # relative path -> bytes
        self.meta = {}       # relative path -> manifest entry without sha256
        self.pdal_jobs = []  # (relative output path, source bytes, writer)
        # (relative output path, source bytes, tool, arguments, patch)
        self.lastools_jobs = []

    def add(self, path, data, **meta):
        assert path not in self.files and path not in self.meta, path
        self.files[path] = data
        self.meta[path] = dict(meta, made_by="generator")

    def add_pdal(self, path, source, writer, **meta):
        assert path not in self.meta, path
        self.pdal_jobs.append((path, source, writer))
        self.meta[path] = dict(meta, made_by="pdal",
                               source_sha256=sha256(source))

    def add_lastools(self, path, source, tool, arguments, patch=None,
                     **meta):
        """A file that `tool` of LAStools makes from `source` with
        `arguments` (`tool -i <source> <arguments> -o <path>`), whose header
        fields `patch` then overwrites (see `patch_header`)."""
        assert path not in self.meta, path
        assert tool in LASTOOLS, tool
        self.lastools_jobs.append((path, source, tool, arguments, patch))
        made = {"tool": tool, "arguments": list(arguments)}
        if patch:
            made["header_patched_after"] = dict(patch)
        self.meta[path] = dict(meta, made_by="lastools", lastools=made,
                               source_sha256=sha256(source))


def sha256(data):
    return hashlib.sha256(data).hexdigest()


def varied_points(rng, version, fmt, n=100):
    """`n` points of format `fmt` whose every field takes varied values, the
    extremes of each field included: point 0 holds the minima, point 1 the
    maxima. Coordinates are stored integers around 0, negative ones
    included."""
    legacy = fmt <= 5
    max_returns = 7 if legacy else 15  # the full width of the bit field
    max_class = 31 if legacy else 255
    angle = 90 if legacy else 15000    # i8 degrees, or i16 units of 0.006
    points = []
    for i in range(n):
        if i == 0:
            v = dict(intensity=0, return_number=1, number_of_returns=1,
                     classification=0, scan_angle=-angle, user_data=0,
                     point_source_id=0, flags=0, channel=0, rgb=(0, 0, 0),
                     nir=0)
        elif i == 1:
            v = dict(intensity=65535, return_number=max_returns,
                     number_of_returns=max_returns, classification=max_class,
                     scan_angle=angle, user_data=255, point_source_id=65535,
                     flags=1, channel=3, rgb=(65535, 65535, 65535), nir=65535)
        else:
            nr = rng.int(1, max_returns)
            v = dict(intensity=rng.int(0, 65535), return_number=rng.int(1, nr),
                     number_of_returns=nr,
                     classification=(i * 37) % (max_class + 1),
                     scan_angle=rng.int(-angle, angle),
                     user_data=rng.int(0, 255),
                     point_source_id=rng.int(0, 65535), flags=None,
                     channel=rng.int(0, 3),
                     rgb=(rng.int(0, 65535), rng.int(0, 65535),
                          rng.int(0, 65535)),
                     nir=rng.int(0, 65535))

        def flag():
            return v["flags"] if v["flags"] is not None else rng.bit()

        if version >= (1, 2):
            # Adjusted standard GPS time (global encoding bit 0 set).
            gps = 3.0e8 + rng.int(0, 10**10) / 1e4
        else:
            # LAS 1.0 and 1.1: seconds of the GPS week.
            gps = rng.int(0, 604800 * 10**4) / 1e4
        wave = (0, 0, 0, 0.0, 0.0, 0.0, 0.0)
        if fmt in HAS_WAVE:
            # Descriptor 1 (see the wave packet descriptor record) or 0, an
            # offset and size that point at no data, and float values that
            # f32 holds exactly.
            wave = (i % 2, rng.int(0, 2**40), rng.int(0, 2**32 - 1),
                    rng.int(0, 2**20) / 1024, rng.int(-2**15, 2**15) / 2**20,
                    rng.int(-2**15, 2**15) / 2**20,
                    rng.int(-2**15, 2**15) / 2**20)
        points.append(point(
            x=rng.int(-1000, 1000), y=rng.int(-1000, 1000),
            z=rng.int(-5000, 20000), intensity=v["intensity"],
            return_number=v["return_number"],
            number_of_returns=v["number_of_returns"],
            scan_direction=flag(), edge=flag(),
            classification=v["classification"], synthetic=flag(),
            keypoint=flag(), withheld=flag(),
            overlap=0 if legacy else flag(),
            scanner_channel=0 if legacy else v["channel"],
            scan_angle=v["scan_angle"], user_data=v["user_data"],
            point_source_id=v["point_source_id"], gps_time=gps,
            red=v["rgb"][0], green=v["rgb"][1], blue=v["rgb"][2],
            nir=v["nir"], wave=wave))
    return points


# Scale and offset of the version/format files: different scales per axis,
# stored integers on both sides of 0.
VARIED_SCALE = (0.01, 0.01, 0.001)
VARIED_OFFSET = (400010.0, 3000010.0, 100.0)

# Wave packet descriptor 1 (LASF_Spec record 100 + index - 1): bits per
# sample, compression type, number of samples, temporal spacing in
# picoseconds, digitizer gain, digitizer offset.
WAVE_DESCRIPTOR = ("LASF_Spec", 100,
                   struct.pack("<BBIIdd", 8, 0, 64, 1000, 0.5, -2.0),
                   "Waveform packet descriptor 1")


def make_formats(fx):
    for version, formats in VERSION_FORMATS.items():
        for fmt in formats:
            rng = Rng(SEED + 100 * version[1] + fmt)
            points = varied_points(rng, version, fmt)
            vlrs = [WAVE_DESCRIPTOR] if fmt in HAS_WAVE else []
            data, facts = build_las(version, fmt, points, VARIED_SCALE,
                                    VARIED_OFFSET, vlrs=vlrs,
                                    file_source_id=4711)
            purpose = (f"LAS {version[0]}.{version[1]}, point format {fmt}: "
                       "every field of the record takes varied values, the "
                       "extremes included (point 0 holds the minima, point 1 "
                       "the maxima); no CRS")
            requirements = ["IO-22", "DM-2", "VF-7"]
            if fmt in HAS_WAVE:
                purpose += ("; wave packet fields hold varied values and "
                            "point at descriptor 0 or 1, but the file has no "
                            "waveform data")
                requirements.insert(2, "DM-4")
            if version == (1, 0):
                purpose += ("; LAS 1.0 defines no flag bits in the "
                            "classification byte, they are set as later "
                            "versions define them, which is how LASlib reads "
                            "them")
            fx.add(f"formats/las{version[0]}.{version[1]}_pdrf{fmt}.las", data,
                   purpose=purpose, requirements=requirements, crs=None,
                   **facts)


DEFECT_SCALE = (0.01, 0.01, 0.01)
DEFECT_OFFSET = (300000.0, 5000000.0, 0.0)


def make_defects(fx):
    """Files with the defects of IO-24, and others LASlib tolerates."""
    def points(fmt, n=100, seed=1, extra=b""):
        rng = Rng(SEED + 1000 + seed)
        pts = varied_points(rng, (1, 2), fmt, n)
        for p in pts:
            p["withheld"] = 0
            p["extra"] = extra
        return pts

    def add(name, purpose, requirements, version, fmt, pts, crs=None, **kw):
        data, facts = build_las(version, fmt, pts, DEFECT_SCALE, DEFECT_OFFSET,
                                **kw)
        fx.add(f"defects/{name}", data, purpose=purpose,
               requirements=requirements, crs=crs, **facts)

    pts = points(1)
    add("counts_legacy_smaller.las",
        "LAS 1.4, format 1, 100 points: the legacy point count says 60, the "
        "64-bit count says 100. LASlib reads the legacy count when it is not "
        "0 and so returns 60 points; lasR's catalog takes the larger count",
        ["IO-24", "VF-7"], (1, 4), 1, pts, defects={"legacy_count": 60})
    add("counts_legacy_larger.las",
        "LAS 1.4, format 1, 100 points: the legacy point count says 100, the "
        "64-bit count says 60",
        ["IO-24", "VF-7"], (1, 4), 1, pts, defects={"count": 60})
    # The same two files as LAZ (IO-24, V27): these 100 points in a LAS 1.4
    # file whose counts agree, compressed by LAStools in chunks of 10 points,
    # then given the counts of the two files above. Their chunk table, 10
    # chunks of 10 points, allows a count above 90 and at most 100: 100
    # matches, 60 does not. In chunks of 50,000 points, PDAL's and LASzip's
    # default, both counts would match and the 64-bit one would be read.
    clean, clean_facts = build_las((1, 4), 1, pts, DEFECT_SCALE,
                                   DEFECT_OFFSET)
    for name, patch, says in (
            ("counts_legacy_smaller", {"legacy_count": 60},
             "the legacy point count says 60, the 64-bit count says 100"),
            ("counts_legacy_larger", {"count": 60},
             "the legacy point count says 100, the 64-bit count says 60")):
        legacy = patch.get("legacy_count", 100)
        count64 = patch.get("count", 100)
        fx.add_lastools(
            f"defects/{name}.laz", clean, "laszip", ["-chunk_size", "10"],
            patch=patch,
            purpose=(f"{name}.las as LAZ: LAS 1.4, format 1, 100 points "
                     "compressed by LAStools' laszip in 10 chunks of 10 "
                     f"points, then {says}. The chunk table allows a count "
                     "above 90 and at most 100: 100 matches the records "
                     "(IO-24). Read by the LAZ reader of P1-3"),
            requirements=["IO-24", "IO-29", "VF-7"], crs=None,
            **dict(clean_facts, header_point_count={"legacy": legacy,
                                                    "64bit": count64}))
    add("count_larger_than_file.las",
        "LAS 1.2, format 1: the header says 150 points, the file holds 100 "
        "complete records and ends there",
        ["IO-24", "VF-7"], (1, 2), 1, pts, defects={"legacy_count": 150})
    add("count_smaller_than_file.las",
        "LAS 1.2, format 1: the header says 60 points, the file holds 100 "
        "records",
        ["IO-24", "VF-7"], (1, 2), 1, pts, defects={"legacy_count": 60})
    add("truncated_last_record.las",
        "LAS 1.2, format 1: the header says 100 points, the file ends 14 "
        "bytes into the 100th record (99 complete records)",
        ["IO-24", "VF-7"], (1, 2), 1, pts, defects={"cut_tail": 14})

    # The pattern of lasR's malformed_extrabytes.las (lasR issue 117): the
    # extra-bytes record declares attributes the point records have no room
    # for. Here the first attribute is backed, the second is not.
    descriptors = eb_descriptor(3, "backed") + eb_descriptor(6, "unbacked")
    rng = Rng(SEED + 1100)
    eb_pts = points(1, extra=b"")
    for i, p in enumerate(eb_pts):
        p["extra"] = struct.pack("<H", eb_value(3, rng, i))
    add("extrabytes_unbacked.las",
        "LAS 1.2, format 1: the extra-bytes record declares a u16 'backed' "
        "and an i32 'unbacked' (6 bytes) but each record reserves 2 extra "
        "bytes, which hold 'backed'. The pattern of lasR's "
        "malformed_extrabytes.las (lasR issue 117)",
        ["IO-24", "DM-3", "VF-7"], (1, 2), 1, eb_pts,
        vlrs=[("LASF_Spec", 4, descriptors, "Extra Bytes")], extra_size=2)
    add("extrabytes_bad_record_length.las",
        "LAS 1.2, format 1: the extra-bytes record is 200 bytes long, one "
        "192-byte descriptor (u16 'backed', present in every record) and 8 "
        "stray bytes",
        ["IO-24", "DM-3", "VF-7"], (1, 2), 1, eb_pts,
        vlrs=[("LASF_Spec", 4, eb_descriptor(3, "backed") + b"\xEE" * 8,
               "Extra Bytes")], extra_size=2)

    # Two more defects LASlib tolerates (lasreader_las.cpp): a header that
    # counts more variable length records than fit before the points, and a
    # GeoTIFF key directory that counts more keys than its payload holds.
    crs = geokeys({GT_MODEL_TYPE: 1, GT_RASTER_TYPE: 1,
                   PROJECTED_CS_TYPE: 26917, PROJ_LINEAR_UNITS: 9001})
    # The CRS a tolerant reader gets from the keys that are present.
    crs_codes = {"record": "geotiff", "root": None, "horizontal": 26917,
                 "vertical": None, "linear_unit": "metre"}
    add("vlr_count_too_large.las",
        "LAS 1.2, format 1: the header counts 3 variable length records, "
        "the file holds 1 (a GeoTIFF key directory for EPSG:26917) before "
        "the points. LASlib warns 'only 0 bytes until point block' and "
        "skips the missing ones",
        ["IO-24", "VF-7"], (1, 2), 1, pts, crs=crs_codes, vlrs=crs[:1],
        defects={"vlr_count": 3})
    directory = bytearray(crs[0][2])
    struct.pack_into("<H", directory, 6, 8)  # 8 keys claimed, 4 present
    add("geokeys_count_too_large.las",
        "LAS 1.2, format 1: the GeoTIFF key directory claims 8 keys, its "
        "payload holds 4 (EPSG:26917). LASlib truncates to the keys present",
        ["IO-24", "DM-36", "VF-7"], (1, 2), 1, pts, crs=crs_codes,
        vlrs=[("LASF_Projection", 34735, bytes(directory),
               "GeoKeyDirectoryTag")])
    bounds = bounds_of(pts, DEFECT_SCALE, DEFECT_OFFSET)
    stale = [bounds[0] + 2.0, bounds[1] + 2.0, bounds[2],
             bounds[3] - 2.0, bounds[4] - 2.0, bounds[5]]
    add("header_bounds_stale.las",
        "LAS 1.2, format 1: the header bounds are 2 m tighter in X and Y than "
        "the points; points lie outside the declared bounds",
        ["DM-24", "IO-24", "VF-7"], (1, 2), 1, pts,
        defects={"header_bounds": stale})


# The longest WKT that GDAL, lasR and lasrust parse, in bytes (spec D75).
MAX_PARSED_WKT = 100000


def long_wkt(wkt, length):
    """A WKT 1 string made `length` bytes long by a node that GDAL reads and
    nothing uses, before the code of its root."""
    head, code = wkt[:wkt.rindex(",AUTHORITY")], wkt[wkt.rindex(",AUTHORITY"):]
    note = ',EXTENSION["note","'
    fill = "x" * (length - len(head + note + '"]' + code))
    return head + note + fill + '"]' + code


CRS_SCALE = (0.01, 0.01, 0.01)
CRS_OFFSET = (500000.0, 4400000.0, 0.0)


def make_crs(fx):
    """One small LAS 1.4 format 1 file per kind of CRS record. Formats 0 to
    5 accept GeoTIFF keys and WKT, so only the records and the WKT bit of
    the global encoding differ between the files."""
    rng = Rng(SEED + 2000)
    pts = varied_points(rng, (1, 4), 1, 50)
    for p in pts:
        p["withheld"] = 0
    projected = {GT_MODEL_TYPE: 1, GT_RASTER_TYPE: 1,
                 GT_CITATION: ("ascii", 0, 21),
                 PROJECTED_CS_TYPE: 26917, PROJ_LINEAR_UNITS: 9001}
    citation = "NAD83 / UTM zone 17N|"
    variants = [
        ("wkt_vlr.las", [wkt_record(WKT1_26917)], [], True,
         "WKT 1 of EPSG:26917 in a variable length record",
         {"record": "wkt-vlr", "root": 26917, "horizontal": 26917,
          "vertical": None, "linear_unit": "metre"}, ["IO-33"]),
        ("wkt_evlr.las", [], [wkt_record(WKT1_26917)], True,
         "WKT 1 of EPSG:26917 in an extended variable length record, after "
         "the points",
         {"record": "wkt-evlr", "root": 26917, "horizontal": 26917,
          "vertical": None, "linear_unit": "metre"}, ["IO-23", "IO-33"]),
        ("geotiff_projected.las", geokeys(projected, ascii_params=citation),
         [], False,
         "GeoTIFF keys only: projected CRS code 26917 (key 3072), metre, a "
         "citation in the ASCII parameters",
         {"record": "geotiff", "root": None, "horizontal": 26917,
          "vertical": None, "linear_unit": "metre"}, ["IO-26"]),
        ("geotiff_geographic.las",
         geokeys({GT_MODEL_TYPE: 2, GT_RASTER_TYPE: 1,
                  GEOGRAPHIC_TYPE: 4269, GEOG_ANGULAR_UNITS: 9102}), [], False,
         "GeoTIFF keys only: geographic CRS code 4269 (key 2048), degree. "
         "The coordinates are those of the other files, not degrees",
         {"record": "geotiff", "root": None, "horizontal": 4269,
          "vertical": None, "linear_unit": None}, ["IO-26"]),
        ("geotiff_projected_vertical.las",
         geokeys({GT_MODEL_TYPE: 1, GT_RASTER_TYPE: 1,
                  PROJECTED_CS_TYPE: 26917, PROJ_LINEAR_UNITS: 9001,
                  VERTICAL_CS_TYPE: 5703, VERTICAL_UNITS: 9001}), [], False,
         "GeoTIFF keys only: projected code 26917 (key 3072) and vertical "
         "code 5703 (key 4096)",
         {"record": "geotiff", "root": None, "horizontal": 26917,
          "vertical": 5703, "linear_unit": "metre"}, ["IO-26"]),
        ("geotiff_user_defined.las",
         geokeys({GT_MODEL_TYPE: 1, GT_RASTER_TYPE: 1,
                  GT_CITATION: ("ascii", 0, 33),
                  GEOGRAPHIC_TYPE: USER_DEFINED, GEOG_DATUM: USER_DEFINED,
                  GEOG_ANGULAR_UNITS: 9102, GEOG_ELLIPSOID: USER_DEFINED,
                  GEOG_SEMI_MAJOR: ("double", 0),
                  GEOG_INV_FLATTENING: ("double", 1),
                  PROJECTED_CS_TYPE: USER_DEFINED, PROJECTION: USER_DEFINED,
                  PROJ_COORD_TRANS: 1, PROJ_LINEAR_UNITS: 9001,
                  PROJ_NAT_ORIGIN_LONG: ("double", 2),
                  PROJ_NAT_ORIGIN_LAT: ("double", 3),
                  PROJ_FALSE_EASTING: ("double", 4),
                  PROJ_FALSE_NORTHING: ("double", 5),
                  PROJ_SCALE_AT_NAT_ORIGIN: ("double", 6)},
                 doubles=(6378137.0, 298.257222101, -81.5, 0.0, 500000.0,
                          0.0, 0.9996),
                 ascii_params="user-defined Transverse Mercator|"),
         [], False,
         "GeoTIFF keys only: a user-defined Transverse Mercator on a "
         "user-defined ellipsoid (keys 3072 and 2048 hold 32767), no code",
         {"record": "geotiff", "root": None, "horizontal": None,
          "vertical": None, "linear_unit": "metre"}, ["IO-26"]),
        ("none.las", [], [], False, "No CRS record at all", None, []),
        ("wkt1_compound.las", [wkt_record(WKT1_COMPOUND)], [], True,
         "Compound WKT 1 (COMPD_CS) of EPSG:26917 + EPSG:5703; the compound "
         "has no code of its own",
         {"record": "wkt-vlr", "root": None, "horizontal": 26917,
          "vertical": 5703, "linear_unit": "metre"}, []),
        ("wkt2_compound.las", [wkt_record(WKT2_COMPOUND)], [], True,
         "Compound WKT 2 (COMPOUNDCRS) of EPSG:26917 + EPSG:5703; the "
         "compound has no code of its own",
         {"record": "wkt-vlr", "root": None, "horizontal": 26917,
          "vertical": 5703, "linear_unit": "metre"}, []),
        ("wkt_and_geotiff.las",
         [wkt_record(WKT1_26917)] + geokeys(
             {GT_MODEL_TYPE: 1, GT_RASTER_TYPE: 1,
              PROJECTED_CS_TYPE: 32617, PROJ_LINEAR_UNITS: 9001}), [], True,
         "WKT 1 of EPSG:26917 and GeoTIFF keys of another CRS, EPSG:32617, "
         "with the WKT bit set: the WKT record wins (DM-35)",
         {"record": "wkt-vlr", "root": 26917, "horizontal": 26917,
          "vertical": None, "linear_unit": "metre"}, []),
        ("geotiff_custom_projection.las",
         geokeys({GT_MODEL_TYPE: 1, GT_RASTER_TYPE: 1,
                  GT_CITATION: ("ascii", 0, 36),
                  GEOGRAPHIC_TYPE: 4269, GEOG_ANGULAR_UNITS: 9102,
                  PROJECTED_CS_TYPE: USER_DEFINED, PROJECTION: USER_DEFINED,
                  PROJ_COORD_TRANS: 1, PROJ_LINEAR_UNITS: 9001,
                  PROJ_NAT_ORIGIN_LONG: ("double", 0),
                  PROJ_NAT_ORIGIN_LAT: ("double", 1),
                  PROJ_FALSE_EASTING: ("double", 2),
                  PROJ_FALSE_NORTHING: ("double", 3),
                  PROJ_SCALE_AT_NAT_ORIGIN: ("double", 4)},
                 doubles=(-81.5, 0.0, 500000.0, 0.0, 0.9996),
                 ascii_params="custom Transverse Mercator on NAD83|"),
         [], False,
         "GeoTIFF keys only: a user-defined Transverse Mercator (keys 3072 "
         "and 3074 hold 32767) on the EPSG geographic CRS 4269 (key 2048), "
         "metre: the ordinary encoding of a custom projection, a projected "
         "CRS without code (DM-36)",
         {"record": "geotiff", "root": None, "horizontal": None,
          "vertical": None, "linear_unit": "metre"}, ["DM-38", "IO-26"]),
        ("wkt_bytes_after_nul.las",
         [("LASF_Projection", 2112,
           WKT1_26917.encode("utf-8") + b"\0" + WKT1_COMPOUND.encode("utf-8")
           + b"\0", "OGC WKT")], [], True,
         "WKT 1 of EPSG:26917, a NUL, then other bytes (the compound WKT of "
         "wkt1_compound.las and a NUL): the record is read up to its first "
         "NUL, as lasR reads it",
         {"record": "wkt-vlr", "root": 26917, "horizontal": 26917,
          "vertical": None, "linear_unit": "metre"}, ["IO-26"]),
        ("wkt_empty_and_geotiff.las",
         [("LASF_Projection", 2112, b"\0" * 16, "OGC WKT")]
         + geokeys(projected, ascii_params=citation), [], False,
         "A WKT record of 16 NULs beside the GeoTIFF keys of EPSG:26917, "
         "without the WKT bit: the WKT record is empty and the keys give the "
         "CRS",
         {"record": "geotiff", "root": None, "horizontal": 26917,
          "vertical": None, "linear_unit": "metre"}, ["IO-26"]),
        ("wkt_esri_authority.las",
         [wkt_record(committed_wkt("gdal_esri102100_wkt1.wkt"))], [], True,
         "WKT 1 of ESRI:102100 as GDAL writes it: its root code is of the "
         "ESRI authority, which gives no code (D27)",
         {"record": "wkt-vlr", "root": None, "horizontal": None,
          "vertical": None, "linear_unit": "metre"}, []),
        ("wkt2_compound_root_code.las",
         [wkt_record(committed_wkt("gdal_7415_wkt2_2019.wkt"))], [], True,
         "Compound WKT 2 of EPSG:7415 (28992 + 5709) as GDAL writes it, with "
         "a code on its root only: the parts take their codes from the EPSG "
         "table (D29)",
         {"record": "wkt-vlr", "root": 7415, "horizontal": 28992,
          "vertical": 5709, "linear_unit": "metre"}, []),
        ("wkt_evlr_and_geotiff.las",
         geokeys({GT_MODEL_TYPE: 1, GT_RASTER_TYPE: 1,
                  PROJECTED_CS_TYPE: 32617, PROJ_LINEAR_UNITS: 9001}),
         [wkt_record(WKT1_26917)], True,
         "GeoTIFF keys of EPSG:32617 in variable length records and the WKT 1 "
         "of EPSG:26917 in an extended record, with the WKT bit set: the WKT "
         "record wins wherever it sits (DM-35, D32), where lasR takes the "
         "keys",
         {"record": "wkt-evlr", "root": 26917, "horizontal": 26917,
          "vertical": None, "linear_unit": "metre"}, ["IO-26"]),
        ("wkt_evlr_long.las", [], [wkt_record(long_wkt(WKT1_26917, 100001))],
         True,
         "WKT 1 of EPSG:26917 in an extended record, 100,001 bytes long by "
         "a node EXTENSION: one byte longer than GDAL, and so lasR, reads, it "
         "is kept as text and not parsed (D75)",
         {"record": "wkt-evlr", "root": None, "horizontal": None,
          "vertical": None, "linear_unit": None}, ["IO-23", "IO-26"]),
    ]
    for name, vlrs, evlrs, wkt_bit, purpose, crs, extra_req in variants:
        if crs and crs["record"].startswith("wkt"):
            # The first WKT record, ordinary before extended, up to its
            # first NUL, as DM-35 reads it.
            wkt = next(r[2] for r in vlrs + evlrs if r[1] == 2112
                       and r[2].split(b"\0", 1)[0].strip())
            wkt = wkt.split(b"\0", 1)[0].decode("utf-8")
            codes = wkt_codes(wkt) if len(wkt) <= MAX_PARSED_WKT else {
                "root": None, "horizontal": None, "vertical": None}
            assert all(codes[k] == crs[k] for k in codes), (name, codes)
        data, facts = build_las((1, 4), 1, pts, CRS_SCALE, CRS_OFFSET,
                                vlrs=vlrs, evlrs=evlrs, wkt_bit=wkt_bit)
        fx.add(f"crs/{name}", data,
               purpose="LAS 1.4, format 1, 50 points identical in every file "
               "of crs/. " + purpose,
               requirements=["DM-35", "DM-36"] + extra_req + ["VF-7"],
               crs=crs, **facts)


def make_extrabytes(fx):
    """Extra bytes: types 1 to 10 with the scale and offset bits set and
    unset, a type 0 descriptor, a deprecated array type, and trailing bytes
    that no descriptor covers."""
    descriptors = []  # (data type, name, options, scale, offset, note)
    for t in range(1, 11):
        # Bits unset, but the scale and offset fields hold values: a reader
        # must not apply them (DM-3).
        descriptors.append((t, f"t{t}_raw", 0, 0.5, 100.0))
        descriptors.append((t, f"t{t}_scaled", EB_SCALE | EB_OFFSET, 0.01,
                            1000.0))
    # Each bit on its own, with a value in the other field to ignore, and
    # the no data, min and max bits on one descriptor (not interpreted).
    descriptors.append((4, "t4_scale_only", EB_SCALE, 0.25, 7.0))
    descriptors.append((4, "t4_offset_only", EB_OFFSET, 0.25, 7.0))
    descriptors.append((6, "t6_nodata_min_max",
                        EB_NO_DATA | EB_MIN | EB_MAX, 0.0, 0.0))
    descriptors.append((0, "t0_undocumented", 3, 0.0, 0.0))
    descriptors.append((24, "t24_deprecated_i16x3", 0, 0.0, 0.0))
    trailing = 5

    payload = b""
    for t, name, options, scale, offset in descriptors:
        kw = {}
        if name == "t6_nodata_min_max":
            kw = dict(no_data=-1, minimum=-2**31, maximum=2**31 - 1)
        payload += eb_descriptor(t, name, options, scale=scale, offset=offset,
                                 description=f"type {t}", **kw)
    extra_size = sum(eb_size(t, o) for t, _, o, _, _ in descriptors) + trailing

    rng = Rng(SEED + 3000)
    pts = varied_points(rng, (1, 4), 6, 100)
    attributes = {}
    for i, p in enumerate(pts):
        p["withheld"] = 0
        extra = b""
        for t, name, options, _, _ in descriptors:
            if t == 0:
                raw = bytes(rng.int(0, 255) for _ in range(options))
                extra += raw
                value = raw.hex()
            elif t > 10:
                base, n = eb_base_type(t)
                values = [eb_value(base, rng, i) for _ in range(n)]
                extra += struct.pack(f"<{n}{EB_TYPES[base][0]}", *values)
                value = values
            else:
                value = eb_value(t, rng, i)
                extra += struct.pack(f"<{EB_TYPES[t][0]}", value)
            attributes.setdefault(name, []).append(value)
        extra += bytes(rng.int(0, 255) for _ in range(trailing))
        p["extra"] = extra
    data, facts = build_las((1, 4), 6, pts, VARIED_SCALE, VARIED_OFFSET,
                            vlrs=[("LASF_Spec", 4, payload, "Extra Bytes")],
                            extra_size=extra_size)
    first = {name: values[:3] for name, values in attributes.items()}
    fx.add("extrabytes/all_types.las", data,
           purpose=(f"LAS 1.4, format 6, 100 points, {len(descriptors)} "
                    f"extra-bytes descriptors and {trailing} trailing bytes "
                    f"per record ({extra_size} extra bytes). Types 1 to 10 "
                    "twice: '_raw' with options 0 but non-zero scale (0.5) "
                    "and offset (100) fields that must be ignored, '_scaled' "
                    "with bits 3 and 4 (scale 0.01, offset 1000); "
                    "'t4_scale_only' and 't4_offset_only' set one bit each "
                    "(scale 0.25, offset 7); 't6_nodata_min_max' sets bits 0 "
                    "to 2; 't0_undocumented' is type 0 with 3 bytes; "
                    "'t24_deprecated_i16x3' is the deprecated array type 24. "
                    "Raw values: point 0 the minimum of the type, point 1 the "
                    "maximum, point 2 zero"),
           requirements=["DM-3", "VF-7"], crs=None,
           extra_bytes={"descriptors": [
               {"name": n, "data_type": t, "options": o, "scale_field": s,
                "offset_field": f} for t, n, o, s, f in descriptors],
               "trailing_bytes": trailing,
               "raw_values_of_points_0_to_2": first},
           **facts)


EDGE_SCALE = (0.01, 0.01, 0.01)


def cm_point(x_cm, y_cm, z_cm, offset, **fields):
    """A point given in absolute centimetres, stored with scale 0.01."""
    return point(x=x_cm - round(offset[0] * 100),
                 y=y_cm - round(offset[1] * 100),
                 z=z_cm - round(offset[2] * 100), **fields)


def check_exact(points, offset, expected):
    """Assert that offset + 0.01 * stored gives exactly the intended
    coordinate (in centimetres) in f64: the points that sit on an edge or a
    cell line must sit on it exactly, not within rounding."""
    for p, (x_cm, y_cm) in zip(points, expected):
        for stored, off, cm in ((p["x"], offset[0], x_cm),
                                (p["y"], offset[1], y_cm)):
            if cm % 100 == 0:
                assert scaled(stored, 0.01, off) == cm // 100, (stored, cm)


def make_edges(fx):
    """Two tiles that share the edge x = 1100, a file with points on the
    cell lines of a 1 m and a 7 m grid, and one with negative coordinates."""
    # Roles, stored in UserData.
    interior, shared, inside, outside, outer, corner = range(6)
    legend = {"0": "interior", "1": "on the shared edge x = 1100",
              "2": "one scale step (0.01) inside its own tile",
              "3": "one scale step outside its own tile, inside the other",
              "4": "on an outer edge of the pair of tiles",
              "5": "on the shared edge and an outer edge (corner)"}
    offset = (1100.0, 2000.0, 0.0)
    specs = {
        "west": (1, 100500, [
            (110000, 201000, shared), (110000, 205000, shared),
            (110000, 207777, shared), (110000, 200000, corner),
            (110000, 210000, corner), (109999, 202000, inside),
            (109999, 206000, inside), (110001, 204000, outside),
            (110001, 208000, outside), (100000, 205000, outer),
            (105000, 200000, outer), (105000, 210000, outer),
            (100000, 200000, outer)]),
        "east": (2, 110500, [
            (110000, 201500, shared), (110000, 205000, shared),
            (110000, 208500, shared), (110000, 210000, corner),
            (110001, 202500, inside), (110001, 206500, inside),
            (109999, 204500, outside), (109999, 209000, outside),
            (120000, 205000, outer), (115000, 200000, outer),
            (115000, 210000, outer), (120000, 210000, outer)]),
    }
    gps_id = 0
    for name, (source_id, x0, specials) in specs.items():
        rng = Rng(SEED + 4000 + source_id)
        cells = [(x0 + 1000 * i, 200500 + 1000 * j, interior)
                 for j in range(10) for i in range(10)]
        pts, where = [], []
        for x_cm, y_cm, role in cells + specials:
            pts.append(cm_point(x_cm, y_cm, 10000 + rng.int(0, 2000), offset,
                                intensity=rng.int(0, 4000), user_data=role,
                                point_source_id=source_id,
                                classification=2 if role == interior else 1,
                                gps_time=float(gps_id)))
            where.append((x_cm, y_cm))
            gps_id += 1
        check_exact(pts, offset, where)
        data, facts = build_las((1, 2), 1, pts, EDGE_SCALE, offset,
                                file_source_id=source_id)
        nominal = [1000.0, 2000.0, 1100.0, 2100.0] if name == "west" else \
            [1100.0, 2000.0, 1200.0, 2100.0]
        fx.add(f"edges/tiles/{name}.las", data,
               purpose=(f"The {name} tile of a pair that shares the edge "
                        "x = 1100. Nominal extent "
                        f"[{nominal[0]:g}, {nominal[2]:g}] x [{nominal[1]:g}, "
                        f"{nominal[3]:g}]; 100 interior points on a 10 m "
                        "lattice and points on, just inside and just outside "
                        "the shared edge and on the outer edges. UserData "
                        "holds the role of each point, PointSourceId the "
                        "tile, GpsTime a unique id over both tiles. The "
                        "points (1100, 2050) and (1100, 2100) are in both "
                        "tiles"),
               requirements=["DM-20", "DM-21", "DM-23", "DM-24", "IO-43",
                             "VF-4", "VF-7"],
               crs=None, nominal_extent=nominal, user_data_legend=legend,
               **facts)

    # A VPC of the two tiles declaring their nominal extents (proj:bbox),
    # tighter than the points of the west tile, which reach x = 1100.01.
    features = []
    for name, nominal in (("west", [1000.0, 2000.0, 1100.0, 2100.0]),
                          ("east", [1100.0, 2000.0, 1200.0, 2100.0])):
        meta = fx.meta[f"edges/tiles/{name}.las"]
        features.append({
            "type": "Feature", "stac_version": "1.0.0",
            "stac_extensions": [
                "https://stac-extensions.github.io/pointcloud/v1.0.0/schema.json",
                "https://stac-extensions.github.io/projection/v1.1.0/schema.json"],
            "id": name, "geometry": None,
            "properties": {"datetime": "2026-12-11T00:00:00Z",
                           "pc:count": meta["point_count"],
                           "pc:encoding": "?", "pc:type": "lidar",
                           "proj:bbox": [nominal[0], nominal[1],
                                         meta["bounds"][2], nominal[2],
                                         nominal[3], meta["bounds"][5]]},
            "links": [],
            "assets": {"data": {"href": f"./tiles/{name}.las",
                                "roles": ["data"]}},
        })
    vpc = {"type": "FeatureCollection", "features": features}
    fx.add("edges/tiles.vpc", json_bytes(vpc),
           purpose=("Virtual point cloud of the two edge tiles. proj:bbox "
                    "holds the nominal extents, so the west tile has points "
                    "beyond its declared bounds (x = 1100.01); no CRS "
                    "(neither proj:epsg nor proj:wkt2), null geometry"),
           requirements=["IO-46", "DM-24", "VF-7"], format="vpc",
           point_count=sum(f["properties"]["pc:count"] for f in features))

    def line_mask(x_cm, y_cm):
        """Intensity of the cell-line files: which lines a point is on or
        next to, computed from its coordinates in centimetres."""
        mask = 0
        mask |= 1 if x_cm % 100 == 0 else 0
        mask |= 2 if x_cm % 700 == 0 else 0
        mask |= 4 if y_cm % 100 == 0 else 0
        mask |= 8 if y_cm % 700 == 0 else 0
        mask |= 16 if x_cm % 100 == 1 else 0
        mask |= 32 if x_cm % 100 == 99 else 0
        mask |= 64 if y_cm % 100 == 1 else 0
        mask |= 128 if y_cm % 100 == 99 else 0
        return mask

    mask_legend = {"1": "X on a 1 m line", "2": "X on a 7 m line",
                   "4": "Y on a 1 m line", "8": "Y on a 7 m line",
                   "16": "X one step (0.01) east of a 1 m line",
                   "32": "X one step west of a 1 m line",
                   "64": "Y one step north of a 1 m line",
                   "128": "Y one step south of a 1 m line"}

    def line_points(rng, x_range, y_range, offset):
        """Points on the lines of the 1 m and 7 m grids (multiples of 1 m and
        7 m, DM-28), on their crossings, one step to either side, at the
        corners of the box, and some in between. Coordinates in cm."""
        x0, x1 = x_range
        y0, y1 = y_range
        xy = [(x0, y0), (x1, y0), (x0, y1), (x1, y1)]  # box corners
        sevens_x = [x for x in range(x0, x1 + 1, 100) if x % 700 == 0]
        sevens_y = [y for y in range(y0, y1 + 1, 100) if y % 700 == 0]
        ones_x = [x for x in range(x0, x1 + 1, 100) if x % 700]
        ones_y = [y for y in range(y0, y1 + 1, 100) if y % 700]
        for x in sevens_x:
            xy.append((x, rng.int(y0 + 1, y1 - 1)))           # on a 7 m X line
            xy.append((x, sevens_y[len(xy) % len(sevens_y)]))  # 7 m crossing
        for y in sevens_y:
            xy.append((rng.int(x0 + 1, x1 - 1), y))
        for x in ones_x[::5]:
            xy.append((x, rng.int(y0 + 1, y1 - 1)))
            xy.append((x, ones_y[len(xy) % len(ones_y)]))       # 1 m crossing
        for y in ones_y[::5]:
            xy.append((rng.int(x0 + 1, x1 - 1), y))
        for x in sevens_x[1:-1] + ones_x[2:4]:
            y = rng.int(y0 + 1, y1 - 1)
            xy.extend([(x - 1, y), (x + 1, y)])                 # one step off
        for y in sevens_y[1:-1] + ones_y[2:4]:
            x = rng.int(x0 + 1, x1 - 1)
            xy.extend([(x, y - 1), (x, y + 1)])
        for x in (x0, x1):
            xy.append((x, rng.int(y0 + 1, y1 - 1)))             # box edges
        for y in (y0, y1):
            xy.append((rng.int(x0 + 1, x1 - 1), y))
        for _ in range(40):
            xy.append((rng.int(x0, x1), rng.int(y0, y1)))
        xy = list(dict.fromkeys(xy))  # drop repeated positions, keep order
        pts = [cm_point(x, y, rng.int(-1200, 300) if x0 < 0 else
                        rng.int(9000, 11000), offset,
                        intensity=line_mask(x, y), classification=2,
                        gps_time=float(i), point_source_id=3)
               for i, (x, y) in enumerate(xy)]
        check_exact(pts, offset, xy)
        return pts

    offset = (700.5, 1400.5, 0.0)
    pts = line_points(Rng(SEED + 5000), (70000, 77000), (140000, 147000),
                      offset)
    data, facts = build_las((1, 2), 1, pts, EDGE_SCALE, offset)
    fx.add("edges/cell_lines.las", data,
           purpose=("Points exactly on the cell lines of a 1 m and a 7 m grid "
                    "(lines at multiples of the resolution, DM-28), on their "
                    "crossings, one scale step (0.01) to either side, and on "
                    "the corners and edges of the bounding box [700, 770] x "
                    "[1400, 1470], which lie on 7 m lines. The offset "
                    "(700.5, 1400.5) is on no line; offset + 0.01 x stored "
                    "is exact for every point on a line. Intensity is a bit "
                    "mask of the lines a point is on or next to"),
           requirements=["DM-16", "DM-28", "DM-29", "VF-7"], crs=None,
           intensity_legend=mask_legend, **facts)

    offset = (0.0, 0.0, 0.0)
    pts = line_points(Rng(SEED + 6000), (-4900, 2100), (-3500, 3500), offset)
    data, facts = build_las((1, 2), 1, pts, EDGE_SCALE, offset)
    fx.add("edges/negative.las", data,
           purpose=("Negative coordinates: X in [-49, 21], Y in [-35, 35], Z "
                    "in [-12, 3], stored integers negative, the lines x = 0 "
                    "and y = 0 crossed, points on the 1 m and 7 m lines and "
                    "one step to either side, as in cell_lines.las. "
                    "Intensity is the same bit mask"),
           requirements=["DM-14", "DM-16", "DM-28", "DM-29", "VF-7"],
           crs=None, intensity_legend=mask_legend, **facts)


def make_chunk_edges(fx):
    """Files for the edges between chunks: pairs that overlap and store their
    coordinates in steps of 0.01 and of 0.25, so that a chunk that reads both
    rounds the points of one into the steps of the other (DM-14); one under a
    raster window (FX-15); and tiles that leave a corner of their common box
    empty (DM-30)."""
    offset = (1000.0, 2000.0, 0.0)
    # The steps of the coarse file are at 1009.85, 1010.10, 1019.85, 1020.10:
    # none on an edge.
    coarse_offset, coarse_scale = (1000.1, 2000.1, 0.0), (0.25, 0.25, 0.01)
    interior, over, under, kept, on = range(5)

    def legend(axis, first, second):
        return {
            "0": "interior",
            "1": f"below the edge {axis} = {first}, and at {first}.10 in the "
                 "steps of the coarse file",
            "2": f"below the edge {axis} = {second}, and at {second}.10 in "
                 "the steps of the coarse file",
            "3": "near an edge, and on its side in the steps of both files",
            "4": f"on the edge {axis} = {first} or {second}"}

    # Along the axis of the edges and across it, in cm from the offsets.
    cm = ([(50 + 100 * i, 550, interior) for i in range(30)]
          + [(999, 200, over), (998, 210, over), (1999, 300, under),
             (996, 400, kept), (1996, 450, kept), (1004, 800, kept),
             (2004, 850, kept), (1000, 600, on), (2000, 650, on)])
    for a, _, role in cm:
        # What the roles say, by DM-14.
        x = scaled(a, 0.01, 1000.0)
        q = (x - coarse_offset[0]) / coarse_scale[0]
        moved = scaled(int(q + 0.5), coarse_scale[0], coarse_offset[0])
        for edge, crossing in ((1010.0, over), (1020.0, under)):
            assert (x < edge < moved) == (role == crossing), (x, moved)
            assert not moved < edge <= x, (x, moved)
        assert (x in (1010.0, 1020.0)) == (role == on), x
    for suffix, axis, first in (("", "X", 1010), ("_y", "Y", 2010)):
        def turned(a, b):
            return (b, a) if suffix else (a, b)
        fine = []
        for i, (a, b, role) in enumerate(cm):
            x, y = turned(a, b)
            fine.append(cm_point(100000 + x, 200000 + y, 100, offset,
                                 gps_time=float(i), user_data=role,
                                 classification=2, point_source_id=1))
        data, facts = build_las((1, 2), 1, fine, EDGE_SCALE, offset,
                                file_source_id=1)
        common = ("One of two files that overlap and have other scales and "
                  f"offsets, for the edges at {axis} = {first} and "
                  f"{first + 10} of chunks of 10 m")
        req = ["DM-14", "DM-21", "DM-23", "DM-29", "VF-4", "VF-7"]
        fx.add(f"edges/scales/fine{suffix}.las", data,
               purpose=(f"{common}: steps of 0.01. Read into the steps of "
                        f"coarse{suffix}.las, two points below the first edge "
                        "and one below the second round over it; two lie on "
                        "the edges. UserData holds the role of each point, "
                        "GpsTime its index"),
               requirements=req, crs=None,
               user_data_legend=legend(axis, first, first + 10), **facts)
        if not suffix:
            fx.add_pdal("edges/scales/fine.copc.laz", data,
                        {"type": "writers.copc", "forward": "all",
                         "fixed_seed": True, "threads": 1,
                         "scale_x": 0.01, "scale_y": 0.01, "scale_z": 0.01,
                         "offset_x": offset[0], "offset_y": offset[1],
                         "offset_z": offset[2], "creation_doy": CREATION_DOY,
                         "creation_year": CREATION_YEAR,
                         "system_id": SYSTEM_ID, "software_id": SOFTWARE_ID},
                        purpose=f"{common}: the points of fine.las as COPC, "
                                "made by PDAL (writers.copc, fixed seed, one "
                                "thread), so in point format 6",
                        requirements=req + ["IO-34"], crs=None,
                        **dict(facts, las_version="1.4", point_format=6))
        pts = []
        for i in range(16):
            x, y = turned(44 + 2 * i, 4)
            pts.append(point(x=x, y=y, z=100, gps_time=100.0 + i,
                             classification=2, point_source_id=2))
        data, facts = build_las((1, 2), 1, pts, coarse_scale, coarse_offset,
                                file_source_id=2)
        fx.add(f"edges/scales/coarse{suffix}.las", data,
               purpose=(f"{common}: steps of 0.25, inside the chunk between "
                        "the two edges. First in the catalog, it gives that "
                        "chunk its scale"),
               requirements=req, crs=None, **facts)

    pts = [cm_point(100050 + 100 * i, 200050 + 100 * j, 100 * i * i, offset,
                    gps_time=float(30 * j + i), classification=2)
           for j in range(8) for i in range(30)]
    data, facts = build_las((1, 2), 1, pts, EDGE_SCALE, offset)
    fx.add("edges/window.las", data,
           purpose=("A lattice of 1 m, X from 1000.5 to 1029.5, whose Z grows "
                    "with the square of X, for a raster of 4 m with a window "
                    "of 12 m in chunks of 10 m: the edge X = 1010 lies within "
                    "a cell, the edge 1020 on a cell line"),
           requirements=["FX-15", "DM-30", "DM-32", "VF-4", "VF-7"],
           crs=None, **facts)

    # Three tiles of 20 m of four. The south-west one is missing, and above it
    # the south edge of the box of `nw` lies on a line of 5 m cells with a
    # point on it, whose cell no tile's aligned box holds. `nw` has a point on
    # the corner that the tiles share. Lattices of 2.5 m, in cm.
    tiles = {"se": (102050, 200050, []), "ne": (102100, 202050, [(102500, 202000)]),
             "nw": (100050, 202050, [(100300, 202000), (102000, 202000),
                                     (102000, 203000)])}
    # The second set is the first turned by 90 degrees to negative
    # coordinates, where DM-28 rounds the other way: the edge is an east one.
    for folder, turn, where in (
            ("l_shape", lambda x, y: (x, y),
             "the south edge of nw, y = 2020, on a 5 m cell line"),
            ("l_shape_negative", lambda x, y: (-y, x - 204000),
             "the east edge of nw, x = -2020, on a 5 m cell line")):
        k = 0
        for name, (x0, y0, special) in tiles.items():
            at = [(x0 + 250 * i, y0 + 250 * j) for j in range(8)
                  for i in range(8)] + special
            off = (0.0, 0.0, 0.0)
            pts = []
            for x, y in at:
                x, y = turn(x, y)
                pts.append(cm_point(x, y, 100 * (k % 97), off,
                                    gps_time=float(k), classification=2))
                k += 1
            check_exact(pts, off, [turn(x, y) for x, y in at])
            data, facts = build_las((1, 2), 1, pts, EDGE_SCALE, off)
            fx.add(f"edges/{folder}/{name}.las", data,
                   purpose=("One of three tiles of 20 m that leave the fourth "
                            f"corner of their common box empty, with {where}, "
                            "and points on it that no neighbour lies beyond; "
                            "nw also has a point on the corner that the "
                            "tiles share"),
                   requirements=["DM-21", "DM-29", "DM-30", "DM-32", "FX-15",
                                 "VF-4", "VF-7"],
                   crs=None, **facts)


def make_strays(fx):
    """Two files far apart, one with points outside its header box: each kind
    of point that DM-24 names, for chunks of 10 m. The squares go from 1000 to
    1040 in X and from 2000 to 2030 in Y, and only those of the two boxes
    become chunks (DM-18)."""
    offset = (1000.0, 2000.0, 0.0)
    inside, beyond, left_out, unread = range(4)
    legend = {"0": "inside the header box",
              "1": "beyond an outer edge of the catalog: owned by the chunk of "
                   "the file",
              "2": "in a square that no header box touches: no owner",
              "3": "in the square of far.las, whose chunk does not read this "
                   "file: no owner"}
    for name, x0, y0, strays in (
            ("near", 100050, 200050, [(99500, 200500, beyond),
                                      (100500, 199700, beyond),
                                      (101500, 200500, left_out),
                                      (103500, 202500, unread)]),
            ("far", 103050, 202050, [])):
        at = [(x0 + 250 * i, y0 + 250 * j, inside) for j in range(4)
              for i in range(4)]
        pts = [cm_point(x, y, 100 * k, offset, gps_time=float(k),
                        user_data=role, classification=2)
               for k, (x, y, role) in enumerate(at + strays)]
        box = bounds_of(pts[:len(at)], EDGE_SCALE, offset)
        data, facts = build_las((1, 2), 1, pts, EDGE_SCALE, offset,
                                defects={"header_bounds": box})
        fx.add(f"edges/strays/{name}.las", data,
               purpose=("One of two files far apart, for chunks of 10 m"
                        + (": 16 points in its header box and four outside "
                           "it, two beyond the outer edges of the catalog, "
                           "one in a square that no box touches and one in "
                           "the square of the other file. UserData holds the "
                           "role" if strays else ": 16 points in its box")),
               requirements=["DM-18", "DM-21", "DM-23", "DM-24", "VF-4",
                             "VF-7"],
               crs=None, user_data_legend=legend, **facts)


def make_gps(fx):
    """Two tiles side by side whose GPS times are in the two encodings."""
    offset = (1000.0, 2000.0, 0.0)
    for name, week, x0, first in (("week", True, 0, 345600.25),
                                  ("adjusted", False, 1000, 3.0e8 + 0.25)):
        pts = [point(x=x0 + 100 * i, y=100 * i, z=1000 + i, intensity=i,
                     return_number=1, number_of_returns=1, classification=2,
                     gps_time=first + i) for i in range(8)]
        data, facts = build_las((1, 2), 1, pts, EDGE_SCALE, offset,
                                week_time=week)
        says = ("GPS week time, bit 0 of the global encoding unset: seconds "
                "of a week" if week else
                "adjusted standard GPS time, bit 0 of the global encoding "
                "set: seconds since 1980 less 10^9")
        fx.add(f"gps/{name}.las", data,
               purpose=f"8 points whose GPS times are {says}. With the other "
                       "file of the directory, whose points lie beside these, "
                       "two sources that one file cannot hold with their "
                       "times (V97)",
               requirements=["IO-27", "DM-8", "VF-7"], crs=None, **facts)


# The point format 6 dataset and its EPT octree.
P6_SCALE = (0.01, 0.01, 0.01)
P6_OFFSET = (500000.0, 4400000.0, 0.0)
# A cube of 64 m whose minimum is the offset in X and Y. The points cover
# X in [500016, 500048), Y in [4400000, 4400032) and Z in [200, 225): two
# nodes at depth 1 (1-0-0-0 and 1-1-0-0) and up to eight at depth 2.
EPT_CUBE_MIN_CM = (50000000, 440000000, 19600)
EPT_CUBE_CM = 6400
EPT_SPAN = 8
EPT_MAX_DEPTH = 2
EPT_SPLIT = (1, 1, 0, 0)  # this node's subtree goes to a second file


def p6_points():
    """About 3000 points of format 6: a sloping ground and five tree crowns,
    pulses of one to four returns, classes 2 (ground), 1 and 5. Integer
    arithmetic only, in centimetres."""
    rng = Rng(SEED + 7000)
    trees = [(rng.int(300, 2900), rng.int(300, 2900), rng.int(1200, 2200),
              rng.int(250, 450)) for _ in range(5)]
    pts = []
    pulse = 0
    while len(pts) < 3000:
        x, y = rng.int(1600, 4799), rng.int(0, 3199)  # cm from the offset
        ground = 20000 + (3 * (x - 1600) + 2 * y) // 100 + rng.int(-5, 5)
        canopy = 0
        for tx, ty, h, r in trees:
            d2 = (x - 1600 - tx) ** 2 + (y - ty) ** 2
            if d2 < r * r:
                canopy = max(canopy, h - h * d2 // (r * r))
        if canopy > 400 and not rng.chance(1, 5):
            # A vegetation pulse: the first return near the crown surface,
            # intermediate ones between, the last on the ground.
            n = rng.int(2, 4)
            top = ground + canopy - rng.int(0, 100)
            middle = sorted((rng.int(ground + 100, top - 50)
                             for _ in range(n - 2)), reverse=True)
            heights = [top] + middle + [ground]
        else:
            n, heights = 1, [ground]
        flags = dict(synthetic=int(rng.chance(1, 50)),
                     keypoint=int(rng.chance(1, 50)),
                     overlap=int(rng.chance(1, 10)),
                     scan_direction=rng.bit(), edge=int(rng.chance(1, 40)))
        angle = rng.int(-3000, 3000)
        channel = rng.int(0, 1)
        for k, z in enumerate(heights):
            last = k == n - 1
            pts.append(point(
                x=x, y=y, z=z,
                intensity=rng.int(200, 900) if last else rng.int(20, 400),
                return_number=k + 1, number_of_returns=n,
                classification=2 if last else (5 if z - ground > 300 else 1),
                scanner_channel=channel, scan_angle=angle,
                user_data=rng.int(0, 255), point_source_id=7,
                gps_time=3.0e8 + pulse / 1e5, **flags))
        pulse += 1
    return pts


def ept_nodes(points):
    """Assign every point to an octree node, as Entwine does in spirit: a
    node keeps the first point that falls in each of its span^3 voxels and
    passes the others down; the deepest level keeps everything. Returns
    {(d, x, y, z): [points]} in the order the points came."""
    nodes = {}
    taken = set()
    for p in points:
        rel = (p["x"] + 50000000 - EPT_CUBE_MIN_CM[0],
               p["y"] + 440000000 - EPT_CUBE_MIN_CM[1],
               p["z"] - EPT_CUBE_MIN_CM[2])
        assert all(0 <= r < EPT_CUBE_CM for r in rel), rel
        for depth in range(EPT_MAX_DEPTH + 1):
            size = EPT_CUBE_CM >> depth
            key = (depth,) + tuple(r // size for r in rel)
            voxel = tuple((r % size) * EPT_SPAN // size for r in rel)
            if depth == EPT_MAX_DEPTH or (key, voxel) not in taken:
                taken.add((key, voxel))
                nodes.setdefault(key, []).append(p)
                break
    return dict(sorted(nodes.items()))


def node_name(key):
    return "-".join(str(k) for k in key)


def in_subtree(key, root):
    """Whether octree node `key` is `root` or one of its descendants."""
    shift = key[0] - root[0]
    return shift >= 0 and all(key[i] >> shift == root[i] for i in (1, 2, 3))


def make_pdrf6(fx):
    pts = p6_points()
    wkt = [wkt_record(WKT1_26917)]
    crs = {"record": "wkt-vlr", "root": 26917, "horizontal": 26917,
           "vertical": None, "linear_unit": "metre"}
    data, facts = build_las((1, 4), 6, pts, P6_SCALE, P6_OFFSET, vlrs=wkt)
    n = len(pts)
    common = "One dataset stored four ways with the same scale and offset"
    req = ["VF-4", "VF-7"]
    fx.add("pdrf6/dataset.las", data,
           purpose=(f"{common}: LAS 1.4, format 6, {n} points, scale 0.01, "
                    "WKT of EPSG:26917. Ground and five tree crowns, one to "
                    "four returns per pulse, ordered by GPS time"),
           requirements=req + ["IO-22"], crs=crs, **facts)
    pdal_las = {"forward": "all", "minor_version": 4, "dataformat_id": 6,
                "scale_x": P6_SCALE[0], "scale_y": P6_SCALE[1],
                "scale_z": P6_SCALE[2], "offset_x": P6_OFFSET[0],
                "offset_y": P6_OFFSET[1], "offset_z": P6_OFFSET[2],
                "creation_doy": CREATION_DOY, "creation_year": CREATION_YEAR,
                "system_id": SYSTEM_ID, "software_id": SOFTWARE_ID}
    fx.add_pdal("pdrf6/dataset.laz", data,
                dict(pdal_las, type="writers.las", compression="true"),
                purpose=(f"{common}: dataset.las compressed to LAZ by PDAL "
                         "(writers.las), so in chunks of 50,000 points: one "
                         "chunk"),
                requirements=req + ["IO-28", "IO-29"], crs=crs,
                same_points_as="pdrf6/dataset.las", **facts)
    fx.add_pdal("pdrf6/dataset.copc.laz", data,
                dict(pdal_las, type="writers.copc", fixed_seed=True,
                     threads=1, **{k: None for k in ("minor_version",
                                                     "dataformat_id")}),
                purpose=f"{common}: dataset.las as COPC, made by PDAL "
                        "(writers.copc, fixed seed, one thread)",
                requirements=req + ["IO-32", "IO-33", "IO-34", "IO-35",
                                    "IO-36"],
                crs=crs, same_points_as="pdrf6/dataset.las", **facts)

    # EPT: the octree, one LAS tile per node compressed by PDAL, ept.json and
    # a hierarchy in two files.
    nodes = ept_nodes(pts)
    for key, node_pts in nodes.items():
        size = EPT_CUBE_CM >> key[0]
        for p in node_pts:  # every point lies in the cube of its node
            rel = (p["x"] + 50000000 - EPT_CUBE_MIN_CM[0],
                   p["y"] + 440000000 - EPT_CUBE_MIN_CM[1],
                   p["z"] - EPT_CUBE_MIN_CM[2])
            assert all(key[i + 1] * size <= rel[i] <= (key[i + 1] + 1) * size
                       for i in range(3))
    assert (0, 0, 0, 0) in nodes, "the root tile must hold points"
    assert EPT_SPLIT in nodes and any(
        in_subtree(k, EPT_SPLIT) and k != EPT_SPLIT for k in nodes)
    assert max(k[0] for k in nodes) >= 2
    for key, node_pts in nodes.items():
        tile, tile_facts = build_las((1, 4), 6, node_pts, P6_SCALE, P6_OFFSET,
                                     vlrs=wkt)
        name = node_name(key)
        fx.add_pdal(f"pdrf6/ept/ept-data/{name}.laz", tile,
                    dict(pdal_las, type="writers.las", compression="true"),
                    purpose=(f"EPT tile {name}: the {len(node_pts)} points "
                             f"of octree node {name}, a LAS tile made by the "
                             "generator and compressed by PDAL"),
                    requirements=["IO-40", "VF-7"], crs=crs, **tile_facts)

    cube = [EPT_CUBE_MIN_CM[0] / 100, EPT_CUBE_MIN_CM[1] / 100,
            EPT_CUBE_MIN_CM[2] / 100,
            (EPT_CUBE_MIN_CM[0] + EPT_CUBE_CM) / 100,
            (EPT_CUBE_MIN_CM[1] + EPT_CUBE_CM) / 100,
            (EPT_CUBE_MIN_CM[2] + EPT_CUBE_CM) / 100]

    def dim(name, kind, size, **kw):
        return dict({"name": name, "type": kind, "size": size}, **kw)

    ept = {
        "bounds": cube,
        "boundsConforming": facts["bounds"],
        "dataType": "laszip",
        "hierarchyType": "json",
        "points": n,
        # The dimensions PDAL reads from a format 6 tile. Readers of lasR and
        # lasrust take the schema from a tile instead (IO-38).
        "schema": [
            dim("X", "signed", 4, scale=P6_SCALE[0], offset=P6_OFFSET[0]),
            dim("Y", "signed", 4, scale=P6_SCALE[1], offset=P6_OFFSET[1]),
            dim("Z", "signed", 4, scale=P6_SCALE[2], offset=P6_OFFSET[2]),
            dim("Intensity", "unsigned", 2),
            dim("ReturnNumber", "unsigned", 1),
            dim("NumberOfReturns", "unsigned", 1),
            dim("ScanDirectionFlag", "unsigned", 1),
            dim("EdgeOfFlightLine", "unsigned", 1),
            dim("Classification", "unsigned", 1),
            dim("Synthetic", "unsigned", 1),
            dim("KeyPoint", "unsigned", 1),
            dim("Withheld", "unsigned", 1),
            dim("Overlap", "unsigned", 1),
            dim("ScanAngleRank", "float", 4),
            dim("UserData", "unsigned", 1),
            dim("PointSourceId", "unsigned", 2),
            dim("GpsTime", "float", 8),
            dim("ScanChannel", "unsigned", 1),
        ],
        "span": EPT_SPAN,
        "srs": {"authority": "EPSG", "horizontal": "26917", "wkt": WKT1_26917},
        "version": "1.0.0",
    }
    fx.add("pdrf6/ept/ept.json", json_bytes(ept),
           purpose=(f"{common}: EPT 1.0.0 (laszip tiles, json hierarchy), "
                    f"cube {cube}, span {EPT_SPAN}, {len(nodes)} tiles over "
                    f"depths 0 to {EPT_MAX_DEPTH}, the root tile 0-0-0-0 "
                    "holding points. The hierarchy is split: "
                    f"0-0-0-0.json gives {node_name(EPT_SPLIT)} the count -1, "
                    f"its subtree is in {node_name(EPT_SPLIT)}.json"),
           requirements=req + ["IO-37", "IO-38", "IO-39", "IO-40", "IO-41",
                               "IO-42", "DM-35", "IO-43"],
           format="ept", crs=crs, same_points_as="pdrf6/dataset.las",
           **facts)

    # Hierarchy: a node's count, or -1 when its subtree, itself included,
    # is in ept-hierarchy/<node>.json (EPT specification).
    root_file = {node_name(k): len(v) for k, v in nodes.items()
                 if not in_subtree(k, EPT_SPLIT)}
    root_file[node_name(EPT_SPLIT)] = -1
    root_file = dict(sorted(root_file.items(),
                            key=lambda kv: tuple(map(int, kv[0].split("-")))))
    split_file = {node_name(k): len(v) for k, v in nodes.items()
                  if in_subtree(k, EPT_SPLIT)}
    for name, content, what in (
            ("0-0-0-0", root_file, "the root hierarchy file; its -1 entry "
             f"points to {node_name(EPT_SPLIT)}.json"),
            (node_name(EPT_SPLIT), split_file,
             "the hierarchy file reached through the -1 entry of "
             "0-0-0-0.json: the node and its subtree")):
        fx.add(f"pdrf6/ept/ept-hierarchy/{name}.json", json_bytes(content),
               purpose=f"EPT hierarchy: {what}",
               requirements=["IO-39", "VF-7"], format="ept-hierarchy",
               point_count=sum(v for v in content.values() if v > 0),
               nodes=len(content))


def make_las15(fx):
    """The format 6 dataset as LAS 1.5, LAS and LAZ, as LAStools writes it
    (`las2las -set_version 1.5`): what IO-22 refuses (D14, V20)."""
    data = fx.files["pdrf6/dataset.las"]
    facts = {k: fx.meta["pdrf6/dataset.las"][k]
             for k in ("point_format", "point_count", "bounds", "scale",
                       "offset", "crs")}
    common = ("pdrf6/dataset.las as LAS 1.5, made by LAStools' las2las "
              "(-set_version 1.5): a header of 393 bytes, which adds the "
              "largest and smallest GPS times and a time offset")
    for name, arguments, what in (
            ("pdrf6.las", ["-set_version", "1.5"], ""),
            ("pdrf6.laz", ["-set_version", "1.5", "-olaz"],
             ", compressed: LAZ item POINT14 version 4")):
        fx.add_lastools(f"las15/{name}", data, "las2las", arguments,
                        purpose=f"{common}{what}. LAS 1.5 is refused "
                                "(IO-22, D14); lasR reads it (V20)",
                        requirements=["IO-22", "VF-7"], las_version="1.5",
                        same_points_as="pdrf6/dataset.las", **facts)


def json_bytes(obj):
    encoded = json.dumps(obj, indent=2, ensure_ascii=False) + "\n"
    return encoded.encode("utf-8")


def build_all():
    fx = Fixtures()
    make_formats(fx)
    make_defects(fx)
    make_crs(fx)
    make_extrabytes(fx)
    make_edges(fx)
    make_chunk_edges(fx)
    make_strays(fx)


    make_gps(fx)
    make_pdrf6(fx)
    make_las15(fx)
    # Self-check: what the generator wrote reads back as it says.
    for path, data in fx.files.items():
        if path.endswith(".las") and not path.startswith("defects/"):
            h = parse_header(data)
            m = fx.meta[path]
            for k in ("las_version", "point_format", "point_count", "scale",
                      "offset"):
                assert h[k] == m[k], (path, k, h[k], m[k])
    return fx


# ---------------------------------------------------------------------------
# PDAL
# ---------------------------------------------------------------------------

# What lasR did with some of the files: `exec(summarise(), on = file)` with
# one core. Observed with lasR 0.23.0 built from d106d8a4 when P0-3 was
# written, and again with lasR v0.23, commit c16f7aa9, in the reference
# image of P1-0, which gave the same points, messages and errors for every
# file. The files of las15/ and the LAZ files of defects/ were added later
# (P1-2) and observed with v0.23 only. Recorded as facts for later tests; the
# generator does not run lasR. Messages are as lasR printed them, with the
# path made relative.
_WAVE = {"points": 100, "note": "PDAL refuses formats with wave packets; "
         "lasR reads them as formats 1, 3, 6 and 8 (DM-4). Its bounds agree "
         "with the manifest to single precision (lasR's summarise metrics "
         "are f32)"}
_PAIR = ("Read alone. Read with the other tile (two files or the directory "
         "edges/tiles), lasR counts 242 points: the 17 points of each tile "
         "that lie in the closed box of the other are core points of both "
         "chunks (spec section 12, V13)")
LASR_OBSERVED = {
    "defects/count_larger_than_file.las": {
        "error": "'end-of-file' after 100 of 150 points for "
                 "'defects/count_larger_than_file.las'",
        "note": "lasR fails: it does not tolerate this defect, which IO-24 "
                "says lasrust tolerates"},
    "defects/count_smaller_than_file.las": {"points": 60},
    "defects/counts_legacy_larger.las": {
        "points": 100, "note": "LASlib reads the legacy count when it is not "
                               "0; PDAL reads the 64-bit count"},
    "defects/counts_legacy_smaller.las": {
        "points": 60, "note": "LASlib reads the legacy count when it is not "
                              "0; PDAL reads the 64-bit count"},
    "defects/counts_legacy_larger.laz": {
        "points": 100,
        "note": "LASlib reads the legacy count when it is not 0, without a "
                "warning, as for the LAS file; PDAL reads the 64-bit count, "
                "60; IO-24 reads 100, which the chunk table allows "
                "(tests/corpus/defect_counts_legacy_larger_laz)"},
    "defects/counts_legacy_smaller.laz": {
        "points": 60,
        "note": "LASlib reads the legacy count when it is not 0, without a "
                "warning, as for the LAS file; PDAL reads the 64-bit count, "
                "100; IO-24 reads 100, which the chunk table allows (spec "
                "V27; tests/corpus/defect_counts_legacy_smaller_laz)"},
    "defects/extrabytes_bad_record_length.las": {"points": 100},
    "defects/extrabytes_unbacked.las": {
        "points": 100,
        "messages": ["WARNING: Malformed file: the Extra Bytes VLR declares "
                     "6 byte(s) of extra attributes but each point record "
                     "only reserves 2. Unbacked extra attributes are read as "
                     "0."]},
    "defects/geokeys_count_too_large.las": {
        "points": 100,
        "messages": ["WARNING: GeoKeyDirectoryTag claims 8 keys but payload "
                     "only has room for 4; truncating"]},
    "defects/header_bounds_stale.las": {
        "points": 64, "note": "lasR drops the 36 points that lie outside the "
                              "header bounds; DM-24 keeps them"},
    "defects/truncated_last_record.las": {
        "error": "'end-of-file' after 99 of 100 points for "
                 "'defects/truncated_last_record.las'",
        "note": "lasR fails on the partial record"},
    "defects/vlr_count_too_large.las": {
        "points": 100,
        "messages": ["WARNING: only 0 bytes until point block after reading 1 "
                     "of 3 vlrs. skipping remaining vlrs ..."]},
    "formats/las1.3_pdrf4.las": _WAVE,
    "formats/las1.3_pdrf5.las": _WAVE,
    "formats/las1.4_pdrf4.las": _WAVE,
    "formats/las1.4_pdrf5.las": _WAVE,
    "formats/las1.4_pdrf9.las": _WAVE,
    "formats/las1.4_pdrf10.las": _WAVE,
    "extrabytes/all_types.las": {
        "points": 100,
        "messages": ["WARNING: data type 24 of attribute 24 "
                     "('t24_deprecated_i16x3') is deprecated"]},
    "edges/tiles/west.las": {"points": 113, "note": _PAIR},
    "edges/tiles/east.las": {"points": 112, "note": _PAIR},
    "edges/tiles.vpc": {
        "points": 234, "note": "Each chunk is the declared box of a tile "
                               "and reads both tiles: no point is dropped; "
                               "the 2 points of each tile beyond its "
                               "declared box are counted by the chunk of the "
                               "other tile, and the 9 points on x = 1100, in "
                               "both declared boxes, are counted twice "
                               "(tests/corpus/summarise_edges_vpc)"},
    "crs/geotiff_custom_projection.las": {
        "points": 50,
        "note": "lasR reads key 3072 only: epsg 32767 and an empty WKT, as "
                "for user-defined keys (spec V41; tests/corpus/"
                "crs_geotiff_custom_projection)"},
    "crs/wkt_bytes_after_nul.las": {
        "points": 50,
        "note": "lasR reads the WKT record up to its first NUL: epsg 26917 "
                "and the 615 bytes of its WKT (tests/corpus/"
                "crs_wkt_bytes_after_nul)"},
    "crs/wkt_empty_and_geotiff.las": {
        "points": 50,
        "note": "lasR takes the empty WKT record for the CRS: epsg 0 and an "
                "empty WKT, although the keys give 26917; it copies both "
                "records into the LAS files it writes (spec V64; "
                "tests/corpus/crs_wkt_empty_and_geotiff)"},
    "crs/wkt_esri_authority.las": {
        "points": 50,
        "note": "lasR reports the code of the ESRI authority as epsg: 102100 "
                "(spec V62; tests/corpus/crs_wkt_esri_authority)"},
    "crs/wkt2_compound_root_code.las": {
        "points": 50,
        "note": "lasR reports epsg 7415; GDAL writes the CRS into lasR's "
                "rasters as user-defined keys (spec V65; tests/corpus/"
                "crs_wkt2_compound_root_code)"},
    "crs/wkt_evlr_and_geotiff.las": {
        "points": 50,
        "note": "lasR takes the keys, epsg 32617 with GDAL's WKT of 32617, "
                "and reads the WKT of the extended record only when the keys "
                "and the ordinary records give no valid CRS; its LAS files "
                "hold the keys and that WKT, not the extended record (spec "
                "V66; tests/corpus/crs_wkt_evlr_and_geotiff)"},
    "crs/wkt_evlr_long.las": {
        "points": 50,
        "note": "lasR keeps the WKT without a code, epsg 0: GDAL reads a WKT "
                "of up to 100,000 bytes and refuses a longer one; its LAS "
                "file holds the first 34,466 bytes of it, the length of an "
                "ordinary record being cut to 16 bits (spec V53; "
                "tests/corpus/crs_wkt_evlr_long)"},
    "las15/pdrf6.las": {
        "points": 3002,
        "note": "lasR reads LAS 1.5 through LASlib, without a warning: the "
                "points of pdrf6/dataset.las and its CRS, epsg 26917; IO-22 "
                "refuses it (spec V20; tests/corpus/summarise_las15)"},
    "las15/pdrf6.laz": {
        "points": 3002,
        "note": "lasR reads LAS 1.5 through LASlib, the LAZ item POINT14 of "
                "version 4 included, without a warning: the points of "
                "pdrf6/dataset.las and its CRS, epsg 26917; IO-22 refuses it "
                "(spec V20; tests/corpus/summarise_las15)"},
    "pdrf6/dataset.las": {"points": 3002},
    "pdrf6/dataset.laz": {"points": 3002},
    "pdrf6/dataset.copc.laz": {"points": 3002},
    "pdrf6/ept/ept.json": {"points": 3002},
}


def run(cmd, cwd, stdin=None):
    return subprocess.run(cmd, cwd=cwd, input=stdin, capture_output=True,
                          text=True)


def pdal_version():
    out = run(["pdal", "--version"], cwd=REPO).stdout
    for line in out.splitlines():
        if line.startswith("pdal "):
            return line[5:].strip()
    return out.strip()


def pdal_translate(source, dest, writer, workdir):
    """Write `source` (LAS bytes) to `dest` with a PDAL writer."""
    src = Path(workdir) / "source.las"
    src.write_bytes(source)
    stage = {k: v for k, v in writer.items() if v is not None}
    stage["filename"] = str(dest)
    pipeline = json.dumps({"pipeline": [{"type": "readers.las",
                                         "filename": str(src)}, stage]})
    result = run(["pdal", "pipeline", "--stdin"], cwd=workdir, stdin=pipeline)
    if result.returncode != 0:
        sys.exit(f"PDAL failed to write {dest}:\n{result.stderr}")


# ---------------------------------------------------------------------------
# LAStools
# ---------------------------------------------------------------------------

# The tools of LAStools the generator runs, under the names the reference
# image installs them (tools/reference/Dockerfile).
LASTOOLS = ("las2las", "laszip")


def lastools_version():
    """The version LAStools prints, the same for every tool of a build."""
    out = run(["las2las", "-version"], cwd=REPO)
    line = (out.stdout + out.stderr).strip().splitlines()[0]
    return line.split(" version ")[-1].strip()


def lastools_make(source, dest, tool, arguments, workdir):
    """Write `source` (LAS bytes) to `dest` with a tool of LAStools."""
    src = Path(workdir) / "source.las"
    src.write_bytes(source)
    result = run([tool, "-i", str(src), *arguments, "-o", str(dest)],
                 cwd=workdir)
    if result.returncode != 0 or not Path(dest).exists():
        sys.exit(f"{tool} failed to write {dest}:\n{result.stderr}")


# The header fields `patch_header` overwrites: offset and struct format.
PATCHABLE = {"legacy_count": (107, "<I"), "count": (247, "<Q")}


def patch_header(data, patch):
    """`data` with the header fields of `patch` overwritten: the legacy and
    the 64-bit point counts, the defects of IO-24 a tool would not write."""
    out = bytearray(data)
    for field, value in patch.items():
        at, form = PATCHABLE[field]
        struct.pack_into(form, out, at, value)
    return bytes(out)


def laszip_facts(data):
    """The LASzip record and the chunk table of a LAZ file: the compressor,
    the chunk size, the items as [type, size, version], and the number of
    chunks the table lists."""
    header_size, offset_to_points, n_vlrs = struct.unpack_from("<HII", data,
                                                               94)
    pos = header_size
    for _ in range(n_vlrs):
        user = data[pos + 2:pos + 18].rstrip(b"\0")
        _, length = struct.unpack_from("<HH", data, pos + 18)
        if user == b"laszip encoded":
            payload = data[pos + 54:pos + 54 + length]
            compressor, _, _, _, _, _, chunk_size, _, _, n_items = \
                struct.unpack_from("<HHBBHIIqqH", payload, 0)
            items = [list(struct.unpack_from("<HHH", payload, 34 + 6 * k))
                     for k in range(n_items)]
            table = struct.unpack_from("<q", data, offset_to_points)[0]
            chunks = struct.unpack_from("<I", data, table + 4)[0]
            return {"compressor": compressor, "chunk_size": chunk_size,
                    "items": items, "chunks": chunks}
        pos += 54 + length
    return None


def pdal_crs(srs):
    """The EPSG codes of the CRS PDAL (through PROJ) made of a file's
    records: of the horizontal and the vertical part."""
    crs = srs.get("json") or {}
    if not isinstance(crs, dict) or not crs:
        return None

    def code(node):
        ident = node.get("id") or {}
        return ident.get("code") if ident.get("authority") == "EPSG" else None

    if crs.get("type") == "CompoundCRS":
        parts = crs.get("components", [])
        horizontal = code(parts[0]) if parts else None
        vertical = code(parts[1]) if len(parts) > 1 else None
    elif crs.get("type") == "VerticalCRS":
        horizontal, vertical = None, code(crs)
    else:
        horizontal, vertical = code(crs), None
    return {"type": crs.get("type"), "horizontal": horizontal,
            "vertical": vertical}


def pdal_info(path, cwd):
    """What `pdal info` reads from a file: the number of points, their
    bounds and the CRS, or the error. Runs in the fixture directory with a
    relative path so that messages hold no absolute path."""
    result = run(["pdal", "info", "--stats", "--dimensions", "X,Y,Z",
                  "--metadata", path], cwd=cwd)
    messages = [line.strip() for line in result.stderr.splitlines()
                if line.strip()]
    if result.returncode != 0:
        return {"error": " ".join(messages)}
    info = json.loads(result.stdout)
    stats = {s["name"]: s for s in info["stats"]["statistic"]}
    count = stats["X"]["count"]
    fact = {"count": count,
            "bounds": [stats[a]["minimum"] for a in "XYZ"]
            + [stats[a]["maximum"] for a in "XYZ"] if count else None,
            "crs": pdal_crs(info.get("metadata", {}).get("srs", {}))}
    if messages:
        fact["messages"] = messages
    return fact


def pdal_points(path, cwd, offset):
    """The multiset of points PDAL reads, as tuples of stored X, Y, Z (scale
    0.01) and the integer attributes, sorted."""
    with tempfile.TemporaryDirectory() as tmp:
        out = Path(tmp) / "points.csv"
        dims = ["X:2", "Y:2", "Z:2", "Intensity:0", "ReturnNumber:0",
                "NumberOfReturns:0", "Classification:0", "PointSourceId:0",
                "UserData:0"]
        pipeline = json.dumps({"pipeline": [path, {
            "type": "writers.text", "filename": str(out),
            "order": ",".join(dims), "keep_unspecified": False}]})
        result = run(["pdal", "pipeline", "--stdin"], cwd=cwd, stdin=pipeline)
        if result.returncode != 0:
            sys.exit(f"PDAL failed to read {path}:\n{result.stderr}")
        rows = out.read_text().splitlines()[1:]
    points = []
    for row in rows:
        cells = row.split(",")
        # "500016.37" with two decimals: the stored integer without float.
        xyz = [int(c.replace(".", "")) - round(o * 100)
               for c, o in zip(cells[:3], offset)]
        points.append(tuple(xyz) + tuple(int(c) for c in cells[3:]))
    return sorted(points)


def own_points(pts):
    return sorted((p["x"], p["y"], p["z"], p["intensity"], p["return_number"],
                   p["number_of_returns"], p["classification"],
                   p["point_source_id"], p["user_data"]) for p in pts)


def close(a, b):
    return all(abs(x - y) <= 1e-6 * max(1.0, abs(x)) for x, y in zip(a, b))


def validate(fx, out_dir):
    """Run PDAL on every file and record what it reads. Well-formed files
    must give the count and bounds of the manifest; for the defect files the
    result is recorded as it is."""
    failures = []
    for path, meta in sorted(fx.meta.items()):
        if meta.get("format") in ("vpc", "ept-hierarchy"):
            continue
        target = path
        fact = pdal_info(target, out_dir)
        meta["pdal"] = fact
        if path.startswith("defects/"):
            continue
        if meta.get("point_format") in HAS_WAVE and "error" in fact and \
                "Unsupported LAS input point format" in fact["error"]:
            # PDAL reads no format with wave packets. lasR's reading of
            # these files is recorded in LASR_OBSERVED instead.
            continue
        if "error" in fact:
            failures.append(f"{path}: PDAL fails: {fact['error']}")
        elif fact["count"] != meta["point_count"]:
            failures.append(f"{path}: PDAL reads {fact['count']} points, "
                            f"the manifest says {meta['point_count']}")
        elif not close(fact["bounds"], meta["bounds"]):
            failures.append(f"{path}: PDAL bounds {fact['bounds']}, the "
                            f"manifest says {meta['bounds']}")
        expected = meta.get("crs")
        got = fact.get("crs")
        if path in PDAL_PARTS_WITHOUT_CODES:
            # PDAL reads the codes the parts carry, none: it takes nothing
            # from a table, where DM-36 does (D29).
            expected = dict(expected, horizontal=None, vertical=None)
        if path in PDAL_WITHOUT_CRS:
            expected = None
        if expected is None and got is not None:
            failures.append(f"{path}: PDAL finds a CRS, {got}")
        elif expected is not None and (got is None or any(
                got[k] != expected[k] for k in ("horizontal", "vertical"))):
            failures.append(f"{path}: PDAL reads the CRS {got}, the manifest "
                            f"says {expected}")
    return failures


def check_same_points(fx, out_dir, dataset_points):
    """The LAZ, COPC and EPT copies hold exactly the points of the LAS file:
    same multiset of coordinates and integer attributes, hence the same
    count and sums."""
    reference = own_points(dataset_points)
    failures = []
    for path, meta in sorted(fx.meta.items()):
        if meta.get("same_points_as") != "pdrf6/dataset.las":
            continue
        got = pdal_points(path, out_dir, P6_OFFSET)
        sums = [sum(p[i] for p in got) for i in range(3)]
        meta["pdal"]["same_points_as_las"] = got == reference
        meta["pdal"]["sums_of_stored_xyz"] = sums
        if got != reference:
            failures.append(f"{path}: PDAL does not read the points of "
                            "dataset.las")
    las = fx.meta["pdrf6/dataset.las"]
    las["pdal"]["sums_of_stored_xyz"] = \
        [sum(p[i] for p in pdal_points("pdrf6/dataset.las", out_dir,
                                       P6_OFFSET)) for i in range(3)]
    return failures


# ---------------------------------------------------------------------------
# Manifest, generation and check
# ---------------------------------------------------------------------------


def manifest_bytes(fx, file_bytes, pdal_ver, lastools_ver):
    files = {}
    for path in sorted(fx.meta):
        entry = dict(fx.meta[path])
        data = file_bytes[path]
        entry["size"] = len(data)
        entry["sha256"] = sha256(data)
        if path in LASR_OBSERVED:
            entry["lasr_observed"] = LASR_OBSERVED[path]
        files[path] = dict(sorted(entry.items()))
    manifest = {
        "description": (
            "Synthetic fixtures of lasrust, made by tools/fixtures/generate.py "
            "(plan P0-3, VF-7). Bounds are [minx, miny, minz, maxx, maxy, "
            "maxz] of the points the file holds. 'crs' gives the record and "
            "the EPSG codes DM-36 extracts (null: none). 'pdal' is what "
            "`pdal info` read; 'lasr_observed' is what lasR did, at commit "
            "c16f7aa9 (v0.23) as at d106d8a4. 'made_by' says who wrote the "
            "file: the generator, PDAL or LAStools, from the source whose "
            "SHA-256 is 'source_sha256'."),
        "generator": "tools/fixtures/generate.py",
        "pdal_version": pdal_ver,
        "lastools_version": lastools_ver,
        "files": files,
    }
    return json_bytes(manifest)


def write_tree(root, files):
    for path, data in files.items():
        dest = root / path
        dest.parent.mkdir(parents=True, exist_ok=True)
        dest.write_bytes(data)


def committed_manifest():
    path = OUT_DIR / MANIFEST
    if not path.exists():
        return None
    return json.loads(path.read_text(encoding="utf-8"))


def describe_made_file(data, made_by):
    """Facts read from the bytes of a file PDAL or LAStools made, for the
    manifest: the records the tool wrote; for COPC the nodes of the root
    hierarchy page (key: point count; -1 would point to a child page); for
    a LAZ file of LAStools its LASzip record and chunk table."""
    h = parse_header(data)
    facts = {"records": [f"{user} {rid}" for user, rid, _ in h["records"]]}
    if made_by == "lastools" and data[104] & 0xC0:
        facts["laszip"] = laszip_facts(data)
    for user, rid, payload in h["records"]:
        if user == "copc" and rid == 1000:
            nodes = {}
            for i in range(0, len(payload), 32):
                d, x, y, z, _, _, count = struct.unpack_from("<iiiiQii",
                                                             payload, i)
                nodes[f"{d}-{x}-{y}-{z}"] = count
            facts["copc_hierarchy"] = dict(sorted(
                nodes.items(),
                key=lambda kv: tuple(map(int, kv[0].split("-")))))
    return facts


def carry_pdal_facts(fx, old, out_dir):
    """For a run without PDAL: take the PDAL facts and the files PDAL and
    LAStools made of the committed manifest, provided they were made from
    what the generator makes now. Returns (file bytes of the files the tools
    made, problems)."""
    problems = []
    made = {}
    if old is None:
        return made, ["no committed manifest to take the PDAL facts from"]
    for path, meta in fx.meta.items():
        before = old["files"].get(path)
        if before is None:
            problems.append(f"{path}: not in the committed manifest")
            continue
        if meta["made_by"] in ("pdal", "lastools"):
            if before.get("source_sha256") != meta["source_sha256"]:
                problems.append(f"{path}: its source changed, "
                                f"{meta['made_by']} must remake it")
                continue
            data = (out_dir / path).read_bytes() if (out_dir / path).exists() \
                else b""
            if sha256(data) != before["sha256"]:
                problems.append(f"{path}: SHA-256 differs from the manifest")
            else:
                meta.update(describe_made_file(data, meta["made_by"]))
            made[path] = data
        elif before.get("sha256") != sha256(fx.files[path]):
            problems.append(f"{path}: changed, PDAL must validate it again")
            continue
        if "pdal" in before:
            meta["pdal"] = before["pdal"]
    return made, problems


def generate(no_pdal):
    fx = build_all()
    if no_pdal:
        old = committed_manifest()
        made, problems = carry_pdal_facts(fx, old, OUT_DIR)
        if problems:
            sys.exit("cannot regenerate without PDAL:\n  "
                     + "\n  ".join(problems))
        pdal_ver = old["pdal_version"]
        lastools_ver = old.get("lastools_version")
        # Keep the files PDAL and LAStools made, replace everything else.
        for path in sorted(OUT_DIR.rglob("*")):
            rel = path.relative_to(OUT_DIR).as_posix()
            if path.is_file() and rel not in made:
                path.unlink()
        write_tree(OUT_DIR, fx.files)
        all_bytes = dict(fx.files, **made)
    else:
        missing = [t for t in ("pdal",) + LASTOOLS if shutil.which(t) is None]
        if missing:
            sys.exit(f"{', '.join(missing)} not on PATH: run in the reference "
                     "image (tools/reference/run.sh fixtures), or use "
                     "--no-pdal to keep the files PDAL and LAStools made of "
                     "the committed manifest")
        pdal_ver = pdal_version()
        lastools_ver = lastools_version()
        if OUT_DIR.exists():
            shutil.rmtree(OUT_DIR)
        write_tree(OUT_DIR, fx.files)
        all_bytes = dict(fx.files)
        with tempfile.TemporaryDirectory() as tmp:
            for path, source, writer in fx.pdal_jobs:
                dest = OUT_DIR / path
                dest.parent.mkdir(parents=True, exist_ok=True)
                pdal_translate(source, dest, writer, tmp)
                data = dest.read_bytes()
                all_bytes[path] = data
                # Describe the file from its own header.
                h = parse_header(data)
                meta = fx.meta[path]
                for k in ("las_version", "point_format", "point_count",
                          "scale", "offset"):
                    if meta.get(k) != h[k]:
                        sys.exit(f"{path}: PDAL wrote {k} = {h[k]}, expected "
                                 f"{meta.get(k)}")
                wkt = [p for u, r, p in h["records"]
                       if u == "LASF_Projection" and r == 2112]
                text = wkt[0].rstrip(b"\0").decode("utf-8") if wkt else ""
                codes = wkt_codes(text) if text else {}
                if bool(text) != bool(meta["crs"]) or any(
                        codes[k] != meta["crs"][k] for k in codes):
                    sys.exit(f"{path}: PDAL wrote a CRS with codes {codes}")
                if not close(h["bounds"], meta["bounds"]):
                    sys.exit(f"{path}: PDAL wrote bounds {h['bounds']}, "
                             f"expected {meta['bounds']}")
                meta.update(describe_made_file(data, "pdal"))
            for path, source, tool, arguments, patch in fx.lastools_jobs:
                dest = OUT_DIR / path
                dest.parent.mkdir(parents=True, exist_ok=True)
                lastools_make(source, dest, tool, arguments, tmp)
                data = dest.read_bytes()
                # Describe the file from its own header, before the patch.
                h = parse_header(data)
                meta = fx.meta[path]
                for k in ("las_version", "point_format", "point_count",
                          "scale", "offset"):
                    if meta.get(k) != h[k]:
                        sys.exit(f"{tool} wrote {path} with {k} = {h[k]}, "
                                 f"expected {meta.get(k)}")
                if not close(h["bounds"], meta["bounds"]):
                    sys.exit(f"{tool} wrote {path} with bounds "
                             f"{h['bounds']}, expected {meta['bounds']}")
                if patch:
                    data = patch_header(data, patch)
                    dest.write_bytes(data)
                all_bytes[path] = data
                meta.update(describe_made_file(data, "lastools"))
        failures = validate(fx, OUT_DIR)
        dataset = parse_points_of(fx.files["pdrf6/dataset.las"])
        failures += check_same_points(fx, OUT_DIR, dataset)
        if failures:
            sys.exit("validation failed:\n  " + "\n  ".join(failures))
    (OUT_DIR / MANIFEST).write_bytes(manifest_bytes(fx, all_bytes, pdal_ver,
                                                    lastools_ver))
    total = sum(len(d) for d in all_bytes.values())
    print(f"wrote {len(all_bytes)} files ({total} bytes) and {MANIFEST} "
          f"to {OUT_DIR.relative_to(REPO)}")
    print(f"  {len(fx.files)} written by the generator, "
          f"{len(fx.pdal_jobs)} made by PDAL, "
          f"{len(fx.lastools_jobs)} by LAStools"
          + (" (kept from the committed manifest)" if no_pdal else ""))


def parse_points_of(data):
    """Decode the points of the format 6 dataset written above, for the
    comparison with what PDAL reads."""
    h = struct.unpack_from("<HIIBH", data, 94)
    header_size, offset_to_points, _, fmt, length = h
    count = struct.unpack_from("<Q", data, 247)[0]
    assert fmt == 6
    pts = []
    for i in range(count):
        base = offset_to_points + i * length
        x, y, z, intensity, returns, flags, cls, user, angle, psid, gps = \
            struct.unpack_from("<iiiHBBBBhHd", data, base)
        pts.append(point(x=x, y=y, z=z, intensity=intensity,
                         return_number=returns & 15,
                         number_of_returns=returns >> 4, classification=cls,
                         user_data=user, point_source_id=psid))
    return pts


def check():
    """Regenerate the generator's own files in a temporary directory and
    compare them, and the manifest, with the committed ones."""
    old = committed_manifest()
    if old is None:
        sys.exit(f"{OUT_DIR.relative_to(REPO)}/{MANIFEST} is missing")
    fx = build_all()
    problems = []
    with tempfile.TemporaryDirectory() as tmp:
        tmp = Path(tmp)
        write_tree(tmp, fx.files)
        for path in sorted(fx.files):
            committed = OUT_DIR / path
            if not committed.exists():
                problems.append(f"{path}: missing")
            elif committed.read_bytes() != (tmp / path).read_bytes():
                problems.append(f"{path}: differs from the regenerated file")
    made, carried = carry_pdal_facts(fx, old, OUT_DIR)
    problems += [p for p in carried if p not in problems]
    expected = manifest_bytes(fx, dict(fx.files, **made), old["pdal_version"],
                              old.get("lastools_version"))
    if (OUT_DIR / MANIFEST).read_bytes() != expected:
        problems.append(f"{MANIFEST}: differs from the regenerated manifest")
    listed = set(fx.meta) | {MANIFEST}
    for path in sorted(OUT_DIR.rglob("*")):
        rel = path.relative_to(OUT_DIR).as_posix()
        if path.is_file() and rel not in listed:
            problems.append(f"{rel}: not made by the generator")
    print(f"compared {len(fx.files)} files written by the generator, byte "
          "for byte, and the manifest")
    print(f"Files made by PDAL and LAStools are not regenerated: {len(made)} "
          "files checked against the SHA-256 of the manifest")
    if problems:
        print("check failed:\n  " + "\n  ".join(problems), file=sys.stderr)
        sys.exit(1)
    print("check passed")


def main():
    parser = argparse.ArgumentParser(
        description="Generate the synthetic fixtures of tests/data/synthetic.")
    mode = parser.add_mutually_exclusive_group()
    mode.add_argument("--check", action="store_true",
                      help="compare a regeneration with the committed files")
    mode.add_argument("--no-pdal", action="store_true",
                      help="keep the files PDAL and LAStools made, and the "
                           "PDAL facts")
    args = parser.parse_args()
    if args.check:
        check()
    else:
        generate(args.no_pdal)


if __name__ == "__main__":
    main()
