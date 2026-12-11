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
  bands, no-data, CRS) and the cells as raw little-endian f32, band after
  band, rows from the north, columns from the west, read with GDAL;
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
GOLDEN = REPO / "tests" / "golden"
COPY_LIMIT = 100 * 1000  # LAS and LAZ files under this size are copied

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


def values_sha256(values: np.ndarray) -> dict:
    """SHA-256 of an attribute's values, in file order and sorted.

    Integer attributes (bit fields included) are encoded as little-endian
    i64, floating-point ones as little-endian f64, one value after the other.
    Sorted means in ascending numeric order.
    """
    if values.dtype.kind == "f":
        v = values.astype("<f8")
    else:
        v = values.astype("<i8")
    return {
        "sha256": sha256_bytes(v.tobytes()),
        "sha256_sorted": sha256_bytes(np.sort(v, kind="stable").tobytes()),
    }


def point_digest(las: bytes, h: dict) -> dict:
    """Count, bounds, per-attribute sums and digests, record digests."""
    fmt = h["point_format"]
    length = h["point_record_length"]
    count = h.get("point_count") or h["legacy_point_count"]
    start = h["offset_to_point_data"]
    raw = np.frombuffer(las, dtype=np.uint8, count=count * length, offset=start)
    raw = raw.reshape(count, length)

    fields = FORMATS[fmt]
    base = np.dtype(fields).itemsize
    extra = length - base
    dtype = np.dtype(fields + ([("_extra", f"V{extra}")] if extra > 0 else []))
    points = np.frombuffer(raw.tobytes(), dtype=dtype)
    cols = unpack(points, fmt)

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


def cloud(path: Path, target: Path, scratch: Path) -> list:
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
        decompressed = las.read_bytes()
        summary["points"] = point_digest(decompressed, las_header(decompressed))
        las.unlink()
    else:
        summary["points"] = point_digest(data, h)
    files = [write_json(target / (path.name + ".json"), summary)]
    if len(data) < COPY_LIMIT:
        shutil.copyfile(path, target / path.name)
        files.append(target / path.name)
    return files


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
        valid = values[values != nodata] if nodata is not None else values.ravel()
        valid = valid[~np.isnan(valid)].astype(np.float64)
        bands.append(
            {
                "name": band.GetDescription(),
                "data_type": gdal.GetDataTypeName(band.DataType),
                "nodata": nodata,
                "valid_cells": int(valid.size),
                "min": float(valid.min()) if valid.size else None,
                "max": float(valid.max()) if valid.size else None,
                "sum": math.fsum(valid.tolist()),
            }
        )
        cells.append(values.tobytes())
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
        "crs": {
            "wkt": srs.ExportToWkt() if srs is not None else "",
            "epsg": epsg,
        },
        "cells": path.name + ".f32",
        "cell_layout": "little-endian f32, band after band, rows from the"
        " north, columns from the west",
    }
    ds = None
    f32 = target / (path.name + ".f32")
    f32.write_bytes(b"".join(cells))
    files = [write_json(target / (path.name + ".json"), header), f32]
    if path.suffix.lower() == ".vrt":
        vrt = path.read_text("utf-8").replace(str(out_dir), "@OUT@")
        (target / path.name).write_text(vrt, encoding="utf-8")
        files.append(target / path.name)
    return files


def write_json(path: Path, value) -> Path:
    path.write_text(json.dumps(value, indent=2) + "\n", encoding="utf-8")
    return path


TEXT_LIMIT = 16 * 1000  # other outputs under this size are kept as text


def convert(case: dict, runs: Path, target: Path, scratch: Path) -> dict:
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
            files += cloud(p, target, scratch)
        elif suffix in (".tif", ".tiff", ".vrt"):
            files += raster(p, target, out_dir)
        elif p.stat().st_size < TEXT_LIMIT:
            # Logs, profiles, progress files: kept as text.
            text = p.read_text("utf-8").replace(str(out_dir), "@OUT@")
            (target / p.name).write_text(text, encoding="utf-8")
            files.append(target / p.name)
        else:
            others.append({"path": p.name, "size": p.stat().st_size})
    return {
        "description": case["description"],
        "handwritten": case["handwritten"],
        "deviations": case["deviations"],
        "files": [str(f.relative_to(target)) for f in files],
        "other_outputs": others,
    }


def numbers_close(a, b, rel: float) -> bool:
    """Equal JSON values, floating-point numbers within a relative tolerance."""
    if isinstance(a, float) or isinstance(b, float):
        if not isinstance(a, (int, float)) or not isinstance(b, (int, float)):
            return False
        return a == b or abs(a - b) <= rel * max(abs(a), abs(b))
    if isinstance(a, dict) and isinstance(b, dict):
        return a.keys() == b.keys() and all(numbers_close(a[k], b[k], rel) for k in a)
    if isinstance(a, list) and isinstance(b, list):
        return len(a) == len(b) and all(numbers_close(x, y, rel) for x, y in zip(a, b))
    return a == b and type(a) is type(b)


# result.json holds sums of floating-point values that lasR merges in the
# order threads finish or files are listed (summarise's area, density and
# pulse_density): they are compared within this relative tolerance. Every
# other golden file is compared byte for byte, apart from the "run" block of
# the manifest, which describes the machine of the run.
RESULT_TOLERANCE = 1e-12


def same_file(a: Path, b: Path, rel: Path) -> bool:
    if a.name == "result.json":
        return numbers_close(
            json.loads(a.read_text("utf-8")),
            json.loads(b.read_text("utf-8")),
            RESULT_TOLERANCE,
        )
    if rel == Path("manifest.json"):
        ma = json.loads(a.read_text("utf-8"))
        mb = json.loads(b.read_text("utf-8"))
        ma.pop("run", None)
        mb.pop("run", None)
        return ma == mb
    return filecmp.cmp(a, b, shallow=False)


def tree_equal(a: Path, b: Path) -> list:
    """Paths that differ between two directory trees."""
    names_a = {p.relative_to(a) for p in a.rglob("*") if p.is_file()}
    names_b = {p.relative_to(b) for p in b.rglob("*") if p.is_file()}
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
        for case in cases:
            entries[case["id"]] = convert(
                case, runs, staging / case["id"], scratch
            )
            inputs.update(run_manifest["cases"][case["id"]]["inputs"])
        manifest = {
            "comment": "Written by tools/reference/golden.py. Do not edit.",
            "lasr_commit": run_manifest["lasr_commit"],
            "image": run_manifest["image"],
            "versions": run_manifest["versions"],
            "run": {"cpus": run_manifest.get("cpus")},
            "result_tolerance": RESULT_TOLERANCE,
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
                "".join(d + "\n" for d in diff), encoding="utf-8"
            )
            if diff:
                print(f"{len(diff)} files differ: " + ", ".join(diff[:50]), file=sys.stderr)
                return 1
            print(f"{len(cases)} golden cases up to date, {size} bytes")
            return 0

        # tests/golden may be a mount point: empty it rather than remove it.
        GOLDEN.mkdir(exist_ok=True)
        for child in GOLDEN.iterdir():
            if child.is_dir():
                shutil.rmtree(child)
            else:
                child.unlink()
        shutil.copytree(staging, GOLDEN, dirs_exist_ok=True)
        print(f"{len(cases)} golden cases written, {size} bytes")
    return 0


if __name__ == "__main__":
    sys.exit(main())
