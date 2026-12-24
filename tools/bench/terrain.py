#!/usr/bin/env python3
"""Measures the terrain stages of the program `lasr` beside those of lasR (plan, exit of
phase 3), and prints the tables of docs/benchmarks.md.

    tools/bench/terrain.sh OUT [TILES]
    python3 tools/bench/terrain.py run LOG [--parts dtm surfaces ground noise] [--rounds 7]
        [--data DIRECTORY] [--cpus LIST]
    python3 tools/bench/terrain.py tables LOG [--all-rounds] [--cut] [TABLE ...]

terrain.sh is the measurement of record. It works as tools/bench/whole.py does, whose way
to time, rounds, CPUs, wait for a quiet machine and rule for a disturbed round it uses.

Both run the same stages, with the parameters that the plan names for the exit, over one
file and in one chunk, on 1, 4 and 16 threads, lasR with concurrent_points(n), which
suits one file. The files, all of the first benchmark tile: `tile`, the whole of it, 45
million points; `field`, 500 by 500 m in its middle, some 10 million; and `square`, 300
by 300 m, some 4 million, for the stages that take lasR longest. lasR warms up on 20 by
20 m of it. The parts:

- dtm: a triangulation of the ground and its raster of 1 m, over the tile, on 8 threads
  too: the plan asks for no more time than lasR takes, on 1 and 8 threads. lasR runs on
  one CPU more as well, for its main thread, and the target is met when it is met beside
  both, and when the raster is lasR's within the tolerance of the plan: at most one cell
  in 5,000 off by more than 1 mm or in one raster alone, and none by more than 0.1 m;
- surfaces: heights above the ground, a canopy model of 0.5 m with its pits filled, and
  `spikefree` of 0.5 m;
- ground: `classify_with_csf` and `classify_with_ptd`;
- noise: `classify_with_sor`, `classify_with_ipf`, `classify_with_ivf` and one point of
  each voxel.

A pipeline that makes no raster ends with `summarise`, which costs little and gives the
points of each class. `read`, that alone, is timed beside the others of the file: the
rest is the stages' own. In the first round, on one thread, the rasters are compared cell
by cell and the classes by their counts: whether both did the same work. Every run of
`lasr` gives the bytes of its first. A stage that the program does not have yet is left out, and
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

import engine
import whole
from engine import IMAGE, ROOT, in_turn, spread, table, wall

# By file, its side in metres; None is the whole tile.
FILES = {"tile": None, "field": 500, "square": 300, "small": 20}
THREADS = (1, 4, 16)
SUMMARISE = {"algoname": "summarise", "filter": [""], "iwbin": 50.0, "zwbin": 2.0, "output": ""}
GROUND = {"algoname": "triangulate", "uid": "ground", "filter": ["Classification %in% 2 9"],
          "max_edge": 0.0, "use_attribute": "Z", "output": ""}


def classify(name: str, **parameters) -> list:
    return [{"algoname": name, "filter": [""], "output": "", **parameters}, SUMMARISE]


# The part, the file and the stages of each case. One with an output ends in it.
CASES = {
    "dtm": ("dtm", "tile", [
        GROUND, {"algoname": "rasterize", "connect": "ground", "res": 1.0, "filter": [],
                 "output": "@OUT@/made.tif"}]),
    "normalize": ("surfaces", "field", [
        GROUND, {"algoname": "transform_with", "connect": "ground", "operator": "-",
                 "bilinear": True, "store_in_attribute": "", "filter": [], "output": ""},
        SUMMARISE]),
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
PARTS = ("dtm", "surfaces", "ground", "noise")


class Terrain(whole.Whole):
    def cut(self) -> None:
        """Makes the smaller files from the middle of the first tile, with LAStools."""
        self.files = {"tile": Path(self.tiles[0])}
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

    def document(self, name: str, file: Path, stages: list, threads: int, out: Path) -> Path:
        """A pipeline as lasR writes them. Every stage needs a uid there."""
        stages = [{"algoname": "build_catalog", "files": [str(file)], "buffer": 0.0, "chunk": 0.0,
                   "filter": [], "independent_files": False, "output": ""},
                  {"algoname": "reader", "filter": [""], "output": ""}, *stages]
        stages = [{"uid": f"stage{i}"} | stage for i, stage in enumerate(stages)]
        path = out / f"{name}.json"
        text = json.dumps({"pipeline": stages, "processing": {
            "buffer": 0.0, "chunk": 0.0, "independent_files": False, "log_file": "",
            "ncores": [threads, 0], "profile_file": "", "progress": False, "progress_file": "",
            "strategy": "concurrent-points" if threads > 1 else "sequential", "verbose": False}})
        path.write_text(text.replace("@OUT@", str(out)), "utf-8")
        return path

    def theirs(self, case: str, stages: list, path: Path, threads: int, spare=False, **what) -> dict:
        cpus = self.of_threads(threads + spare)
        out = self.work / "theirs"
        shutil.rmtree(out, ignore_errors=True)
        out.mkdir()
        warm = self.document("warm", self.files["small"], stages, threads, out)
        run = self.document("run", path, stages, threads, out)
        command = self.in_image(IMAGE, "none", [ROOT / "tools/bench", path, self.files["small"]], [
            "taskset", "-c", cpus, "Rscript", ROOT / "tools/bench/terrain.R",
            "/opt/lasr/rlib", warm, run])
        at = command.index(IMAGE)
        command[at:at] = ["--mount", f"type=bind,src={out},dst={out}"]
        return self.process(command, threads, cpus=cpus, who="lasr-spare" if spare else "lasr",
                            case=case, **what)

    def ours(self, case: str, stages: list, path: Path, threads: int, **what) -> dict:
        run = self.lasr_run(case, stages, threads, files=[str(path)], **what)
        if run["fields"]["outcome"] != "completed":
            sys.exit(f"{case}: {run['fields']}")
        made = self.work / "ours" / "made.tif"
        if made.exists():
            gave = hashlib.sha256(made.read_bytes()).hexdigest()
            if self.points.setdefault(case, gave) != gave:
                sys.exit(f"{case}: another raster with {threads} threads")
        return run

    def alike(self, case: str, stages: list, file: str) -> None:
        """Whether the last run of both did the same work, on one thread."""
        if stages[-1] is not SUMMARISE:
            both = [self.work / of / "made.tif" for of in ("ours", "theirs")]
            command = self.in_image(IMAGE, "none", [ROOT / "tools/bench", self.work],
                                    ["python3", ROOT / "tools/bench/cells.py", *both])
            self.process(command, 1, who="cells", case=case, part="alike", file=file)
            return
        result = json.loads((self.work / "result.json").read_text("utf-8"))
        summary = next(one["summary"] for one in result if "summary" in one)
        self.write({"part": "alike", "case": case, "file": file, "fields": {
            "points": summary["npoints"],
            "classes": ",".join(f"{of}:{count}" for of, count in summary["npoints_per_class"])}})

    def has(self, stages: list) -> str:
        """What the program says that it does not have of these stages, or nothing."""
        path = self.document("plan", self.files["small"], stages, 1, self.work)
        command = [whole.RELEASE / "lasr", "plan", path]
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
        if file not in files:
            files.append(file)
            cases[f"read-{file}"] = (file, [SUMMARISE])
        cases[name] = (file, stages)

    def both(n: int, name: str, threads: int) -> None:
        file, stages = cases[name]
        of = {"part": part, "round": n, "file": file}
        # Only the DTM has a target.
        spares = (False, True) if name == "dtm" and threads > 1 else (False,)
        in_turn(n, [*(partial(bench.theirs, name, stages, bench.files[file], threads, spare, **of)
                      for spare in spares),
                    partial(bench.ours, name, stages, bench.files[file], threads, **of)])
        if n == 1 and threads == 1:
            bench.alike(name, stages, file)

    for n in range(1, bench.rounds + 1):
        in_turn(n, [partial(both, n, name, threads)
                    for threads in sorted({*THREADS, 8} if part == "dtm" else THREADS) for name in cases])
        print(f"{part}: round {n} of {bench.rounds}", file=sys.stderr)


def run(arguments) -> None:
    os.chdir(ROOT)
    arguments.threads = list(THREADS)
    bench = Terrain(arguments)
    git = {name: subprocess.run(["git", *command], check=True, text=True, capture_output=True).stdout
           for name, command in (("commit", ["rev-parse", "HEAD"]), ("changes", ["status", "--porcelain"]))}
    model = next(line for line in Path("/proc/cpuinfo").read_text("utf-8").splitlines()
                 if line.startswith("model name"))
    bench.write({"part": "setup", "commit": git["commit"].strip(),
                 "changes": len(git["changes"].splitlines()), "system": " ".join(os.uname()[::2]),
                 "cpu": model.split(": ")[1], "cpus": os.cpu_count(), "image": IMAGE,
                 "on": arguments.cpus or "own", "rounds": arguments.rounds,
                 "at": time.strftime("%FT%TZ", time.gmtime())})
    try:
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
        self.alike = {e["case"]: e for e in self.entries if e["part"] == "alike"}
        self.left_out = {e["case"]: e["why"] for e in self.entries if e["part"] == "left out"}
        # The reading alone is timed in each part that has it.
        self.file = {(e["part"], e["case"]): e["file"] for e in self.entries if "round" in e}

    def key(self, e: dict) -> tuple:
        return (e["part"], e["case"], e["who"], e["threads"])

    def apart(self, case: str) -> str:
        if case not in self.alike:
            return "the cells were not compared with lasR's"
        f = self.alike[case]["fields"]
        if f["same_place"] != "yes":
            return "the raster is not where lasR's is"
        off = int(f["alone"]) + int(f["beyond_1_mm"])
        if off > APART * int(f["ours"]) or float(f["most"]) > MOST:
            return "the cells are not lasR's within the tolerance"
        return ""


def of_part(log: Log, part: str) -> None:
    rows = []
    for (of, case), file in log.file.items():
        if of != part:
            continue
        for threads in sorted({key[3] for key in log.runs if key[:2] == (part, case)}):
            lasr, spare, ours = ((part, case, who, threads) for who in ("lasr", "lasr-spare", "lasr-rs"))
            if lasr not in log.runs or ours not in log.runs:
                continue
            pairs = log.rounds(lasr, ours)
            both = list(zip(*pairs)) or [(), ()]
            faster, beside = log.ratio(lasr, ours), log.ratio(spare, ours)
            field = lambda i: spread([float(e["fields"]["cpu_s"]) for e in both[i]], 1)
            row = [case.split("-")[0], file, str(threads), *(spread([wall(e) for e in one]) for one in both),
                   spread(faster), field(0), field(1), engine.highest(log.runs[lasr]),
                   engine.highest(log.runs[ours]), str(len(pairs))]
            if part == "dtm":
                judged = case == "dtm" and threads in (1, 8)
                lists = [faster, beside] if threads > 1 else [faster]
                row += [spread(beside) if spare in log.runs else "",
                        log.verdict(case, lambda v: v >= 1, *lists) if judged else ""]
            rows.append(row)
    if rows:
        table({"dtm": "The DTM of a tile, beside lasR (exit of phase 3)", "surfaces": "Heights and canopy models",
               "ground": "The ground", "noise": "Noise and voxels"}[part],
              ["What", "File", "Threads", "lasR, s", "lasr-rs, s", "Faster by", "CPU, lasR", "CPU, lasr-rs",
               "Peak, lasR, MiB", "Peak, lasr-rs", "Rounds",
               *(["Faster than lasR on one CPU more by", "No more time"] if part == "dtm" else [])], rows)
        print("Of `lasr` the whole process is timed, of lasR `exec()` alone. A peak is the highest of "
              "all rounds; lasR's includes R. Of rasters `lasr` writes Deflate, level 6, and lasR "
              "ZSTD, level 9.\n")


def of_alike(log: Log) -> None:
    rows = []
    for case, e in log.alike.items():
        fields = e["fields"]
        if "classes" in fields:
            theirs = next((runs[0]["fields"] for key, runs in log.runs.items() if key[1:] == (case, "lasr", 1)), {})
            told = [f"{f.get('points')} points; " + str(f.get("classes")).replace(",", ", ")
                    for f in (fields, theirs)]
            same = told[0] == told[1]
        else:
            told = [", ".join(f"{k} {v}" for k, v in fields.items() if k != "commit"), ""]
            same = fields["same_place"] == "yes" and all(float(fields[k]) == 0 for k in ("alone", "most"))
        rows.append([case, *told, "" if same else DECLARED.get(case, "**not known**")])
    if rows:
        table("Whether both did the same work: cells, or points by class",
              ["What", "lasr-rs", "lasR", "Declared differences"], rows)
        print("Equal numbers of points by class do not say that each point has the same class.\n")


TABLES = {**{part: lambda log, part=part: of_part(log, part) for part in PARTS}, "alike": of_alike}


def main() -> None:
    parser = argparse.ArgumentParser(description=__doc__, formatter_class=argparse.RawTextHelpFormatter)
    commands = parser.add_subparsers(required=True, dest="command")
    one = commands.add_parser("run")
    one.add_argument("log")
    one.add_argument("--parts", nargs="+", choices=PARTS, default=list(PARTS))
    one.add_argument("--rounds", type=int, default=7)
    one.add_argument("--data", default=f"{os.environ.get('LASR_RS_DATA', 'data')}/benchmark")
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
    main()
