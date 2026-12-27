#!/usr/bin/env python3
"""Measures the terrain stages of the program `lasrust` beside those of lasR (plan, exit of
phases 3 and 4), and prints the tables of docs/benchmarks.md. That the results are lasR's
is what tools/bench/terrain.py shows.

    tools/bench/terrain_time.sh OUT [TILES]
    python3 tools/bench/terrain_time.py run LOG [--parts dtm trees surfaces ground noise tiles] [--rounds 7]
        [--data DIRECTORY] [--cpus LIST]
    python3 tools/bench/terrain_time.py tables LOG [--all-rounds] [--cut] [TABLE ...]

terrain_time.sh is the measurement of record. It works as tools/bench/whole.py does, whose way
to time, rounds, CPUs, wait for a quiet machine and rule for a disturbed round it uses.

Both run the same stages, with the parameters that the plan names for the exit, on 1
and 8 threads, but for `tiles` over one file and in one chunk, lasR with
concurrent_points(n), the one strategy that uses more threads there. The files, all of
the first benchmark tile: `tile`, the whole of it, 45 million points; `field`, 500 by
500 m in its middle, some 10 million; and `square`, 300 by 300 m, some 4 million, for the
stages that take lasR longest. lasR warms up on 20 by 20 m of it. `dtm` and `trees` have
a target, and end when in five rounds nothing was disturbed, after --rounds at the
latest; `surfaces`, `ground` and `noise` have three rounds. The parts:

- dtm: a triangulation of the ground and its raster of 1 m, over the tile: the plan asks for no more time than lasR takes, on 1 and 8 threads, and QR-3 for no
  more memory. On 8 threads both also run it in chunks of 250 m with 25 m of buffer, lasR
  with concurrent_files(8): the fastest way of ours is held against the fastest of lasR's.
  lasR runs on one CPU more as well, for its main thread. A target is met when the raster
  is lasR's within the tolerance of the plan: at most one cell in 5,000 off by more than
  1 mm or in one raster alone, and none by more than 0.1 m;
- trees: `local_maximum` with a window of 5 m on the points of the tile, and on a canopy
  model of 1 m of the heights above the ground, from the triangulation on: the exit of
  phase 4 asks for no more time than lasR takes, on 1 and 8 threads. A target is met only
  when each top is one of lasR's, by its place, and at most 1 in 100 of lasR's is
  missing: a bound of this script, about what the exit names for its own clouds;
- surfaces: heights above the ground, a canopy model of 0.5 m with its pits filled, and
  `spikefree` of 0.5 m;
- ground: `classify_with_csf` and `classify_with_ptd`;
- noise: `classify_with_sor`, `classify_with_ipf`, `classify_with_ivf` and one point of
  each voxel;
- tiles: the same DTM over the four tiles in chunks of 500 m with 25 m of buffer, which is
  more than the 21 m that its stages need, so that neither program takes another (V370);
  and the heights above the ground written to LAZ, one file for each chunk. On 8 threads
  in five rounds, lasR with concurrent_files(8), and on one in the first two. No target.
  lasR has an index beside each tile, made before anything is timed.

A pipeline that makes no raster ends with `summarise`, which costs little and gives the
points of each class. `read`, that alone, is timed beside the others of the file: the
rest is the stages' own. In the first round, on one thread, the rasters are compared cell
by cell and the classes by their counts: whether both did the same work. Every run of
`lasrust` gives the bytes of its first. A stage that the program does not have yet is left out, and
the tables say so.
"""

import argparse
import hashlib
import json
import os
import shutil
import struct
import subprocess
import sys
import time
from functools import partial
from pathlib import Path
from statistics import median

import engine
import machine
import readers
import whole
from engine import IMAGE, ROOT, in_turn, spread, table, wall

# By file, its side in metres; None is the whole tile.
FILES = {"tile": None, "field": 500, "square": 300, "small": 20}
# Buffer and chunk in metres, by file, of a run in chunks. The DTM needs 21 m.
CHUNKS = {"tile": (25, 250), "four": (25, 500)}
THREADS = (1, 8)
# The parts without a target, and their rounds.
OTHERS = {"surfaces": 3, "ground": 3, "noise": 3, "tiles": 5}
SUMMARISE = {"algoname": "summarise", "filter": [""], "iwbin": 50.0, "zwbin": 2.0, "output": ""}
GROUND = {"algoname": "triangulate", "uid": "ground", "filter": ["Classification %in% 2 9"],
          "max_edge": 0.0, "use_attribute": "Z", "output": ""}


HEIGHTS = {"algoname": "transform_with", "connect": "ground", "operator": "-", "bilinear": True,
           "store_in_attribute": "", "filter": [], "output": ""}
RASTER = {"algoname": "rasterize", "connect": "ground", "res": 1.0, "filter": [], "output": "@OUT@/made.tif"}


def classify(name: str, **parameters) -> list:
    return [{"algoname": name, "filter": [""], "output": "", **parameters}, SUMMARISE]


# The part, the file and the stages of each case. One with an output ends in it.
CASES = {
    "dtm": ("dtm", "tile", [GROUND, RASTER]),
    "tops": ("trees", "tile", [
        {"algoname": "local_maximum", "ws": 5.0, "min_height": 2.0, "filter": [""], "use_attribute": "Z",
         "store_in_attribute": "", "record_attributes": False, "output": "@OUT@/tops.geojson"}]),
    "canopy-tops": ("trees", "tile", [
        GROUND, HEIGHTS,
        {"algoname": "rasterize", "uid": "canopy", "res": 1.0, "window": 1.0, "method": ["max"],
         "filter": [""], "output": ""},
        {"algoname": "local_maximum", "connect": "canopy", "ws": 5.0, "min_height": 2.0, "filter": [""],
         "output": "@OUT@/tops.geojson"}]),
    "normalize": ("surfaces", "field", [GROUND, HEIGHTS, SUMMARISE]),
    "pit_fill": ("surfaces", "field", [
        {"algoname": "rasterize", "uid": "chm", "res": 0.5, "window": 0.5, "method": ["max"],
         "filter": [""], "output": ""},
        {"algoname": "pit_fill", "connect": "chm", "lap_size": 3, "thr_lap": 0.1, "thr_spk": -0.1,
         "med_size": 3, "dil_radius": 0, "filter": [], "output": "@OUT@/made.tif"}]),
    "spikefree": ("surfaces", "square", [
        {"algoname": "spikefree", "res": 0.5, "freeze_distance": 1.0, "height_buffer": 0.5,
         "filter": [""], "output": "@OUT@/made.tif"}]),
    "csf": ("ground", "field", classify(
        "classify_with_csf", slope_smooth=False, class_threshold=0.5, cloth_resolution=0.5,
        iterations=500, time_step=0.65, **{"class": 2})),
    "ptd": ("ground", "square", classify(
        "classify_with_ptd", distance=2.0, angle=30.0, res=10.0, spacing=0.25, max_iter=50,
        **{"class": 2})),
    "sor": ("noise", "field", classify("classify_with_sor", k=8, m=6, **{"class": 18})),
    "ipf": ("noise", "field", classify("classify_with_ipf", radius=1.0, n=6, **{"class": 18})),
    "ivf": ("noise", "tile", classify(
        "classify_with_ivf", res_x=2.0, res_y=2.0, res_z=2.0, n=6, **{"class": 18})),
    "voxels": ("noise", "tile", classify("sampling_voxel", res=1.0, method="random", shuffle_size=0)),
    "dtm-tiles": ("tiles", "four", [GROUND, RASTER]),
    "heights-tiles": ("tiles", "four", [
        GROUND, HEIGHTS, {"algoname": "write_las", "filter": [""], "keep_buffer": False,
                          "output": "@OUT@/*_heights.laz"}]),
}
# What the DTM may differ by from lasR's (plan, exit of phase 3): the part of its cells
# that are off by more than 1 mm or in one raster alone, and metres.
APART, MOST = 1 / 5000, 0.1
# The rows of the specification for the differences that are declared. Of a trial on cut
# tiles docs/benchmarks.md says point by point what each explained.
DECLARED = {
    "dtm": "points on one circle and centres beside a triangle: V296, V329",
    "normalize": "as for `dtm`: V296, V329",
    "spikefree": "V323, V341",
    "ptd": "points on a side of a triangle, the first seed, lasR's cells: V344, V335, V322",
    "ipf": "a neighbour exactly at the radius: D290",
}
DECLARED["dtm-tiles"] = DECLARED["dtm"]
DECLARED["tops"] = "tops of equal height in one window: V380, V383"
# Its cells hold the ground too, and the points on the edges of the tile. Heights one step
# apart, whose cause is not known, also move a top.
DECLARED["canopy-tops"] = DECLARED["tops"] + "; the canopy: V21, V296, V329"
# The part of lasR's tops that may be missing.
MISSING = 1 / 100
PARTS = ("dtm", "trees", "surfaces", "ground", "noise", "tiles")


def tops(path: Path) -> list:
    """The places of the features of a file, to the millimetre."""
    features = json.loads(path.read_text("utf-8"))["features"]
    return [tuple(round(1000 * v) for v in one["geometry"]["coordinates"][:2]) for one in features]


class Terrain(whole.Whole):
    def cut(self) -> None:
        """Makes the smaller files from the middle of the first tile, with LAStools."""
        self.files = {"tile": Path(self.tiles[0]), "four": [Path(tile) for tile in self.tiles]}
        with open(self.tiles[0], "rb") as file:
            east, west, north, south = struct.unpack("<4d", file.read(211)[179:])
        middle = (west + east) / 2, (south + north) / 2
        for name, side in FILES.items():
            if side is None:
                continue
            to = self.data / f"{name}.laz"
            box = [str(round(m + sign * side / 2)) for sign in (-1, 1) for m in middle]
            engine.finished(
                ["docker", "run", "--rm", "--network", "none", "--user",
                 f"{os.getuid()}:{os.getgid()}", "--mount",
                 f"type=bind,src={self.data},dst={self.data}", IMAGE,
                 *engine.in_time(["/usr/local/bin/las2las", "-i", self.tiles[0],
                                  "-keep_xy", *box, "-o", str(to)])],
                check=True, capture_output=True)
            self.files[name] = to

    def document(self, name: str, files: list, stages: list, threads: int, out: Path, cut=(0, 0)) -> Path:
        """A pipeline as lasR writes them. Every stage needs a uid there."""
        buffer, chunk = map(float, cut)
        several = "concurrent-files" if chunk else "concurrent-points"
        stages = [{"algoname": "build_catalog", "files": [str(file) for file in files],
                   "buffer": buffer, "chunk": chunk,
                   "filter": [], "independent_files": False, "output": ""},
                  {"algoname": "reader", "filter": [""], "output": ""}, *stages]
        stages = [{"uid": f"stage{i}"} | stage for i, stage in enumerate(stages)]
        path = out / f"{name}.json"
        text = json.dumps({"pipeline": stages, "processing": {
            "buffer": buffer, "chunk": chunk, "independent_files": False, "log_file": "",
            "ncores": [threads, 0], "profile_file": "", "progress": False, "progress_file": "",
            "strategy": several if threads > 1 else "sequential", "verbose": False}})
        path.write_text(text.replace("@OUT@", str(out)), "utf-8")
        return path

    def theirs(self, case: str, stages: list, files: list, threads: int, spare=False, cut=(0, 0),
               **what) -> dict:
        cpus = self.of_threads(threads + spare)
        out = self.work / "theirs"
        shutil.rmtree(out, ignore_errors=True)
        out.mkdir()
        if cut[1]:
            # Those that have an index.
            files = [self.work / "lasr" / file.name for file in files]
        warm = self.document("warm", [self.files["small"]], stages, threads, out)
        run = self.document("run", files, stages, threads, out, cut)
        mounts = [ROOT / "tools/bench", self.files["small"], *([files[0].parent] if cut[1] else files)]
        command = self.in_image(IMAGE, "none", mounts, [
            "taskset", "-c", cpus, "Rscript", ROOT / "tools/bench/terrain_time.R",
            "/opt/lasr/rlib", warm, run])
        at = command.index(IMAGE)
        command[at:at] = ["--mount", f"type=bind,src={out},dst={out}"]
        # The files of the run over the small one lie there too, and are written over.
        return self.process(command, threads, cpus=cpus, who="lasr-spare" if spare else "lasr",
                            case=case, **what)

    def ours(self, case: str, stages: list, files: list, threads: int, cut=(0, 0), **what) -> dict:
        run = self.lasr_run(case, stages, threads, files=list(map(str, files)), cut=cut, **what)
        if run["fields"]["outcome"] != "completed":
            sys.exit(f"{case}: {run['fields']}")
        made = self.work / "ours" / "made.tif"
        if made.exists():
            gave = hashlib.sha256(made.read_bytes()).hexdigest()
            if self.points.setdefault((case, cut), gave) != gave:
                sys.exit(f"{case}: another raster with {threads} threads")
        return run

    def alike(self, case: str, stages: list, file: str, way: str) -> None:
        """Whether the last run of both did the same work."""
        of = {"part": "alike", "case": case, "file": file, "way": way}
        if stages[-1]["output"].endswith(".laz"):
            # lasR gives the points on some edges twice (V13): the tiles tell which points
            # there are, and lasR's files the sum of their heights.
            ours, theirs = (sorted((self.work / name).glob("*_heights.laz")) for name in ("ours", "theirs"))
            theirs = [path for path in theirs if not path.name.startswith("small")]
            for name, files in (("tiles", self.files[file]), ("lasR", theirs)):
                command = self.in_image(IMAGE, "none", [ROOT / "tools/bench", self.data],
                                        ["taskset", "-c", self.of_threads(8), "python3",
                                         ROOT / "tools/bench/points.py", "but-z", *ours, "--", *files])
                self.process(command, 8, who="points", **of | {"case": f"{case}, beside {name}"})
            return
        if stages[-1]["output"].endswith(".geojson"):
            ours, theirs = (tops(self.work / name / "tops.geojson") for name in ("ours", "theirs"))
            self.write(of | {"fields": {"ours": len(ours), "lasr": len(theirs), "shared": len(set(ours) & set(theirs))}})
            return
        if stages[-1] is not SUMMARISE:
            both = [self.work / name / "made.tif" for name in ("ours", "theirs")]
            command = self.in_image(IMAGE, "none", [ROOT / "tools/bench", self.work],
                                    ["python3", ROOT / "tools/bench/cells.py", *both])
            self.process(command, 1, who="cells", **of)
            return
        result = json.loads((self.work / "result.json").read_text("utf-8"))
        summary = next(one["summary"] for one in result if "summary" in one)
        self.write(of | {"fields": {
            "points": summary["npoints"],
            "classes": ",".join(f"{name}:{count}" for name, count in summary["npoints_per_class"])}})

    def has(self, stages: list) -> str:
        """What the program says that it does not have of these stages, or nothing."""
        path = self.document("plan", [self.files["small"]], stages, 1, self.work)
        command = [whole.RELEASE / "lasrust", "plan", path]
        done = subprocess.run(command, text=True, capture_output=True, check=False)
        lacks = [line for line in done.stderr.splitlines() if "stage" in line and " yet" in line
                 or "planned for phase" in line]
        if done.returncode and not lacks:
            sys.exit(f"{path.read_text('utf-8')}: {done.stderr}")
        return lacks[0] if lacks else ""


def do_part(bench: Terrain, part: str) -> None:
    cases, files = {}, []
    for name, (of, file, stages) in CASES.items():
        if of != part:
            continue
        if lacks := bench.has(stages):
            bench.write({"part": "left out", "case": name, "why": lacks})
            print(f"{name}: LEFT OUT, {lacks}", file=sys.stderr)
            continue
        if file not in files and part in ("surfaces", "ground", "noise"):
            files.append(file)
            cases[f"read-{file}"] = (file, [SUMMARISE])
        cases[name] = (file, stages)
    if part == "tiles" and cases or "dtm" in cases:
        # lasR makes its index in the first run with a buffer, and of a file alone in the
        # first in chunks.
        tiles, cut = (bench.tiles, "buffer") if part == "tiles" else (bench.tiles[:1], "grid")
        bench.index(tiles, cut)
    compared = set()

    def both(n: int, name: str, threads: int, way: str) -> None:
        file, stages = cases[name]
        files = bench.files[file] if isinstance(bench.files[file], list) else [bench.files[file]]
        of = {"part": part, "round": n, "file": file, "way": way}
        cut = CHUNKS[file] if way == "chunks" else (0, 0)
        spares = (False, True) if part in ("dtm", "trees", "tiles") and threads > 1 else (False,)
        in_turn(n, [*(partial(bench.theirs, name, stages, files, threads, spare, cut, **of)
                      for spare in spares),
                    partial(bench.ours, name, stages, files, threads, cut, **of)])
        # On one thread where there is such a run: lasR differs from itself on more.
        if (name, way) not in compared and (threads == 1 or name == "dtm" and way == "chunks"):
            compared.add((name, way))
            bench.alike(name, stages, file, way)

    rounds = min(bench.rounds, OTHERS.get(part, bench.rounds))
    for n in range(1, rounds + 1):
        steps = []
        if part == "tiles":
            steps = [partial(both, n, name, threads, "chunks")
                     for threads in ((1, 8) if n <= 2 else (8,)) for name in cases]
        else:
            for threads in THREADS:
                steps += [partial(both, n, name, threads, "one") for name in cases]
                if threads == 8 and "dtm" in cases:
                    steps.append(partial(both, n, "dtm", threads, "chunks"))
        in_turn(n, steps)
        print(f"{part}: round {n} of {rounds}", file=sys.stderr)
        if part not in OTHERS and bench.enough(part):
            break


def run(arguments) -> None:
    os.chdir(ROOT)
    arguments.threads, arguments.lean = list(THREADS), False
    # The exits of the phases 3 and 4 name these numbers of threads.
    if not arguments.cpus and (there := machine.order()["logical"]) <= max(THREADS):
        sys.exit(f"{max(THREADS) + 1} CPUs are needed, and {there} are there")
    bench = Terrain(arguments)
    git = {name: subprocess.run(["git", *command], check=True, text=True, capture_output=True).stdout
           for name, command in (("commit", ["rev-parse", "HEAD"]), ("changes", ["status", "--porcelain"]))}
    bench.write({"part": "setup", "commit": git["commit"].strip(),
                 "changes": len(git["changes"].splitlines()), "system": " ".join(os.uname()[::2]),
                 "machine": machine.describe(), "image": IMAGE,
                 "on": arguments.cpus or "own", "rounds": arguments.rounds,
                 "at": time.strftime("%FT%TZ", time.gmtime())})
    try:
        if arguments.nothing:
            bench.write({"part": "done", "at": time.strftime("%FT%TZ", time.gmtime())})
            return
        bench.cut()
        engine.each_part(bench, arguments.parts, lambda part: do_part(bench, part), ())
        bench.write({"part": "done", "at": time.strftime("%FT%TZ", time.gmtime())})
    except engine.Hung as why:
        sys.exit(f"not measured: {why}")
    finally:
        shutil.rmtree(bench.work)


class Log(engine.Log):
    """The runs by part, case, who and threads, round by round."""

    def __init__(self, path: str, every: bool, cut: bool):
        super().__init__(path, every, cut)
        self.alike = {(e["case"], e["way"]): e for e in self.entries if e["part"] == "alike"}
        self.left_out = {e["case"]: e["why"] for e in self.entries if e["part"] == "left out"}
        # The reading alone is timed in each part that has it.
        self.file = {(e["part"], e["case"]): e["file"] for e in self.entries if "round" in e}

    def key(self, e: dict) -> tuple:
        return (e["part"], e["case"], e["who"], e["threads"], e["way"])

    def apart(self, of: tuple) -> str:
        """`of`: the case, and whether it ran in one chunk or in several."""
        if of not in self.alike:
            return "the cells were not compared with lasR's"
        f = self.alike[of]["fields"]
        if "shared" in f:
            if not int(f["ours"]):
                return "there are no tops"
            same = int(f["shared"]) == int(f["ours"]) >= (1 - MISSING) * int(f["lasr"])
            return "" if same else "the tops are not lasR's"
        if f["same_place"] != "yes":
            return "the raster is not where lasR's is"
        if not (int(f["ours"]) and int(f["lasr"])):
            return "a raster has no cells"
        off = int(f["alone"]) + int(f["beyond_1_mm"])
        # What is no number is not within it either.
        if not (off <= APART * int(f["ours"]) and float(f["most"]) <= MOST):
            return "the cells are not lasR's within the tolerance"
        return ""


WAYS = {"one": "one chunk", "chunks": "chunks"}


def of_part(log: Log, part: str) -> None:
    rows = []
    for (of, case), file in log.file.items():
        if of != part:
            continue
        for threads, way in sorted({key[3:] for key in log.runs if key[:2] == (part, case)}):
            lasr, spare, ours = ((part, case, who, threads, way) for who in ("lasr", "lasr-spare", "lasr-rs"))
            if lasr not in log.runs or ours not in log.runs:
                continue
            pairs = log.rounds(lasr, ours)
            both = list(zip(*pairs)) or [(), ()]
            field = lambda i: spread([float(e["fields"]["cpu_s"]) for e in both[i]], 1)
            row = ["read" if case.startswith("read-") else case, file, WAYS[way], str(threads),
                   *(spread([wall(e) for e in one]) for one in both),
                   spread(log.ratio(lasr, ours)), field(0), field(1), engine.highest(log.runs[lasr]),
                   engine.highest(log.runs[ours]), str(len(pairs))]
            if part in ("dtm", "trees", "tiles"):
                row.append(spread(log.ratio(spare, ours)) if spare in log.runs else "")
            rows.append(row)
    if not rows:
        return
    table({"dtm": "The DTM of a tile, beside lasR", "surfaces": "Heights and canopy models",
           "trees": "Tree tops of a tile", "ground": "The ground", "noise": "Noise and voxels",
           "tiles": "Four tiles in chunks, with a buffer"}[part],
          ["What", "File", "In", "Threads", "lasR, s", "lasrust, s", "Faster by", "CPU, lasR", "CPU, lasrust",
           "Peak, lasR, MiB", "Peak, lasrust", "Rounds",
           *(["Faster than lasR on one CPU more by"] if part in ("dtm", "trees", "tiles") else [])], rows)
    print("Of `lasrust` the whole process is timed, of lasR `exec()` alone. A peak is the highest of "
          "all rounds; lasR's includes R.\n")
    if part == "dtm":
        of_exit(log)
    if part == "trees":
        of_trees(log)
    for (case, way), e in log.alike.items():
        if e["fields"].get("zstd_cpu_s") and CASES[case][0] == part:
            alone = log.field((part, case, "lasr-rs", 1, way), "cpu_s")
            print(f"`{case}`, in {WAYS[way]}: ", end="")
            engine.tell_codecs(e["fields"], median(alone) if alone else None)


def of_trees(log: Log) -> None:
    rows = []
    for case in ("tops", "canopy-tops"):
        for threads in THREADS:
            ours = ("trees", case, "lasr-rs", threads, "one")
            if ours in log.runs:
                whos = ("lasr", "lasr-spare") if threads > 1 else ("lasr",)
                theirs = [("on one CPU more" if who == "lasr-spare" else "on as many CPUs",
                           ("trees", case, who, threads, "one")) for who in whos]
                name, speed, time, whole_, added, room = engine.beside(log, (case, "one"), theirs, ours)
                rows.append([case, str(threads), name, spread(speed), time, spread(whole_), spread(added), room])
    table("The exit of phase 4: tree tops beside the faster runs of lasR",
          ["What", "Threads", "lasR", "lasrust is faster by", "No more time", "Its peak over lasR's",
           "Over lasR's without R", "No more memory"], rows)


def of_exit(log: Log) -> None:
    """The DTM on 1 and 8 threads, the fastest way of ours beside the fastest of lasR's. The
    way that is not the fastest is shown, and decides nothing."""
    rows, slower = [], []
    for threads in (1, 8):
        ways = ("one", "chunks") if threads > 1 else ("one",)
        theirs = [(f"{WAYS[way]}{', on one CPU more' if who == 'lasr-spare' else ''}",
                   ("dtm", "dtm", who, threads, way))
                  for way in ways for who in (("lasr", "lasr-spare") if threads > 1 else ("lasr",))]
        found = {}
        for way in ways:
            ours = ("dtm", "dtm", "lasr-rs", threads, way)
            if ours in log.runs:
                counted = [wall(e) for e in log.counted(ours)]
                found[way] = (median(counted) if counted else float("inf"),
                              engine.beside(log, ("dtm", way), theirs, ours))
        fastest = min(found, key=lambda way: found[way][0], default=None)
        for way, (_, (name, speed, time, whole_, added, room)) in found.items():
            if way != fastest:
                time = room = "the other way decides"
            rows.append([WAYS[way], str(threads), name, spread(speed), time, spread(whole_), spread(added), room])
        if "one" in found and (speed := found["one"][1][1]) and median(speed) < 1:
            slower.append(f"**With {threads} threads the pipeline that a user writes first, the whole tile in one "
                          f"chunk, takes {1 / median(speed):.2f} times as long as the fastest way of lasR.**")
    table("The exit of phase 3 and QR-3: the DTM, the fastest way beside the fastest of lasR",
          ["lasrust in", "Threads", "lasR in", "lasrust is faster by", "No more time", "Its peak over lasR's",
           "Over lasR's without R", "No more memory"], rows)
    for one in slower:
        print(one + "\n")


def of_alike(log: Log) -> None:
    rows = []
    for (case, way), e in log.alike.items():
        fields = e["fields"]
        if "classes" in fields:
            theirs = next((runs[0]["fields"] for key, runs in log.runs.items() if key[1:] == (case, "lasr", 1, way)), {})
            told = [f"{f.get('points')} points; " + str(f.get("classes")).replace(",", ", ")
                    for f in (fields, theirs)]
            same = told[0] == told[1]
        else:
            told = [", ".join(f"{k} {v}" for k, v in fields.items() if k != "commit"), ""]
            same = (fields["same_points"] == "yes" if "same_points" in fields else
                    fields["shared"] == fields["ours"] == fields["lasr"] if "shared" in fields else
                    fields["same_place"] == "yes" and int(fields["ours"]) > 0
                    and all(float(fields[k]) == 0 for k in ("alone", "most")))
        rows.append([f"{case}, in {WAYS[way]}", *told, "" if same else DECLARED.get(case, "**not known**")])
    if rows:
        table("Whether both did the same work: cells, or points by class",
              ["What", "lasrust", "lasR", "Declared differences"], rows)
        print("Equal numbers of points by class do not say that each point has the same class.\n")


TABLES = {**{part: lambda log, part=part: of_part(log, part) for part in PARTS}, "alike": of_alike}


def main() -> None:
    parser = argparse.ArgumentParser(description=__doc__, formatter_class=argparse.RawTextHelpFormatter)
    commands = parser.add_subparsers(required=True, dest="command")
    one = commands.add_parser("run")
    one.add_argument("log")
    one.add_argument("--nothing", action="store_true",
                     help="begin and end, and measure nothing: for tools/bench/machine.py")
    one.add_argument("--parts", nargs="+", choices=PARTS, default=list(PARTS))
    one.add_argument("--rounds", type=int, default=7)
    one.add_argument("--data", default=f"{os.environ.get('LASRUST_DATA', 'data')}/benchmark")
    one.add_argument("--cpus", help="a list for taskset in place of every set, for a trial")
    two = commands.add_parser("tables")
    two.add_argument("log")
    two.add_argument("tables", nargs="*", metavar="TABLE", help=", ".join(TABLES))
    two.add_argument("--all-rounds", action="store_true", help="for a trial: no round is left out")
    two.add_argument("--cut", action="store_true", help="a log whose script was stopped")
    arguments = parser.parse_args()
    if arguments.command == "run":
        run(arguments)
        return
    if unknown := set(arguments.tables) - set(TABLES):
        parser.error(f"no such table: {', '.join(sorted(unknown))}")
    log = Log(arguments.log, arguments.all_rounds, arguments.cut)
    engine.tell(log)
    for case, why in log.left_out.items():
        print(f"**`{case}` was left out**: {why}\n")
    for name in arguments.tables or TABLES:
        TABLES[name](log)


if __name__ == "__main__":
    machine.until_stopped(main)
