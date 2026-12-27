#!/usr/bin/env python3
"""Writes tests/golden/geojson/gdal.json: what GDAL reads from the GeoJSON files
there, which the writer of lasrust wrote (spec IO-62; plan P4a-1).

Run inside the reference image, through run.sh:

    tools/reference/run.sh geojson            # write the JSON file
    tools/reference/run.sh geojson --check    # fail if it would change

The files themselves are made by a test of lasrust-io
(crates/lasrust-io/tests/geojson/files.rs, which says how to write them again);
this script never changes them. For each file:

- `messages`: every warning and error of GDAL while it opens and reads the file;
- `name`, `geometry`: of the layer, the geometry with ` Z` when it has one;
- `crs`: the name, the EPSG codes of the whole and of its projected and vertical
  parts, and `axes`, which axis of the CRS each number of a position is;
- `fields`: the name and the type of each attribute;
- `features`: the number, the values, the geometry with its numbers as Python
  writes them, which gives the same f64 back, and whether GEOS finds it valid.

`crs` says what GDAL takes for the CRS of a point with each member `crs`, and
with none. `limits` holds the most positions or triangles of one feature with
which GDAL opens a file (OGR_GEOJSON_MAX_OBJ_SIZE is 200 MB).
"""

import argparse
import json
import re
import sys
import tempfile
from pathlib import Path

from osgeo import gdal, ogr

FILES = Path(__file__).resolve().parents[2] / "tests" / "golden" / "geojson"
OUTPUT = FILES / "gdal.json"

URN = "urn:ogc:def:crs"
NAMES = {
    "none": None,
    "null": "null",
    "projected": f"{URN}:EPSG::32617",
    "compound": f"{URN},crs:EPSG::32617,crs:EPSG::5703",
    "crs84": f"{URN}:OGC:1.3:CRS84",
    "geographic": f"{URN}:EPSG::4269",
    "geographic_compound": f"{URN},crs:EPSG::4326,crs:EPSG::5773",
    "vertical": f"{URN}:EPSG::5703",
    "unknown": f"{URN}:EPSG::999999",
    "unknown_vertical": f"{URN},crs:EPSG::32617,crs:EPSG::99999",
}


def crs_of(srs):
    if srs is None:
        return None
    code = {key: srs.GetAuthorityCode(node) for key, node in
            (("epsg", None), ("projected_epsg", "PROJCS"), ("vertical_epsg", "VERT_CS"))}
    return {"name": srs.GetName(),
            **{k: v and int(v) for k, v in code.items()},
            "axes": srs.GetDataAxisToSRSAxisMapping()}


def coordinates(geometry):
    """The numbers of a geometry, nested as in GeoJSON."""
    if geometry.GetGeometryCount():
        return [coordinates(geometry.GetGeometryRef(i))
                for i in range(geometry.GetGeometryCount())]
    has_z = geometry.Is3D()
    points = [list(geometry.GetPoint(i)[:3 if has_z else 2])
              for i in range(geometry.GetPointCount())]
    return points[0] if geometry.GetGeometryName() == "POINT" else points


def read(path: str) -> dict:
    messages = []
    gdal.PushErrorHandler(lambda _, number, text: messages.append(f"{number}: {text}"))
    try:
        ds = ogr.Open(path)
        layer = ds.GetLayer(0)
        definition = layer.GetLayerDefn()
        fields = [definition.GetFieldDefn(i) for i in range(definition.GetFieldCount())]
        features = []
        for feature in layer:
            geometry = feature.GetGeometryRef()
            features.append({
                "id": feature.GetFID(),
                "values": [feature.GetField(i) for i in range(len(fields))],
                "type": geometry.GetGeometryName(),
                "coordinates": coordinates(geometry),
                "valid": geometry.IsValid(),
            })
        return {
            "messages": messages,
            "name": layer.GetName(),
            "geometry": ogr.GeometryTypeToName(layer.GetGeomType()),
            "crs": crs_of(layer.GetSpatialRef()),
            "fields": [[f.GetName(), f.GetTypeName()] for f in fields],
            "features": features,
        }
    finally:
        gdal.PopErrorHandler()


def named(name) -> dict:
    """What GDAL takes for the CRS of a file with this member."""
    member = "" if name is None else '"crs":null,' if name == "null" else (
        '"crs":{"type":"name","properties":{"name":"%s"}},' % name)
    text = ('{"type":"FeatureCollection",%s"features":[{"type":"Feature","properties":{},'
            '"geometry":{"type":"Point","coordinates":[1.0,2.0,3.0]}}]}' % member)
    gdal.FileFromMemBuffer("/vsimem/a.geojson", text.encode())
    found = read("/vsimem/a.geojson")
    return {"messages": found["messages"], "crs": found["crs"]}


def limit(tmp: Path, unit: str, start: str, end: str, kind: str) -> int:
    """How many units GDAL reads of a feature that is too large."""
    path = tmp / "large.geojson"
    head = '{"type":"Feature","properties":{},"geometry":{"type":"%s","coordinates":%s' % (
        kind, start)
    with path.open("w") as f:
        f.write('{"type":"FeatureCollection","features":[\n' + head)
        f.write(",".join([unit] * (250_000 if kind == "MultiPolygon" else 1_250_000)))
        f.write(end + "}}\n]}\n")
    gdal.PushErrorHandler("CPLQuietErrorHandler")
    try:
        ogr.Open(str(path))
    except RuntimeError as error:
        found = re.search(r"line 2, character (\d+): GeoJSON object too complex", str(error))
        return (int(found[1]) - len(head)) // (len(unit) + 1)
    finally:
        gdal.PopErrorHandler()
    raise SystemExit(f"GDAL reads a feature of {kind} that it should not")


def main() -> int:
    parser = argparse.ArgumentParser(description=__doc__.splitlines()[0])
    parser.add_argument("--check", action="store_true",
                        help="change nothing, fail if the file would change")
    args = parser.parse_args()
    gdal.UseExceptions()
    found = {p.name: read(str(p)) for p in sorted(FILES.glob("*.geojson"))}
    at, flat = "[481260.12,3812921.34,21.5]", "[481260.12,3812921.34]"
    with tempfile.TemporaryDirectory() as tmp:
        tmp = Path(tmp)
        limits = {
            "positions": limit(tmp, flat, "[", "]", "LineString"),
            "positions_with_z": limit(tmp, at, "[", "]", "LineString"),
            "triangles_with_z": limit(tmp, "[[" + ",".join([at] * 4) + "]]", "[", "]",
                                      "MultiPolygon"),
        }
    made = json.dumps({
        "comment": "Written by tools/reference/geojson.py. Do not edit.",
        "tools": {"gdal": gdal.VersionInfo("RELEASE_NAME")},
        "files": found,
        "crs": {key: named(name) for key, name in NAMES.items()},
        "limits": limits,
    }, indent=1) + "\n"
    if args.check:
        if not OUTPUT.exists() or OUTPUT.read_text("utf-8") != made:
            print("tests/golden/geojson/gdal.json would change", file=sys.stderr)
            return 1
        print(f"tests/golden/geojson up to date: {len(found)} files")
        return 0
    OUTPUT.write_text(made, "utf-8")
    print(f"tests/golden/geojson written: {len(found)} files")
    return 0


if __name__ == "__main__":
    sys.exit(main())
