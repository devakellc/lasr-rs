#!/usr/bin/env python3
"""Writes the JSON files of tests/golden/written: what lasR, PDAL and
LAStools read from the LAS and LAZ files there, which the writer of lasrust
wrote (spec IO-23, IO-25 to IO-27, IO-31; plan P1-4).

Run inside the reference image, through run.sh:

    tools/reference/run.sh written            # write the JSON files
    tools/reference/run.sh written --check    # fail if one would change

The .las and .laz files themselves are made by a test of lasrust-io
(crates/lasrust-io/tests/las/writer_files.rs, which says how to write them
again); this script never changes them, and never runs the writer: with
--check it shows that the programs still read the committed files alike, and
that test alone shows that the writer still writes these files. For each it writes `<name>.json`:

- `sha256`: of the file that was read;
- `laszip`: `header` and `records` as golden.py reads them, and `points`, its
  digests of the point records, as LAStools' laszip decompresses them from a
  LAZ file;
- `lasinfo`: `complaints`, the lines in which LAStools' lasinfo, which reads
  every point, warns or finds that the header does not say what the points
  are;
- `pdal`: the count, the bounds and the attributes of the points and the
  fields of the header as inputs.py reads them, which tells PDAL the types of
  the extra bytes of a file below LAS 1.4; `extra_dimensions`, the extra
  bytes PDAL shows without being told; of a COPC file no digest of the
  points in their order, which changes from run to run; and `epsg` and `vertical_epsg`, the
  codes of the CRS it gives;
- `lasr`: `points`, the digests of the points of a file that lasR wrote
  from its reading of this one (`reader`, `write_las`), and the `epsg` of its
  `summarise`; `error` for a file without points, which lasR does not read.

manifest.json lists the files and records the versions of the tools.
"""

import argparse
import json
import re
import subprocess
import sys
import tempfile
from pathlib import Path

HERE = Path(__file__).resolve().parent
sys.path.insert(0, str(HERE))
import golden  # noqa: E402  (the summaries of point clouds)
import inputs  # noqa: E402  (PDAL's reading of a file)
import laz  # noqa: E402  (laszip)

from osgeo import osr  # noqa: E402

OUTPUT = golden.GOLDEN / "written"
# inputs.py reads the files of its directory.
inputs.DATA = OUTPUT


def by_laszip(path: Path, tmp: Path) -> dict:
    data = path.read_bytes()
    h = golden.las_header(data)
    las = laz.decompressed(path, tmp) if h["compressed"] else data
    return {
        "header": h,
        "records": golden.las_records(data, h),
        "points": golden.point_digest(las, golden.las_header(las)),
    }


def by_lasinfo(path: Path) -> dict:
    result = subprocess.run(["lasinfo", "-i", str(path), "-stdout"],
                            capture_output=True, text=True)
    lines = (result.stdout + result.stderr).splitlines()
    words = ("WARNING", "ERROR", "error")
    complaints = [line.strip() for line in lines if any(w in line for w in words)]
    if result.returncode != 0 and not complaints:
        complaints = [f"exit status {result.returncode}"]
    return {"complaints": complaints}


def by_pdal(path: Path, tmp: Path) -> dict:
    entry = inputs.entry(path.name, tmp)
    entry.pop("source")
    run = laz.run(["pdal", "info", "--metadata", str(path)])
    wkt = json.loads(run.stdout)["metadata"]["comp_spatialreference"]
    codes = {}
    if wkt:
        srs = osr.SpatialReference()
        srs.ImportFromWkt(wkt)
        codes = golden.horizontal_vertical(srs)
    # Every dimension PDAL shows by itself beside those of LAS: inputs.py
    # tells it the types of the extra bytes of files below LAS 1.4.
    run = laz.run(["pdal", "info", "--schema", str(path)])
    names = {d["name"] for d in json.loads(run.stdout)["schema"]["dimensions"]}
    entry["extra_dimensions"] = sorted(names - inputs.NAMES.keys())
    entry["epsg"] = codes.get("horizontal_epsg")
    entry["vertical_epsg"] = codes.get("vertical_epsg")
    if path.name.endswith(".copc.laz"):
        # Its reader decodes the nodes on several threads and gives them as
        # they are done: the digests of the values in order change from one
        # run to the next.
        for attribute in entry["attributes"].values():
            del attribute["sha256"]
    return entry


def by_lasr(path: Path, tmp: Path) -> dict:
    """lasR on a link to the file, in a directory of its own."""
    work = Path(tempfile.mkdtemp(dir=tmp))
    source = work / path.name
    source.symlink_to(path)
    out = work / "out.las"
    pipeline = work / "pipeline.json"
    pipeline.write_text(json.dumps({
        "processing": {"files": [str(source)], "buffer": 0},
        "pipeline": [{"algoname": "reader"}, {"algoname": "summarise"},
                     {"algoname": "write_las", "output": str(out)}],
    }), "utf-8")
    result = work / "result.json"
    run = subprocess.run(["lasr-run", str(pipeline), "-o", str(result)],
                         capture_output=True, text=True)
    if run.returncode != 0:
        # Without the colours lasR gives it.
        message = run.stderr.strip().splitlines()[-1]
        return {"error": re.sub(r"\x1b\[[0-9;]*m", "", message)}
    summary = json.loads(result.read_text("utf-8"))[0]["summary"]
    data = out.read_bytes()
    return {"points": golden.point_digest(data, golden.las_header(data)),
            "epsg": summary["crs"]["epsg"]}


def main() -> int:
    parser = argparse.ArgumentParser(description=__doc__.splitlines()[0])
    parser.add_argument("--check", action="store_true",
                        help="change nothing, fail if a file would change")
    args = parser.parse_args()
    files = sorted(p for p in OUTPUT.iterdir() if p.suffix in (".las", ".laz"))
    made = {}
    with tempfile.TemporaryDirectory() as tmp:
        tmp = Path(tmp)
        for path in files:
            made[f"{path.name}.json"] = {
                "sha256": golden.sha256_file(path),
                "laszip": by_laszip(path, tmp),
                "lasinfo": by_lasinfo(path),
                "pdal": by_pdal(path, tmp),
                "lasr": by_lasr(path, tmp),
            }
    commit = json.loads(Path("/opt/lasr/versions.json").read_text("utf-8"))
    made["manifest.json"] = {
        "comment": "Written by tools/reference/written.py. Do not edit.",
        "tools": {**laz.versions(), "lasr": commit["lasr_commit"]},
        "files": [p.name for p in files],
    }
    made = {n: json.dumps(v, indent=2) + "\n" for n, v in made.items()}
    current = {p.name: p.read_text("utf-8") for p in OUTPUT.glob("*.json")}
    if args.check:
        diff = sorted(n for n in made.keys() | current.keys()
                      if made.get(n) != current.get(n))
        if diff:
            print(f"{len(diff)} files of tests/golden/written would change: "
                  + ", ".join(diff[:20]), file=sys.stderr)
            return 1
        print(f"tests/golden/written up to date: {len(files)} files")
        return 0
    for name in current.keys() - made.keys():
        (OUTPUT / name).unlink()
    for name, text in made.items():
        (OUTPUT / name).write_text(text, "utf-8")
    print(f"tests/golden/written written: {len(files)} files")
    return 0


if __name__ == "__main__":
    sys.exit(main())
