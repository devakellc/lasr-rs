#!/usr/bin/env python3
"""Writes tests/golden/geopackage/gdal.json: what GDAL and SQLite read from the
GeoPackage files there, which the writer of lasrust wrote (spec IO-72; plan P9-2).

Run inside the reference image, through run.sh:

    tools/reference/run.sh geopackage            # write the JSON file
    tools/reference/run.sh geopackage --check    # fail if it would change

The files themselves are made by a test of lasrust-io
(crates/lasrust-io/tests/geopackage/files.rs, which says how to write them again);
this script never changes them. `files` says of each what geojson.py says of a
GeoJSON file, and `faults`, what SQLite finds wrong with the pages of the file
and with the keys that refer to another table.
"""

import argparse
import json
import sqlite3
import sys
from pathlib import Path

from osgeo import gdal

from geojson import read

FILES = Path(__file__).resolve().parents[2] / "tests" / "golden" / "geopackage"
OUTPUT = FILES / "gdal.json"


def faults(path: Path) -> list:
    database = sqlite3.connect(f"file:{path}?mode=ro&immutable=1", uri=True)
    try:
        found = [row[0] for row in database.execute("PRAGMA integrity_check")]
        found += [str(row) for row in database.execute("PRAGMA foreign_key_check")]
    finally:
        database.close()
    return [fault for fault in found if fault != "ok"]


def main() -> int:
    parser = argparse.ArgumentParser(description=__doc__.splitlines()[0])
    parser.add_argument("--check", action="store_true",
                        help="change nothing, fail if the file would change")
    args = parser.parse_args()
    gdal.UseExceptions()
    found = {path.name: {**read(str(path)), "faults": faults(path)}
             for path in sorted(FILES.glob("*.gpkg"))}
    made = json.dumps({
        "comment": "Written by tools/reference/geopackage.py. Do not edit.",
        "tools": {"gdal": gdal.VersionInfo("RELEASE_NAME")},
        "files": found,
    }, separators=(",", ":")).replace('{"id":', '\n{"id":') + "\n"
    if args.check:
        if not OUTPUT.exists() or OUTPUT.read_text("utf-8") != made:
            print("tests/golden/geopackage/gdal.json would change", file=sys.stderr)
            return 1
        print(f"tests/golden/geopackage up to date: {len(found)} files")
        return 0
    OUTPUT.write_text(made, "utf-8")
    print(f"tests/golden/geopackage written: {len(found)} files")
    return 0


if __name__ == "__main__":
    sys.exit(main())
