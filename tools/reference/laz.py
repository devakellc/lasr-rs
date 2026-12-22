#!/usr/bin/env python3
"""Writes tests/golden/laz: LAZ files that LAStools' laszip and PDAL make from
the synthetic LAS fixtures, and what LAStools decompresses from every LAZ
file of the tests, for the tier 1 tests of the LAZ reader (spec IO-28 to
IO-30; plan P1-3).

Run inside the reference image, through run.sh:

    tools/reference/run.sh laz            # write tests/golden/laz
    tools/reference/run.sh laz --check    # fail if a file would change

made/<writer>/<name>.laz are LAZ files compressed here from a LAS file of
tests/data/synthetic, `<name>` its path with `/` replaced by `_`:

- laszip: `laszip -i <las> -o <laz>`, chunks of 50,000 points, so one chunk
  for each file (all are smaller): every point format in every LAS version,
  formats with wave packets included, extra bytes of every type, and the
  format 6 dataset;
- laszip-chunk30: `-chunk_size 30`: the files of 100 points in four chunks,
  the last of 10;
- laszip-chunk25: `-chunk_size 25`: four full chunks;
- laszip-variable: `-chunk_size 0`: chunks of variable size, here one,
  which laszip writes for formats 6 to 10 only ("adaptive chunking is
  deprecated" for the others);
- pdal: `pdal translate` with `writers.las` and `compression=true`, PDAL's
  own encoder (lazperf), in the version of the source (1.1 for 1.0, which
  PDAL does not write), for the formats PDAL writes (not 4, 5, 9 and 10,
  which it refuses);
- empty: files of no point, by laszip and by PDAL;
- pdal-two-chunks and laszip-two-chunks: 50,005 points made here, of
  formats 1 and 6, in a chunk of 50,000 and one of 5.

The files of made/ are kept when under 100 KB, as golden.py keeps the
outputs of lasR; the larger ones are made again by --check, which compares
their summaries.

For each LAZ file, made here or a fixture of tests/data (data/<path>.json),
and lasR's `bcts` tiles of the data directory when they are there
(large/lasr/bcts/<name>.json), the summary is golden.py's: the header, the
records, and the digests of the points LAStools' laszip decompresses
(`points`). The summary of a file made here also names its source and its
writer, holds the facts of its LASzip record (`laszip`: compressor, chunk
size, items as type, size and version; `chunks`: the number of chunks its
chunk table counts), and says whether the records laszip decompresses are
the records of the source byte for byte (`records_equal_source`); laszip's
always are, and the step fails otherwise.

manifest.json lists the summaries and records the versions of laszip and
PDAL.
"""

import argparse
import importlib.util
import json
import shutil
import struct
import subprocess
import sys
import tempfile
from pathlib import Path

HERE = Path(__file__).resolve().parent
sys.path.insert(0, str(HERE))
import golden  # noqa: E402  (the summaries of point clouds)

ROOT = HERE.parents[1]
DATA = ROOT / "tests" / "data"
SYNTHETIC = DATA / "synthetic"
OUTPUT = ROOT / "tests" / "golden" / "laz"
LARGE = Path("/data")

# The fixture generator, for its LAS writer.
_spec = importlib.util.spec_from_file_location(
    "generate", ROOT / "tools" / "fixtures" / "generate.py")
generate = importlib.util.module_from_spec(_spec)
_spec.loader.exec_module(generate)

WAVE_FORMATS = (4, 5, 9, 10)
CHUNK25 = ("formats/las1.2_pdrf1.las", "formats/las1.4_pdrf6.las",
           "formats/las1.4_pdrf8.las", "formats/las1.4_pdrf10.las")
VARIABLE = ("formats/las1.4_pdrf7.las", "formats/las1.4_pdrf10.las")
TWO_CHUNKS = 50_005


def run(cmd):
    result = subprocess.run(cmd, capture_output=True, text=True)
    # laszip exits with 1 after a warning, such as the one it gives for a
    # deprecated extra-bytes type, and still writes its output.
    warned = (cmd[0] == "laszip" and result.returncode == 1 and all(
        line.startswith("WARNING") for line in result.stderr.splitlines()
        if line.strip()))
    if result.returncode != 0 and not warned:
        raise SystemExit(f"{' '.join(map(str, cmd))} failed:\n{result.stderr}")
    return result


def laszip_facts(data: bytes) -> dict:
    """The fixed fields and items of the LASzip record, and the number of
    chunks the chunk table counts."""
    h = golden.las_header(data)
    pos = h["header_size"]
    for _ in range(h["number_of_vlrs"]):
        user = data[pos + 2:pos + 18].split(b"\0")[0]
        rid, length = struct.unpack_from("<HH", data, pos + 18)
        payload = data[pos + 54:pos + 54 + length]
        pos += 54 + length
        if user == b"laszip encoded" and rid == 22204:
            compressor, coder, _, _, _, _, chunk, _, _, n = struct.unpack_from(
                "<HHBBHIIqqH", payload, 0)
            items = [list(struct.unpack_from("<HHH", payload, 34 + 6 * i))
                     for i in range(n)]
            facts = {"compressor": compressor, "coder": coder,
                     "chunk_size": chunk, "items": items}
            if compressor != 1:
                start = h["offset_to_point_data"]
                table = struct.unpack_from("<q", data, start)[0]
                facts["chunks"] = struct.unpack_from("<I", data, table + 4)[0]
            return facts
    raise SystemExit("no LASzip record")


def summary(path: Path, scratch: Path) -> dict:
    """golden.py's summary of a point cloud (`golden.cloud`): the header, the
    records, and the digests of the points as LAStools' laszip decompresses
    them."""
    data = path.read_bytes()
    h = golden.las_header(data)
    las = decompressed(path, scratch)
    # laszip writes the decompressed points of the formats with wave packets
    # in a file whose point format byte is 127, and a LASzip record that
    # names no compressor: the records are those of the format of the LAZ
    # file.
    points = golden.las_header(las)
    points["point_format"] = h["point_format"]
    return {
        "source": path.name,
        "size": len(data),
        "sha256": golden.sha256_bytes(data),
        "header": h,
        "records": golden.las_records(data, h),
        "points": golden.point_digest(las, points),
    }


def records(las: bytes) -> bytes:
    """The point records of an uncompressed LAS file."""
    h = golden.las_header(las)
    count = h.get("point_count") or h["legacy_point_count"]
    start = h["offset_to_point_data"]
    return las[start:start + count * h["point_record_length"]]


def decompressed(path: Path, scratch: Path) -> bytes:
    las = scratch / "decompressed.las"
    run(["laszip", "-i", str(path), "-o", str(las)])
    data = las.read_bytes()
    las.unlink()
    return data


def empty_las(source: bytes) -> bytes:
    """A copy of a LAS file without its points: counts of 0, no record."""
    h = golden.las_header(source)
    out = bytearray(source[:h["offset_to_point_data"]])
    struct.pack_into("<I", out, 107, 0)
    struct.pack_into("<5I", out, 111, 0, 0, 0, 0, 0)
    if h["version"] == "1.4":
        struct.pack_into("<Q", out, 247, 0)
        struct.pack_into("<15Q", out, 255, *([0] * 15))
    return bytes(out)


def two_chunks(version, fmt) -> bytes:
    """50,005 points in a pattern that compresses well, so that the file is
    small: each field a slow function of the index, X distinct for every
    point, so that a point in the wrong place changes the digests."""
    points = []
    for i in range(TWO_CHUNKS):
        points.append(generate.point(
            x=i, y=i // 7, z=i // 100, intensity=(i // 1000) % 16,
            classification=1 + (i // 10_000), user_data=(i // 5000) % 3,
            gps_time=1000.0 + i // 64,
            scanner_channel=(i // 20_000) if fmt >= 6 else 0))
    data, _ = generate.build_las(version, fmt, points, (0.01, 0.01, 0.01),
                                 (1000.0, 2000.0, 0.0))
    return data


def pdal_write(source: Path, dest: Path, minor: int, extra: bool, *opts):
    run(["pdal", "translate", str(source), str(dest), *opts,
         "--writers.las.compression=true", "--writers.las.forward=all",
         f"--writers.las.minor_version={minor}"]
        + (["--writers.las.extra_dims=all"] if extra else []))


def make(made: Path, scratch: Path) -> list:
    """The LAZ files of made/, with the facts of their making."""
    manifest = json.loads((SYNTHETIC / "MANIFEST.json").read_text("utf-8"))
    sources = sorted(n for n, f in manifest["files"].items()
                     if f.get("made_by") == "generator" and n.endswith(".las")
                     and (n.startswith("formats/") or n.startswith("extrabytes/")))
    sources.append("pdrf6/dataset.las")
    jobs = []  # (writer, name, source path or bytes, command)
    for name in sources:
        src = SYNTHETIC / name
        flat = name.replace("/", "_").removesuffix(".las") + ".laz"
        data = src.read_bytes()
        fmt = data[104] & 0x3F
        # PDAL writes LAS 1.1 to 1.4.
        minor = max(data[25], 1)
        jobs.append(("laszip", flat, name, ["laszip", "-i", src]))
        if not name.startswith("pdrf6/"):
            jobs.append(("laszip-chunk30", flat, name,
                         ["laszip", "-i", src, "-chunk_size", "30"]))
        if name in CHUNK25:
            jobs.append(("laszip-chunk25", flat, name,
                         ["laszip", "-i", src, "-chunk_size", "25"]))
        if name in VARIABLE:
            jobs.append(("laszip-variable", flat, name,
                         ["laszip", "-i", src, "-chunk_size", "0"]))
        if fmt not in WAVE_FORMATS:
            jobs.append(("pdal", flat, name,
                         ("pdal", minor, name.startswith("extrabytes/"))))
    # Files of no point, and of two chunks, made here.
    for name in ("formats/las1.2_pdrf1.las", "formats/las1.4_pdrf6.las"):
        flat = name.replace("/", "_").removesuffix(".las") + ".laz"
        las = scratch / ("empty_" + flat.replace(".laz", ".las"))
        las.write_bytes(empty_las((SYNTHETIC / name).read_bytes()))
        minor = las.read_bytes()[25]
        jobs.append(("empty", "laszip_" + flat, las, ["laszip", "-i", las]))
        jobs.append(("empty", "pdal_" + flat, las, ("pdal", minor, False)))
    for version, fmt in (((1, 2), 1), ((1, 4), 6)):
        flat = f"las{version[0]}.{version[1]}_pdrf{fmt}.laz"
        las = scratch / ("two_" + flat.replace(".laz", ".las"))
        las.write_bytes(two_chunks(version, fmt))
        jobs.append(("laszip-two-chunks", flat, las, ["laszip", "-i", las]))
        jobs.append(("pdal-two-chunks", flat, las, ("pdal", version[1], False)))

    entries = []
    for writer, flat, source, command in jobs:
        target = made / writer / flat
        target.parent.mkdir(parents=True, exist_ok=True)
        src = source if isinstance(source, Path) else SYNTHETIC / source
        if command[0] == "pdal":
            _, minor, extra = command
            pdal_write(src, target, minor, extra)
            written = (f"pdal translate, writers.las compression=true "
                       f"forward=all minor_version={minor}"
                       + (" extra_dims=all" if extra else ""))
        else:
            run([*map(str, command), "-o", str(target)])
            written = " ".join(str(c) if not isinstance(c, Path) else "<las>"
                               for c in command) + " -o <laz>"
        try:
            s = summary(target, scratch)
        except Exception as e:
            raise SystemExit(f"{writer}/{flat}: {e!r}")
        same = records(decompressed(target, scratch)) == records(src.read_bytes())
        if writer.startswith("laszip") and not same:
            raise SystemExit(f"{writer}/{flat}: laszip does not give back the "
                             "records of its source")
        s["writer"] = written
        s["source"] = (f"synthetic/{source}" if isinstance(source, str)
                       else f"made here: {source.name}")
        s["laszip"] = laszip_facts(target.read_bytes())
        s["records_equal_source"] = same
        entries.append((f"made/{writer}/{flat}", s, target))
    return entries


def fixtures(scratch: Path) -> list:
    """The summaries of the LAZ fixtures of tests/data, and of lasR's bcts
    tiles when the data directory holds them."""
    entries = []
    for path in sorted(DATA.rglob("*.laz")):
        relative = path.relative_to(DATA).as_posix()
        s = summary(path, scratch)
        s["source"] = relative
        s["laszip"] = laszip_facts(path.read_bytes())
        entries.append((f"data/{relative}", s, None))
    bcts = LARGE / "lasr" / "bcts"
    for path in sorted(bcts.glob("*.laz")) if bcts.is_dir() else []:
        s = summary(path, scratch)
        s["source"] = f"lasr/bcts/{path.name}"
        s["laszip"] = laszip_facts(path.read_bytes())
        entries.append((f"large/lasr/bcts/{path.name}", s, None))
    return entries


def versions() -> dict:
    laszip = run(["laszip", "-version"]).stderr.strip().splitlines()
    pdal = run(["pdal", "--version"]).stdout
    return {
        "laszip": laszip[0] if laszip else "",
        "pdal": " ".join(line.strip() for line in pdal.splitlines()
                         if line.strip() and not line.startswith("-")),
    }


def write_json(path: Path, value) -> None:
    path.parent.mkdir(parents=True, exist_ok=True)
    path.write_text(json.dumps(value, indent=2) + "\n", "utf-8")


def main() -> int:
    parser = argparse.ArgumentParser(description=__doc__.splitlines()[0])
    parser.add_argument("--check", action="store_true",
                        help="change nothing, fail if a file would change")
    args = parser.parse_args()
    with tempfile.TemporaryDirectory() as tmp:
        tmp = Path(tmp)
        staging = tmp / "laz"
        scratch = tmp / "scratch"
        scratch.mkdir()
        made_dir = tmp / "made"
        entries = make(made_dir, scratch) + fixtures(scratch)
        names = []
        for name, s, laz in entries:
            write_json(staging / f"{name}.json", s)
            names.append(f"{name}.json")
            if laz is not None and laz.stat().st_size < golden.COPY_LIMIT:
                shutil.copyfile(laz, staging / name)
        write_json(staging / "manifest.json", {
            "comment": "Written by tools/reference/laz.py. Do not edit.",
            "tools": versions(),
            "files": names,
        })
        made = {p.relative_to(staging): p.read_bytes()
                for p in staging.rglob("*") if p.is_file()}
        if args.check:
            current = ({p.relative_to(OUTPUT): p.read_bytes()
                        for p in OUTPUT.rglob("*") if p.is_file()}
                       if OUTPUT.exists() else {})
            # The bcts tiles are summarised only where the data directory
            # holds them.
            if not (LARGE / "lasr" / "bcts").is_dir():
                current = {p: b for p, b in current.items()
                           if not str(p).startswith("large/")}
                made = {p: b for p, b in made.items() if p.name != "manifest.json"}
                current = {p: b for p, b in current.items() if p.name != "manifest.json"}
            diff = sorted(str(p) for p in made.keys() ^ current.keys())
            diff += sorted(str(p) for p in made.keys() & current.keys()
                           if made[p] != current[p])
            if diff:
                print(f"{len(diff)} files of tests/golden/laz would change: "
                      + ", ".join(diff[:20]), file=sys.stderr)
                return 1
            print(f"tests/golden/laz up to date: {len(entries)} summaries")
            return 0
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
        print(f"tests/golden/laz written: {len(entries)} summaries")
    return 0


if __name__ == "__main__":
    sys.exit(main())
