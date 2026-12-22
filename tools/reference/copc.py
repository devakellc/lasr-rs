#!/usr/bin/env python3
"""Writes tests/golden/copc: COPC files of several writers, and the points
that lasR and PDAL read from them under queries, for the tier 1 tests of the
COPC reader (spec IO-32 to IO-36; plan P1-7).

Run inside the reference image, through run.sh:

    tools/reference/run.sh copc            # write tests/golden/copc
    tools/reference/run.sh copc --check    # fail if a file would change
    tools/reference/run.sh copc --remake   # also the files lasR writes

made/<name>.copc.laz:

- pages: the format 6 dataset (synthetic/pdrf6/dataset.las) in an octree of
  five depths made here, whose hierarchy has pages below pages, as writers of
  large files give it and PDAL and lasR do not for small ones. laszip
  compresses each node; this script writes the header, the chunk table and
  the hierarchy. The cube is the 64 m of the EPT dataset, so that the edges
  of the nodes are round coordinates with points on them. One node is empty
  and has children that are not;
- small: the 100 points of formats/las1.4_pdrf6.las the same way, in one page
  but for one node, the file that the damaged ones are made from;
- coarse: points near the planes that cut the root cube, whose node is chosen
  from coordinates of 0.01 and which are then stored in steps of 0.25: PDAL
  writes it (writers.copc, scale_x and scale_y), and some points end up
  beyond the cube of their node;
- clamped: the points of `small` in a cube of 12.8 m, smaller than what they
  cover: those beyond it are in the nearest nodes, as a writer that takes its
  cube from a stale header puts them;
- pdal-pdrf7, pdal-pdrf8, pdal-extra: files of 100 points by PDAL, of the
  formats 7 and 8 and with extra bytes;
- lasr: the format 6 dataset by lasR (`write_las` with `max_depth` 4 and
  `density` 64): five depths allowed, three reached, nodes of 0, 1 and 2
  points, the hierarchy in no order. lasR shuffles the points from
  the entropy of the system, so that no two files are the same: the committed
  one is kept, and read again, unless --remake is given.

made/damaged/<what>.copc.laz are copies of `small` with one thing changed.

<name>.json gives the hierarchy of a file (key and points, -1 for a page; not
for a damaged one) and,
for each query (a rectangle, a circle, a depth limit, or none), the count and
the sums and sorted digests of some attributes of the points that lasR writes
(`write_las` behind a reader with that query) and, but for circles and depth
limits, that PDAL reads (`readers.copc` with `bounds`). `error` is the message
of a tool that fails. manifest.json lists the files and records the versions.
"""

import argparse
import importlib.util
import json
import struct
import subprocess
import sys
import tempfile
from pathlib import Path

HERE = Path(__file__).resolve().parent
sys.path.insert(0, str(HERE))
import golden  # noqa: E402  (the digests of point clouds)
import laz  # noqa: E402  (running laszip, versions)

ROOT = HERE.parents[1]
SYNTHETIC = ROOT / "tests" / "data" / "synthetic"
OUTPUT = ROOT / "tests" / "golden" / "copc"
generate = laz.generate

# The chunk table of LASzip, from the seeds of the fuzz targets.
_spec = importlib.util.spec_from_file_location("seeds",
                                               ROOT / "fuzz" / "seeds.py")
seeds = importlib.util.module_from_spec(_spec)
_spec.loader.exec_module(seeds)

ATTRIBUTES = ("X", "Y", "Z", "Intensity", "gpstime", "PointSourceID")
P6 = "pdrf6/dataset.las"
SMALL = "formats/las1.4_pdrf6.las"
# Each read takes less than a second; a page that points to itself holds PDAL
# for ever.
TIMEOUT = 20
NO_ANSWER = f"no answer in {TIMEOUT} s"


# ---------------------------------------------------------------------------
# Writing COPC
# ---------------------------------------------------------------------------

def las_points(las: bytes) -> tuple:
    """The header fields and the point records of a LAS file."""
    h = golden.las_header(las)
    raw, n = laz.records(las), h["point_record_length"]
    return h, [raw[i:i + n] for i in range(0, len(raw), n)]


def chunk(source: bytes, records: list, scratch: Path) -> tuple:
    """These records compressed by laszip in one chunk, and the payload of the
    LASzip record that goes with it."""
    h = golden.las_header(source)
    out = bytearray(source[:h["offset_to_point_data"]])
    struct.pack_into("<Q", out, 247, len(records))
    struct.pack_into("<QI", out, 235, 0, 0)
    las, file = scratch / "node.las", scratch / "node.laz"
    las.write_bytes(bytes(out) + b"".join(records))
    laz.run(["laszip", "-i", str(las), "-o", str(file)])
    data = file.read_bytes()
    start = golden.las_header(data)["offset_to_point_data"]
    table = struct.unpack_from("<q", data, start)[0]
    at = data.index(b"laszip encoded") - 2
    length = struct.unpack_from("<H", data, at + 20)[0]
    return data[start + 8:table], data[at + 54:at + 54 + length]


def octree(points: list, low: tuple, size: tuple, span: int, depth: int,
           empty: tuple = (), clamp: bool = False) -> dict:
    """The points of each node: a node keeps the first point in each of its
    span^3 cells, the deepest level the others (as `generate.ept_nodes`), and
    the nodes of `empty` none. The cube, from `low`, is `size` along each
    axis; all in the stored steps of the axis, integers. With `clamp`, a point
    beyond the cube goes to the node nearest to it."""
    nodes, taken = {}, set()
    for record in points:
        rel = [v - m for v, m in zip(struct.unpack_from("<iii", record), low)]
        if clamp:
            rel = [min(max(r, 0), s - 1) for r, s in zip(rel, size)]
        assert all(0 <= r < s for r, s in zip(rel, size)), rel
        for d in range(depth + 1):
            side = [s >> d for s in size]
            key = (d, *(r // s for r, s in zip(rel, side)))
            cell = tuple((r % s) * span // s for r, s in zip(rel, side))
            if key in empty:
                nodes.setdefault(key, [])
            elif d == depth or (key, cell) not in taken:
                taken.add((key, cell))
                nodes.setdefault(key, []).append(record)
                break
    return nodes


def copc(source: bytes, nodes: dict, center: tuple, half: float, paged: set,
         scratch: Path) -> bytes:
    """A COPC file of these nodes, with the header of a LAS file. The nodes
    of `paged` have a page of their own, below the page that points to it."""
    h = golden.las_header(source)
    start = h["header_size"]
    vlrs = source[start:h["offset_to_point_data"]]
    order = sorted(nodes)
    made = {k: chunk(source, nodes[k], scratch) for k in order if nodes[k]}
    laszip = bytearray(next(iter(made.values()))[1])
    struct.pack_into("<I", laszip, 12, 0xFFFFFFFF)
    info_at = start + 54
    head = bytearray(source[:start])
    head += (generate.vlr("copc", 1, bytes(160), "COPC info VLR") + vlrs
             + generate.vlr("laszip encoded", 22204, bytes(laszip)))
    count = sum(map(len, nodes.values()))
    struct.pack_into("<II", head, 96, len(head), h["number_of_vlrs"] + 2)
    head[104] |= 0x80
    struct.pack_into("<Q", head, 247, count)
    out, places = head + bytes(8), {}
    for k in order:
        if k in made:
            places[k] = (len(out), len(made[k][0]), len(nodes[k]))
            out += made[k][0]
        else:
            places[k] = (0, 0, 0)
    struct.pack_into("<q", out, len(head), len(out))
    out += seeds.chunk_table([(p[2], p[1]) for p in places.values() if p[2]],
                             True)
    evlrs = len(out)

    # The page of a node: the nodes below it that no page below holds.
    def within(k, a):
        up = k[0] - a[0]
        return up >= 0 and all(k[i] >> up == a[i] for i in (1, 2, 3))

    owner = {k: max(p for p in paged | {(0, 0, 0, 0)} if within(k, p))
             for k in order}
    above = {p: max(q for q in paged | {(0, 0, 0, 0)}
                    if q != p and within(p, q)) for p in paged}
    page, pages, at = {}, bytearray(), evlrs + 60
    for p in sorted(paged | {(0, 0, 0, 0)}, reverse=True):
        # The deepest first, so that the place of a page is known when the
        # one that points to it is written.
        entries = [struct.pack("<iiiiQii", *k, *places[k]) for k in order
                   if owner[k] == p]
        entries += [struct.pack("<iiiiQii", *q, *page[q], -1)
                    for q in sorted(paged) if above[q] == p]
        body = b"".join(entries)
        page[p] = (at + len(pages), len(body))
        pages += body
    out += generate.evlr("copc", 1000, bytes(pages), "EPT hierarchy")
    struct.pack_into("<QI", out, 235, evlrs, 1)
    gps = [struct.unpack_from("<d", r, 22)[0] for n in nodes.values() for r in n]
    struct.pack_into("<5dQQ2d", out, info_at, *center, half, 2 * half / 64,
                     *page[(0, 0, 0, 0)], min(gps), max(gps))
    return bytes(out)


def entries_of(data: bytes) -> list:
    """The entries of the hierarchy: place in the file, key, offset, size,
    count, pages first to last."""
    found, todo = [], [struct.unpack_from("<QQ", data, 429 + 40)]
    while todo:
        start, size = todo.pop(0)
        for at in range(start, start + size, 32):
            *key, offset, length, count = struct.unpack_from("<iiiiQii", data,
                                                             at)
            found.append((at, tuple(key), offset, length, count))
            if count == -1:
                todo.append((offset, length))
    return found


# ---------------------------------------------------------------------------
# The files
# ---------------------------------------------------------------------------

def make_pages(scratch: Path) -> bytes:
    las = (SYNTHETIC / P6).read_bytes()
    _, points = las_points(las)
    nodes = octree(points, (0, 0, 19600), (6400,) * 3, 4, 4, empty={(2, 1, 1, 0)})
    paged = {(1, 1, 0, 0), (2, 1, 1, 0), (3, 4, 1, 0), (3, 5, 0, 0)}
    assert paged <= set(nodes), sorted(nodes)
    return copc(las, nodes, (500032.0, 4400032.0, 228.0), 32.0, paged, scratch)


def make_clamped(scratch: Path) -> bytes:
    las = (SYNTHETIC / SMALL).read_bytes()
    _, points = las_points(las)
    nodes = octree(points, (-640, -640, 1000), (1280, 1280, 12800), 2, 3,
                   clamp=True)
    return copc(las, nodes, (400010.0, 3000010.0, 107.4), 6.4, set(), scratch)


def make_small(scratch: Path, second_page: bool = False) -> bytes:
    las = (SYNTHETIC / SMALL).read_bytes()
    h, points = las_points(las)
    # A cube of 25.6 m around them; Z is stored in steps of 0.001.
    low, size = (-1280, -1280, -5400), (2560, 2560, 25600)
    # One node holds nothing and has a child that does.
    first = octree(points, low, size, 2, 3)
    empty = min(k for k in first if k[0] == 1
                and any(q[0] == 2 and tuple(v >> 1 for v in q[1:]) == k[1:]
                        for q in first))
    nodes = octree(points, low, size, 2, 3, empty={empty})
    paged = {max(k for k in nodes if k[0] == 1 and k != empty)}
    if second_page:
        paged.add((1, 0, 1, 0))
    assert h["scale"] == [0.01, 0.01, 0.001]
    return copc(las, nodes, (400010.0, 3000010.0, 107.4), 12.8, paged, scratch)


def coarse_source() -> bytes:
    """Points within 0.12 of the planes X = 1008.15 and Y = 2008.15 that cut a
    cube of 16.3 m in eight, planes that no multiple of 0.25 lies on, many in each cell of PDAL's grid, so that most go to
    depth 1; and two corners of the cube."""
    rng = generate.Rng(20261222)
    points = [generate.point(x=0, y=0, z=0), generate.point(x=1630, y=1630,
                                                            z=1630)]
    for i in range(1500):
        near, far = 815 + rng.int(-12, 12), 400 + rng.int(0, 99)
        x, y = (near, far) if i % 2 else (far, near)
        points.append(generate.point(x=x, y=y, z=700 + rng.int(0, 9)))
    for i, p in enumerate(points):
        p.update(intensity=i, return_number=1, number_of_returns=1,
                 classification=2, gps_time=1000.0 + i, point_source_id=i)
    data, _ = generate.build_las((1, 4), 6, points, (0.01, 0.01, 0.01),
                                 (1000.0, 2000.0, 0.0))
    return data


def pdal(stages: list) -> subprocess.CompletedProcess:
    cmd = ["pdal", "pipeline", "--stdin"]
    try:
        return subprocess.run(cmd, input=json.dumps({"pipeline": stages}),
                              text=True, capture_output=True, timeout=TIMEOUT)
    except subprocess.TimeoutExpired:
        return subprocess.CompletedProcess(cmd, 1, "", NO_ANSWER)


def pdal_copc(source: Path, dest: Path, **options):
    result = pdal([str(source), dict(
        options, type="writers.copc", filename=str(dest), forward="all",
        fixed_seed=True, threads=1, creation_doy=generate.CREATION_DOY,
        creation_year=generate.CREATION_YEAR)])
    if result.returncode:
        raise SystemExit(f"PDAL writes no {dest.name}: {result.stderr}")


def lasr(source: Path, reader: dict, filters: list, dest: Path, scratch: Path,
         **options) -> str:
    """Runs lasR's reader and `write_las`; returns its error, or nothing."""
    def stage(name, uid, **keys):
        return dict({"algoname": name, "filter": [""], "output": "",
                     "uid": uid}, **keys)
    pipeline = {
        "pipeline": [
            stage("build_catalog", "a", buffer=0.0, chunk=0.0, filter=[],
                  files=[str(source)], independent_files=False),
            dict(stage("reader", "b", **reader), filter=["", *filters]),
            stage("write_las", "c", keep_buffer=False, output=str(dest),
                  **options),
        ],
        "processing": {
            "buffer": 0.0, "chunk": 0.0, "independent_files": False,
            "log_file": "", "ncores": [1, 0], "profile_file": "",
            "progress": False, "progress_file": "", "strategy": "sequential",
            "verbose": False},
    }
    path = scratch / "pipeline.json"
    path.write_text(json.dumps(pipeline), "utf-8")
    dest.unlink(missing_ok=True)
    try:
        done = subprocess.run(
            [sys.executable, str(HERE / "lasr_run.py"), str(path), "-o",
             str(scratch / "result.json")], capture_output=True, text=True,
            timeout=TIMEOUT)
    except subprocess.TimeoutExpired:
        return NO_ANSWER
    if done.returncode:
        lines = [x for x in done.stderr.splitlines() if x.strip()]
        return lines[-1] if lines else f"exit status {done.returncode}"
    return ""


def damaged(small: bytes, two_pages: bytes) -> dict:
    """Copies of `small` with one thing changed, and one of the same file with
    a second page."""
    entries = entries_of(small)
    nodes = [e for e in entries if e[4] > 0]
    pages = [e for e in entries if e[4] == -1]
    empty = next(e for e in entries if e[4] == 0)
    root_at, root_size = struct.unpack_from("<QQ", small, 429 + 40)

    def patched(*patches):
        out = bytearray(small)
        for at, form, *values in patches:
            struct.pack_into(form, out, at, *values)
        return bytes(out)

    # The info record after the one that follows it.
    first = 54 + struct.unpack_from("<H", small, 375 + 20)[0]
    second = 54 + struct.unpack_from("<H", small, 375 + first + 20)[0]
    swapped = (small[:375] + small[375 + first:375 + first + second]
               + small[375:375 + first] + small[375 + first + second:])
    below = [n for n in nodes if n[1][0] == 1]
    a, b = below[0], next(n for n in below if n[1][1] != below[0][1][1])
    leaf = nodes[-1]
    lost = next(e for e in entries_of(two_pages) if e[1] == (2, 1, 0, 0))
    without = bytearray(two_pages)
    struct.pack_into("<Qii", without, lost[0] + 16, 0, 0, 0)
    foreign = next(e for e in nodes if e[1] == (2, 2, 2, 3))
    return {
        "info-second": swapped,
        # A node named with a count of 0: its points are in no node.
        "node-left-out": patched((leaf[0] + 16, "<Qii", 0, 0, 0)),
        # The entry of the empty node is gone, its children are not: a copy
        # of the entry of another empty place takes its room.
        "parent-left-out": patched((empty[0], "<iiii", 3, 7, 7, 7)),
        # The same of a node in the root page, for a query of the south-west,
        # which needs no other page: nothing it loads shows that one is
        # missing.
        "node-left-out-of-a-page": bytes(without),
        # The page of 1-1-1-1 lists a node of the west under it.
        "foreign-node": patched((foreign[0], "<iiii", 2, 0, 3, 0)),
        # Two nodes with each other's places in the file.
        "nodes-swapped": patched((a[0] + 16, "<Qii", *b[2:]),
                                 (b[0] + 16, "<Qii", *a[2:])),
        # The page of a node is the page that points to it.
        "page-cycle": patched((pages[0][0] + 16, "<Qi", root_at, root_size)),
        "page-beyond-the-file": patched((pages[0][0] + 16, "<Q", len(small))),
    }


# ---------------------------------------------------------------------------
# What the tools read
# ---------------------------------------------------------------------------

def digest(path: Path) -> dict:
    """The count and the sums and sorted digests of a LAS file."""
    data = path.read_bytes()
    points = golden.point_digest(data, golden.las_header(data))
    return {"count": points["count"], "attributes": {
        name: {k: points["attributes"][name][k]
               for k in ("sum", "min", "max", "sha256_sorted")}
        for name in ATTRIBUTES}}


NOTHING = {"count": 0}


def read_lasr(source: Path, query: dict, scratch: Path) -> dict:
    reader = {}
    if "rectangle" in query:
        reader = {k: [v] for k, v in zip(("xmin", "ymin", "xmax", "ymax"),
                                         query["rectangle"])}
    if "circle" in query:
        reader = {k: [v] for k, v in zip(("xcenter", "ycenter", "radius"),
                                         query["circle"])}
    filters = [f"-depth {query['depth']}"] if "depth" in query else []
    out = scratch / "read.las"
    error = lasr(source, reader, filters, out, scratch)
    if error:
        return {"error": error.replace(str(source), source.name)}
    return digest(out) if out.exists() else NOTHING


def read_pdal(source: Path, query: dict, scratch: Path) -> dict:
    out = scratch / "read.las"
    out.unlink(missing_ok=True)
    reader = {"type": "readers.copc", "filename": str(source)}
    if "rectangle" in query:
        a, b, c, d = query["rectangle"]
        reader["bounds"] = f"([{a!r},{c!r}],[{b!r},{d!r}])"
    # What the file is read into: its own scale and offset, all its bytes.
    result = pdal([reader, {"type": "writers.las", "filename": str(out),
                            "forward": "all", "extra_dims": "all"}])
    if result.returncode:
        text = result.stderr.strip().splitlines()[-1]
        return {"error": text.replace(str(source), source.name)}
    return digest(out)


def boxes(bounds: list, planes: list) -> list:
    """Queries on a file of these bounds: parts of it, on its edges, on the
    planes `planes` between its nodes, and beyond it."""
    x0, y0, _, x1, y1, _ = bounds
    w, h = x1 - x0, y1 - y0

    def at(a, b, c, d):
        return {"rectangle": [round(x0 + a * w, 3), round(y0 + b * h, 3),
                              round(x0 + c * w, 3), round(y0 + d * h, 3)]}
    found = [{}, at(.05, .05, .15, .2), at(.3, .1, .7, .4), at(.6, .6, 1, 1),
             {"rectangle": [x0, y0, x0, y1]}, {"rectangle": [x0, y1, x1, y1]}]
    for x, y in planes:
        found += [{"rectangle": [x, y0, x, y1]},
                  {"rectangle": [x0, y, x1, y]},
                  {"rectangle": [x - w / 8, y - h / 8, x, y]},
                  {"rectangle": [x, y, x + w / 8, y + h / 8]}]
    found += [{"circle": [round(x0 + a * w, 3), round(y0 + b * h, 3),
                          round(r * w, 3)]}
              for a, b, r in ((.45, .5, .1), (.1, .9, .05), (.5, .5, .4))]
    return found


def summary(path: Path, queries: list, scratch: Path, sound: bool) -> dict:
    data = path.read_bytes()
    out = {"size": len(data), "sha256": golden.sha256_bytes(data)}
    if sound:
        out["hierarchy"] = [{"key": "-".join(map(str, e[1])), "points": e[4]}
                            for e in entries_of(data)]
    out["queries"] = []
    for q in queries:
        entry = {"query": q, "lasr": read_lasr(path, q, scratch)}
        if "circle" not in q and "depth" not in q:
            entry["pdal"] = read_pdal(path, q, scratch)
        out["queries"].append(entry)
    return out


def main() -> int:
    parser = argparse.ArgumentParser(description=__doc__.splitlines()[0])
    parser.add_argument("--check", action="store_true",
                        help="change nothing, fail if a file would change")
    parser.add_argument("--remake", action="store_true",
                        help="have lasR write its file again")
    args = parser.parse_args()
    with tempfile.TemporaryDirectory() as tmp:
        tmp = Path(tmp)
        staging, scratch = tmp / "copc", tmp / "scratch"
        made = staging / "made"
        (made / "damaged").mkdir(parents=True)
        (staging / "damaged").mkdir()
        scratch.mkdir()

        def path(name):
            return made / f"{name}.copc.laz"

        path("pages").write_bytes(make_pages(scratch))
        path("clamped").write_bytes(make_clamped(scratch))
        small = make_small(scratch)
        path("small").write_bytes(small)
        source = scratch / "coarse.las"
        source.write_bytes(coarse_source())
        pdal_copc(source, path("coarse"), scale_x=0.25, scale_y=0.25)
        for name, las in (("pdal-pdrf7", "formats/las1.4_pdrf7.las"),
                          ("pdal-pdrf8", "formats/las1.4_pdrf8.las"),
                          ("pdal-extra", "extrabytes/all_types.las")):
            pdal_copc(SYNTHETIC / las, path(name),
                      **({"extra_dims": "all"} if "extra" in name else {}))
        kept = OUTPUT / "made" / "lasr.copc.laz"
        if kept.exists() and not args.remake:
            path("lasr").write_bytes(kept.read_bytes())
        else:
            error = lasr(SYNTHETIC / P6, {}, [], path("lasr"), scratch,
                         max_depth=4, density=64)
            if error:
                raise SystemExit(f"lasR writes no COPC file: {error}")
        for name, data in damaged(
                small, make_small(scratch, second_page=True)).items():
            path(f"damaged/{name}").write_bytes(data)

        names = []
        for file in sorted(made.rglob("*.copc.laz")):
            name = file.relative_to(made).as_posix().removesuffix(".copc.laz")
            data = file.read_bytes()
            bounds = golden.las_header(data)["bounds"]
            if name.startswith("damaged/"):
                x0, y0, _, x1, y1, _ = bounds
                queries = [{}, {"depth": 1},
                           {"rectangle": [x0, y0, (x0 + x1) / 2, y1]},
                           {"rectangle": [400000.0, 3000000.0, 400009.0,
                                          3000009.0]}]
                if name == "damaged/page-cycle":
                    queries = queries[:1]
            else:
                planes = {"pages": [(500044.0, 4400004.0),
                                    (500040.0, 4400024.0)],
                          "clamped": [(400016.4, 3000016.4),
                                      (400003.6, 3000003.6)],
                          "lasr": [(500031.995, 4400016.005)],
                          "coarse": [(1008.25, 2004.0),
                                     (1004.0, 2008.25)]}.get(name, [])
                queries = boxes(bounds, planes)
                depths = max(e[1][0] for e in entries_of(data))
                queries += [{"depth": d} for d in range(depths + 1)]
                queries.append(dict(queries[2], depth=1))
            golden.write_json(staging / f"{name}.json",
                              summary(file, queries, scratch,
                                      not name.startswith("damaged/")))
            names.append(f"{name}.json")
        golden.write_json(staging / "manifest.json", {
            "comment": "Written by tools/reference/copc.py. Do not edit.",
            "tools": laz.versions(), "files": names})
        result = {p.relative_to(staging): p.read_bytes()
                  for p in staging.rglob("*") if p.is_file()}
        current = {p.relative_to(OUTPUT): p.read_bytes()
                   for p in OUTPUT.rglob("*") if p.is_file()}
        if args.check:
            diff = sorted(str(p) for p in result.keys() | current.keys()
                          if result.get(p) != current.get(p))
            if diff:
                print(f"{len(diff)} files of tests/golden/copc would change: "
                      + ", ".join(diff), file=sys.stderr)
                return 1
            print(f"tests/golden/copc up to date: {len(names)} files")
            return 0
        for p in current:
            (OUTPUT / p).unlink()
        for p, data in result.items():
            (OUTPUT / p).parent.mkdir(parents=True, exist_ok=True)
            (OUTPUT / p).write_bytes(data)
        print(f"tests/golden/copc written: {len(names)} files, "
              f"{sum(map(len, result.values()))} bytes")
    return 0


if __name__ == "__main__":
    sys.exit(main())
