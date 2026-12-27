#!/usr/bin/env python3
"""Writes tests/golden/flatgeobuf/gdal.json: what GDAL reads from the FlatGeobuf
files there, which the writer of lasrust wrote (spec IO-70; plan P5b-1).

Run inside the reference image, through run.sh:

    tools/reference/run.sh flatgeobuf            # write the JSON file
    tools/reference/run.sh flatgeobuf --check    # fail if it would change

The files themselves are made by a test of lasrust-io
(crates/lasrust-io/tests/flatgeobuf/files.rs, which says how to write them again);
this script never changes them. `files` says of each what geojson.py says of a
GeoJSON file, and `indexed`, whether GDAL looks for a feature by its place and
for those of a window through the index.

`windows` holds, for some windows of `many.fgb`, the numbers of the features
that GDAL finds through the index, and of those it finds in a copy of the layer
in memory. `with_index` and `without_index` say of files that GDAL wrote whether
it can do either.
"""

import argparse
import json
import sys
from pathlib import Path

from osgeo import gdal, ogr

from geojson import read

FILES = Path(__file__).resolve().parents[2] / "tests" / "golden" / "flatgeobuf"
OUTPUT = FILES / "gdal.json"

WINDOWS = [
    [0, -50, 7000, 7000],
    [1000, 1000, 1500, 1500],
    [3000, 200, 3010, 6000],
    [6000, 6000, 6400, 6500],
    [100, 100, 100, 100],
    [8000, 8000, 9000, 9000],
]


def finds(layer) -> list:
    return [layer.TestCapability(name) == 1
            for name in (ogr.OLCRandomRead, ogr.OLCFastSpatialFilter)]


def windows() -> list:
    ds = ogr.Open(str(FILES / "many.fgb"))
    layer = ds.GetLayer(0)
    memory = ogr.GetDriverByName("Memory").CreateDataSource("")
    copy = memory.CopyLayer(layer, "copy")

    def found(of, window):
        of.SetSpatialFilterRect(*window)
        return sorted(feature.GetField("id_2") for feature in of)

    return [{"window": w, "indexed": found(layer, w), "searched": found(copy, w)}
            for w in WINDOWS]


def written(index: str) -> list:
    path = f"/vsimem/{index}.fgb"
    ds = ogr.GetDriverByName("FlatGeobuf").CreateDataSource(path)
    layer = ds.CreateLayer("a", None, ogr.wkbPoint, [f"SPATIAL_INDEX={index}"])
    feature = ogr.Feature(layer.GetLayerDefn())
    feature.SetGeometry(ogr.CreateGeometryFromWkt("POINT (1 2)"))
    layer.CreateFeature(feature)
    del feature, layer, ds
    ds = ogr.Open(path)
    return finds(ds.GetLayer(0))


def main() -> int:
    parser = argparse.ArgumentParser(description=__doc__.splitlines()[0])
    parser.add_argument("--check", action="store_true",
                        help="change nothing, fail if the file would change")
    args = parser.parse_args()
    gdal.UseExceptions()
    found = {}
    for path in sorted(FILES.glob("*.fgb")):
        ds = ogr.Open(str(path))
        found[path.name] = {**read(str(path)), "indexed": finds(ds.GetLayer(0)) == [True, True]}
    made = json.dumps({
        "comment": "Written by tools/reference/flatgeobuf.py. Do not edit.",
        "tools": {"gdal": gdal.VersionInfo("RELEASE_NAME")},
        "files": found,
        "windows": windows(),
        "with_index": written("YES"),
        "without_index": written("NO"),
    }, separators=(",", ":")).replace('{"id":', '\n{"id":') + "\n"
    if args.check:
        if not OUTPUT.exists() or OUTPUT.read_text("utf-8") != made:
            print("tests/golden/flatgeobuf/gdal.json would change", file=sys.stderr)
            return 1
        print(f"tests/golden/flatgeobuf up to date: {len(found)} files")
        return 0
    OUTPUT.write_text(made, "utf-8")
    print(f"tests/golden/flatgeobuf written: {len(found)} files")
    return 0


if __name__ == "__main__":
    sys.exit(main())
