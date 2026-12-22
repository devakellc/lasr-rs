#!/usr/bin/env python3
"""Writes tests/golden/inputs: what PDAL reads from the LAS fixtures, for the
tier 1 tests of the LAS reader (spec IO-22 to IO-24, DM-2 to DM-4; plan
P1-2).

Run inside the reference image, through run.sh:

    tools/reference/run.sh inputs            # write tests/golden/inputs
    tools/reference/run.sh inputs --check    # fail if a file would change

For every uncompressed LAS file of tests/data/synthetic (MANIFEST.json) and
of tests/data/lasr, PDAL's `pdal translate` writes the points as text with
17 decimals, read back exactly, and this script records per file the point
count, the bounds and, per attribute of DM-2 and per typed extra-bytes
attribute of DM-3, in the form of tests/golden/README.md ("Point clouds"):
`sum`, `min`, `max`, `sha256` and `sha256_sorted` of the values in file
order. `kind` says what the values are:

- `stored`: the stored integers, recovered from PDAL's values as
  `round((value - offset) / scale)` and checked to give PDAL's value back
  (X, Y, Z, the scan angle of formats 6 to 10 in steps of 0.006 degree,
  scaled integer extra bytes), encoded as little-endian i64;
- `value`: PDAL's values as f64, `offset + scale * stored` (GPS time, float
  extra bytes, and integer extra bytes whose stored value is too large for
  an f64 to hold it exactly).

The six flags are attributes, 0 or 1, under their names of DM-2.

`header` holds the fields of the public header block as `pdal info
--metadata` reports them: file source ID, global encoding, GUID (PDAL's
`project_id`), version, point format, record length, header size, offset to
the point data, creation date, scales, offsets, the bounds the header
declares, system identifier and generating software. For a copy, the fields
the copy changed are left out.

PDAL reads the extra-bytes descriptors of LAS 1.4 files only, scaled as DM-3
says. For an older file it reads the typed attributes the descriptors
describe when told their types (its option `extra_dims`), as stored
integers or floats; floats are then given their scale and offset here, as
`offset + scale * stored`.

PDAL refuses some files that the specification reads. PDAL then reads a copy
made the way the specification reads the file, and the entry says so in
`copy`: point formats 4, 5, 9 and 10 relabelled 1, 3, 6 and 8, wave packets
dropped as DM-4 reads them; the defect files of IO-24 whose counts PDAL
reads otherwise, with the count the specification chooses. A file that PDAL
still refuses, and that the specification refuses too, records PDAL's error.

Each run writes the files in a temporary directory; --check compares them
with tests/golden/inputs and changes nothing. manifest.json lists the files
and records the version of PDAL that read them.
"""

import argparse
import csv
import hashlib
import json
import math
import struct
import subprocess
import sys
import tempfile
from pathlib import Path

ROOT = Path(__file__).resolve().parents[2]
DATA = ROOT / "tests" / "data"
OUTPUT = ROOT / "tests" / "golden" / "inputs"

# PDAL's dimension names to those of DM-2 (spec 4.1).
NAMES = {
    "X": "X",
    "Y": "Y",
    "Z": "Z",
    "Intensity": "Intensity",
    "ReturnNumber": "ReturnNumber",
    "NumberOfReturns": "NumberOfReturns",
    "ScanDirectionFlag": "ScanDirectionFlag",
    "EdgeOfFlightLine": "EdgeOfFlightline",
    "Classification": "Classification",
    "Synthetic": "Synthetic",
    "KeyPoint": "Keypoint",
    "Withheld": "Withheld",
    "Overlap": "Overlap",
    "ScanAngleRank": "ScanAngle",
    "UserData": "UserData",
    "PointSourceId": "PointSourceID",
    "GpsTime": "gpstime",
    "ScanChannel": "ScannerChannel",
    "Red": "R",
    "Green": "G",
    "Blue": "B",
    "Infrared": "NIR",
}
FLOAT_TYPES = (9, 10)
EXACT = 2 ** 53

# The copies PDAL reads instead of a file it refuses or reads otherwise
# than the specification: (description, function of the bytes).
RELABEL = {4: 1, 5: 3, 9: 6, 10: 8}


def relabel(data: bytes) -> bytes:
    fmt = data[104] & 0x3F
    out = bytearray(data)
    out[104] = (data[104] & 0xC0) | RELABEL[fmt]
    return bytes(out)


def set_vlr_count(n):
    def change(data: bytes) -> bytes:
        out = bytearray(data)
        struct.pack_into("<I", out, 100, n)
        return bytes(out)
    return change


def set_count64(n):
    def change(data: bytes) -> bytes:
        out = bytearray(data)
        struct.pack_into("<Q", out, 247, n)
        return bytes(out)
    return change


COPIES = {
    "synthetic/defects/vlr_count_too_large.las": (
        "the header counts the 1 variable-length record present, as IO-24 "
        "reads the file", set_vlr_count(1)),
    "synthetic/defects/counts_legacy_larger.las": (
        "the 64-bit point count set to the legacy count, 100, the count that "
        "matches the records the file holds, as IO-24 reads the file",
        set_count64(100)),
}


# PDAL's types of the descriptors of types 1 to 10.
PDAL_TYPES = {1: "uint8", 2: "int8", 3: "uint16", 4: "int16", 5: "uint32",
              6: "int32", 7: "uint64", 8: "int64", 9: "float", 10: "double"}
# The sizes of the descriptors, as LASzip computes them.
ELEMENT_SIZES = [1, 1, 2, 2, 4, 4, 8, 8, 4, 8]
FORMAT_SIZES = [20, 28, 26, 34, 57, 63, 30, 36, 38, 59, 67]


def descriptor_size(data_type: int, options: int) -> int:
    if data_type == 0:
        return options
    t = data_type - 1
    return ELEMENT_SIZES[t % 10] * (t // 10 + 1)


def header(data: bytes) -> dict:
    """The fields of a LAS header this script needs, and the extra-bytes
    descriptors of its variable-length records."""
    header_size, offset_to_points, n_vlrs = struct.unpack_from("<HII", data, 94)
    fmt = data[104] & 0x3F
    record_length = struct.unpack_from("<H", data, 105)[0]
    descriptors = []
    pos = header_size
    for _ in range(n_vlrs):
        if pos + 54 > offset_to_points:
            break
        user = data[pos + 2:pos + 18].split(b"\0")[0]
        rid, length = struct.unpack_from("<HH", data, pos + 18)
        payload = data[pos + 54:pos + 54 + length]
        if user == b"LASF_Spec" and rid == 4:
            for k in range(len(payload) // 192):
                d = payload[192 * k:192 * (k + 1)]
                descriptors.append({
                    "name": d[4:36].split(b"\0")[0].decode("utf-8", "replace"),
                    "data_type": d[2],
                    "size": descriptor_size(d[2], d[3]),
                    "scale": struct.unpack_from("<d", d, 112)[0] if d[3] & 8 else 1.0,
                    "offset": struct.unpack_from("<d", d, 136)[0] if d[3] & 16 else 0.0,
                })
        pos += 54 + length
    return {
        "version_minor": data[25],
        "point_format": fmt,
        "extra_bytes": record_length - FORMAT_SIZES[fmt],
        "scale": list(struct.unpack_from("<3d", data, 131)),
        "offset": list(struct.unpack_from("<3d", data, 155)),
        "descriptors": descriptors,
    }


def sha256(data: bytes) -> str:
    return hashlib.sha256(data).hexdigest()


def total_order_key(v: float) -> int:
    """The key of IEEE 754 totalOrder, as Rust's f64::total_cmp."""
    bits = struct.unpack("<q", struct.pack("<d", v))[0]
    return bits ^ ((bits >> 63) & 0x7FFF_FFFF_FFFF_FFFF)


def summary(values: list, kind: str) -> dict:
    """sum, min, max and the digests of tests/golden/README.md."""
    if kind == "stored":
        pack = "<q"
        total = sum(values)
        ordered = sorted(values)
    else:
        pack = "<d"
        total = math.fsum(values)
        ordered = sorted(values, key=total_order_key)
    return {
        "kind": kind,
        "sum": total,
        "min": min(values) if values else None,
        "max": max(values) if values else None,
        "sha256": sha256(b"".join(struct.pack(pack, v) for v in values)),
        "sha256_sorted": sha256(b"".join(struct.pack(pack, v) for v in ordered)),
    }


def stored_of(values: list, scale: float, offset: float, name: str):
    """The stored integers of values `offset + scale * stored`, or None when
    one does not give its value back or is beyond what an f64 holds."""
    out = []
    for v in values:
        s = round((v - offset) / scale)
        if abs(s) >= EXACT or offset + scale * s != v:
            return None
        out.append(s)
    return out


def extra_dims(h: dict) -> dict:
    """For a file older than LAS 1.4, the dimensions PDAL is told to read:
    one per typed descriptor the records hold whole, named `eb<i>`, and one
    byte each for the bytes of the other descriptors before them. The
    descriptors of each `eb<i>`."""
    if h["version_minor"] >= 4:
        return {}
    dims = {}
    at = 0
    for i, d in enumerate(h["descriptors"]):
        if at + d["size"] > h["extra_bytes"]:
            break
        if 1 <= d["data_type"] <= 10:
            dims[f"eb{i}"] = d
        else:
            for k in range(d["size"]):
                dims[f"skip{i}_{k}"] = None
        at += d["size"]
    return dims


def pdal_points(path: Path, tmp: Path, dims: dict):
    """PDAL's dimensions and values of a file, or its error."""
    out = tmp / "points.csv"
    options = []
    if dims:
        types = [f"{n}={PDAL_TYPES[d['data_type']] if d else 'uint8'}"
                 for n, d in dims.items()]
        options.append("--readers.las.extra_dims=" + ",".join(types))
    run = subprocess.run(
        ["pdal", "translate", str(path), str(out),
         "--writers.text.precision=17", *options],
        capture_output=True, text=True)
    if run.returncode != 0:
        lines = [l for l in run.stderr.splitlines() if l.strip()]
        return None, lines[-1] if lines else f"exit status {run.returncode}"
    with out.open(newline="") as f:
        rows = list(csv.reader(f))
    names = rows[0]
    columns = {n: [float(r[i]) for r in rows[1:]] for i, n in enumerate(names)}
    return columns, None


def pdal_header(path: Path, changed: tuple) -> dict:
    """The fields of the header PDAL reports, without those in `changed`."""
    run = subprocess.run(["pdal", "info", "--metadata", str(path)],
                         capture_output=True, text=True, check=True)
    m = json.loads(run.stdout)["metadata"]
    names = {
        "file_source_id": "filesource_id",
        "global_encoding": "global_encoding",
        "guid": "project_id",
        "point_format": "dataformat_id",
        "point_record_length": "point_length",
        "header_size": "header_size",
        "offset_to_point_data": "dataoffset",
        "creation_day": "creation_doy",
        "creation_year": "creation_year",
        "system_identifier": "system_id",
        "generating_software": "software_id",
    }
    # PDAL leaves out the fields that a version lacks (the global encoding
    # of LAS 1.0 and 1.1).
    header = {k: m[v] for k, v in names.items() if v in m}
    header["version"] = f"{m['major_version']}.{m['minor_version']}"
    header["scale"] = [m["scale_x"], m["scale_y"], m["scale_z"]]
    header["offset"] = [m["offset_x"], m["offset_y"], m["offset_z"]]
    header["bounds"] = [m["minx"], m["miny"], m["minz"], m["maxx"], m["maxy"], m["maxz"]]
    return {k: v for k, v in sorted(header.items()) if k not in changed}


def entry(relative: str, tmp: Path) -> dict:
    path = DATA / relative
    data = path.read_bytes()
    result = {"source": relative}
    h = header(data)
    fmt = h["point_format"]
    change = None
    changed = ()
    if fmt in RELABEL:
        changed = ("point_format",)
        result["copy"] = (f"the point format byte says {RELABEL[fmt]}: format {fmt} "
                          f"read as {RELABEL[fmt]}, its wave packet dropped (DM-4)")
        change = relabel
    if relative in COPIES:
        result["copy"], change = COPIES[relative]
    if change is not None:
        copy = tmp / path.name
        copy.write_bytes(change(data))
        path = copy
    dims = extra_dims(h)
    columns, error = pdal_points(path, tmp, dims)
    if error is not None:
        result["error"] = error
        return result
    count = len(columns["X"])
    result["count"] = count
    result["header"] = pdal_header(path, changed)
    extended = fmt >= 6
    attributes = {}
    xyz = []
    for axis, name in enumerate("XYZ"):
        stored = stored_of(columns[name], h["scale"][axis], h["offset"][axis], name)
        if stored is None:
            raise SystemExit(f"{relative}: {name} does not give stored integers")
        xyz.append(stored)
        attributes[name] = summary(stored, "stored")
    if count:
        result["bounds"] = (
            [h["offset"][i] + h["scale"][i] * min(xyz[i]) for i in range(3)]
            + [h["offset"][i] + h["scale"][i] * max(xyz[i]) for i in range(3)])
    descriptors = {d["name"]: d for d in h["descriptors"]}
    for dim, values in columns.items():
        if dim in ("X", "Y", "Z"):
            continue
        if dim in NAMES:
            name = NAMES[dim]
            if name == "gpstime":
                attributes[name] = summary(values, "value")
                continue
            if name == "ScanAngle" and extended:
                stored = [round(v / 0.006) for v in values]
                if any(abs(v - s * 0.006) > 1e-4 for v, s in zip(values, stored)):
                    raise SystemExit(f"{relative}: ScanAngle is not in steps of 0.006")
            else:
                stored = [int(v) for v in values]
                if any(float(s) != v for v, s in zip(values, stored)):
                    raise SystemExit(f"{relative}: {name} is not an integer")
            attributes[name] = summary(stored, "stored")
            continue
        if dim in dims:
            # Told to PDAL, which reads the stored numbers.
            d = dims[dim]
            if d is None:
                continue
            if d["data_type"] in FLOAT_TYPES:
                scaled = [d["offset"] + d["scale"] * v for v in values]
                attributes[d["name"]] = summary(scaled, "value")
            else:
                attributes[d["name"]] = summary([int(v) for v in values], "stored")
            continue
        d = descriptors.get(dim)
        # PDAL splits the deprecated arrays into dimensions of their own,
        # and ignores type 0: those bytes are opaque in the specification.
        if d is None or not 1 <= d["data_type"] <= 10:
            continue
        stored = None
        if d["data_type"] not in FLOAT_TYPES:
            stored = stored_of(values, d["scale"], d["offset"], dim)
        if stored is None:
            attributes[dim] = summary(values, "value")
        else:
            attributes[dim] = summary(stored, "stored")
    result["attributes"] = dict(sorted(attributes.items()))
    return result


def inputs() -> list:
    manifest = json.loads((DATA / "synthetic" / "MANIFEST.json").read_text("utf-8"))
    files = [f"synthetic/{name}" for name, facts in manifest["files"].items()
             if name.endswith(".las") and facts.get("made_by") == "generator"]
    files += [f"lasr/{p.name}" for p in (DATA / "lasr").glob("*.las")]
    return sorted(files)


def pdal_version() -> str:
    out = subprocess.run(["pdal", "--version"], capture_output=True, text=True).stdout
    return " ".join(line.strip() for line in out.splitlines()
                    if line.strip() and not line.startswith("-"))


def write_json(path: Path, value) -> None:
    path.parent.mkdir(parents=True, exist_ok=True)
    path.write_text(json.dumps(value, indent=2, sort_keys=False) + "\n", "utf-8")


def main() -> int:
    parser = argparse.ArgumentParser(description=__doc__.splitlines()[0])
    parser.add_argument("--check", action="store_true",
                        help="change nothing, fail if a file would change")
    args = parser.parse_args()

    with tempfile.TemporaryDirectory() as tmp:
        tmp = Path(tmp)
        staging = tmp / "inputs"
        work = tmp / "work"
        work.mkdir()
        names = inputs()
        for relative in names:
            write_json(staging / f"{relative}.json", entry(relative, work))
        write_json(staging / "manifest.json", {
            "comment": "Written by tools/reference/inputs.py. Do not edit.",
            "reader": pdal_version(),
            "files": [f"{n}.json" for n in names],
        })
        made = {p.relative_to(staging): p.read_bytes()
                for p in staging.rglob("*") if p.is_file()}
        if args.check:
            current = {p.relative_to(OUTPUT): p.read_bytes()
                       for p in OUTPUT.rglob("*") if p.is_file()} if OUTPUT.exists() else {}
            diff = sorted(str(p) for p in made.keys() ^ current.keys())
            diff += sorted(str(p) for p in made.keys() & current.keys()
                           if made[p] != current[p])
            if diff:
                print(f"{len(diff)} files of tests/golden/inputs would change: "
                      + ", ".join(diff[:20]), file=sys.stderr)
                return 1
            print(f"tests/golden/inputs up to date: {len(names)} files")
            return 0
        # tests/golden/inputs may be a mount point: empty it, then fill it.
        OUTPUT.mkdir(parents=True, exist_ok=True)
        for p in sorted(OUTPUT.rglob("*"), reverse=True):
            if p.is_file():
                p.unlink()
            elif p.is_dir():
                p.rmdir()
        for relative, content in made.items():
            target = OUTPUT / relative
            target.parent.mkdir(parents=True, exist_ok=True)
            target.write_bytes(content)
        print(f"tests/golden/inputs written: {len(names)} files")
    return 0


if __name__ == "__main__":
    sys.exit(main())
