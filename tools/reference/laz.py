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
  formats 1 and 6, in a chunk of 50,000 and one of 5;
- laszip-items: the item versions and the compressor that laszip and PDAL
  do not write, by LASzip's own encoder, which laz_items.cpp calls with the
  LASzip that lasR vendors (/opt/lasr/src), compiled here:
  `<name>.c<compressor>-v<version of each item>.laz`. Versions 1 and 2 with
  the compressor 1 (no chunks) and version 1 in chunks, for formats 0 to 5;
  version 4, and versions 3 and 4 in one file, for formats 6 to 10; the
  synthetic fixtures, and 600 points made here (`flight`) whose GPS times
  repeat, step and jump, whose scanner channels alternate, with extra bytes;
- laszip-items-refused: by the same writer, extra bytes in items of version
  1, which lasR reads and lasr-rs refuses (spec V74).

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

tests/data/laz-crate holds files that the encoder of the Rust crate `laz`
wrote from the synthetic fixtures (`<name>` as above), whose wave packets it
labels version 2: the code of LASzip's version 1, which laszip refuses under
that label (spec V76). laszip decompresses a copy with the label 1, and the
step fails when it does not give back the records of the fixture.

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
LASZIP = Path("/opt/lasr/src/src/vendor/LASzip")
# Of laszip-items: the source, the compressor and the version of each item.
ITEMS = (
    ("formats/las1.2_pdrf3.las", 1, (1, 1, 1)),
    ("formats/las1.2_pdrf3.las", 1, (2, 2, 2)),
    ("formats/las1.2_pdrf3.las", 2, (1, 1, 1)),
    ("formats/las1.3_pdrf5.las", 1, (2, 2, 2, 1)),
    ("formats/las1.3_pdrf5.las", 2, (1, 1, 1, 1)),
    ("flight3", 2, (1, 1, 1)),
    ("flight3-extra", 1, (2, 2, 2, 2)),
    ("flight3-extra", 2, (2, 2, 2, 2)),
    ("formats/las1.4_pdrf6.las", 3, (4,)),
    ("formats/las1.4_pdrf7.las", 3, (4, 4)),
    ("formats/las1.4_pdrf8.las", 3, (4, 4)),
    ("formats/las1.4_pdrf9.las", 3, (4, 4)),
    ("formats/las1.4_pdrf10.las", 3, (4, 4, 4)),
    ("extrabytes/all_types.las", 3, (4, 4)),
    ("flight10-extra", 3, (3, 3, 3, 3)),
    ("flight10-extra", 3, (4, 4, 4, 4)),
    ("flight10-extra", 3, (3, 4, 3, 4)),
    ("flight10-extra", 3, (4, 3, 4, 3)),
)
ITEMS_REFUSED = (
    ("flight3-extra", 1, (1, 1, 1, 1)),
    ("flight3-extra", 2, (1, 1, 1, 1)),
)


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


def relabelled(path: Path, scratch: Path) -> Path:
    """A copy of a LAZ file whose WAVEPACKET13 items of version 2, as the
    crate `laz` labels them, are of version 1."""
    data = bytearray(path.read_bytes())
    record = data.index(b"laszip encoded") - 2 + 54
    for i in range(struct.unpack_from("<H", data, record + 32)[0]):
        at = record + 34 + 6 * i
        if struct.unpack_from("<HHH", data, at) == (9, 29, 2):
            struct.pack_into("<H", data, at + 4, 1)
    out = scratch / f"relabelled_{path.name}"
    out.write_bytes(data)
    return out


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


def flight(fmt, extra: bool) -> bytes:
    """600 points along a line, whose fields take the paths of LASzip's
    models that the random values of the fixtures do not: GPS times that
    repeat, step by a constant, by multiples of it and back, and jump;
    returns of one pulse; colours that change by one byte; scanner channels
    that alternate, one of them met late; five extra bytes, each changing at
    its own rate."""
    steps = (1, 1, 1, 0, 0, 1, 2, 1, 1, 5, 1, 30, 1, 1, 120, 1, 0, 700, 1, -3)
    points, gps = [], 3.0e8
    for i in range(600):
        gps += steps[i % len(steps)] * 2.0 ** -16
        if i % 97 == 96:
            gps += 5000.0
        pulse = i % 4
        channel = (i // 3) % 3 if i < 400 or i % 5 else 3
        points.append(generate.point(
            x=i * 40 - pulse * 3, y=(i * i) % 211 - 100, z=5000 - 900 * pulse,
            intensity=100 + (i * 7) % 50 + 1000 * pulse,
            return_number=pulse + 1, number_of_returns=4,
            scan_direction=(i // 50) % 2, edge=int(i % 50 == 0),
            classification=(2, 5, 5, 6)[pulse], withheld=int(i % 31 == 0),
            scan_angle=(i // 10) % 30 - 15, user_data=i // 64,
            point_source_id=100 + i // 200, gps_time=gps,
            scanner_channel=channel if fmt >= 6 else 0,
            red=0x1200 + i % 7, green=0x3400 + (i // 9) * 256, blue=i * 11,
            nir=2000 + i % 300,
            wave=(1, 1000 + i * 128, 128, 5.0 + i % 3, 0.5, 0.25, -0.5),
            extra=bytes((i & 255, i // 100, 7, (i * 37) & 255, 255 - i % 9))
            if extra else b""))
    vlrs = [("LASF_Spec", 4, generate.eb_descriptor(1, "Slow")
             + generate.eb_descriptor(0, "Four", options=4))] if extra else []
    data, _ = generate.build_las((1, 4) if fmt >= 6 else (1, 3), fmt, points,
                                 (0.01, 0.01, 0.001), (1000.0, 2000.0, 0.0),
                                 vlrs=vlrs, extra_size=5 if extra else 0)
    return data


def items_writer(scratch: Path) -> Path:
    """laz_items.cpp compiled against lasR's LASzip, without lasindex.cpp,
    which needs LASlib."""
    exe = scratch / "laz_items"
    if not exe.exists():
        sources = sorted(str(p) for p in LASZIP.glob("*.cpp")
                         if p.name != "lasindex.cpp")
        run(["g++", "-O1", "-w", "-DNDEBUG", "-I", str(LASZIP),
             str(HERE / "laz_items.cpp"), *sources, "-o", str(exe)])
    return exe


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
    # Item versions and compressors that laszip does not write.
    for source, compressor, versions in ITEMS + ITEMS_REFUSED:
        refused = (source, compressor, versions) in ITEMS_REFUSED
        if source.startswith("flight"):
            las = scratch / f"{source}.las"
            las.write_bytes(flight(3 if "3" in source else 10,
                                   source.endswith("extra")))
            source = las
        stem = (source.stem if isinstance(source, Path)
                else source.replace("/", "_").removesuffix(".las"))
        flat = f"{stem}.c{compressor}-v{''.join(map(str, versions))}.laz"
        jobs.append(("laszip-items-refused" if refused else "laszip-items",
                     flat, source, ("items", compressor, 30, versions)))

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
        elif command[0] == "items":
            _, compressor, chunk, versions = command
            args = [str(compressor), str(chunk), *map(str, versions)]
            run([str(items_writer(scratch)), str(src), str(target), *args])
            written = " ".join(["laz_items <las> <laz>", *args])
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
        if path.parent.name == "las15":
            continue  # LAS 1.5, which lasr-rs refuses (spec IO-22)
        crate = path.parent.name == "laz-crate"
        read = relabelled(path, scratch) if crate else path
        s = summary(read, scratch)
        s["source"] = relative
        s["laszip"] = laszip_facts(path.read_bytes())
        if crate:
            twin = SYNTHETIC / (path.stem.replace("_", "/", 1) + ".las")
            if records(decompressed(read, scratch)) != records(twin.read_bytes()):
                raise SystemExit(f"{relative}: laszip does not give back the "
                                 f"records of {twin.name}")
            s["sha256"] = golden.sha256_bytes(path.read_bytes())
            s["relabelled"] = "WAVEPACKET13 1 for 2"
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
