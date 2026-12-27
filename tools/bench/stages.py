#!/usr/bin/env python3
"""Asks of every stage whether its time or its memory grows faster than its points, and
whether it stands on one thread. The tables of "How the stages grow" in
docs/benchmarks.md are its.

    python3 tools/bench/stages.py make DIRECTORY TILE
    python3 tools/bench/stages.py run DIRECTORY LOG [--clouds NAME ...] [--stages NAME ...]
        [--threads 1 8] [--rounds N] [--seconds 600] [--gigabytes 16] [--together 1] [--cut]
    python3 tools/bench/stages.py tables LOG
    python3 tools/bench/stages.py pairs DIRECTORY LASRUST LASRUST [--cloud tile-2] [--stages NAME ...]
        [--rounds 5]

`make` cuts squares of 0.5, 2 and 8 million points out of a benchmark tile, and makes the
hard clouds, each of 0.25 and 1 million points: `even`, points at random as many to the
square metre as the tile has, to compare the others with; `cell`, all points in one
square metre; `lattice`, a flat and regular one, 0.15 m from point to point; `same`, half
of the points at one place; `strip`, 1 m wide and 10 km long; `spots`, two discs of 5 m
that lie 10 km apart. DIRECTORY should be on a memory file system, for the outputs too.

`run` writes a line of JSON to LOG for each process of `lasrust run`, one chunk alone, each
stage behind the reader and before `summarise`, with its defaults and with a hard setting;
with `--cut` in eight chunks of the same size, two by four. It asks for what a busy machine
changes little: the processor time (user and system) of the process and of its busiest
thread, which is looked at every 20 ms, and the most memory that was resident, beside what
`lasrust plan` says of the chunk. `--together` processes run at a time, and nothing starts
while less than 40 GB of memory are free. A process is ended after `--seconds` of processor
time, and fails when it asks for more than `--gigabytes`: the log says so.

Of the processor time `tables` takes off what the same pipeline takes without the stage
(`nothing`, or the stage that it takes from). The exponent is that of the points between two
clouds: 1 is in proportion, and n log n is 1.07 here. "Threads" is the processor time of
the process by that of its busiest thread: no number of threads makes it faster by more.
It is of the whole run, with its reader. "Share of the run" is the time of the stage by that
of its pipeline, for the largest cloud: where it is small, the exponent says little.
"Runs" is how often the largest cloud was run on one thread, of which the median counts,
and "load" the median of what the machine had to do at the end of the runs of the row.
It builds nothing: `cargo build --release -p lasrust-cli` comes before, and
CARGO_TARGET_DIR is heeded.

`pairs` compares two programs, such as the `lasrust` of two commits: it runs them in turn on one
thread and one processor, and prints for each stage the processor time of the whole run with
either, the medians, and the second by the first. The same source can be compiled to slower
code when another part of its crate grows, which no test shows: run it before a release.
"""

import argparse
import array
import json
import math
import os
import random
import resource
import signal
import struct
import subprocess
import sys
import tempfile
import threading
import time
from concurrent.futures import ThreadPoolExecutor
from pathlib import Path
from statistics import median

ROOT = Path(__file__).resolve().parents[2]
LASRUST = Path(os.environ.get("CARGO_TARGET_DIR", ROOT / "target")) / "release/lasrust"
TILE_CLOUDS = {"tile-0.5": 500_000, "tile-2": 2_000_000, "tile-8": 8_000_000}
HARD = ("even", "cell", "lattice", "same", "strip", "spots")
HARD_SIZES = {"0.25": 250_000, "1": 1_000_000}
FREE = 40 << 30
DENSITY = 44.8


def stage(algorithm, /, **keys):
    return {"algoname": algorithm, **keys}


MATRIX = [0.8, -0.6, 0, 10, 0.6, 0.8, 0, 20, 0, 0, 1, 0, 0, 0, 0, 1]
TIF = "@OUT@.tif"
HEIGHTS = stage("rasterize", res=1, method="max", uid="heights", output="@OUT@-in.tif")
FINE = stage("rasterize", res=0.25, method="max", uid="heights", output="@OUT@-in.tif")
MESH = stage("triangulate", max_edge=0, use_attribute="Z", uid="mesh")
# A triangulation works only when a stage takes it: one that asks for next to nothing. With
# `--cut` it asks for a buffer of 1000 m, and each chunk reads all: take a raster there.
ASKS = stage("rasterize", connect="mesh", res=1000, output=TIF)
TOPS = stage("local_maximum", ws=5, min_height=2, uid="tops", output="@OUT@.geojson")
CROWNS = stage("region_growing", connect1="heights", connect2="tops", output=TIF)
# What each is: the stages, and the name of what is timed without it. If that is not said it
# is `nothing`, loaded or streaming as the plan says that the stage is.
STAGES = {
    "nothing": [stage("nothing", loop=True)],
    "nothing, streaming": [stage("nothing", stream=True)],
    "summarise": [stage("summarise", metrics=["z_mean", "z_max"])],
    "summarise, hard": [stage("summarise", zwbin=0.01, iwbin=1,
                              metrics=["z_median", "z_p95", "z_sd", "i_median"])],
    "info": [stage("info")],
    "filter": [stage("filter", filter="Classification == 2")],
    "edit_attribute": [stage("edit_attribute", attribute="Intensity", value=7)],
    "add_attribute": [stage("add_attribute", name="new", data_type="double",
                            description="new")],
    "add_rgb": [stage("add_rgb")],
    "remove_attribute": [stage("remove_attribute", name="Intensity")],
    "keep_attributes": [stage("keep_attributes", keep=["Intensity"])],
    "set_crs": [stage("set_crs", epsg=2949)],
    "stop_if": [stage("stop_if", condition="chunk_id_below", index=0)],
    "sort": [stage("sort")],
    "write_las": [stage("write_las", output="@OUT@.las")],
    "write_las, laz": [stage("write_las", output="@OUT@.laz")],
    "transform_with": [stage("load_matrix", matrix=MATRIX, uid="turn"),
                       stage("transform_with", connect="turn")],
    "rasterize": [HEIGHTS],
    "rasterize, mean": [stage("rasterize", res=1, method=["z_mean", "z_median"],
                              output=TIF)],
    "rasterize, hard": [stage("rasterize", res=0.25, window=3, output=TIF,
                              method=["z_median", "z_sd"])],
    "rasterize, fine": [FINE],
    "triangulate": [MESH | {"filter": "Classification == 2"}, ASKS],
    "triangulate, all": [MESH, ASKS],
    "rasterize a mesh": ([MESH, stage("rasterize", connect="mesh", res=1,
                                      output=TIF)], "triangulate, all"),
    "rasterize a mesh, hard": ([MESH, stage("rasterize", connect="mesh", res=0.1,
                                            output=TIF)], "triangulate, all"),
    "focal": ([HEIGHTS, stage("focal", connect="heights", size=3, output=TIF)], "rasterize"),
    "focal, hard": ([FINE, stage("focal", connect="heights", size=10, fun="median",
                                 output=TIF)], "rasterize, fine"),
    "pit_fill": ([HEIGHTS, stage("pit_fill", connect="heights", output=TIF)], "rasterize"),
    "pit_fill, hard": ([FINE, stage("pit_fill", connect="heights", lap_size=21, med_size=21,
                                    dil_radius=5, output=TIF)], "rasterize, fine"),
    "load_raster": [
        stage("load_raster", file="@RASTER@", uid="file"),
        stage("focal", connect="file", size=0, output=TIF)],
    "spikefree": [stage("spikefree", output=TIF)],
    "spikefree, hard": [stage("spikefree", res=0.1, freeze_distance=3, height_buffer=0.1,
                              output=TIF)],
    "classify_with_csf": [stage("classify_with_csf")],
    "classify_with_csf, hard": [stage("classify_with_csf", cloth_resolution=0.2,
                                      slope_smooth=True)],
    "classify_with_ptd": [stage("classify_with_ptd")],
    "classify_with_ptd, hard": [stage("classify_with_ptd", res=5, spacing=0.05,
                                      distance=3, angle=60)],
    "classify_with_ivf": [stage("classify_with_ivf")],
    "classify_with_ivf, hard": [stage("classify_with_ivf", res=0.1)],
    "classify_with_ipf": [stage("classify_with_ipf")],
    "classify_with_ipf, hard": [stage("classify_with_ipf", radius=3, n=500)],
    "classify_with_sor": [stage("classify_with_sor")],
    "classify_with_sor, hard": [stage("classify_with_sor", k=100)],
    "filter_grid": [stage("filter_grid", res=1)],
    "filter_grid, hard": [stage("filter_grid", res=0.05)],
    "sampling_pixel": [stage("sampling_pixel", res=1)],
    "sampling_pixel, hard": [stage("sampling_pixel", res=0.05, method="max")],
    "sampling_voxel": [stage("sampling_voxel", res=1)],
    "sampling_voxel, hard": [stage("sampling_voxel", res=0.05)],
    "sampling_poisson": [stage("sampling_poisson", distance=1)],
    "sampling_poisson, hard": [stage("sampling_poisson", distance=0.05)],
    "svd": [stage("svd", k=20, features="aps")],
    "svd, hard": [stage("svd", k=100, features="*")],
    "local_maximum": [TOPS],
    "local_maximum, hard": [TOPS | {"ws": 40, "min_height": 0}],
    "local_maximum, raster": ([HEIGHTS, TOPS | {"connect": "heights"}], "rasterize"),
    "local_maximum, raster, hard": ([FINE, TOPS | {"connect": "heights", "ws": 0.6,
                                                   "min_height": 0}], "rasterize, fine"),
    "region_growing": ([HEIGHTS, TOPS | {"connect": "heights"}, CROWNS],
                       "local_maximum, raster"),
    "region_growing, hard": ([FINE, TOPS | {"connect": "heights", "ws": 0.6, "min_height": 0},
                              CROWNS | {"th_tree": 0, "max_cr": 100}],
                             "local_maximum, raster, hard"),
    "random_walker": ([HEIGHTS, TOPS | {"connect": "heights"},
                       CROWNS | {"algoname": "random_walker"}], "local_maximum, raster"),
    "multichm": [stage("multichm", ws=5, output="@OUT@.geojson")],
    "keep_latest": [stage("keep_latest", res=5)],
    "neighborhood_metrics": ([HEIGHTS, TOPS | {"connect": "heights"},
                              stage("neighborhood_metrics", connect="tops", k=0, r=5,
                                    metrics=["z_mean", "z_p95"], output="@OUT@-of.geojson")],
                             "local_maximum, raster"),
    "neighborhood_metrics, hard": (
        [HEIGHTS, TOPS | {"connect": "heights"},
         stage("neighborhood_metrics", connect="tops", k=0, r=20, metrics=["z_mean", "z_p95"],
               output="@OUT@-of.geojson")], "local_maximum, raster"),
    "hulls": [stage("hulls", output="@OUT@.geojson")],
    "hulls, mesh": ([MESH, stage("hulls", connect="mesh", output="@OUT@.geojson")],
                    "triangulate, all"),
    "hulls, hard": ([MESH | {"max_edge": 0.3},
                     stage("hulls", connect="mesh", output="@OUT@.geojson")],
                    "triangulate, all"),
}


def stages_of(name):
    """What the pipeline of a name in the log has between its reader and `summarise`."""
    found = STAGES[name]
    return found[0] if isinstance(found, tuple) else found


NOTHING = ("nothing", "nothing, streaming")


def without(name, mode):
    """The name of what is timed without that stage."""
    found = STAGES[name]
    return found[1] if isinstance(found, tuple) else NOTHING[mode == "streaming"]


def write_las(path, points):
    """A LAS 1.2 file with points in format 1, whose coordinates are millimetres."""
    n = len(points[0])
    low, high = [min(axis) for axis in points], [max(axis) for axis in points]
    head = bytearray(227)
    head[:4] = b"LASF"
    head[24:26] = bytes([1, 2])
    struct.pack_into("<HIIBHI", head, 94, 227, 227, 0, 1, 28, n)
    struct.pack_into("<I", head, 111, n)
    struct.pack_into("<3d", head, 131, 0.001, 0.001, 0.001)
    limits = [v / 1000 for axis in range(3) for v in (high[axis], low[axis])]
    struct.pack_into("<6d", head, 179, *limits)
    record = struct.Struct("<iiiHBBbBHd")
    with path.open("wb") as file:
        file.write(head)
        part = bytearray()
        for i, (x, y, z) in enumerate(zip(*points)):
            part += record.pack(x, y, z, i % 1000, 0b1001, 2 if i % 3 == 0 else 1, 0, 0, 0, i)
            if len(part) > 1 << 22:
                file.write(part)
                part.clear()
        file.write(part)


def hard_cloud(kind, n):
    r = random.Random(5)
    side = int(1000 * math.sqrt(n / DENSITY))
    up = lambda: r.randrange(20_000)
    if kind == "lattice":
        cols = math.isqrt(n)
        xyz = [(150 * (i % cols), 150 * (i // cols), 100_000) for i in range(n)]
    elif kind == "cell":
        xyz = [(r.randrange(1000), r.randrange(1000), up()) for _ in range(n)]
    elif kind == "strip":
        xyz = [(r.randrange(10_000_000), r.randrange(1000), up()) for _ in range(n)]
    elif kind == "spots":
        xyz = []
        for i in range(n):
            far, angle = 5000 * math.sqrt(r.random()), r.random() * 2 * math.pi
            to = 7_071_000 * (i % 2) + 5000
            xyz.append((to + int(far * math.cos(angle)), to + int(far * math.sin(angle)), up()))
    else:
        xyz = [(r.randrange(side), r.randrange(side), up()) for _ in range(n)]
        if kind == "same":
            xyz[::2] = [(side // 2, side // 2, 5000)] * len(xyz[::2])
    return [array.array("i", axis) for axis in zip(*xyz)]


def eighths(path):
    """The rectangles that cut the box of a LAS file into two by four."""
    with path.open("rb") as file:
        x1, x0, y1, y0 = struct.unpack_from("<4d", file.read(227), 179)
    boxes = [(x0 + (x1 - x0) * i / 2, y0 + (y1 - y0) * j / 4,
              x0 + (x1 - x0) * (i + 1) / 2, y0 + (y1 - y0) * (j + 1) / 4)
             for i in range(2) for j in range(4)]
    return dict(zip(("xmin", "ymin", "xmax", "ymax"), map(list, zip(*boxes))))


def pipeline(files, stages, reader=None):
    return {"processing": {"ncores": 1}, "pipeline": [
        stage("build_catalog", files=files), stage("reader", **(reader or {})), *stages]}


def points_of(path):
    """The number of points that the header of a LAS 1.4 file says."""
    with path.open("rb") as file:
        head = file.read(255)
    return struct.unpack_from("<Q", head, 247)[0] or struct.unpack_from("<I", head, 107)[0]


def make(arguments):
    source = arguments.tile
    with open(source, "rb") as file:
        if file.read(26)[24:] != b"\1\4":
            sys.exit(f"{source} is not LAS 1.4: `make` needs a tile of that version")
    to = Path(arguments.directory)
    to.mkdir(parents=True, exist_ok=True)
    done = subprocess.run([LASRUST, "info", source, "--json"], check=True, capture_output=True,
                          text=True)
    found = json.loads(done.stdout)["sources"][0]
    low, high = found["bounds"][:2], found["bounds"][3:5]
    each = (high[0] - low[0]) * (high[1] - low[1]) / found["point_count"]
    middle = [(a + b) / 2 for a, b in zip(low, high)]
    for name, n in sorted(TILE_CLOUDS.items(), key=lambda item: -item[1]):
        path = to / f"{name}.las"
        half = math.sqrt(n * each) / 2
        # The points do not lie evenly: the square becomes that of the points it had.
        for _ in range(4):
            box = {"xmin": [middle[0] - half], "ymin": [middle[1] - half],
                   "xmax": [middle[0] + half], "ymax": [middle[1] + half]}
            run = pipeline(str(source), [stage("write_las", output=str(path))], box)
            (to / "make.json").write_text(json.dumps(run))
            subprocess.run([LASRUST, "run", to / "make.json", "--threads=8", "--memory=8G",
                            "--no-progress"], check=True, stdout=subprocess.DEVNULL)
            got = points_of(path)
            print(name, got)
            if abs(got / n - 1) < 0.02:
                break
            half *= math.sqrt(n / got)
        source = path
    for kind in HARD:
        for size, n in HARD_SIZES.items():
            write_las(to / f"{kind}-{size}.las", hard_cloud(kind, n))
    for path in sorted(to.glob("*.las")):
        run = pipeline(str(path), [stage("rasterize", res=1, method="max",
                                         output=str(path.with_suffix(".tif")))])
        (to / "make.json").write_text(json.dumps(run))
        subprocess.run([LASRUST, "run", to / "make.json", "--memory=8G"], check=True)


def free_memory():
    for line in Path("/proc/meminfo").read_text().splitlines():
        if line.startswith("MemAvailable"):
            return int(line.split()[1]) << 10
    raise RuntimeError("no MemAvailable")


TICK = os.sysconf("SC_CLK_TCK")


def threads_of(pid, seen):
    """Notes the processor time of each thread of a process that is there."""
    try:
        for task in Path(f"/proc/{pid}/task").iterdir():
            fields = (task / "stat").read_text().rsplit(")", 1)[1].split()
            seen[task.name] = (int(fields[11]) + int(fields[12])) / TICK
    except (OSError, IndexError):
        pass


class Runs:
    def __init__(self, arguments):
        self.arguments, self.directory = arguments, Path(arguments.directory).resolve()
        self.log = Path(arguments.log).open("a", encoding="utf-8")
        self.lock, self.running, self.stopped = threading.Lock(), set(), False

    def one(self, name, cloud, threads):
        with self.lock:
            while free_memory() < FREE + (4 << 30) and not self.stopped:
                time.sleep(2)
        if self.stopped:
            return
        # A name of its own: another run in this directory may have been killed.
        with tempfile.TemporaryDirectory(prefix="run-", dir=self.directory) as work:
            line = self.measured(name, cloud, threads, Path(work))
        with self.lock:
            if self.stopped:
                return
            self.log.write(json.dumps(line) + "\n")
            self.log.flush()
            print(name, cloud, threads, line["cpu"], line["peak"] >> 20, line["ended"],
                  flush=True)

    def stop(self):
        """Ends what runs. Its lines are not written: they would tell of a program killed."""
        self.stopped = True
        for process in list(self.running):
            process.kill()

    def measured(self, name, cloud, threads, work):
        source = self.directory / f"{cloud}.las"
        cut = eighths(source) if self.arguments.cut else None
        text = json.dumps(pipeline(str(source), stages_of(name) + [stage("summarise")], cut))
        text = text.replace("@OUT@", str(work / "o"))
        text = text.replace("@RASTER@", str(self.directory / f"{cloud}.tif"))
        (work / "p.json").write_text(text)
        options = [work / "p.json", f"--threads={threads}", "--memory=12G"]
        plan = subprocess.run([LASRUST, "plan", *options, "--json"], capture_output=True, text=True)
        said = json.loads(plan.stdout) if plan.returncode == 0 else {}

        def limits():
            seconds, most = self.arguments.seconds, self.arguments.gigabytes << 30
            resource.setrlimit(resource.RLIMIT_CPU, (seconds, seconds + 5))
            resource.setrlimit(resource.RLIMIT_DATA, (most, most))
            os.nice(self.arguments.nice)

        start, seen = time.monotonic(), {}
        with (work / "err").open("wb") as err:
            process = subprocess.Popen(
                [LASRUST, "run", *options, "--no-progress", "--report", work / "r.json"],
                stdout=subprocess.DEVNULL, stderr=err, preexec_fn=limits)
            self.running.add(process)
            if self.stopped:
                process.kill()
            while True:
                threads_of(process.pid, seen)
                pid, status, usage = os.wait4(process.pid, os.WNOHANG)
                if pid:
                    break
                time.sleep(0.02)
        self.running.discard(process)
        process.returncode = os.waitstatus_to_exitcode(status)
        seconds = time.monotonic() - start
        report = json.loads((work / "r.json").read_text()) if (work / "r.json").exists() else {}
        error = (work / "err").read_text(errors="replace").strip()
        return {
            "name": name, "cloud": cloud + (" cut" if cut else ""), "threads": threads,
            "cpu": round(usage.ru_utime + usage.ru_stime, 3), "wall": round(seconds, 3),
            "busiest": max(seen.values(), default=0), "peak": usage.ru_maxrss << 10,
            "planned": said.get("estimate", {}).get("largest_memory"),
            "mode": said.get("mode"), "points": said.get("estimate", {}).get("points_kept"),
            "stages": [[s["stage"], round(s["seconds"], 3)] for s in report.get("stages", [])],
            "ended": process.returncode, "error": error[-300:], "load": os.getloadavg()[0],
            "at": time.strftime("%Y-%m-%dT%H:%M:%SZ", time.gmtime()),
        }


def run(arguments):
    names = arguments.stages or list(STAGES)
    unknown = [name for name in names if name not in STAGES]
    if unknown:
        sys.exit(f"no such stage: {unknown}")
    others = [STAGES[name][1] for name in names if isinstance(STAGES[name], tuple)]
    names = list(dict.fromkeys([*NOTHING, *others, *names]))
    clouds = arguments.clouds or [*TILE_CLOUDS, *(f"{k}-{s}" for k in HARD for s in HARD_SIZES)]
    runs = Runs(arguments)
    # The largest at last, each beside others of its kind.
    jobs = [(name, cloud, threads) for _ in range(arguments.rounds) for threads in arguments.threads
            for cloud in clouds for name in names]
    with ThreadPoolExecutor(arguments.together) as pool:
        try:
            for done in [pool.submit(runs.one, *job) for job in jobs]:
                done.result()
        except BaseException:
            runs.stop()
            pool.shutdown(wait=False, cancel_futures=True)
            raise


def pairs(arguments):
    directory = Path(arguments.directory).resolve()
    cloud, processor = arguments.cloud, max(os.sched_getaffinity(0))

    def seconds(program, text, work):
        (work / "p.json").write_text(text)
        before = resource.getrusage(resource.RUSAGE_CHILDREN)
        subprocess.run([program, "run", work / "p.json", "--threads=1", "--memory=12G",
                        "--no-progress"], check=True, stdout=subprocess.DEVNULL,
                       stderr=subprocess.PIPE, text=True,
                       preexec_fn=lambda: os.sched_setaffinity(0, [processor]))
        after = resource.getrusage(resource.RUSAGE_CHILDREN)
        return after.ru_utime + after.ru_stime - before.ru_utime - before.ru_stime

    failed = False
    for name in arguments.stages or list(STAGES):
        times = [], []
        with tempfile.TemporaryDirectory(prefix="run-", dir=directory) as work:
            text = json.dumps(pipeline(str(directory / f"{cloud}.las"),
                                       stages_of(name) + [stage("summarise")]))
            text = text.replace("@OUT@", str(Path(work) / "o"))
            text = text.replace("@RASTER@", str(directory / f"{cloud}.tif"))
            try:
                for turn in range(arguments.rounds):
                    for which in (0, 1) if turn % 2 == 0 else (1, 0):
                        program = Path(arguments.programs[which]).resolve()
                        times[which].append(seconds(program, text, Path(work)))
            except subprocess.CalledProcessError as error:
                print(f"{name}: {program} failed: {error.stderr.strip()}", flush=True)
                failed = True
                continue
        one, two = map(median, times)
        print(f"{two / one:.2f}  {one:.2f}  {two:.2f}  {name}", flush=True)
    if failed:
        sys.exit(1)


def exponent(small, large, points):
    if min(small, large) <= 0.05:
        return None
    return math.log(large / small) / math.log(points[1] / points[0])


def tables(arguments):
    lines = [json.loads(line) for line in Path(arguments.log).read_text().splitlines()]
    runs = {}
    for line in lines:
        runs.setdefault((line["name"], line["cloud"], line["threads"]), []).append(line)

    def of(name, cloud, threads, what):
        found = [line for line in runs.get((name, cloud, threads), []) if line["ended"] == 0]
        return median(line[what] for line in found) if found else None

    def own(name, cloud, threads, what="cpu"):
        """The time of the stage without that of what it is compared with."""
        whole = of(name, cloud, threads, what)
        if whole is None or name in NOTHING:
            return whole
        less = of(without(name, runs[name, cloud, threads][0]["mode"]), cloud, threads, what)
        return None if less is None else whole - less

    def text(value, digits=1):
        return "" if value is None else f"{value:.{digits}f}"

    def failed(name, cloud, threads):
        found = runs.get((name, cloud, threads), [])
        if not found or any(line["ended"] == 0 for line in found):
            return None
        line = found[0]
        if line["ended"] in (-24, -9):
            return f"> {line['cpu']:.0f}"
        return "memory" if "memory" in line["error"] or line["ended"] == -6 else "error"

    def gigabytes(value):
        return "" if value is None else f"{value / 1e9:.2f}"

    small, middle, large = TILE_CLOUDS
    print("| Stage | 0.5 | 2 | 8 | share of the run | exp. 0.5-2 | exp. 2-8 | 8 threads: cpu "
          "| threads, run | GB at 8 | plan | GB at 8, 8 threads | runs | load |\n"
          + "|---" * 14 + "|")
    for name in STAGES:
        if not any((name, cloud, 1) in runs for cloud in TILE_CLOUDS):
            continue
        t = [own(name, cloud, 1) for cloud in TILE_CLOUDS]
        points = [of(name, cloud, 1, "points") for cloud in TILE_CLOUDS]
        grows = [exponent(t[i], t[i + 1], points[i:i + 2]) if None not in t[i:i + 2] else None
                 for i in range(2)]
        many, alone = own(name, large, 8), of(name, large, 1, "cpu")
        whole, busiest = of(name, large, 8, "cpu"), of(name, large, 8, "busiest")
        cells = [failed(name, cloud, 1) or text(value, 2) for cloud, value in zip(TILE_CLOUDS, t)]
        print("|", " | ".join([
            f"`{name.split(',')[0]}`" + "".join("," + rest for rest in name.split(",")[1:]),
            *cells, f"{100 * t[2] / alone:.0f} %" if t[2] is not None and alone else "",
            text(grows[0], 2), text(grows[1], 2), text(many, 2),
            text(whole / busiest if whole and busiest else None),
            gigabytes(of(name, large, 1, "peak")), gigabytes(of(name, large, 1, "planned")),
            gigabytes(of(name, large, 8, "peak")), str(len(runs.get((name, large, 1), []))),
            text(median(line["load"] for cloud in TILE_CLOUDS for threads in (1, 8)
                        for line in runs.get((name, cloud, threads), [])), 0)]), "|")
    print("\nOwn processor time on 1 million points and its exponent from 0.25 million; "
          "and the most memory by the plan, where it is more.\n")
    print("| Stage |", " | ".join(f"`{kind}`" for kind in HARD), "|\n" + "|---" * (len(HARD) + 1)
          + "|")
    for name in STAGES:
        if not any((name, f"{kind}-1", 1) in runs for kind in HARD):
            continue
        cells = []
        for kind in HARD:
            a, b = (f"{kind}-{size}" for size in HARD_SIZES)
            bad = failed(name, b, 1)
            if bad:
                cells.append(bad + (" (" + failed(name, a, 1) + ")" if failed(name, a, 1) else
                                    f" ({text(own(name, a, 1), 2)})"))
                continue
            low, high = own(name, a, 1), own(name, b, 1)
            if high is None:
                cells.append("")
                continue
            grows = exponent(low, high, list(HARD_SIZES.values())) if low is not None else None
            peak, plan = of(name, b, 1, "peak"), of(name, b, 1, "planned")
            over = peak / plan if plan and peak > 1.1 * plan + 50e6 else None
            cells.append(text(high, 2) + (f" ({grows:.2f})" if grows is not None else "")
                         + (f", {over:.1f} × plan" if over else ""))
        print(f"| {name} |", " | ".join(cells), "|")


def main():
    parser = argparse.ArgumentParser(
        description=__doc__, formatter_class=argparse.RawDescriptionHelpFormatter)
    of = parser.add_subparsers(dest="what", required=True)
    one = of.add_parser("make")
    one.add_argument("directory")
    one.add_argument("tile")
    one = of.add_parser("run")
    one.add_argument("directory")
    one.add_argument("log")
    one.add_argument("--clouds", nargs="+")
    one.add_argument("--stages", nargs="+")
    one.add_argument("--threads", nargs="+", type=int, default=[1, 8])
    for name, default in (("rounds", 1), ("seconds", 600), ("gigabytes", 16), ("together", 1),
                          ("nice", 0)):
        one.add_argument(f"--{name}", type=int, default=default)
    one.add_argument("--cut", action="store_true")
    of.add_parser("tables").add_argument("log")
    one = of.add_parser("pairs")
    one.add_argument("directory")
    one.add_argument("programs", nargs=2)
    one.add_argument("--cloud", default="tile-2")
    one.add_argument("--stages", nargs="+")
    one.add_argument("--rounds", type=int, default=5)
    arguments = parser.parse_args()
    # As Ctrl-C: what runs is ended, and its directory removed.
    signal.signal(signal.SIGTERM, lambda *_: sys.exit("ended by a signal"))
    {"make": make, "run": run, "tables": tables, "pairs": pairs}[arguments.what](arguments)


if __name__ == "__main__":
    main()
