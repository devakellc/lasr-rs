#!/usr/bin/env python3
"""Convert the outputs of a corpus run into golden files (plan 2.4).

Runs inside the reference image (see run.sh), after run_corpus.py:

    python3 tools/reference/golden.py           # rewrite tests/golden
    python3 tools/reference/golden.py --check   # fail if a file would change

For every case of tests/corpus/index.json marked "Golden: yes", it reads
/runs/<id> and writes tests/golden/<id>/, in forms a Rust test reads with a
few lines of code and no tool. tests/golden/README.md describes every file
and every digest; in short:

- result.json: the result JSON lasR returned, with the output directory of
  the run replaced by @OUT@;
- stdout.txt, for cases marked "Golden: yes, with standard output";
- <raster>.json and <raster>.f32 for each GeoTIFF or VRT: a header (grid,
  bands with the SHA-256 of their cells, no-data, CRS) and the cells as raw
  little-endian f32, band after band, rows from the north, columns from the
  west, read with GDAL; no .f32 file for a raster of more than CELLS_LIMIT
  bytes, unless it is in CELLS_KEPT;
- <raster>.ranges.json for a raster of a case with a Runs line: the cells that
  lasR does not repeat, with the lowest and highest value over so many runs
  (run_corpus.py --ranges). Another run agrees with it when all but
  RANGE_SHARE of its cells lie within the ranges, RANGE_STEP to either side;
  then the committed files of the case stay, whose SHA-256 the manifest keeps;
- <vector>.json for each GeoJSON file: the head of the layer, the kinds of its
  geometries, the types of its attributes and its features, sorted by their
  geometry, with one form for each polygon (vector());
- <cloud>.classes.u8, the class of each point in file order, a byte each, for a
  case with a stage of CLASSES_KEPT;
- <cloud>.json for each LAS or LAZ file: header fields, the list of records,
  and digests of the points (count, bounds, per-attribute sums and SHA-256 in
  file order and sorted, SHA-256 of the raw records in file order and
  sorted), the records of a LAZ file decompressed with LAStools' laszip;
  plus the file itself when it is under 100 KB;
- a VRT file kept as it is, and small text outputs (logs, profiles), with
  the output directory replaced.

tests/golden/manifest.json records the lasR commit, the image, the versions
of the tools, the CPUs of the run, the SHA-256 of the inputs of the golden
cases and, per case, the deviations its header names.

--check regenerates into /runs/golden-check/golden and compares with
tests/golden: result.json numbers within RESULT_TOLERANCE, the manifest
without its "run" block, every other file byte for byte. The differences are
listed in /runs/golden-check/differences.txt.
"""

import argparse
import filecmp
import hashlib
import json
import math
import re
import shutil
import struct
import subprocess
import sys
import tempfile
from pathlib import Path

import numpy as np
from osgeo import gdal, osr

gdal.UseExceptions()

REPO = Path(__file__).resolve().parents[2]
CORPUS = REPO / "tests" / "corpus"
CELLS = CORPUS / "cells"
GOLDEN = REPO / "tests" / "golden"
# Directories of tests/golden that other steps write (grid: grid_cases.py;
# cog: cog.py; copc: copc.py; crowns: crown_cases.py; csf: csf_cases.py; delaunay:
# delaunay_cases.py; flatgeobuf: flatgeobuf.py, geojson: geojson.py and geopackage:
# geopackage.py, all with
# the tests of lasrust-io; geotiff:
# geotiff.py; geotiff_read: geotiff_read.py; index: index_cases.py; info: info.py
# and the tests of lasrust-cli; inputs: inputs.py; lax: lax.py; laz: laz.py; noise:
# noise.py; outline: outline.py; plan: the tests of lasrust-cli; raster_filters:
# raster_filter_cases.py; shape: shape.py; tops: tops.py; voxels: voxels.py; written: written.py).
# This script neither compares nor removes them.
OTHER_STEPS = ("cog", "copc", "crowns", "csf", "delaunay", "flatgeobuf", "geojson",
               "geopackage", "geotiff", "geotiff_read", "grid", "index", "info", "inputs", "lax", "laz",
               "noise", "outline", "plan", "raster_filters", "shape", "tops",
               "transform_with", "voxels", "written")
ROOTS = {"@TESTDATA@": REPO / "tests" / "data", "@DATA@": Path("/data"),
         # Copies of them, made for a case that changes its inputs.
         "@COPY@": REPO / "tests" / "data"}
# Text outputs kept for reference only: a test does not compare them (their
# required lines are given in tests/golden/README.md).
REFERENCE_ONLY = ("stdout.txt", "log.txt", "profile.json")
COPY_LIMIT = 100 * 1000  # LAS and LAZ files under this size are copied
CELLS_LIMIT = 100 * 1000  # cells of larger rasters: their digest alone
# Larger ones that tests compare cell by cell, since lasR's differ in some.
CELLS_KEPT = ("bcts_max_1m.tif", "megaplot_circle_covering.tif", "bcts_metrics_5m.tif",
              "crowns_megaplot.tif", "megaplot_spikefree.tif", "dtm_half_metre.tif")
# Stages whose classes a test compares point by point, with a tolerance.
CLASSES_KEPT = ("classify_with_sor", "classify_with_ipf", "classify_with_ptd")
RANGE_SHARE = 1 / 1000
RANGE_STEP = 1e-3

# Standard part of the point records, per point format: (name, numpy type).
# Bit fields are split by unpack(); wave packets are kept as raw bytes.
BASE = {
    0: [
        ("X", "<i4"),
        ("Y", "<i4"),
        ("Z", "<i4"),
        ("Intensity", "<u2"),
        ("_returns", "u1"),
        ("_class", "u1"),
        ("ScanAngle", "i1"),
        ("UserData", "u1"),
        ("PointSourceID", "<u2"),
    ],
    6: [
        ("X", "<i4"),
        ("Y", "<i4"),
        ("Z", "<i4"),
        ("Intensity", "<u2"),
        ("_returns", "u1"),
        ("_flags", "u1"),
        ("Classification", "u1"),
        ("UserData", "u1"),
        ("ScanAngle", "<i2"),
        ("PointSourceID", "<u2"),
        ("gpstime", "<f8"),
    ],
}
GPS = [("gpstime", "<f8")]
RGB = [("R", "<u2"), ("G", "<u2"), ("B", "<u2")]
NIR = [("NIR", "<u2")]
WAVE = [("_wave", "V29")]
FORMATS = {
    0: BASE[0],
    1: BASE[0] + GPS,
    2: BASE[0] + RGB,
    3: BASE[0] + GPS + RGB,
    4: BASE[0] + GPS + WAVE,
    5: BASE[0] + GPS + RGB + WAVE,
    6: BASE[6],
    7: BASE[6] + RGB,
    8: BASE[6] + RGB + NIR,
    9: BASE[6] + WAVE,
    10: BASE[6] + RGB + NIR + WAVE,
}


def sha256_bytes(data: bytes) -> str:
    return hashlib.sha256(data).hexdigest()


def sha256_file(path: Path) -> str:
    h = hashlib.sha256()
    with open(path, "rb") as f:
        for block in iter(lambda: f.read(1 << 20), b""):
            h.update(block)
    return h.hexdigest()


def text(raw: bytes) -> str:
    return raw.split(b"\0", 1)[0].decode("latin-1").rstrip()


def las_header(data: bytes) -> dict:
    """The fields of a LAS 1.0 to 1.4 header that a writer decides."""
    (minor,) = struct.unpack_from("<B", data, 25)
    h = {
        "version": f"{data[24]}.{minor}",
        "file_source_id": struct.unpack_from("<H", data, 4)[0],
        "global_encoding": struct.unpack_from("<H", data, 6)[0],
        "guid": data[8:24].hex(),
        "system_identifier": text(data[26:58]),
        "generating_software": text(data[58:90]),
        "creation_day": struct.unpack_from("<H", data, 90)[0],
        "creation_year": struct.unpack_from("<H", data, 92)[0],
        "header_size": struct.unpack_from("<H", data, 94)[0],
        "offset_to_point_data": struct.unpack_from("<I", data, 96)[0],
        "number_of_vlrs": struct.unpack_from("<I", data, 100)[0],
        "point_format_byte": data[104],
        "point_format": data[104] & 0x3F,
        "compressed": bool(data[104] & 0x80),
        "point_record_length": struct.unpack_from("<H", data, 105)[0],
        "legacy_point_count": struct.unpack_from("<I", data, 107)[0],
        "legacy_points_by_return": list(struct.unpack_from("<5I", data, 111)),
        "scale": list(struct.unpack_from("<3d", data, 131)),
        "offset": list(struct.unpack_from("<3d", data, 155)),
    }
    maxx, minx, maxy, miny, maxz, minz = struct.unpack_from("<6d", data, 179)
    h["bounds"] = [minx, miny, minz, maxx, maxy, maxz]
    if minor >= 3:
        h["start_of_waveform_data"] = struct.unpack_from("<Q", data, 227)[0]
    if minor >= 4:
        h["start_of_first_evlr"] = struct.unpack_from("<Q", data, 235)[0]
        h["number_of_evlrs"] = struct.unpack_from("<I", data, 243)[0]
        h["point_count"] = struct.unpack_from("<Q", data, 247)[0]
        h["points_by_return"] = list(struct.unpack_from("<15Q", data, 255))
    return h


def las_records(data: bytes, h: dict) -> list:
    """Variable-length records, then extended ones, in file order."""
    records = []
    pos = h["header_size"]
    for _ in range(h["number_of_vlrs"]):
        user, rid, length = struct.unpack_from("<16sHH", data, pos + 2)
        desc = data[pos + 22 : pos + 54]
        payload = data[pos + 54 : pos + 54 + length]
        records.append(
            {
                "kind": "vlr",
                "user_id": text(user),
                "record_id": rid,
                "description": text(desc),
                "length": length,
                "sha256": sha256_bytes(payload),
            }
        )
        pos += 54 + length
    pos = h.get("start_of_first_evlr", 0)
    for _ in range(h.get("number_of_evlrs", 0)):
        user, rid, length = struct.unpack_from("<16sHQ", data, pos + 2)
        desc = data[pos + 28 : pos + 60]
        payload = data[pos + 60 : pos + 60 + length]
        records.append(
            {
                "kind": "evlr",
                "user_id": text(user),
                "record_id": rid,
                "description": text(desc),
                "length": length,
                "sha256": sha256_bytes(payload),
            }
        )
        pos += 60 + length
    return records


def unpack(points: np.ndarray, fmt: int) -> dict:
    """Columns of the attributes, with the bit fields split."""
    cols = {}
    for name in points.dtype.names:
        if not name.startswith("_"):
            cols[name] = points[name]
    r = points["_returns"]
    if fmt < 6:
        cols["ReturnNumber"] = r & 0x07
        cols["NumberOfReturns"] = (r >> 3) & 0x07
        cols["ScanDirectionFlag"] = (r >> 6) & 1
        cols["EdgeOfFlightline"] = (r >> 7) & 1
        c = points["_class"]
        cols["Classification"] = c & 0x1F
        cols["Synthetic"] = (c >> 5) & 1
        cols["Keypoint"] = (c >> 6) & 1
        cols["Withheld"] = (c >> 7) & 1
    else:
        cols["ReturnNumber"] = r & 0x0F
        cols["NumberOfReturns"] = (r >> 4) & 0x0F
        f = points["_flags"]
        cols["Synthetic"] = f & 1
        cols["Keypoint"] = (f >> 1) & 1
        cols["Withheld"] = (f >> 2) & 1
        cols["Overlap"] = (f >> 3) & 1
        cols["ScannerChannel"] = (f >> 4) & 0x03
        cols["ScanDirectionFlag"] = (f >> 6) & 1
        cols["EdgeOfFlightline"] = (f >> 7) & 1
    return cols


def sorted_rows(raw: np.ndarray) -> np.ndarray:
    """The rows of a byte matrix sorted in bytewise (memcmp) order."""
    n, length = raw.shape
    if n == 0 or length == 0:
        return raw
    pad = (-length) % 8
    padded = np.zeros((n, length + pad), dtype=np.uint8)
    padded[:, :length] = raw
    keys = padded.view(">u8")  # bytewise order is big-endian integer order
    order = np.lexsort(keys.T[::-1])
    return np.ascontiguousarray(raw[order])


def total_order_key(v: np.ndarray) -> np.ndarray:
    """The key of IEEE 754 totalOrder for f64 values, as Rust's total_cmp."""
    bits = v.view("<i8")
    return bits ^ ((bits >> 63).astype(np.uint64) >> np.uint64(1)).astype(np.int64)


def values_sha256(values: np.ndarray) -> dict:
    """SHA-256 of an attribute's values, in file order and sorted.

    Integer attributes (bit fields included) are encoded as little-endian
    i64, floating-point ones as little-endian f64, one value after the other.
    Sorted means in ascending order: numeric for integers, the IEEE 754 total
    order for f64 (Rust's f64::total_cmp: -NaN < -inf < ... < -0.0 < +0.0 <
    ... < +inf < NaN).
    """
    if values.dtype.kind == "f":
        v = values.astype("<f8")
        order = np.argsort(total_order_key(v), kind="stable")
    else:
        v = values.astype("<i8")
        order = np.argsort(v, kind="stable")
    return {
        "sha256": sha256_bytes(v.tobytes()),
        "sha256_sorted": sha256_bytes(np.ascontiguousarray(v[order]).tobytes()),
    }


def point_records(las: bytes, h: dict) -> np.ndarray:
    """The bytes of the point records, one row each."""
    length = h["point_record_length"]
    count = h.get("point_count") or h["legacy_point_count"]
    start = h["offset_to_point_data"]
    raw = np.frombuffer(las, dtype=np.uint8, count=count * length, offset=start)
    return raw.reshape(count, length)


def point_columns(las: bytes, h: dict) -> dict:
    """The attributes of the points."""
    raw = point_records(las, h)
    fields = FORMATS[h["point_format"]]
    extra = raw.shape[1] - np.dtype(fields).itemsize
    dtype = np.dtype(fields + ([("_extra", f"V{extra}")] if extra > 0 else []))
    return unpack(np.frombuffer(raw.tobytes(), dtype=dtype), h["point_format"])


def point_digest(las: bytes, h: dict) -> dict:
    """Count, bounds, per-attribute sums and digests, record digests."""
    raw = point_records(las, h)
    count = raw.shape[0]
    base = np.dtype(FORMATS[h["point_format"]]).itemsize
    extra = raw.shape[1] - base
    cols = point_columns(las, h)

    scale, offset = h["scale"], h["offset"]
    digest = {"count": int(count), "extra_bytes_per_record": extra}
    if count > 0:
        lo = [int(cols[a].min()) for a in "XYZ"]
        hi = [int(cols[a].max()) for a in "XYZ"]
        digest["bounds"] = [offset[i] + scale[i] * lo[i] for i in range(3)] + [
            offset[i] + scale[i] * hi[i] for i in range(3)
        ]
    attributes = {}
    for name in sorted(cols):
        v = cols[name]
        if v.dtype.kind == "f":
            values = v.astype(np.float64)
            attributes[name] = {
                "sum": math.fsum(values.tolist()),
                "min": float(values.min()) if count else None,
                "max": float(values.max()) if count else None,
            }
        else:
            values = v.astype(np.int64)
            attributes[name] = {
                "sum": int(values.sum()),
                "min": int(values.min()) if count else None,
                "max": int(values.max()) if count else None,
            }
        attributes[name].update(values_sha256(values))
    digest["attributes"] = attributes
    if extra > 0:
        eb = np.ascontiguousarray(raw[:, base:])
        digest["extra_bytes_sha256"] = sha256_bytes(eb.tobytes())
        digest["extra_bytes_sha256_sorted"] = sha256_bytes(sorted_rows(eb).tobytes())
    digest["records_sha256"] = sha256_bytes(np.ascontiguousarray(raw).tobytes())
    digest["records_sha256_sorted"] = sha256_bytes(sorted_rows(raw).tobytes())
    return digest


def keeps_classes(case: dict) -> bool:
    """Whether a case has a stage whose classes are compared with a tolerance,
    point by point (tests/golden/README.md)."""
    pipeline = json.loads((REPO / case["file"]).read_text("utf-8"))["pipeline"]
    return any(stage["algoname"] in CLASSES_KEPT for stage in pipeline)


def cloud(path: Path, target: Path, scratch: Path, classes: bool) -> list:
    data = path.read_bytes()
    h = las_header(data)
    summary = {
        "source": path.name,
        "size": len(data),
        "sha256": sha256_bytes(data),
        "header": h,
        "records": las_records(data, h),
    }
    if h["compressed"]:
        las = scratch / (path.stem + ".las")
        subprocess.run(
            ["laszip", "-i", str(path), "-o", str(las)],
            check=True,
            capture_output=True,
        )
        points = las.read_bytes()
        las.unlink()
    else:
        points = data
    summary["points"] = point_digest(points, las_header(points))
    files = [write_json(target / (path.name + ".json"), summary)]
    if len(data) < COPY_LIMIT:
        shutil.copyfile(path, target / path.name)
        files.append(target / path.name)
    if classes:
        files.append(target / (path.name + ".classes.u8"))
        files[-1].write_bytes(point_columns(points, las_header(points))["Classification"]
                              .astype("u1").tobytes())
    return files


def cells_summary(values: np.ndarray, nodata) -> dict:
    """What the header of a raster says of the cells of a band."""
    valid = values[values != nodata] if nodata is not None else values.ravel()
    valid = valid[~np.isnan(valid)].astype(np.float64)
    return {
        "valid_cells": int(valid.size),
        "min": float(valid.min()) if valid.size else None,
        "max": float(valid.max()) if valid.size else None,
        "sum": math.fsum(valid.tolist()),
        "sha256": sha256_bytes(values.tobytes()),
    }


def raster(path: Path, target: Path, out_dir: Path) -> list:
    ds = gdal.Open(str(path))
    gt = list(ds.GetGeoTransform())
    width, height, nbands = ds.RasterXSize, ds.RasterYSize, ds.RasterCount
    srs = ds.GetSpatialRef()
    epsg = None
    if srs is not None:
        code = srs.GetAuthorityCode(None)
        epsg = int(code) if code else None
    bands = []
    cells = []
    for i in range(1, nbands + 1):
        band = ds.GetRasterBand(i)
        values = band.ReadAsArray().astype("<f4")
        nodata = band.GetNoDataValue()
        bands.append(
            {
                "name": band.GetDescription(),
                "data_type": gdal.GetDataTypeName(band.DataType),
                "nodata": nodata,
                **cells_summary(values, nodata),
            }
        )
        cells.append(values.tobytes())
    keep = sum(map(len, cells)) <= CELLS_LIMIT or path.name in CELLS_KEPT
    meta = ds.GetMetadata("IMAGE_STRUCTURE") or {}
    header = {
        "source": path.name,
        "driver": ds.GetDriver().ShortName,
        "compression": meta.get("COMPRESSION"),
        "width": width,
        "height": height,
        "bands": bands,
        "origin": [gt[0], gt[3]],
        "resolution": [gt[1], -gt[5]],
        "geotransform": gt,
        "extent": [gt[0], gt[3] + gt[5] * height, gt[0] + gt[1] * width, gt[3]],
        "crs": dict(
            {"wkt": srs.ExportToWkt() if srs is not None else "", "epsg": epsg},
            **(geokey_codes(path) if path.suffix.lower() in (".tif", ".tiff")
               else horizontal_vertical(srs)),
        ),
        "cells": path.name + ".f32" if keep else None,
        "cell_layout": "little-endian f32, band after band, rows from the"
        " north, columns from the west",
    }
    ds = None
    files = [write_json(target / (path.name + ".json"), header)]
    if keep:
        files.append(target / (path.name + ".f32"))
        files[-1].write_bytes(b"".join(cells))
    if path.suffix.lower() == ".vrt":
        vrt = path.read_text("utf-8").replace(str(out_dir), "@OUT@")
        (target / path.name).write_text(vrt, encoding="utf-8")
        files.append(target / path.name)
    return files


def ring_form(ring: list) -> list:
    """A closed ring that starts at its smallest position. Its direction stays."""
    open_ring = ring[:-1]
    first = open_ring.index(min(open_ring))
    turned = open_ring[first:] + open_ring[:first]
    return turned + turned[:1]


def polygon_form(rings: list) -> list:
    rings = [ring_form(r) for r in rings]
    return rings[:1] + sorted(rings[1:])


def geometry_form(geometry: dict) -> dict:
    """A geometry whose rings start at their smallest position and whose parts
    are sorted: lasR starts a triangle at any corner. The first ring
    of a polygon stays the first, as the outer one, and the others are sorted."""
    kind, places = geometry["type"], geometry["coordinates"]
    if kind == "Polygon":
        places = polygon_form(places)
    elif kind == "MultiPolygon":
        places = sorted(polygon_form(polygon) for polygon in places)
    return {"type": kind, "coordinates": places}


def vector(path: Path, target: Path) -> list:
    """The features of a GeoJSON file, read as JSON: GDAL gives a feature whose
    number another has a new one (V381)."""
    layer = json.loads(path.read_text("utf-8"))
    features = [
        {"id": f.get("id"), "properties": f["properties"], "geometry": geometry_form(f["geometry"])}
        for f in layer["features"]
    ]
    types = {}
    for f in features:
        for name, value in f["properties"].items():
            types.setdefault(name, set()).add(type(value).__name__)
    order = [f["id"] for f in features]
    in_file = {id(f): i for i, f in enumerate(features)}
    features.sort(key=lambda f: json.dumps([f["geometry"]["coordinates"], f["id"]]))
    head = {
        "source": path.name,
        "name": layer.get("name"),
        "crs": layer.get("crs"),
        "geometries": sorted({f["geometry"]["type"] for f in features}),
        "attributes": {name: sorted(t) for name, t in sorted(types.items())},
        "count": len(features),
        "ids_in_file_order": order,
    }
    if len(set(order)) < len(order):  # The numbers do not tell the order.
        head["places_in_file"] = [in_file[id(f)] for f in features]
    text = json.dumps(head, indent=1)[:-2] + ',\n "features": [\n'
    text += ",\n".join("  " + json.dumps(f, separators=(",", ":")) for f in features)
    out = target / (path.name + ".json")
    out.write_text(text + "\n ]\n}\n", encoding="utf-8")
    return [out]


def read_bands(path: Path) -> np.ndarray:
    """The cells of a GeoTIFF: bands, rows, columns."""
    ds = gdal.Open(str(path))
    return np.stack([ds.GetRasterBand(i).ReadAsArray().astype("<f4")
                     for i in range(1, ds.RasterCount + 1)])


def runs_of(name: str, case: dict, runs: Path) -> list:
    """The files of a raster from every run of a case that is there."""
    case_dir = runs / case["id"]
    return [case_dir / "out" / name] + sorted((case_dir / "again").glob(f"*/{name}"))


def ranges(name: str, case: dict, header: dict, runs: Path) -> dict:
    """The cells of a raster that differ between the runs of a case, with the
    lowest and highest value and how many runs left them without data."""
    files = runs_of(name, case, runs)
    if len(files) != case["runs"]:
        raise SystemExit(f"{case['id']}: {len(files)} runs of {case['runs']}")
    rasters = np.stack([read_bands(f) for f in files])
    bands = []
    for i, band in enumerate(header["bands"]):
        v = rasters[:, i]
        empty = v == band["nodata"]
        low, high = np.where(empty, np.inf, v).min(0), np.where(empty, -np.inf, v).max(0)
        without = empty.sum(0)
        ends = np.minimum(np.abs(v - low), np.abs(v - high)) <= RANGE_STEP
        if case["two_values"] and not (ends | empty).all():
            raise SystemExit(f"{case['id']}: a cell of {name} has more than two values")
        varies = (low < high) | ((without > 0) & (without < len(files)))
        bands.append({"name": band["name"], "cells": [
            [int(r), int(c), float(low[r, c]), float(high[r, c]), int(without[r, c])]
            for r, c in np.argwhere(varies)]})
    return {
        "runs": case["runs"],
        "two_values": case["two_values"],
        "cells": "[row, column, lowest, highest, runs without data], rows from the"
        " north; a cell that is not listed is the same in every run",
        "bands": bands,
    }


def without_cells(header: dict) -> dict:
    """The header of a raster without what depends on its cells."""
    own = ("min", "max", "sum", "sha256", "valid_cells")
    bands = [{k: v for k, v in band.items() if k not in own} for band in header["bands"]]
    return {**header, "bands": bands}


def outside(committed: Path, name: str, got: np.ndarray) -> list:
    """How many cells of each band of a run lie outside the committed ranges
    of a raster, or are not at an end of theirs when they have two values."""
    header = json.loads((committed / f"{name}.json").read_text("utf-8"))
    listed = json.loads((committed / f"{name}.ranges.json").read_text("utf-8"))
    want = np.fromfile(committed / header["cells"], "<f4").reshape(got.shape)
    counts = []
    for i, band in enumerate(header["bands"]):
        empty = band["nodata"]
        low, high = want[i].astype("f8"), want[i].astype("f8")
        none, some = want[i] == empty, want[i] != empty
        for r, c, lo, hi, without in listed["bands"][i]["cells"]:
            low[r, c], high[r, c] = lo, hi
            none[r, c], some[r, c] = without > 0, without < listed["runs"]
        inside = (got[i] >= low - RANGE_STEP) & (got[i] <= high + RANGE_STEP)
        if listed["two_values"]:
            inside &= (got[i] <= low + RANGE_STEP) | (got[i] >= high - RANGE_STEP)
        counts.append(int((~np.where(got[i] == empty, none, inside & some)).sum()))
    return counts


def changed_by_hand(case_id: str, entry: dict) -> list:
    """What of the committed files of a case with a Runs line is not as the
    manifest and their own headers say. Nothing else guards them: another run
    gives other files."""
    committed = GOLDEN / case_id
    problems = []
    names = {p.name for p in committed.iterdir()}
    for name in sorted(names ^ set(entry["sha256"])):
        problems.append(f"{case_id}/{name} is in the manifest or in the directory alone")
    for name in sorted(names & set(entry["sha256"])):
        if sha256_file(committed / name) != entry["sha256"][name]:
            problems.append(f"{case_id}/{name} is not the file that golden.py wrote")
    for path in sorted(committed.glob("*.tif.json")):
        header = json.loads(path.read_text("utf-8"))
        shape = (len(header["bands"]), header["height"], header["width"])
        cells = np.fromfile(committed / header["cells"], "<f4")
        if cells.size != math.prod(shape):
            problems.append(f"{case_id}/{header['cells']} has another size than its header says")
            continue
        for band, values in zip(header["bands"], cells.reshape(shape)):
            found = cells_summary(values, band["nodata"])
            wrong = [k for k in found if found[k] != band[k]]
            if wrong:
                problems.append(f"{case_id}/{path.name} does not fit its cells: "
                                + ", ".join(wrong))
    return problems


def disagreements(case: dict, new: Path, runs: Path) -> list:
    """Where the runs of a case with a Runs line do not agree with its
    committed files: the first one, converted in `new`, and the further ones."""
    case_id = case["id"]
    committed = GOLDEN / case_id
    names = {p.name for p in committed.iterdir() if not p.name.endswith(".ranges.json")}
    found = {p.name for p in new.iterdir()}
    problems = [f"{case_id}/{name} is in one only" for name in sorted(names ^ found)]
    for name in sorted(names & found):
        if name.endswith(".tif.f32"):
            continue
        if not name.endswith(".tif.json"):
            if not same_file(new / name, committed / name, Path(name)):
                problems.append(f"{case_id}/{name} differs")
            continue
        a, b = (without_cells(json.loads((d / name).read_text("utf-8")))
                for d in (new, committed))
        if a != b:
            problems.append(f"{case_id}/{name} differs in more than its cells")
            continue
        tif = name[: -len(".json")]
        size = b["width"] * b["height"]
        for path in runs_of(tif, case, runs):
            for count in outside(committed, tif, read_bands(path)):
                if count > RANGE_SHARE * size:
                    run = path.parent.name if path.parent.name != "out" else "1"
                    problems.append(
                        f"{case_id}/{tif}, run {run}: {count} of {size} cells lie outside"
                        f" the committed ranges, more than {RANGE_SHARE:.1%}")
    return problems


def keys_codes(keys: dict) -> dict:
    """The code and the horizontal and vertical EPSG codes of GeoTIFF keys
    (their short values), as DM-36 reads them; a code is a value from 1 to
    32766. The code: key 3072 when it holds a code; none when key 3072 holds
    another value than 0 (32767, user-defined, or a private value) or key
    1024 is 1, for a projection of user-defined keys whatever key 2048 says;
    else key 2048 when it holds a code. The horizontal code is that code, or
    for a compound code of the table the code of its horizontal part. The
    vertical code: key 4096, else that of the vertical part of a compound
    code."""
    def code(key):
        v = keys.get(key)
        return v if v is not None and 1 <= v <= 32766 else None
    if code(3072) is not None:
        horizontal = code(3072)
    elif keys.get(3072, 0) != 0 or keys.get(1024) == 1:
        horizontal = None
    else:
        horizontal = code(2048)
    vertical = code(4096)
    parts = TABLE_COMPOUND_PARTS.get(horizontal)
    return {"code": horizontal, "vertical_key": vertical,
            "horizontal_epsg": parts[0] if parts else horizontal,
            "vertical_epsg": vertical or (parts[1] if parts else None)}


def geokey_codes(path: Path) -> dict:
    """EPSG codes of a GeoTIFF from its GeoKey directory (tag 34735), by the
    rule of keys_codes. Read from the file, not from GDAL, which reports
    3072 + 4096 as a plain projected CRS unless GTIFF_REPORT_COMPD_CS is
    set."""
    data = path.read_bytes()
    end = "<" if data[:2] == b"II" else ">"
    magic = struct.unpack_from(end + "H", data, 2)[0]
    if magic == 43:  # BigTIFF
        ifd = struct.unpack_from(end + "Q", data, 8)[0]
        n = struct.unpack_from(end + "Q", data, ifd)[0]
        entry, size, first, ofs = 20, 8, ifd + 8, "Q"
    else:
        ifd = struct.unpack_from(end + "I", data, 4)[0]
        n = struct.unpack_from(end + "H", data, ifd)[0]
        entry, size, first, ofs = 12, 4, ifd + 2, "I"
    keys = {}
    for k in range(n):
        at = first + k * entry
        tag, kind = struct.unpack_from(end + "HH", data, at)
        if tag != 34735 or kind != 3:  # GeoKeyDirectoryTag, SHORT
            continue
        count = struct.unpack_from(end + ofs, data, at + 4)[0]
        where = at + 4 + size
        if count * 2 > size:
            where = struct.unpack_from(end + ofs, data, where)[0]
        values = struct.unpack_from(end + "H" * count, data, where)
        for i in range(values[3]):
            key, location, _, value = values[4 + 4 * i : 8 + 4 * i]
            if location == 0:
                keys[key] = value
    codes = keys_codes(keys)
    return {"horizontal_epsg": codes["horizontal_epsg"],
            "vertical_epsg": codes["vertical_epsg"]}


def epsg_code(srs, node):
    """The code of a node of a GDAL CRS when its authority is EPSG and the
    code a whole number from 1 (DM-36, D27): another authority gives none,
    where lasR takes the code of any authority (V62)."""
    c = srs.GetAuthorityCode(node)
    if srs.GetAuthorityName(node) != "EPSG" or not c or not c.isdigit():
        return None
    return int(c) if int(c) >= 1 else None


def horizontal_vertical(srs) -> dict:
    """EPSG codes of the horizontal and vertical parts of a GDAL CRS."""
    out = {"horizontal_epsg": None, "vertical_epsg": None}
    if srs is None:
        return out

    def code(node):
        return epsg_code(srs, node)

    if srs.IsCompound():
        # The parts from GDAL's PROJJSON. GetAuthorityCode("PROJCS") gives
        # nothing for a projected part without a code, and the fallback to
        # GetAuthorityCode("GEOGCS") then took the code of its geographic
        # base (4289 for the projected part of EPSG:7415).
        def part(node):
            ident = node.get("id") or (node.get("ids") or [{}])[0]
            if ident.get("authority") != "EPSG":
                return None
            c = ident.get("code")
            return c if isinstance(c, int) and c >= 1 else None
        parts = json.loads(srs.ExportToPROJJSON()).get("components", [])
        out["horizontal_epsg"] = part(parts[0]) if parts else None
        out["vertical_epsg"] = part(parts[1]) if len(parts) > 1 else None
    elif srs.IsVertical():
        out["vertical_epsg"] = code(None)
    else:
        out["horizontal_epsg"] = code(None)
    return out


# The CRS that lasrust gives a summary and writes into a raster, derived
# from the CRS records of the sources (DM-35, DM-36, ST-3, IO-56), against
# what lasR gave: the entries of the manifest marked "derived".


def las_crs(path: Path) -> dict:
    """The CRS of a LAS or LAZ file as DM-35 reads it: a WKT, keys, or none."""
    data = path.read_bytes()
    h = las_header(data)
    records = []
    pos = h["header_size"]
    for _ in range(h["number_of_vlrs"]):
        if pos + 54 > h["offset_to_point_data"]:
            break  # a header that counts more records than it holds (IO-24)
        user, rid, length = struct.unpack_from("<16sHH", data, pos + 2)
        records.append((text(user), rid, data[pos + 54 : pos + 54 + length], False))
        pos += 54 + length
    pos = h.get("start_of_first_evlr", 0)
    for _ in range(h.get("number_of_evlrs", 0)):
        if pos + 60 > len(data):
            break
        user, rid, length = struct.unpack_from("<16sHQ", data, pos + 2)
        records.append((text(user), rid, data[pos + 60 : pos + 60 + length], True))
        pos += 60 + length
    has_keys = any(u == "LASF_Projection" and r == 34735 for u, r, _, _ in records)
    # The first WKT record, ordinary before extended, that holds something
    # before its first NUL, taken up to it as lasR takes it (D30, D32).
    empty_wkt = False
    for extended in (False, True):
        for user, rid, payload, ext in records:
            if user == "LASF_Projection" and rid == 2112 and ext == extended:
                wkt = payload.split(b"\0", 1)[0]
                if wkt.strip():
                    crs = {"wkt": wkt.decode("utf-8")}
                    if extended and has_keys:
                        crs["extended_beside_keys"] = True  # V66
                    return crs
                empty_wkt = True
    for user, rid, payload, _ in records:
        if user == "LASF_Projection" and rid == 34735 and len(payload) >= 8:
            n = struct.unpack_from("<H", payload, 6)[0]
            keys = {}
            for i in range(min(n, (len(payload) - 8) // 8)):
                key, loc, _, value = struct.unpack_from("<4H", payload, 8 + 8 * i)
                if loc == 0:
                    keys[key] = value
            return {"keys": keys, "empty_wkt": True} if empty_wkt else {"keys": keys}
    return {}


def ept_crs(path: Path) -> dict:
    """DM-35 for EPT: srs.wkt, else the code of srs when the EPSG table gives
    it a WKT (DM-40), else the probe tile's CRS (IO-38), else the codes."""
    doc = json.loads(path.read_text("utf-8"))
    srs = doc.get("srs", {})
    if srs.get("wkt"):
        return {"wkt": srs["wkt"]}
    codes = {}
    if srs.get("horizontal", "").isdigit():
        codes["horizontal"] = int(srs["horizontal"])
    if srs.get("vertical", "").isdigit():
        codes["vertical"] = int(srs["vertical"])
    if table_wkt(codes.get("horizontal"), codes.get("vertical")):
        return {"codes": codes}
    nodes, pages = {}, ["0-0-0-0"]
    while pages:
        page = path.parent / "ept-hierarchy" / f"{pages.pop()}.json"
        if not page.exists():
            continue
        for key, count in json.loads(page.read_text("utf-8")).items():
            if count == -1:
                pages.append(key)
            elif count > 0:
                nodes[tuple(int(v) for v in key.split("-"))] = key
    for key in sorted(nodes):
        crs = las_crs(path.parent / "ept-data" / f"{nodes[key]}.laz")
        if crs:
            return crs
    return {"codes": codes} if codes else {}


def source_crs(name: str) -> dict:
    """The CRS of the first source of a catalog (DM-39), as lasrust reads it."""
    for placeholder, root in ROOTS.items():
        name = name.replace(placeholder, str(root))
    path = Path(name)
    if path.is_dir():
        files = sorted(p for p in path.iterdir() if p.suffix.lower() in (".las", ".laz"))
        return las_crs(files[0])
    if path.name == "ept.json":
        return ept_crs(path)
    if path.suffix.lower() == ".vpc":
        props = json.loads(path.read_text("utf-8"))["features"][0]["properties"]
        if props.get("proj:wkt2"):
            return {"wkt": props["proj:wkt2"]}
        if props.get("proj:epsg"):
            return {"codes": {"horizontal": int(props["proj:epsg"])}}
        return {}
    return las_crs(path)


# DM-40: whether the EPSG table of lasrust (the `crs-definitions` crate,
# 0.6.0) holds a code, for the codes the corpus meets, checked against the
# crate. A code not listed stops the script, so that it is checked too.
EPSG_TABLE = {2949: True, 3005: True, 4269: True, 26912: True, 26917: True,
              7415: True, 5703: False, 5713: False}

# The codes of the parts of a compound code of the table, from its WKT: a
# compound WKT whose root carries such a code and whose parts carry none
# takes them (DM-36, D29). Checked against crs-definitions 0.6.0.
TABLE_COMPOUND_PARTS = {7415: (28992, 5709)}


def in_table(code: int) -> bool:
    if code not in EPSG_TABLE:
        raise SystemExit(f"EPSG {code}: check it against crs-definitions 0.6.0"
                         " and add it to EPSG_TABLE")
    return EPSG_TABLE[code]


def table_wkt(horizontal, vertical) -> bool:
    """ST-3 and DM-40: a CRS known by codes has a WKT when it is one code of
    the table, with no vertical code beside it."""
    return horizontal is not None and vertical is None and in_table(horizontal)


def expected_crs(crs: dict) -> dict:
    """ST-3 and IO-56: the summary's epsg and whether its wkt is empty; the
    horizontal and vertical codes of a raster."""
    out = {"epsg": 0, "wkt": False, "horizontal": None, "vertical": None}
    if "wkt" in crs:
        srs = osr.SpatialReference()
        try:
            parsed = srs.ImportFromWkt(crs["wkt"]) == 0
        except RuntimeError as e:
            print(f"WKT that GDAL cannot read ({e}): {crs['wkt'][:80]}", file=sys.stderr)
            parsed = False
        if parsed:
            out["epsg"] = epsg_code(srs, None) or 0
            out.update(
                {k[:-5]: v for k, v in horizontal_vertical(srs).items()}
            )
            parts = TABLE_COMPOUND_PARTS.get(out["epsg"])
            if parts and srs.IsCompound():
                out["horizontal"] = out["horizontal"] or parts[0]
                out["vertical"] = out["vertical"] or parts[1]
        out["wkt"] = True
    elif "keys" in crs:
        codes = keys_codes(crs["keys"])
        out["horizontal"] = codes["horizontal_epsg"]
        out["vertical"] = codes["vertical_epsg"]
        out["epsg"] = codes["code"] or 0
        out["wkt"] = table_wkt(codes["code"], codes["vertical_key"])
    elif "codes" in crs:
        out["epsg"] = out["horizontal"] = crs["codes"].get("horizontal")
        out["vertical"] = crs["codes"].get("vertical")
        out["wkt"] = table_wkt(out["horizontal"], out["vertical"])
    return out


def other_authority(wkt: str) -> bool:
    """Whether the root of a WKT carries the code of another authority than
    EPSG, which lasR reports and lasrust does not (V62)."""
    srs = osr.SpatialReference()
    try:
        srs.ImportFromWkt(wkt)
    except RuntimeError:
        return False
    name = srs.GetAuthorityName(None)
    return name is not None and name != "EPSG"


def crs_cause(crs: dict, what: str) -> str:
    """The deviation that explains a difference of CRS; fails on another."""
    keys = crs.get("keys", {})
    if crs.get("empty_wkt"):
        return "V64"  # lasR takes the empty WKT record for the CRS
    if crs.get("extended_beside_keys"):
        return "V66"  # lasR takes the keys before a WKT in an extended record
    if "wkt" in crs and what == "epsg" and other_authority(crs["wkt"]):
        return "V62"  # lasR reports the code of another authority
    if "wkt" in crs and what in ("horizontal", "vertical") and \
            expected_crs(crs)["epsg"] in TABLE_COMPOUND_PARTS:
        return "V65"  # part codes from the table; GDAL writes user-defined keys
    horizontal = [v for k, v in keys.items() if k in (3072, 2048)]
    if keys.get(3072) == 32767 or (horizontal and all(v == 32767 for v in horizontal)):
        return "V41"  # user-defined keys: lasR reports key 3072, 32767
    if what == "wkt" and ("keys" in crs or "codes" in crs):
        if expected_crs(crs)["wkt"]:
            return "V22"  # the table's WKT; lasR reads key 3072 only
        return "V30"  # codes for which the table gives no WKT
    if keys and (what == "vertical" or 3072 not in keys):
        return "V22"  # lasR reads key 3072 only
    raise SystemExit(f"a CRS difference no deviation explains: {what} of {crs}")


def crs_deviations(case: dict, target: Path) -> list:
    """Derived entries for the summaries and raster headers of a case."""
    doc = json.loads((REPO / case["file"]).read_text("utf-8"))
    pipeline = doc["pipeline"]
    result = json.loads((target / "result.json").read_text("utf-8"))
    catalog = [s for s in pipeline if s["algoname"] == "build_catalog"]
    # Without build_catalog the files are those of processing (EN-5).
    files = catalog[0]["files"] if catalog else doc["processing"]["files"]
    current = source_crs(files[0])
    makers = ("rasterize", "focal", "pit_fill", "spikefree", "region_growing")
    vectors = ("local_maximum", "triangulate", "hulls", "neighborhood_metrics")
    kinds = {"summarise": "summary", "write_las": "write_las",
             **{m: m for m in makers + vectors}}
    stages = []
    for stage in pipeline:
        if stage["algoname"] == "set_crs":
            if stage.get("epsg", 0) > 0:
                current = {"codes": {"horizontal": stage["epsg"]}}
            elif stage.get("wkt"):
                current = {"wkt": stage["wkt"]}
        if stage["algoname"] in kinds:
            stages.append((kinds[stage["algoname"]], current))
    entries = []
    rasters = []
    for i, element in enumerate(result):
        if not isinstance(element, dict):
            continue  # the matrix of load_matrix
        (key,) = element
        while stages[0][0] != key:
            stages.pop(0)
        at = stages.pop(0)[1]
        exp = expected_crs(at)
        if key in makers:
            rasters.append(at)
        if key != "summary":
            continue
        got = element["summary"]["crs"]
        if got["epsg"] != exp["epsg"]:
            entries.append({
                "ids": [crs_cause(at, "epsg")],
                "touches": f"crs.epsg of the summary: {got['epsg']} in lasR,"
                f" {exp['epsg']} by ST-3",
                "fields": [f"/{i}/summary/crs/epsg"]})
        if bool(got["wkt"]) != exp["wkt"]:
            cause = crs_cause(at, "wkt")
            touches = {
                "V30": "crs.wkt of the summary: GDAL's WKT made from the code"
                       " in lasR, empty by ST-3",
                "V64": "crs.wkt of the summary: empty in lasR, which takes"
                         " the empty WKT record for the CRS; the WKT of the"
                         " EPSG table for the code of the keys by ST-3",
            }.get(cause, "crs.wkt of the summary: empty in lasR, which reads"
                         " key 3072 only; the WKT of the EPSG table (DM-40) by"
                         " ST-3")
            entries.append({
                "ids": [cause],
                "touches": touches,
                "fields": [f"/{i}/summary/crs/wkt"]})
    if len({json.dumps(r, sort_keys=True) for r in rasters}) > 1:
        raise SystemExit(f"{case['id']}: rasters with several CRS")
    headers = sorted(target.glob("*.tif.json")) + sorted(target.glob("*.vrt.json"))
    for header in headers if rasters else []:
        exp = expected_crs(rasters[0])
        got = json.loads(header.read_text("utf-8"))["crs"]
        name = header.name[: -len(".json")]
        for part in ("horizontal", "vertical"):
            if got[f"{part}_epsg"] != exp[part]:
                entries.append({
                    "ids": [crs_cause(rasters[0], part)],
                    "touches": f"the {part} code of the CRS of {name}:"
                    f" {got[f'{part}_epsg'] or 'none'} in lasR, {exp[part] or 'none'} by IO-56",
                    "fields": [f"{name}#header:crs.{part}_epsg"]})
    for entry in entries:
        entry["derived"] = True
    return entries


def attach_cells(case_id: str, entries: list) -> None:
    """Give each entry whose fields name a band the cells of tests/corpus/cells."""
    path = CELLS / f"{case_id}.json"
    lists = json.loads(path.read_text("utf-8")) if path.exists() else []
    used = set()
    for entry in entries:
        for field in entry["fields"]:
            if "#band:" not in field:
                continue
            match = [k for k, c in enumerate(lists)
                     if c["field"] == field and c["ids"] == entry["ids"]]
            if len(match) != 1:
                raise SystemExit(f"{case_id}: no cell list for {entry['ids']} {field}")
            entry.setdefault("cells", {})[field] = lists[match[0]]["cells"]
            used.add(match[0])
    unused = [lists[k]["field"] for k in range(len(lists)) if k not in used]
    if unused:
        raise SystemExit(f"{case_id}: cell lists that no entry names: {unused}")


def write_json(path: Path, value) -> Path:
    path.write_text(json.dumps(value, indent=2) + "\n", encoding="utf-8")
    return path


TEXT_LIMIT = 16 * 1000  # other outputs under this size are kept as text


def convert(case: dict, runs: Path, target: Path, scratch: Path, committed: dict,
            check: bool, problems: list) -> dict:
    """Write the golden files of a case into `target` and return its entry of
    the manifest. `committed` is the manifest in tests/golden; what is wrong
    with a case whose files a new run cannot repeat goes to `problems`."""
    case_id = case["id"]
    out_dir = runs / case_id / "out"
    target.mkdir(parents=True)
    result = (runs / case_id / "result.json").read_text("utf-8")
    (target / "result.json").write_text(
        result.replace(str(out_dir), "@OUT@"), encoding="utf-8"
    )
    files = [target / "result.json"]
    if case["golden_stdout"]:
        stdout = (runs / case_id / "stdout.txt").read_text("utf-8")
        (target / "stdout.txt").write_text(
            stdout.replace(str(out_dir), "@OUT@"), encoding="utf-8"
        )
        files.append(target / "stdout.txt")
    others = []
    for p in sorted(out_dir.rglob("*")):
        if not p.is_file():
            continue
        suffix = p.suffix.lower()
        if suffix in (".las", ".laz"):
            files += cloud(p, target, scratch, keeps_classes(case))
        elif suffix in (".tif", ".tiff", ".vrt"):
            files += raster(p, target, out_dir)
        elif suffix == ".geojson":
            files += vector(p, target)
        elif p.stat().st_size < TEXT_LIMIT:
            # Logs, profiles, progress files: kept as text.
            text = p.read_text("utf-8").replace(str(out_dir), "@OUT@")
            (target / p.name).write_text(text, encoding="utf-8")
            files.append(target / p.name)
        else:
            others.append({"path": p.name, "size": p.stat().st_size})
    if case.get("runs"):
        entry = committed.get("cases", {}).get(case_id)
        if not check and (runs / case_id / "again").exists():
            for tif in sorted(out_dir.glob("*.tif")):
                path = target / f"{tif.name}.ranges.json"
                header = json.loads((target / f"{tif.name}.json").read_text("utf-8"))
                path.write_text(json.dumps(ranges(tif.name, case, header, runs)) + "\n", "utf-8")
                files.append(path)
        elif entry is None or "sha256" not in entry:
            raise SystemExit(f"{case_id}: run it with run_corpus.py --ranges")
        else:
            # A new run gives other cells, so the committed files stay.
            wrong = changed_by_hand(case_id, entry) or disagreements(case, target, runs)
            problems += wrong
            shutil.rmtree(target)
            shutil.copytree(GOLDEN / case_id, target)
            files = sorted(target.iterdir())
        files.sort()
    deviations = [dict(d) for d in case["deviations"]] + crs_deviations(case, target)
    attach_cells(case_id, deviations)
    # A row of section 12 cited by the Shows line of the case must be named by
    # a deviation, header or derived (V4 leaves no trace in golden files).
    cited = set(re.findall(r"\bV\d+\b", case["shows"]))
    missing = cited - {i for d in deviations for i in d["ids"]} - {"V4"}
    if missing:
        raise SystemExit(f"{case_id}: Shows cites {sorted(missing)}, no deviation names it")
    names = [str(f.relative_to(target)) for f in files]
    return {
        "description": case["description"],
        "handwritten": case["handwritten"],
        "deviations": deviations,
        "files": names,
        "reference_only": [n for n in names if n in REFERENCE_ONLY],
        "other_outputs": others,
        **{k: case[k] for k in ("runs", "two_values", "runs_why") if k in case},
        **({"sha256": {n: sha256_file(target / n) for n in names}} if case.get("runs") else {}),
    }


# Numbers of result.json that lasR computes as sums of floating-point values
# merged in the order threads finish or files are listed (V19, V40): they
# are compared within RESULT_TOLERANCE, relative. Every other value of
# result.json, and every other golden file, is compared exactly (the
# manifest without its "run" block, which describes the machine of the run).
TOLERANT_KEYS = ("area", "density", "pulse_density")
RESULT_TOLERANCE = 1e-12


def same_json(a, b, key=None) -> bool:
    """Equal JSON values; numbers of TOLERANT_KEYS within the tolerance."""
    if type(a) is not type(b):
        return False  # an integer never equals a float, true never equals 1
    if isinstance(a, dict):
        return a.keys() == b.keys() and all(same_json(a[k], b[k], k) for k in a)
    if isinstance(a, list):
        return len(a) == len(b) and all(same_json(x, y, key) for x, y in zip(a, b))
    if isinstance(a, float) and key in TOLERANT_KEYS:
        return a == b or abs(a - b) <= RESULT_TOLERANCE * max(abs(a), abs(b))
    return a == b


def same_file(a: Path, b: Path, rel: Path) -> bool:
    if a.name == "result.json":
        return same_json(
            json.loads(a.read_text("utf-8")), json.loads(b.read_text("utf-8"))
        )
    if rel == Path("manifest.json"):
        ma = json.loads(a.read_text("utf-8"))
        mb = json.loads(b.read_text("utf-8"))
        ma.pop("run", None)
        mb.pop("run", None)
        return ma == mb
    return filecmp.cmp(a, b, shallow=False)


def tree_equal(a: Path, b: Path) -> list:
    """Paths that differ between two directory trees, outside OTHER_STEPS."""
    def names(root: Path) -> set:
        return {p.relative_to(root) for p in root.rglob("*")
                if p.is_file() and p.relative_to(root).parts[0] not in OTHER_STEPS}
    names_a = names(a)
    names_b = names(b)
    diff = sorted(str(p) for p in names_a ^ names_b)
    for p in sorted(names_a & names_b):
        if not same_file(a / p, b / p, p):
            diff.append(str(p))
    return diff


def main() -> int:
    parser = argparse.ArgumentParser(description=__doc__.splitlines()[0])
    parser.add_argument("--runs", default="/runs", help="directory of runs")
    parser.add_argument("--check", action="store_true", help="change nothing")
    args = parser.parse_args()

    runs = Path(args.runs)
    run_manifest = json.loads((runs / "manifest.json").read_text("utf-8"))
    index = json.loads((CORPUS / "index.json").read_text("utf-8"))
    cases = [c for c in index["cases"] if c["golden"]]

    missing = [
        c["id"]
        for c in cases
        if not run_manifest["cases"].get(c["id"], {}).get("as_expected")
        or run_manifest["cases"][c["id"]]["outcome"] != "ok"
    ]
    if missing:
        print("not run, or not ok: " + ", ".join(missing), file=sys.stderr)
        return 1

    with tempfile.TemporaryDirectory() as tmp:
        staging = Path(tmp) / "golden"
        scratch = Path(tmp) / "scratch"
        staging.mkdir()
        scratch.mkdir()
        entries = {}
        inputs = set()
        problems = []
        path = GOLDEN / "manifest.json"
        committed = json.loads(path.read_text("utf-8")) if path.exists() else {}
        for case in cases:
            entries[case["id"]] = convert(
                case, runs, staging / case["id"], scratch, committed, args.check, problems
            )
            inputs.update(run_manifest["cases"][case["id"]]["inputs"])
        for problem in problems:
            print(problem, file=sys.stderr)
        if problems and not args.check:
            print("nothing written; run_corpus.py --ranges <case> makes the files of a"
                  " case with a Runs line anew", file=sys.stderr)
            return 1
        manifest = {
            "comment": "Written by tools/reference/golden.py. Do not edit.",
            "lasr_commit": run_manifest["lasr_commit"],
            "image": run_manifest["image"],
            "versions": run_manifest["versions"],
            "run": {"cpus": run_manifest.get("cpus")},
            "result_tolerance": {"keys": list(TOLERANT_KEYS), "relative": RESULT_TOLERANCE},
            "inputs": {k: run_manifest["inputs"][k] for k in sorted(inputs)},
            "cases": entries,
        }
        write_json(staging / "manifest.json", manifest)
        readme = GOLDEN / "README.md"
        if readme.exists():
            shutil.copyfile(readme, staging / "README.md")

        size = sum(p.stat().st_size for p in staging.rglob("*") if p.is_file())
        if args.check:
            diff = tree_equal(staging, GOLDEN) if GOLDEN.exists() else ["*"]
            # Leave what was compared in the runs, for inspection or upload.
            check_dir = runs / "golden-check"
            if check_dir.exists():
                shutil.rmtree(check_dir)
            shutil.copytree(staging, check_dir / "golden")
            (check_dir / "differences.txt").write_text(
                "".join(d + "\n" for d in problems + diff), encoding="utf-8"
            )
            if diff:
                print(f"{len(diff)} files differ: " + ", ".join(diff[:50]), file=sys.stderr)
            if diff or problems:
                return 1
            print(f"{len(cases)} golden cases up to date, {size} bytes")
            return 0

        # tests/golden may be a mount point: empty it rather than remove it.
        GOLDEN.mkdir(exist_ok=True)
        for child in GOLDEN.iterdir():
            if child.name in OTHER_STEPS:
                continue
            if child.is_dir():
                shutil.rmtree(child)
            else:
                child.unlink()
        shutil.copytree(staging, GOLDEN, dirs_exist_ok=True)
        print(f"{len(cases)} golden cases written, {size} bytes")
    return 0


if __name__ == "__main__":
    sys.exit(main())
