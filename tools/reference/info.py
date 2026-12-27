#!/usr/bin/env python3
"""Compares the golden files of `lasrust info --json` (tests/golden/info) with
`pdal info`, and records what PDAL gives in tests/golden/info/pdal.json (spec
CL-4; plan P1-11).

Run inside the reference image, through run.sh:

    tools/reference/run.sh info            # compare, write pdal.json
    tools/reference/run.sh info --check    # compare, fail if it would change

The golden files are this project's own: `cargo test -p lasrust-cli --test info`
writes and checks them, and its head says how. This script changes none. For
every source of every golden file, `pdal info --metadata` reads the file, and
its kind, version, point format, count, bounds, scales, offsets, records,
EPSG codes and the name of its linear unit must be those of the golden file; the
catalog of each must hold the number of its sources, the sum of their counts,
the union of their bounds and the CRS of the first. PDAL prints 10 significant
digits, 1 mm for a Y of 5,000,000 m: two numbers are equal when they are within
half a unit of the 10th. The bounds are compared to the bit with the header,
which this script reads itself. The spatial index must be `copc` for a COPC
file, else `lax` when a .lax file lies beside the file or its LASzip record names
an index inside it.

PDAL does not list the records of the user `copc`, which are passed over. Where
it gives another CRS than the specification, CRS_DIFFERS says why. The factor of
the unit and the text of the WKT are not compared: they rest on review and on
the tests of lasrust-core.

The count and the bounds of a source of a .vpc file are those the file declares
(IO-47): they are compared with its `pc:count` and `proj:bbox`, exactly, and
only the count, the scales and the offsets with PDAL.

PDAL does not read the EPT dataset ept-test-multi. What the golden file of a
dataset says is compared with its ept.json (the bounds), with a tile that its
hierarchy lists first, by PDAL (the format, scales, offsets and records), and
with what lasR recorded in tests/golden, EPT_CASES (the count and the code of
the CRS); it has no version, and the kind and the index `ept`.

PDAL refuses some files that the specification reads, and reads others
otherwise. It then reads a copy made the way the specification reads the file,
those of inputs.py, and pdal.json says so in `copy`.

Any other difference is an error in both modes. The sources of the golden files
under large/ are in the data directory; without it, --check leaves them out.
"""

import argparse
import base64
import json
import math
import re
import struct
import subprocess
import sys
import tempfile
from pathlib import Path

from inputs import COPIES, DATA, RELABEL, ROOT, pdal_version, relabel, set_count64

LARGE = Path("/data")
GOLDEN = ROOT / "tests" / "golden" / "info"
OUTPUT = GOLDEN / "pdal.json"

LEGACY_LARGER = "synthetic/defects/counts_legacy_larger"


def copy_of(source: str):
    """What PDAL reads in the place of a file: (why, bytes), or None."""
    data = (DATA / source).read_bytes()
    if source.startswith("laz-crate/"):
        twin = "synthetic/formats/" + Path(source).stem.removeprefix("formats_") + ".las"
        why, data = copy_of(twin)
        return f"{twin}, the file it was compressed from; {why}", data
    if source == LEGACY_LARGER + ".laz":
        # Its chunks hold 100 points, as the records of its LAS twin.
        return COPIES[LEGACY_LARGER + ".las"][0], set_count64(100)(data)
    if source in COPIES:
        why, change = COPIES[source]
        return why, change(data)
    fmt = data[104] & 0x3F
    if fmt in RELABEL:
        return f"the point format byte says {RELABEL[fmt]}: format {fmt} (DM-4)", relabel(data)
    return None


# Sources whose CRS PDAL gives otherwise: the fields not compared, and why.
CRS_DIFFERS = {
    "synthetic/crs/wkt2_compound_root_code.las": (
        ("horizontal_epsg", "vertical_epsg"),
        "the code is on the root alone, and the parts take theirs from the EPSG table (D29)"),
    "synthetic/defects/geokeys_count_too_large.las": (
        ("horizontal_epsg", "linear_unit"),
        "GDAL refuses the key directory, whose keys are read as far as they go (IO-24)"),
}


def header_bounds(path: Path) -> list:
    """The bounds of a LAS header, in the order of CL-4."""
    with path.open("rb") as f:
        xmax, xmin, ymax, ymin, zmax, zmin = struct.unpack_from("<6d", f.read(227), 179)
    return [xmin, ymin, zmin, xmax, ymax, zmax]


def index_inside(path: Path) -> bool:
    """Whether the LASzip record of a LAZ file names an extended record that holds an
    index, as `LASindex::append` of LASlib writes it."""
    data = path.read_bytes()
    if path.suffix != ".laz" or data[:4] != b"LASF":
        return False
    at, records = struct.unpack_from("<H4xI", data, 94)
    for _ in range(records):
        length, = struct.unpack_from("<H", data, at + 20)
        if data[at + 2:at + 18].rstrip(b"\0") == b"laszip encoded":
            count, place = struct.unpack_from("<2q", data, at + 54 + 16)
            return count == 1 and data[place + 2:place + 18].rstrip(b"\0") == b"LAStools"
        at += 54 + length
    return False


def code_of(wkt: str):
    """The EPSG code of the root of a WKT 1 of PDAL, None without one."""
    m = re.search(r'AUTHORITY\["EPSG","(\d+)"\]\]$', wkt)
    return int(m[1]) if m else None


def crs_of(srs: dict) -> dict:
    unit = srs["units"]["horizontal"]
    return {"horizontal_epsg": code_of(srs["horizontal"]),
            "vertical_epsg": code_of(srs["vertical"]),
            "linear_unit": None if unit in ("", "unknown") else unit}


def records_of(m: dict) -> list:
    """The records PDAL lists, as [user ID, record ID, description, length]."""
    names = sorted((k for k in m if re.fullmatch(r"vlr_\d+", k)), key=lambda k: int(k[4:]))
    return [[m[k]["user_id"], m[k]["record_id"], m[k]["description"],
             len(base64.b64decode(m[k]["data"]))] for k in names]


def pdal(path: Path) -> dict:
    """The fields of CL-4 that PDAL gives, in the names of CL-4."""
    run = subprocess.run(["pdal", "info", "--driver", "readers.las", "--metadata", str(path)],
                         capture_output=True, text=True)
    if run.returncode != 0:
        lines = [line for line in run.stderr.splitlines() if line.strip()]
        return {"error": lines[-1] if lines else f"exit status {run.returncode}"}
    m = json.loads(run.stdout)["metadata"]
    return {
        "kind": "copc" if m["copc"] else "laz" if m["compressed"] else "las",
        "version": f"{m['major_version']}.{m['minor_version']}",
        "point_format": m["dataformat_id"],
        "point_count": m["count"],
        "bounds": [m[k] for k in ("minx", "miny", "minz", "maxx", "maxy", "maxz")],
        "scale": [m[f"scale_{a}"] for a in "xyz"],
        "offset": [m[f"offset_{a}"] for a in "xyz"],
        "crs": crs_of(m["srs"]),
        "records": records_of(m),
    }


def equal(a, b) -> bool:
    if isinstance(a, list):
        return len(a) == len(b) and all(map(equal, a, b))
    if not isinstance(a, float) and not isinstance(b, float):
        return a == b
    if a == b:
        return True
    # A little more than half a unit, for the last bits of the difference.
    unit = 10.0 ** (math.floor(math.log10(max(abs(a), abs(b)))) - 9)
    return abs(a - b) <= 0.5001 * unit


def declared_faults(golden: dict, vpc: Path) -> list:
    """Where the sources of a golden file are not what a .vpc file declares."""
    features = json.loads(vpc.read_text("utf-8"))["features"]
    declared = [(f["properties"]["pc:count"], f["properties"]["proj:bbox"]) for f in features]
    given = [(s["point_count"], s["bounds"]) for s in golden["sources"]]
    return [] if given == declared else [f"its counts and bounds are {given}, not {declared}"]


def given_records(source: dict) -> list:
    return [[r["user_id"], r["record_id"], r["description"], r["length"]]
            for r in source["records"]]


# What lasR recorded of a dataset: the case and the file whose summary counts
# every point, and the case of `summarise` that gives the CRS.
EPT_CASES = {
    "lasr/ept-test-multi/ept.json": ("write_las_ept_whole/ept_whole.laz.json", "summarise_ept"),
    "synthetic/pdrf6/ept/ept.json": ("summarise_ept_synthetic/result.json",
                                     "summarise_ept_synthetic"),
}


def ept_entry(location: str) -> dict:
    """The fields of CL-4 that others give of an EPT dataset."""
    path = DATA / location
    info = json.loads(path.read_text("utf-8"))
    page = json.loads((path.parent / "ept-hierarchy" / "0-0-0-0.json").read_text("utf-8"))
    probe = min((tuple(map(int, k.split("-"))) for k, n in page.items() if n > 0))
    tile = pdal(path.parent / "ept-data" / ("-".join(map(str, probe)) + ".laz"))
    count, summary = (json.loads((GOLDEN.parent / p).read_text("utf-8")) for p in (
        EPT_CASES[location][0], EPT_CASES[location][1] + "/result.json"))
    points = count["points"]["count"] if "points" in count else count[0]["summary"]["npoints"]
    return {"kind": "ept", "point_format": tile["point_format"], "point_count": points,
            "bounds": info["boundsConforming"], "scale": tile["scale"],
            "offset": tile["offset"], "records": tile["records"], "index": "ept",
            "crs": {"horizontal_epsg": summary[0]["summary"]["crs"]["epsg"]}}


def ept_faults(source: dict, entry: dict) -> list:
    """Where a source of a golden file is not what others say of a dataset."""
    faults = ["it has a version"] if "version" in source else []
    for field, expected in entry.items():
        given = source.get(field)
        if field == "source":
            continue
        if field == "records":
            given = given_records(source)
        elif field == "crs":
            given = {k: given[k] for k in expected}
        # The bounds to the bit, the numbers of PDAL to its digits.
        same = given == expected if field == "bounds" else equal(given, expected)
        if not same:
            faults.append(f"its {field} is {given}, not {expected}")
    return faults


def catalog_faults(golden: dict) -> list:
    """What the catalog of a golden file does not say of its sources."""
    sources = golden["sources"]
    bounds = [s["bounds"] for s in sources]
    union = ([min(b[i] for b in bounds) for i in range(3)]
             + [max(b[i] for b in bounds) for i in range(3, 6)])
    expected = {"sources": len(sources), "bounds": union, "crs": sources[0]["crs"],
                "point_count": sum(s["point_count"] for s in sources)}
    return [f"the {k} of its catalog is {golden['catalog'].get(k)}, not {v}"
            for k, v in expected.items() if golden["catalog"].get(k) != v]


def main() -> int:
    parser = argparse.ArgumentParser(description=__doc__.splitlines()[0])
    parser.add_argument("--check", action="store_true",
                        help="change nothing, fail if pdal.json would change")
    args = parser.parse_args()

    names = sorted(p.relative_to(GOLDEN).as_posix() for p in GOLDEN.rglob("*.json")
                   if p != OUTPUT)
    has_large = (LARGE / "lasr").is_dir()
    if not has_large and not args.check:
        print("the data directory is needed to write pdal.json", file=sys.stderr)
        return 1
    if not has_large:
        names = [n for n in names if not n.startswith("large/")]
    if not names:
        print("no golden file in tests/golden/info", file=sys.stderr)
        return 1

    faults = []
    record = {}
    read = {}
    with tempfile.TemporaryDirectory() as tmp:
        for name in names:
            golden = json.loads((GOLDEN / name).read_text("utf-8"))
            faults += [f"{name}: {fault}" for fault in catalog_faults(golden)]
            large = name.startswith("large/")
            root = LARGE if large else DATA
            fields = ["kind", "version", "point_format", "point_count", "scale", "offset",
                      "bounds", "records", "crs", "index"]
            declared = False
            source_name = name.removeprefix("large/").removesuffix(".json")
            if source_name.endswith(".vpc"):
                faults += [f"{name}: {fault}"
                           for fault in declared_faults(golden, root / source_name)]
                declared = True
            record[name] = []
            for source in golden["sources"]:
                location = source["location"]
                key = (large, location)
                if location.endswith("/ept.json"):
                    entry = read[key] = {"source": location, **ept_entry(location)}
                    record[name].append(entry)
                    faults += [f"{name}: {fault}" for fault in ept_faults(source, entry)]
                    continue
                if key not in read:
                    path = root / location
                    copy = None if large else copy_of(location)
                    entry = {"source": location}
                    if copy is not None:
                        path = Path(tmp) / Path(location).name
                        path.write_bytes(copy[1])
                        entry["copy"] = copy[0]
                    entry.update(pdal(path))
                    read[key] = entry
                entry = read[key]
                record[name].append(entry)
                if "error" in entry:
                    faults.append(f"{name}: PDAL does not read {location}: {entry['error']}")
                    continue
                for field in fields:
                    if declared and field == "bounds":
                        continue
                    if field == "point_format" and "point format byte" in entry.get("copy", ""):
                        # Of the file, not of the copy.
                        expected = (root / location).read_bytes()[104] & 0x3F
                    elif field == "kind" and location.startswith("laz-crate/"):
                        expected = "laz"
                    elif field == "records" and location.startswith("laz-crate/"):
                        # The twin is not compressed: it has no LASzip record.
                        given = [r for r in given_records(source) if r[0] != "laszip encoded"]
                        if given != entry["records"]:
                            faults.append(f"{name}: the records of {location} are {given}, "
                                          f"not {entry['records']}")
                        continue
                    elif field == "index":
                        beside = ((root / location).with_suffix(".lax").is_file()
                                  or index_inside(root / location))
                        expected = ("copc" if entry["kind"] == "copc"
                                    else "lax" if beside else "none")
                    else:
                        expected = entry[field]
                    given = source[field]
                    if field == "records":
                        given = [r for r in given_records(source) if r[0] != "copc"]
                    elif field == "crs":
                        skipped = CRS_DIFFERS.get(location, ((), ""))[0]
                        unit = given["linear_unit"]
                        given = {**given, "linear_unit": unit and unit["name"]}
                        given = {k: given[k] for k in expected if k not in skipped}
                        expected = {k: v for k, v in expected.items() if k not in skipped}
                    if not equal(given, expected):
                        faults.append(f"{name}: the {field} of {location} is {given}, and "
                                      f"{expected} by PDAL or the file")
                    if field == "bounds" and given != header_bounds(root / location):
                        faults.append(f"{name}: the bounds of {location} are not to the bit "
                                      "those of its header")
    if faults:
        print("\n".join(faults), file=sys.stderr)
        print(f"{len(faults)} differences with PDAL", file=sys.stderr)
        return 1

    made = {"comment": "Written by tools/reference/info.py. Do not edit.",
            "reader": pdal_version(), "files": record}
    if args.check:
        current = json.loads(OUTPUT.read_text("utf-8")) if OUTPUT.exists() else {}
        if not has_large:
            current["files"] = {k: v for k, v in current.get("files", {}).items()
                                if not k.startswith("large/")}
        if current != made:
            old, new = current.get("files", {}), made["files"]
            changed = sorted(k for k in old.keys() | new.keys() if old.get(k) != new.get(k))
            print("tests/golden/info/pdal.json would change: "
                  + (", ".join(changed[:20]) or "its reader"), file=sys.stderr)
            return 1
        print(f"tests/golden/info agrees with PDAL: {len(read)} files, "
              f"{len(names)} golden files")
        return 0
    OUTPUT.write_text(json.dumps(made, indent=1) + "\n", "utf-8")
    print(f"tests/golden/info/pdal.json written: {len(read)} files, "
          f"{len(names)} golden files")
    return 0


if __name__ == "__main__":
    sys.exit(main())
