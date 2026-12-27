#!/usr/bin/env python3
"""Writes tests/golden/outline/gdal.txt: what GDAL finds of the outlines of
triangles in outlines.txt there, which lasrust made (spec FX-34).

Run inside the reference image, through run.sh:

    tools/reference/run.sh outline            # write the file
    tools/reference/run.sh outline --check    # fail if it would change

The outlines are made by a test of lasrust-algo
(crates/lasrust-algo/tests/outline_golden.rs, which says how to write them again);
this script never changes them. A line is the name of an outline, `valid` or
`invalid` (`OGR_G_IsValid`, which asks GEOS), its parts, its holes and its area.
"""

import argparse
import sys
from pathlib import Path

HERE = Path(__file__).resolve().parent
sys.path.insert(0, str(HERE))
import golden  # noqa: E402

from osgeo import ogr  # noqa: E402

FILES = golden.GOLDEN / "outline"
OUTPUT = FILES / "gdal.txt"


def found(line: str) -> str:
    name, wkt = line.split(" ", 1)
    geometry = ogr.CreateGeometryFromWkt(wkt)
    parts = [geometry.GetGeometryRef(i) for i in range(geometry.GetGeometryCount())]
    holes = sum(part.GetGeometryCount() - 1 for part in parts)
    valid = "valid" if geometry.IsValid() else "invalid"
    return f"{name} {valid} {len(parts)} {holes} {geometry.GetArea():.6f}\n"


def main() -> int:
    parser = argparse.ArgumentParser(description=__doc__.splitlines()[0])
    parser.add_argument("--check", action="store_true")
    check = parser.parse_args().check
    lines = (FILES / "outlines.txt").read_text().splitlines()
    text = "".join(map(found, lines))
    if not check:
        OUTPUT.write_text(text)
    elif OUTPUT.read_text() != text:
        print(f"{OUTPUT} would change", file=sys.stderr)
        return 1
    print(f"{len(lines)} outlines, {text.count(' valid ')} valid")
    return 0


if __name__ == "__main__":
    sys.exit(main())
