#!/usr/bin/env python3
"""Compares the golden files of `lasr info --json` (tests/golden/info) with
`pdal info`, and records what PDAL gives in tests/golden/info/pdal.json (spec
CL-4; plan P1-11).

Run inside the reference image, through run.sh:

    tools/reference/run.sh info            # compare, write pdal.json
    tools/reference/run.sh info --check    # compare, fail if it would change

The golden files are this project's own: `cargo test -p lasr-cli --test info`
writes and checks them, and its head says how. This script changes none. For
every source of every golden file, `pdal info --metadata` reads the file, and
its count, bounds, scales and offsets must be those of the golden file; the
catalog of each must hold the number of its sources, the sum of their counts
and the union of their bounds. PDAL prints 10 significant digits, 1 mm for a
Y of 5,000,000 m: two numbers are equal when they are within half a unit of the
10th.

The count and the bounds of a source of a .vpc file are those the file declares
(IO-47): they are compared with its `pc:count` and `proj:bbox`, exactly, and
only the count, the scales and the offsets with PDAL.

PDAL refuses some files that the specification reads, and reads others
otherwise. It then reads a copy made the way the specification reads the file,
those of inputs.py, and pdal.json says so in `copy`.

Any other difference is an error in both modes. The sources of the golden files
under large/ are in the data directory; without it, --check leaves them out.
"""

import argparse
import json
import math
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


def pdal(path: Path) -> dict:
    """The fields of CL-4 that PDAL gives, in the names of CL-4."""
    run = subprocess.run(["pdal", "info", "--metadata", str(path)],
                         capture_output=True, text=True)
    if run.returncode != 0:
        lines = [line for line in run.stderr.splitlines() if line.strip()]
        return {"error": lines[-1] if lines else f"exit status {run.returncode}"}
    m = json.loads(run.stdout)["metadata"]
    return {
        "point_count": m["count"],
        "bounds": [m[k] for k in ("minx", "miny", "minz", "maxx", "maxy", "maxz")],
        "scale": [m[f"scale_{a}"] for a in "xyz"],
        "offset": [m[f"offset_{a}"] for a in "xyz"],
    }


def equal(a, b) -> bool:
    if isinstance(a, list):
        return len(a) == len(b) and all(map(equal, a, b))
    if isinstance(a, int) and isinstance(b, int):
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
            fields = ["point_count", "scale", "offset", "bounds"]
            source_name = name.removeprefix("large/").removesuffix(".json")
            if source_name.endswith(".vpc"):
                faults += [f"{name}: {fault}"
                           for fault in declared_faults(golden, root / source_name)]
                fields.remove("bounds")
            record[name] = []
            for source in golden["sources"]:
                location = source["location"]
                key = (large, location)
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
                    if not equal(source[field], entry[field]):
                        faults.append(f"{name}: the {field} of {location} is "
                                      f"{source[field]}, and {entry[field]} for PDAL")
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
