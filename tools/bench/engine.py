#!/usr/bin/env python3
"""Measures the engine beside lasR, and prints the tables of docs/benchmarks.md.

    tools/bench/engine.sh OUT [TILES]
    python3 tools/bench/engine.py run LOG [--parts tile tiles memory most split fine beyond small look]
        [--rounds 7] [--threads 1 4 8 16] [--data DIRECTORY] [--cpus LIST] [--octree FILE]
    python3 tools/bench/engine.py octree FILE [--data DIRECTORY]
    python3 tools/bench/engine.py cut TO [--data DIRECTORY]
    python3 tools/bench/engine.py tables LOG [--all-rounds] [TABLE ...]

`cut` makes the tiles for a trial, the first million points of each, in a new directory.

engine.sh is the measurement of record: it builds, runs every part and prints the
tables. The rest is for trials and for a part of it.

`run` adds a line of JSON for each process to LOG. It needs the release builds of
the examples `run` of lasrust-engine and `readers` of lasrust-io, the four benchmark
tiles in DIRECTORY, on a memory file system for a measurement of record, and docker
with the image of tools/reference for lasR (tools/bench/engine.R):

    cargo build --release -p lasrust-engine --example run --example split -p lasrust-io --example readers
    sg docker -c 'python3 tools/bench/engine.py run NAME.log --data /dev/shm/tiles'

Before anything is timed it checks that both give the same points: the number of
core and of buffer points, the sums of their coordinates and how many are of class
2; and that the engine gives them in the same order with the fewest and the most
threads, one tile with each number of them, by a sum of every value of every point
with its place. A timed run of the engine with another number of points ends the
script.

The parts, each in rounds that run every process once, one after the other, so
that what is compared ran at nearly the same time:

- tile: one tile, loaded and streaming: lasR's `nothing`, on N CPUs and on N + 1, the
  engine, and the engine with X, Y, Z and the classification alone
  (QR-1, QR-2);
- tiles: four tiles, by file, by file with a buffer of 20 m, and by a grid of
  250 m with one of 10 m: the engine, and lasR for those by file, with 8 threads,
  on 8 CPUs and on 9.
  lasR has an index of each file for the buffer, made before anything is timed.
  In the first three rounds it also runs them, the grid and the squares of `fine` with 8
  chunks at once (`concurrent_files`): which of its strategies is the faster over
  several files depends on them;
- most: the grid by the most chunks that run at once and by the memory for points
  that wait (D214, OQ-193), with 4 and 16 threads;
- split: the four tiles as one COPC file, whose chunk is cut into pieces of 2, 8 and 32
  million points at most (EN-12, OQ-7), with 4 and 16 threads: a DTM, and the noise of
  `classify_with_sor` with a raster of what is left. The stages run here, by the example
  `split` of lasrust-engine, since no option of `lasrust` sets the target. FILE is made
  beforehand, at any hour, by `octree`, in some ten minutes, with 25 GB of memory;
- memory: the peak of the process on the four tiles beside a budget of 4 GiB and
  beside what was estimated, with 16 threads, in five runs (QR-7);
- fine: squares of 20 m with a buffer of 5 m, by the budget: what does not fit in
  the memory for points that wait is decoded again, and is counted;
- beyond: the four tiles as one loaded chunk, by the budget: beyond it, a chunk has
  fewer units in work at once (EN-26);
- small: 10,000 files of 1,000 points, by file, there beside lasR, with a buffer,
  and by a grid;
- look: a query of 2 % and one of 35 % of a tile, with and without the look at X and
  Y before a piece is decoded (IO-49), on one thread; and the same over 2.5 million
  points of it whose pieces each lie everywhere, so that no look spares anything.

N threads run on N CPUs, those of tools/bench/readers.sh. lasR's N workers and its main
thread run on N + 1 too, `lasr-spare`, as in P1-11: a target is met when it is met
against both. Every second round runs in the opposite order. What disturbed a process
is told as in readers.sh, also that a run on one thread waited for its CPU: a round
counts for a ratio when neither process was disturbed. A peak counts whatever disturbed
the process. lasR and the engine each run once over the same small file, untimed, before
a process times anything.

A part with a target ends when in LEAST rounds, five, no process was disturbed, after
--rounds at the latest. What disturbed a process is told by limits that were set before
anything was measured (tools/bench/readers.py), and never by its time beside others; the
tables say how many rounds were thrown away, and why. --lean leaves out what no target
asks for: lasR's streaming run of one tile. --checked LOG takes the comparison of the
points from the log of an earlier run, which may have been made at any hour: of the same
commit, over the same tiles.

    CPUS=$(python3 tools/bench/machine.py cpus 8) ROUNDS=0 NO_REPLAY=1 PARTS="tile tiles" \\
        tools/bench/engine.sh CHECK

There is no verdict without a comparison that passed, on CPUs given with --cpus, with
--all-rounds, or when fewer than five rounds count; the tables say which it was.
Before it begins, and before each part, it waits until others keep fewer than
QUIET CPUs busy, for PATIENCE seconds at most, and then ends: without --cpus it
does not measure on a machine that others use. A process that takes LIMIT seconds
hangs: it is ended, its part is given up, which the tables say, and the next begins.
"""

import argparse
import contextlib
import hashlib
import json
import os
import resource
import shutil
import signal
import struct
import subprocess
import sys
import tempfile
import threading
import time
from functools import partial
from pathlib import Path
from statistics import median

import machine
import readers
from readers import table

ROOT = Path(__file__).resolve().parents[2]
TARGET = Path(os.environ.get("CARGO_TARGET_DIR", ROOT / "target")) / "release/examples"
IMAGE = os.environ.get("LASR_IMAGE", "lasr-rs-reference:c16f7aa9")
TILES = [f"USGS_LPC_CA_NorthCoastRanges_B23_{name}.laz"
         for name in ("502378", "502379", "503378", "503379")]
PARTS = ("tile", "tiles", "memory", "most", "split", "fine", "beyond", "small", "look")
# The time to wait until others keep fewer than QUIET CPUs busy, over WATCH seconds.
QUIET, WATCH, PATIENCE = machine.QUIET, machine.WATCH, 600
# The seconds after which a process hangs: many times what the longest of them takes.
LIMIT = int(os.environ.get("LIMIT", 3300))
# The scale of the tiles, whose offsets are 0.
SCALE = 0.01
# The memory of QR-7: the budget in MiB, and how much of it the process may take.
BUDGET, OVER = 4096, 1.15
# The threads with which QR-6 and QR-7 are judged. Fewer take less memory.
MOST = 16
# What the sum of a coordinate may be off by, in metres, since R adds it up in floating
# point: less than the coordinate of any one point.
ROUNDED = 1

ALL = {"algoname": "write_las", "output": "/nowhere/*_all.las", "keep_buffer": True}
LOADS = {"algoname": "summarise", "metrics": ["z_p50"]}
GROUND = {"filter": "Classification == 2"}
# The stages by what they need: every attribute, or X, Y, Z and the classification,
# as a triangulation or a `max` raster of the ground; loaded or streaming.
STAGES = {
    "load": [ALL, LOADS],
    "stream": [ALL],
    # Not `LOADS`, which also reads the intensity, the returns and two flags.
    "load-zc": [{"algoname": "triangulate", "max_edge": 0, "use_attribute": "Z"} | GROUND],
    "stream-zc": [{"algoname": "rasterize", "res": 1, "window": 1, "method": ["max"],
                   "output": "/nowhere/*_max.tif"} | GROUND],
}
# Buffer and chunk, in metres.
CUTS = {"file": (0, 0), "buffer": (20, 0), "grid": (10, 250), "fine": (5, 20), "one": (0, 100_000)}
# What the part split runs: the triangulation of the ground loads, and the noise needs a
# buffer. The most points of a piece.
OF_SPLIT = {
    "dtm": [{"algoname": "triangulate", "uid": "ground", "filter": "Classification %in% 2 9",
             "max_edge": 0, "use_attribute": "Z"},
            {"algoname": "rasterize", "connect": "ground", "res": 1, "output": "@OUT@/made.tif"}],
    "noise": [{"algoname": "classify_with_sor", "k": 8, "m": 6, "class": 18},
              {"algoname": "rasterize", "res": 1, "window": 1, "method": ["max"],
               "filter": "Classification != 18", "output": "@OUT@/made.tif"}],
}
TARGETS = (2, 8, 32)
# Those of the part tiles.
COARSE = ("file", "buffer", "grid")
# What warms the engine up: lasR's small example, which warms lasR up.
SMALL = ROOT / "tests/data/lasr/las14_pdrf6.laz"


def in_turn(n: int, steps: list) -> None:
    """Runs what a round has, every second round from its end, so that none always
    follows the same one."""
    for step in steps if n % 2 else reversed(steps):
        step()


class Hung(TimeoutError):
    """A process that did not end in time."""


def in_time(command: list) -> list:
    """A command in a container that is ended there, and the container with it."""
    return ["timeout", "-k", "30", str(LIMIT), *command]


def finished(command: list, **options):
    """Runs a command, and ends it when it hangs: one in a container a little later
    than `in_time`, for when docker is what hangs."""
    limit = LIMIT + 120 if "docker" in command else LIMIT
    try:
        with machine.container(command) as named:
            done = subprocess.run(named, timeout=limit, **options)
    except subprocess.TimeoutExpired:
        raise Hung(f"no end after {limit} s: {' '.join(command)}") from None
    if done.returncode == 124 and "docker" in command:
        raise Hung(f"no end after {LIMIT} s: {' '.join(command)}")
    return done


def measured(command: list) -> tuple:
    """Runs a command as `finished` does, and gives with it the most memory in MiB that its
    process had resident until its end, as the system counts it: what the program says of
    itself may leave its end out. A process begins as a copy of this one, whose own peak
    counts for it: that is set back before. The third value is whether the figure is an upper
    bound alone, since it is no more than what this script held. Of a container it is docker's."""
    limit = LIMIT + 120 if "docker" in command else LIMIT
    with machine.container(command) as named, tempfile.TemporaryFile("w+", errors="replace") as out, \
            tempfile.TemporaryFile("w+", errors="replace") as err:
        floor = held()
        process = subprocess.Popen(named, stdout=out, stderr=err)
        hung = threading.Event()
        timer = threading.Timer(limit, lambda: (hung.set(), os.kill(process.pid, signal.SIGKILL)))
        timer.start()
        try:
            _, status, used = os.wait4(process.pid, 0)
        except BaseException:
            machine.stopping()
            process.kill()
            process.wait()
            raise
        finally:
            timer.cancel()
        process.returncode = os.waitstatus_to_exitcode(status)
        texts = [(f.seek(0), f.read())[1] for f in (out, err)]
        if hung.is_set():
            raise Hung(f"no end after {limit} s: {' '.join(map(str, command))}")
    if process.returncode == 124 and "docker" in command:
        raise Hung(f"no end after {LIMIT} s: {' '.join(map(str, command))}")
    most = used.ru_maxrss / 1024
    return subprocess.CompletedProcess(command, process.returncode, *texts), most, most <= floor + NEAR


# What sets back the peak of this process, which not every system allows, and the MiB by
# which its memory may differ until another process has begun.
RESET, NEAR = Path("/proc/self/clear_refs"), 4


def held() -> float:
    """The MiB that count for the next process: what this one holds, or the most that it
    ever held where that cannot be set back."""
    with contextlib.suppress(OSError):
        RESET.write_text("5", "utf-8")
    line = next(line for line in Path("/proc/self/status").read_text("utf-8").splitlines()
                if line.startswith("VmHWM:"))
    return int(line.split()[1]) / 1024


def docker_answers() -> bool:
    command = ["docker", "run", "--rm", "--network", "none", IMAGE, "true"]
    try:
        with machine.container(command) as named:
            return subprocess.run(named, timeout=180, check=False).returncode == 0
    except subprocess.TimeoutExpired:
        return False


def each_part(bench, names: list, do, without_docker: tuple) -> None:
    """Does each part. One in which something hangs is given up."""
    for name in names:
        if not bench.cpus_given:
            wait_for_quiet()
        try:
            if name not in without_docker and not docker_answers():
                raise Hung("docker starts no container")
            do(name)
        except Hung as why:
            bench.write({"part": "given up", "of": name, "why": str(why)})
            print(f"{name}: GIVEN UP, {why}", file=sys.stderr)


class Bench:
    """Runs processes, and writes what each gave to the log."""

    def __init__(self, arguments):
        self.log = Path(arguments.log).open("x", encoding="utf-8")
        self.data = Path(arguments.data).resolve()
        self.tiles = [str(self.data / name) for name in TILES]
        self.rounds = arguments.rounds
        # The numbers of threads that the targets name, as far as the machine has CPUs.
        self.threads = arguments.threads or machine.rows(readers.JUDGED, machine.order()["logical"])
        self.cpus_given, self.lean = arguments.cpus, arguments.lean
        # The processes that were disturbed, by part and round.
        self.had = {}
        self.cpus = {}
        # The core and buffer points of each case, which every run must give.
        self.points = {}
        octree = getattr(arguments, "octree", None)  # engine.py alone has it
        self.octree = octree and Path(octree).resolve()
        self.work = Path(tempfile.mkdtemp(prefix="engine-", dir=self.data))

    def of_threads(self, threads: int) -> str:
        """The CPUs of a number of threads."""
        if self.cpus_given:
            return self.cpus_given
        if threads not in self.cpus:
            out = subprocess.run(
                [ROOT / "tools/bench/readers.sh", "-", "-", "-"], check=True, text=True,
                capture_output=True, env=os.environ | {"PARTS": "sets", "THREADS": str(threads)})
            self.cpus[threads] = out.stdout.split("cpus=")[1].split()[0]
        return self.cpus[threads]

    def process(self, command: list, threads: int, read=None, cpus=None, **what) -> dict:
        """Runs a command on `cpus`, or on those of `threads`, and logs its line RESULT
        with what else the machine did. `read` gives the fields, and says what a failure
        is, for a program without such a line: from the process, its seconds and
        those of its CPUs."""
        used = cpus or self.of_threads(threads)
        before, start = cpu_times(), time.monotonic()
        own = children()
        done, most, is_bound = measured(command_on(used, command))
        seconds = time.monotonic() - start
        after, own = cpu_times(), children() - own
        fields = {}
        for line in (done.stdout + done.stderr).splitlines():
            word, _, rest = line.partition(" ")
            if word in ("RESULT", "CHECK"):
                # The last RESULT of several: what came before warmed up.
                fields |= dict(part.split("=", 1) for part in rest.split() if "=" in part)
            elif word == "CONTAINER":
                own += float(rest) / 1e6
            elif line.startswith("warning:"):
                fields["warning"] = line
        if read:
            fields |= read(done, seconds, own)
        elif done.returncode != 0 or not fields:
            sys.exit(f"{command}: {done.stdout}{done.stderr}")
        if "docker" not in command:
            # Of lasR it is R that asks the system, after the run.
            fields |= {"peak_mib": most, "peak_is_bound": is_bound}
        steal = [100 * (after[cpu][1] - before[cpu][1]) / seconds for cpu in expand(used)]
        busy = sum(after[cpu][0] - before[cpu][0] for cpu in after)
        entry = what | {"threads": threads, "fields": fields, "at": time.strftime("%FT%TZ", time.gmtime()),
                        "watch": {"steal_pct": max(steal), "foreign_cpus": (busy - own) / seconds}}
        self.write(entry)
        if "round" in entry:
            self.had.setdefault(entry["part"], {}).setdefault(entry["round"], []).append(bool(disturbed_by(entry)))
        return entry

    def enough(self, part: str) -> bool:
        """Whether so many rounds had no disturbed process that a verdict needs no more."""
        rounds = self.had.get(part, {}).values()
        if sum(not any(one) for one in rounds) < readers.LEAST:
            return False
        self.write({"part": "enough", "of": part, "rounds": len(rounds)})
        return True

    def write(self, entry: dict) -> None:
        print(json.dumps(entry), file=self.log, flush=True)

    def pipeline(self, name: str, files: list, stages: str, cut: tuple, query: dict) -> Path:
        path = self.work / f"{name}-{stages}.json"
        catalog = {"algoname": "build_catalog", "files": files, "buffer": cut[0], "chunk": cut[1]}
        all_stages = [catalog, {"algoname": "reader", **query}, *STAGES[stages]]
        path.write_text(json.dumps({"pipeline": all_stages}), "utf-8")
        return path

    def engine(self, name: str, files: list, stages: str, cut: str, threads: int, *options,
               query=None, **what):
        path = self.pipeline(name, files, stages, CUTS[cut], query or {})
        warm = self.pipeline("warm", [str(SMALL)], stages, CUTS["file"], {})
        command = [TARGET / "run", path, f"threads={threads}", f"warm={warm}", *options]
        run = self.process(command, threads, who="engine", case=f"{name}-{stages}", **what)
        points = [run["fields"][key] for key in ("core", "buffer")]
        if self.points.setdefault(name, points) != points:
            sys.exit(f"{command}: {points} points, and before {self.points[name]}")
        return run

    def lasr(self, name: str, files: list, case: str, cut: str, threads: int, how="time",
             spare=False, **what):
        """`spare` gives its main thread a CPU beside those of its workers."""
        cpus = self.of_threads(threads + spare)
        command = ["docker", "run", "--rm", "--network", "none", "--user",
                   f"{os.getuid()}:{os.getgid()}", "-e", "HOME=/tmp"]
        if how == "check":
            # What callbacks return for several chunks is not safe from the garbage
            # collector of R in lasR v0.23, which then ends with an error: it is to
            # begin only at 12 GB, more than the points of the four tiles are in R.
            command += ["-e", "R_VSIZE=12G", "-e", "R_NSIZE=20M"]
        # With a buffer lasR writes an index beside each file that has none, and uses
        # it from then on. The engine is not to find it.
        own = self.work / "lasr"
        own.mkdir(exist_ok=True)
        for path in map(Path, files):
            if not (own / path.name).exists():
                os.link(path, own / path.name)
        files = [own / Path(path).name for path in files]
        command += ["--mount", f"type=bind,src={own},dst={own}"]
        command += ["--mount", f"type=bind,src={ROOT / 'tools/bench'},dst={ROOT / 'tools/bench'},readonly"]
        command += [IMAGE, "bash", "-c",
                    '"$@"; status=$?; sed -n "s/^usage_usec/CONTAINER/p" /sys/fs/cgroup/cpu.stat; '
                    "exit $status", "lasr", *in_time(
                        ["taskset", "-c", cpus, "Rscript",
                         ROOT / "tools/bench/engine.R", "/opt/lasr/rlib", how, threads, case,
                         *CUTS[cut], *files])]
        return self.process(command, threads, cpus=cpus, who="lasr-spare" if spare else "lasr",
                            case=f"{name}-{case.split(':')[0]}", **what)

    def doubled(self, files: list) -> dict:
        """The points that lasR gives twice in a run by file, since they lie on an edge
        where two files touch (tools/bench/doubled.py). It takes minutes."""
        command = ["docker", "run", "--rm", "--network", "none", "--user",
                   f"{os.getuid()}:{os.getgid()}"]
        for path in (self.data, ROOT / "tools/bench"):
            command += ["--mount", f"type=bind,src={path},dst={path},readonly"]
        command += [IMAGE, *in_time(["taskset", "-c", self.of_threads(4), "python3",
                                     ROOT / "tools/bench/doubled.py", *files])]
        return self.process(command, 4, who="las2las", case="doubled", part="check")["fields"]

    def index(self, tiles=None, cut="buffer") -> None:
        """Has lasR make its index of each tile, which it does in the first run with a
        buffer, so that no timed run does."""
        tiles = tiles or self.tiles
        self.lasr("index", tiles, "stream", cut, 8, part="index")
        if missing := [path for path in map(Path, tiles)
                       if not (self.work / "lasr" / path.name).with_suffix(".lax").exists()]:
            sys.exit(f"lasR made no index of {missing}")

    def readers(self, threads: int, variant: str, **what):
        """The readers alone. They check their points against a reference that is not
        there, and give the number that they read."""
        command = [TARGET / "readers", self.tiles[0], "--threads", threads, "--reps", 1,
                   "--warmup", 0, "--variants", f"{variant}-all", "--reference", self.reference()]
        entry = self.process(command, threads, who="readers", case=f"tile-{variant}", **what)
        return entry

    def las2las(self, source, to: Path) -> Path:
        """Makes a file with LAStools, unless it is there."""
        if not to.exists():
            finished(
                ["docker", "run", "--rm", "--network", "none", "--user",
                 f"{os.getuid()}:{os.getgid()}", "--mount",
                 f"type=bind,src={self.data},dst={self.data}", IMAGE,
                 *in_time(["/usr/local/bin/las2las", "-i", str(source), "-o", str(to)])],
                check=True, capture_output=True)
        return to

    def reference(self) -> Path:
        """The records of the first tile, as LAStools gives them."""
        return self.las2las(self.tiles[0], self.data / (TILES[0][:-4] + ".las"))

    def mixed(self) -> Path:
        """2.5 million points of the first tile, each piece from all over it."""
        plain, count = self.work / "mixed.las", 2_500_000
        if not plain.exists():
            with self.reference().open("rb") as file:
                head = bytearray(file.read(375))
                start, size = struct.unpack("<I", head[96:100])[0], struct.unpack("<H", head[105:107])[0]
                all_points = struct.unpack("<Q", head[247:255])[0]
                file.seek(0)
                head = bytearray(file.read(start))
                file.seek(start)
                records = file.read(all_points * size)
            step = max(all_points // count, 1)
            places = [i for first in range(0, step * 100, step) for i in range(first, all_points, step * 100)]
            places = places[:count]
            # The counts of the points, of all returns and of each; las2las makes the last anew.
            struct.pack_into("<I", head, 107, 0)
            struct.pack_into("<Q", head, 247, len(places))
            # No extended records follow.
            struct.pack_into("<QI", head, 235, 0, 0)
            plain.write_bytes(bytes(head) + b"".join(records[i * size:(i + 1) * size] for i in places))
        return self.las2las(plain, self.work / "mixed.laz")


def disturbed_by(entry: dict) -> str:
    """What others did beside a process, when that is too much for its time to count."""
    watch = entry["watch"]
    fields = entry["fields"]
    if entry["threads"] == 1 and "cpu_s" in fields and ("wall_s" in fields or "median_s" in fields):
        if wall(entry) - float(fields["cpu_s"]) > readers.WAIT * wall(entry) + readers.ROUNDING:
            return "it waited for its CPU"
    if watch["steal_pct"] > readers.STEAL:
        return "the hypervisor took its CPU"
    limit = readers.FOREIGN + readers.FOREIGN_PER_THREAD * entry["threads"]
    return "others used the machine" if abs(watch["foreign_cpus"]) > limit else ""


def command_on(cpus: str, command: list) -> list:
    return ["taskset", "-c", cpus, *map(str, command)]


def wait_for_quiet() -> None:
    """Ends the script when others go on using the machine."""
    until = time.monotonic() + PATIENCE
    while True:
        before, start = cpu_times(), time.monotonic()
        time.sleep(WATCH)
        after, seconds = cpu_times(), time.monotonic() - start
        busy = sum(after[cpu][0] - before[cpu][0] for cpu in after) / seconds
        if busy < QUIET:
            return
        if time.monotonic() > until:
            sys.exit(f"not measured: others keep {busy:.1f} CPUs busy, and {QUIET} is the most")
        print(f"waiting: others keep {busy:.1f} CPUs busy", file=sys.stderr)


def expand(cpus: str) -> list:
    """The CPUs of a list such as 0-2,6."""
    found = []
    for part in cpus.split(","):
        first, _, last = part.partition("-")
        found += range(int(first), int(last or first) + 1)
    return found


def cpu_times() -> dict:
    """The seconds for which each CPU was busy, and stolen."""
    times, tick = {}, os.sysconf("SC_CLK_TCK")
    for line in Path("/proc/stat").read_text("utf-8").splitlines():
        name, *fields = line.split()
        if name.startswith("cpu") and name != "cpu":
            t = [int(f) / tick for f in fields]
            times[int(name[3:])] = (t[0] + t[1] + t[2] + t[5] + t[6], t[7])
    return times


def children() -> float:
    used = resource.getrusage(resource.RUSAGE_CHILDREN)
    return used.ru_utime + used.ru_stime


def same_points(bench: Bench, parts: list) -> None:
    """Both give the same points, and the engine in the same order whatever the
    threads. In a run by file lasR gives a point where two files touch to both."""
    cases, whole = [("tile", bench.tiles[:1], "file")] if "tile" in parts else [], None
    if set(parts) & {"tiles", "most", "memory"}:
        cases += [(cut, bench.tiles, cut) for cut in COARSE]
        twice = bench.doubled(bench.tiles)
    for name, files, cut in cases:
        found = {}
        for stages in ("load", "stream"):
            for threads in bench.threads if name == "tile" else {min(bench.threads), max(bench.threads)}:
                run = bench.engine(name, files, stages, cut, threads, "check=yes", part="check")
                found[stages, threads] = run["fields"]
        known = next(iter(found.values()))
        for of, fields in found.items():
            for key in ("core", "buffer", "sum", "stored", "ground"):
                if fields[key] != known[key]:
                    sys.exit(f"{name} {of}: {key} is {fields[key]}, and was {known[key]}")
        # By a grid lasR reads each file whole for each chunk: its core points are held
        # against those by file, which are lasR's.
        if cut == "grid":
            for key in ("core", "stored", "ground"):
                if known[key] != whole[key]:
                    sys.exit(f"{name}: {key} is {known[key]}, and by file {whole[key]}")
            bench.write({"part": "same", "of": name})
            continue
        whole = known if cut == "file" else whole
        run = bench.lasr(name, files, "load", cut, max(bench.threads), "check", part="check")
        fields = run["fields"]
        ours = [int(known["core"]) + int(known["buffer"]), int(known["core"]), int(known["ground"])]
        stored = [int(a) for a in known["stored"].split(",")]
        if len(files) > 1:
            # With a buffer it is one of those points of the buffer that is core.
            more = int(twice["doubled"])
            ours = [ours[0] + (more if cut == "file" else 0), ours[1] + more,
                    ours[2] + int(twice["doubled_ground"])]
            stored = [a + int(b) for a, b in zip(stored, twice["stored"].split(","))]
            each = [int(a) + int(b) for a, b in zip(*(twice[key].split(",") for key in ("own", "into")))]
            if each != [int(a) for a in fields["chunks"].split(",")]:
                sys.exit(f"{name}: lasR's chunks have {fields['chunks']} points, and not {each}: {twice}")
        theirs = [int(fields[key]) for key in ("all", "core", "ground")]
        sums = zip(stored, (fields[key] for key in "xyz"))
        if ours != theirs or any(abs(a * SCALE - float(b)) > ROUNDED for a, b in sums):
            sys.exit(f"{name}: lasR gives other points: {fields}, and not {ours} of {known}")
        bench.write({"part": "same", "of": name})
        print(f"{name}: the points of lasR, in one order", file=sys.stderr)


def tile(bench: Bench, n: int) -> None:
    one, steps = bench.tiles[:1], []
    for threads in bench.threads:
        for case in ("load", "stream"):
            of = {"part": "tile", "round": n}
            # QR-1 is held by the loaded runs.
            if case == "load" or not bench.lean:
                steps += [partial(bench.lasr, "tile", one, case, "file", threads, spare=spare, **of)
                          for spare in ((False, True) if threads > 1 else (False,))]
            steps += [partial(bench.engine, "tile", one, case, "file", threads, **of),
                      partial(bench.engine, "tile", one, f"{case}-zc", "file", threads, **of)]
    in_turn(n, steps)


def lasr_by_chunks(bench: Bench, n: int, part: str, cut: str) -> list:
    """lasR over many chunks: several at once, which suits them, and in the first three
    rounds alone, since each decodes for itself what others decode too."""
    cases = ("load", "stream") if cut in ("file", "buffer") else ("stream",)
    return [partial(bench.lasr, f"{cut}-at-once", bench.tiles, case, cut, 8, "files", part=part,
                    round=n) for case in cases if n <= 3]


def tiles(bench: Bench, n: int) -> None:
    steps = []
    for cut in COARSE:
        for case in ("load", "stream"):
            of = {"part": "tiles", "round": n}
            if cut != "grid":
                steps += [partial(bench.lasr, cut, bench.tiles, case, cut, 8, spare=spare, **of)
                          for spare in (False, True)]
            steps.append(partial(bench.engine, cut, bench.tiles, case, cut, 8, **of))
        steps += lasr_by_chunks(bench, n, "tiles", cut)
    in_turn(n, steps)


def most(bench: Bench, n: int) -> None:
    steps = []
    for threads in sorted({4, max(bench.threads)}.intersection(bench.threads)):
        for case in ("load", "stream"):
            for chunks, shared in ((2, 256), (4, 256), (8, 256), (4, 64), (4, 1024)):
                steps.append(partial(
                    bench.engine, "grid", bench.tiles, case, "grid", threads,
                    f"most={chunks * threads}", f"shared={shared}", part="most", round=n,
                    most=chunks * threads, shared=shared))
    in_turn(n, steps)


def split_run(bench: Bench, case: str, threads: int, target: int, **what) -> dict:
    out = bench.work / "split"
    out.mkdir(exist_ok=True)
    made = out / "made.tif"
    paths = []
    for name, path in (("warm", SMALL), ("run", bench.octree)):
        paths.append(out / f"{name}.json")
        paths[-1].write_text(json.dumps({"pipeline": [
            {"algoname": "build_catalog", "files": [str(path)]}, {"algoname": "reader"},
            *OF_SPLIT[case]]}).replace("@OUT@", str(out)), "utf-8")
    command = [TARGET / "split", paths[1], f"target={target * 1_000_000}", f"threads={threads}",
               f"warm={paths[0]}"]
    run = bench.process(command, threads, who="engine", case=case, target=target, **what)
    # The raster depends on the pieces, and on nothing else.
    gave = run["fields"]["chunks"], hashlib.sha256(made.read_bytes()).hexdigest()
    made.unlink()
    if bench.points.setdefault(("split", case, target), gave) != gave:
        sys.exit(f"{command}: {gave}, and before {bench.points['split', case, target]}")
    return run


def split(bench: Bench, n: int) -> None:
    in_turn(n, [partial(split_run, bench, case, threads, target, part="split", round=n)
                for threads in sorted({4, max(bench.threads)}.intersection(bench.threads))
                for case in OF_SPLIT for target in TARGETS])


def octree(path: str, data: str) -> None:
    """Makes one COPC file of the four tiles with PDAL, which takes each point once."""
    to, data = Path(path).resolve(), Path(data).resolve()
    if to.exists() or not to.name.endswith(".copc.laz"):
        sys.exit(f"{to} is there already, or is not named .copc.laz")
    there = {"logical": os.cpu_count(), "total": machine.memory("MemTotal"),
             "available": machine.memory("MemAvailable"), "work": 0}
    if lacks := machine.enough("octree", there):
        sys.exit("; ".join(lacks))
    # What is available now, so that the container ends, and nothing else, when it is not enough.
    most = f"{there['available']}m"
    text = json.dumps([*(str(data / name) for name in TILES), {"type": "filters.merge"},
                       {"type": "writers.copc", "filename": str(to), "forward": "all", "threads": 8}])
    try:
        finished(["docker", "run", "--rm", "-i", "--network", "none", "--memory", most, "--user",
                  f"{os.getuid()}:{os.getgid()}", "-e", "HOME=/tmp",
                  "--mount", f"type=bind,src={data},dst={data},readonly",
                  "--mount", f"type=bind,src={to.parent},dst={to.parent}", IMAGE,
                  *in_time(["pdal", "pipeline", "--stdin"])], input=text, text=True, check=True)
    except BaseException:
        to.unlink(missing_ok=True)
        raise


def cut(path: str, data: str) -> None:
    """Makes the four tiles anew with the first million points of each, for a trial."""
    to, data = Path(path).resolve(), Path(data).resolve()
    if to.exists():
        sys.exit(f"{to} is there already")
    to.mkdir(parents=True)
    try:
        for name in TILES:
            finished(["docker", "run", "--rm", "--network", "none", "--user", f"{os.getuid()}:{os.getgid()}",
                      "--mount", f"type=bind,src={data},dst={data},readonly",
                      "--mount", f"type=bind,src={to},dst={to}", IMAGE,
                      *in_time(["/usr/local/bin/las2las", "-i", str(data / name), "-stop_at_point", "1000000",
                                "-o", str(to / name)])], check=True, capture_output=True)
    except BaseException:
        shutil.rmtree(to)
        raise


def memory(bench: Bench, n: int) -> None:
    in_turn(n, [partial(bench.engine, cut, bench.tiles, case, cut, max(bench.threads), part="memory", round=n)
                for cut in COARSE for case in ("load", "stream")])


def budgets(wanted: tuple) -> list:
    return machine.budgets(wanted, machine.memory("MemTotal"))


def fine(bench: Bench, n: int) -> None:
    in_turn(n, [partial(bench.engine, "fine", bench.tiles, "stream", "fine", 8, f"budget={budget}",
                        part="fine", round=n, budget=budget) for budget in budgets((1024, 4096, 16384))]
            + lasr_by_chunks(bench, n, "fine", "fine"))


def beyond(bench: Bench, n: int) -> None:
    in_turn(n, [partial(bench.engine, "one", bench.tiles, "load", "one", 8, f"budget={budget}",
                        part="beyond", round=n, budget=budget)
                for budget in (budgets((4096, 16384)) if n <= 2 else ())])


def small_file(x: float, y: float) -> bytes:
    """A LAS 1.2 file of 1,000 points on 10 m by 10 m from here."""
    count = 1000
    head = struct.pack("<4s4x16sBB32s32sHHHIIBHI20s", b"LASF", b"", 1, 2, b"", b"", 1, 2026, 227,
                       227, 0, 1, 28, count, b"")
    head += struct.pack("<12d", 0.01, 0.01, 0.01, 0, 0, 0, x + 9.99, x, y + 9.99, y, 9.99, 0)
    west, south = round(x * 100), round(y * 100)
    records = [struct.pack("<iiiHBBbBHd", west + i * 379 % 1000, south + i * 617 % 1000, i,
                           i % 256, 9, 2, 0, 0, 1, i / 10) for i in (0, *range(2, count), 999)]
    return head + b"".join(records)


def small(bench: Bench, n: int) -> None:
    files = [bench.work / f"small-{i}.las" for i in range(10_000)]
    if not files[-1].exists():
        for i, path in enumerate(files):
            path.write_bytes(small_file(i % 100 * 10.0, i // 100 * 10.0))
    files, steps = [str(path) for path in files], []
    for cut, size in {"file": (0, 0), "buffer": (1, 0), "grid": (1, 100)}.items():
        CUTS[f"small-{cut}"] = size
        if cut == "file":
            steps.append(partial(bench.lasr, f"small-{cut}", files, "stream", f"small-{cut}", 8,
                                 part="small", round=n))
        steps.append(partial(bench.engine, f"small-{cut}", files, "stream", f"small-{cut}", 8,
                             part="small", round=n))
    in_turn(n, steps)


def look(bench: Bench, n: int) -> None:
    steps = []
    for name, path in {"sorted": bench.tiles[0], "mixed": str(bench.mixed())}.items():
        with open(path, "rb") as file:
            xmax, xmin, ymax, ymin = struct.unpack("<4d", file.read(211)[179:])
        west = xmin + 0.3 * (xmax - xmin)
        for share in (2, 35):
            query = {"xmin": [west], "xmax": [west + share / 100 * (xmax - xmin)], "ymin": [ymin],
                     "ymax": [ymax]}
            for stages in ("stream", "stream-zc"):
                for below in (0, 0.4):
                    steps.append(partial(
                        bench.engine, f"{name}-{share}", [path], stages, "file", 1, f"look={below}",
                        query=query, part="look", round=n, look=below))
    in_turn(n, steps)


def run(arguments) -> None:
    if "split" in arguments.parts and not Path(arguments.octree or "").is_file():
        sys.exit("the part split needs --octree, the four tiles as one COPC file")
    os.chdir(ROOT)
    bench = Bench(arguments)
    commit = subprocess.run(["git", "rev-parse", "HEAD"], check=True, text=True, capture_output=True)
    dirty = subprocess.run(["git", "status", "--porcelain"], check=True, text=True, capture_output=True)
    bench.write({"part": "setup", "commit": commit.stdout.strip(),
                 "changes": len(dirty.stdout.splitlines()), "system": " ".join(os.uname()[::2]),
                 "machine": machine.describe(), "image": IMAGE,
                 "on": arguments.cpus or "own", "rounds": arguments.rounds,
                 "unchecked": arguments.unchecked, "tiles": hashes(bench.tiles),
                 "at": time.strftime("%FT%TZ", time.gmtime())})
    try:
        if arguments.nothing:
            bench.write({"part": "done", "at": time.strftime("%FT%TZ", time.gmtime())})
            return
        if not arguments.cpus:
            wait_for_quiet()
        if arguments.checked:
            for name in checked(arguments.checked, commit.stdout.strip(), hashes(bench.tiles)):
                bench.write({"part": "same", "of": name, "from": arguments.checked})
        elif not arguments.unchecked:
            same_points(bench, arguments.parts)
        if set(arguments.parts) & {"tiles", "fine"}:
            bench.index()

        def do(name: str) -> None:
            rounds = min(bench.rounds, readers.LEAST) if name == "memory" else bench.rounds
            for n in range(rounds):
                globals()[name](bench, n + 1)
                print(f"{name}: round {n + 1} of {rounds}", file=sys.stderr)
                if name in ("tile", "tiles") and bench.enough(name):
                    break

        each_part(bench, arguments.parts, do, ("most", "split", "memory", "beyond"))
        bench.write({"part": "done", "at": time.strftime("%FT%TZ", time.gmtime())})
    except Hung as why:
        # What comes before the parts, without which none is of use.
        sys.exit(f"not measured: {why}")
    finally:
        shutil.rmtree(bench.work)


def hashes(tiles: list) -> dict:
    found = {}
    for path in map(Path, tiles):
        with path.open("rb") as file:
            found[path.name] = hashlib.file_digest(file, "sha256").hexdigest()
    return found


def same_code(one: str, other: str) -> bool:
    """Whether two commits differ in nothing but documents and logs."""
    left_out = [f":!{path}" for path in ("docs", "spikes", "tools/bench/results")]
    return one == other or subprocess.run(
        ["git", "-C", ROOT, "diff", "--quiet", one, other, "--", ".", *left_out],
        stderr=subprocess.DEVNULL, check=False).returncode == 0


def checked(path: str, commit: str, tiles: dict) -> list:
    """The cases for which an earlier run found the points of lasR: of this commit, or of
    one with the same code, of these tiles and with this image."""
    log = Log(path, every=False, cut=False)
    setup = log.setup
    if setup["changes"] or not same_code(setup["commit"], commit):
        sys.exit(f"{path} compared the points of the commit {setup['commit'][:12]}, "
                 f"{setup['changes']} files changed, and not of {commit[:12]}")
    if not machine.same(setup.get("machine"), machine.describe()):
        sys.exit(f"{path} compared the points on another machine")
    if setup.get("tiles") != tiles or setup["image"] != IMAGE:
        sys.exit(f"{path} compared the points of other tiles, or with another lasR")
    if lacks := {"tile", *COARSE} - log.same:
        sys.exit(f"{path} did not compare {', '.join(sorted(lacks))}")
    return sorted(log.same)


class Log:
    """The runs of a log, by part, who, case, threads and options, round by round."""

    def __init__(self, path: str, every: bool, cut: bool):
        self.entries = [json.loads(line) for line in Path(path).read_text("utf-8").splitlines()]
        self.cut = not self.entries or self.entries[-1]["part"] != "done"
        if not self.entries or self.cut and not cut:
            sys.exit("the log is cut: the script did not reach its end (--cut)")
        self.setup = self.entries[0]
        if [e["part"] for e in self.entries].count("setup") != 1 or self.setup["part"] != "setup":
            sys.exit("the log has not one beginning: one run was added to another")
        if any(e["part"] == "done" for e in self.entries[:-1]):
            sys.exit("the log goes on after its end")
        self.given_up = [e for e in self.entries if e["part"] == "given up"]
        # What both gave the same points for.
        self.same = {e["of"] for e in self.entries if e["part"] == "same"}
        self.every = every
        self.runs = {}
        for e in self.entries:
            if "round" in e:
                self.runs.setdefault(self.key(e), []).append(e)

    def key(self, e: dict) -> tuple:
        return (e["part"], e["who"], e["case"], e["threads"], e.get("most"), e.get("shared"),
                e.get("budget"), e.get("look"), e.get("target"))

    def disturbed(self, entry: dict) -> bool:
        return not self.every and bool(disturbed_by(entry))

    def counted(self, key: tuple) -> list:
        return [e for e in self.runs.get(key, []) if not self.disturbed(e)]

    def field(self, key: tuple, name: str) -> list:
        return [float(e["fields"][name]) for e in self.counted(key)]

    def rounds(self, *keys, all_of=False) -> list:
        """The runs with these keys of each round that has all of them, and in which none
        was disturbed, or all_of them."""
        by = [{e["round"]: e for e in self.runs.get(key, [])} for key in keys]
        found = [[runs[n] for runs in by] for n in sorted(set.intersection(*map(set, by)))]
        return [runs for runs in found if all_of or not any(map(self.disturbed, runs))]

    def ratio(self, slow: tuple, fast: tuple) -> list:
        """Time over time, round by round, of the rounds that count."""
        return [wall(a) / wall(b) for a, b in self.rounds(slow, fast)]

    def apart(self, of: str) -> str:
        """Why the results are not known to be lasR's, or nothing."""
        return "" if of in self.same else "the points were not compared"

    def unjudged(self, of: str) -> str:
        """Why there is no verdict, whatever was measured, or nothing."""
        if self.setup["on"] != "own":
            return "a trial, on CPUs that were given"
        return "every round is shown" if self.every else self.apart(of)

    def verdict(self, of: str, holds, *lists) -> str:
        """Whether the medians of all lists meet a target: each of enough rounds."""
        if why := self.unjudged(of):
            return f"not judged: {why}"
        if any(len(values) < readers.LEAST for values in lists):
            return f"not judged: fewer than {readers.LEAST} rounds count"
        return "yes" if all(holds(median(values)) for values in lists) else "no"

    def below(self, of: str, part: str, runs: list, budget: float, threads: int) -> str:
        """Whether every process of a part stayed within the budget of QR-7: in as many
        runs as QR-5 asks for, since QR-7 names no number."""
        if why := self.unjudged(of):
            return f"not judged: {why}"
        if (budget, threads) != (BUDGET, MOST):
            return f"not judged: {threads} threads and {budget} MiB, not {MOST} and {BUDGET}"
        peaks = [peak(e) for e in runs]
        if any(p is not None and p >= budget * OVER and not bound(e) for p, e in zip(peaks, runs)):
            return "no"
        if None in peaks:
            return "not judged: a peak is not known"
        if any(map(bound, runs)):
            return BOUND
        if self.cut or any(e["of"] == part for e in self.given_up):
            return "not judged: not every run was made"
        if len(runs) < readers.LEAST:
            return f"not judged: fewer than {readers.LEAST} runs, {len(runs)}"
        return f"yes, in {len(runs)} runs"


def wall(entry: dict) -> float:
    fields = entry["fields"]
    return float(fields["wall_s"] if "wall_s" in fields else fields["median_s"])


def peak(entry: dict):
    """The highest resident memory in MiB, or None when it is not known."""
    return float(entry["fields"].get("peak_mib") or 0) or None


BOUND = "not judged: a peak is an upper bound alone"


def bound(entry: dict) -> bool:
    """Whether the peak is no more than what the script held that started the process."""
    return bool(entry["fields"].get("peak_is_bound"))


def beside(log, of: str, theirs: list, ours: tuple) -> tuple:
    """One of our runs beside the fastest of lasR's, which are keys with a name each:
    its name, how much faster we are, whether we take no more time, the peak over its,
    the same without what R takes before the run, and whether it is no more memory.
    `theirs` has a key also for each run that should have been made."""
    timed = []
    for name, key in theirs:
        counted = log.counted(key)
        if counted:
            timed.append((median(map(wall, counted)), name, key))
    if not timed:
        lacks = log.verdict(of, None, [])
        return "-", [], lacks, [], [], lacks
    _, name, best = min(timed)
    speed = log.ratio(best, ours)
    # One that was seldom or never timed may be the fastest.
    counts = [[0] * len(log.counted(key)) for _, key in theirs]
    time_verdict = log.verdict(of, lambda v: True, *counts)
    if time_verdict == "yes":
        time_verdict = log.verdict(of, lambda v: v >= 1, speed)
    # Peaks count whatever disturbed the round.
    pairs = [(peak(a), peak(b), float(b["fields"].get("before_mib", 0)))
             for a, b in log.rounds(ours, best, all_of=True)]
    if any(a is None or b is None or not before for a, b, before in pairs):
        return name, speed, time_verdict, [], [], "not judged: a peak is not known"
    if any(bound(a) or bound(b) for a, b in log.rounds(ours, best, all_of=True)):
        return name, speed, time_verdict, [], [], BOUND
    whole, added = [a / b for a, b, _ in pairs], [a / max(b - before, 1) for a, b, before in pairs]
    return name, speed, time_verdict, whole, added, log.verdict(of, lambda v: v <= 1, whole, added)


def highest(runs: list) -> str:
    """The highest peak of all runs, whatever else the machine did."""
    peaks = [peak(e) for e in runs]
    if None in peaks or not peaks:
        return "not known"
    return ("at most " if any(map(bound, runs)) else "") + f"{max(peaks):.0f}"


def tell(log) -> None:
    """What is measured, and what of it is not whole."""
    setup = log.setup
    print(f"Commit {setup['commit'][:12]}, {setup['changes']} files changed, {setup['at']}, "
          f"{setup['rounds']} rounds.\n")
    where = setup["machine"]
    print(f"Machine: {machine.told(where)}. Figures of another machine do not belong beside these.\n")
    for one in machine.look(where):
        print(f"Of this machine: {one}.\n")
    if log.cut:
        print("**The log is cut**: the script did not reach its end, and what follows is what "
              "it had measured until then.\n")
    if setup["on"] != "own":
        print(f"**A trial**, on the CPUs {setup['on']}, which others may have used.\n")
    if log.every:
        print("**Every round is shown**, also those in which others used the machine.\n")
    if setup.get("unchecked"):
        print("**The points were not compared** with lasR's in this run.\n")
    tell_rounds(log)
    for e in log.given_up:
        print(f"**The part `{e['of']}` was given up**, its rounds are not all here: {e['why'][:200]}\n")


def tell_rounds(log) -> None:
    """How many rounds were thrown away, and why: by the limits of readers.py alone."""
    found = {}
    for e in log.entries:
        if "round" in e and "watch" in e:
            found.setdefault(e["part"], {}).setdefault(e["round"], []).append(disturbed_by(e))
    rows = []
    for part, rounds in found.items():
        whys = [why for one in rounds.values() for why in one if why]
        rows.append([part, str(len(rounds)), str(sum(any(one) for one in rounds.values())),
                     "; ".join(f"{why}: {whys.count(why)}" for why in sorted(set(whys))) or "-",
                     str(sum(map(len, rounds.values())))])
    table("Rounds in which something was disturbed", ["Part", "Rounds", "With a disturbed process",
          "Disturbed processes, by what", "Of so many"], rows)
    if rows:
        print(f"A process is disturbed when others keep more than {readers.FOREIGN} CPUs busy and "
              f"{readers.FOREIGN_PER_THREAD} more for each of its threads, when the hypervisor takes more than "
              f"{readers.STEAL} % of one of its CPUs, or, on one thread, when it waits for its CPU for more than "
              f"{100 * readers.WAIT:.1f} % of its time. A ratio leaves out the rounds in which one of its own "
              "processes was. A peak and the remote query leave out none.\n")


def tell_codecs(cells, cpu) -> None:
    """How rasters are written, and what part of the CPU time of a run that is."""
    print("`lasrust` writes rasters as Deflate, level 6, and lasR as ZSTD, level 9; neither can write as "
          "the other.")
    if cells and "zstd_cpu_s" in cells:
        times = [float(cells[f"{name}_cpu_s"]) for name in ("deflate", "zstd")]
        part = "" if not cpu else f", {100 * times[0] / cpu:.2f} and {100 * times[1] / cpu:.2f} % of the " \
                                  f"{cpu:.1f} s of a run of `lasrust` on the fewest threads"
        print(f"GDAL took {times[0]:.3f} and {times[1]:.3f} s of CPU to write the same cells so{part}.")
    print()


def spread(values: list, digits: int = 2) -> str:
    if not values:
        return "-"
    return f"{median(values):.{digits}f} ({min(values):.{digits}f} to {max(values):.{digits}f})"


def of_tile(log: Log) -> None:
    threads = sorted({key[3] for key in log.runs if key[0] == "tile"})
    rows = []
    for case in ("load", "stream"):
        def key(who, name=case):
            return lambda t: ("tile", who, f"tile-{name}", t, None, None, None, None, None)
        lasr, spare, engine = key("lasr"), key("lasr-spare"), key("engine")
        for label, slow, fast, target in (
                (f"{case}: the engine / lasR", lasr, engine, 1.0 if case == "load" else None),
                (f"{case}: the engine / lasR on one CPU more", spare, engine, None),
                (f"{case}: X, Y, Z and classification / all", engine, key("engine", f"{case}-zc"), 1.5)):
            for t in threads:
                if slow is spare and t == 1:
                    continue
                values = log.ratio(slow(t), fast(t))
                verdict = ""
                if target is not None:
                    # Of lasR on N CPUs and on N + 1 the one that is worse for us decides.
                    lists = [values, log.ratio(spare(t), fast(t))] if slow is lasr and t > 1 else [values]
                    verdict = ("not judged" if t not in readers.JUDGED else
                               log.verdict("tile", lambda v, least=target: v >= least, *lists))
                rows.append([label, str(t), spread(values), f"{len(values)} of {log.setup['rounds']}", verdict])
    table("One tile, speed of the first over that of the second",
          ["Pair", "Threads", "Median (range)", "Rounds that count", "Target met"], rows)
    if rows:
        print("Above one thread QR-1 is met when it is met against lasR on as many CPUs as threads, "
              "and on one more, for its main thread.\n")
    names = {key[1:3] for key in log.runs if key[0] == "tile"}
    table("One tile, seconds", ["What", *map(str, threads)],
          [[f"{who}, {case}", *(spread([wall(e) for e in log.runs.get(("tile", who, case, t, None, None, None, None, None), [])
                                       if not log.disturbed(e)]) for t in threads)]
           for who, case in sorted(names)])


def of_runs(part: str, title: str):
    def show(log: Log) -> None:
        rows, judged = [], part == "memory"
        for key, runs in log.runs.items():
            if key[0] != part:
                continue
            _, who, case, threads, chunks, shared, budget, below, target = key
            fields = runs[0]["fields"]
            options = "" if chunks is None else f"{chunks} chunks, {shared} MiB"
            options += "" if budget is None else f"budget of {budget} MiB"
            options += "" if below is None else "with a look" if below else "without"
            options += "" if target is None else f"{target} million, {fields['chunks']} pieces"
            counted = log.counted(key)
            decoded = [float(e["fields"]["units"]) for e in counted if "units" in e["fields"]]
            rows.append([who, case, str(threads), options, spread([wall(e) for e in counted]),
                         spread(log.field(key, "cpu_s"), 1), spread(decoded, 0) if decoded else "",
                         f"{median(looks):.0f}" if (looks := log.field(key, "looked")
                                                   if "looked" in fields else []) else "",
                         highest(runs),
                         fields.get("estimated_mib", ""), fields.get("reserved_mib", ""),
                         f"{len(counted)} of {len(runs)}",
                         *([log.below(case.split("-")[0], part, runs, BUDGET, threads)] if judged else [])])
        table(title, ["Who", "Case", "Threads", "Options", "Seconds", "CPU seconds", "Units decoded",
                      "X and Y first", "Highest peak, MiB", "Estimated for chunks", "Reserved",
                      "Rounds that count", *([f"Below {BUDGET * OVER:,.0f}"] if judged else [])], rows)
        if rows:
            print("A peak is the highest of all rounds, also of those that do not count for the time; "
                  "lasR's includes R.\n")
    return show


TABLES = {"tile": of_tile, "tiles": of_runs("tiles", "Four tiles, 8 threads"),
          "most": of_runs("most", "Four tiles by a grid, by the chunks at once"),
          "split": of_runs("split", "Four tiles as one COPC file, by the most points of a piece"),
          "memory": of_runs("memory", "The peak of the process beside a budget of 4,096 MiB"),
          "fine": of_runs("fine", "Four tiles by squares of 20 m with 5 m of buffer, by the budget"),
          "beyond": of_runs("beyond", "Four tiles as one loaded chunk, by the budget"),
          "small": of_runs("small", "10,000 files of 1,000 points, 8 threads"),
          "look": of_runs("look", "A query of 2 % and of 35 % of a file, one thread")}


def main() -> None:
    parser = argparse.ArgumentParser(description=__doc__, formatter_class=argparse.RawTextHelpFormatter)
    commands = parser.add_subparsers(required=True, dest="command")
    one = commands.add_parser("run")
    one.add_argument("log")
    one.add_argument("--nothing", action="store_true",
                     help="begin and end, and measure nothing: for tools/bench/machine.py")
    one.add_argument("--parts", nargs="+", choices=PARTS, default=list(PARTS))
    one.add_argument("--rounds", type=int, default=7)
    one.add_argument("--threads", nargs="+", type=int)
    one.add_argument("--data", default=f"{os.environ.get('LASRUST_DATA', 'data')}/benchmark")
    one.add_argument("--cpus", help="a list for taskset in place of every set, for a trial")
    one.add_argument("--lean", action="store_true", help="only what a target asks for")
    one.add_argument("--checked", metavar="LOG", help="an earlier run that compared the points")
    one.add_argument("--unchecked", action="store_true", help="for a trial: do not compare the points")
    one.add_argument("--octree", metavar="FILE", help="the four tiles as one COPC file, for the part split")
    four = commands.add_parser("octree", help="make that file")
    four.add_argument("file")
    four.add_argument("--data", default=f"{os.environ.get('LASRUST_DATA', 'data')}/benchmark")
    five = commands.add_parser("cut", help="make the tiles for a trial, a million points of each")
    five.add_argument("directory")
    five.add_argument("--data", default=f"{os.environ.get('LASRUST_DATA', 'data')}/benchmark")
    three = commands.add_parser("checked", help="whether a log can be given to --checked")
    three.add_argument("log")
    three.add_argument("--data", required=True)
    two = commands.add_parser("tables")
    two.add_argument("log")
    two.add_argument("tables", nargs="*", metavar="TABLE", help=", ".join(TABLES))
    two.add_argument("--all-rounds", action="store_true", help="for a trial: no round is left out")
    two.add_argument("--cut", action="store_true", help="a log whose script was stopped")
    arguments = parser.parse_args()
    if arguments.command == "run":
        run(arguments)
        return
    if arguments.command == "octree":
        octree(arguments.file, arguments.data)
        return
    if arguments.command == "cut":
        cut(arguments.directory, arguments.data)
        return
    if arguments.command == "checked":
        commit = subprocess.run(["git", "-C", ROOT, "rev-parse", "HEAD"], check=True, text=True,
                                capture_output=True).stdout.strip()
        found = checked(arguments.log, commit, hashes([Path(arguments.data) / name for name in TILES]))
        print("the points were compared: " + ", ".join(found))
        return
    if unknown := set(arguments.tables) - set(TABLES):
        parser.error(f"no such table: {', '.join(sorted(unknown))}")
    log = Log(arguments.log, arguments.all_rounds, arguments.cut)
    tell(log)
    for name in arguments.tables or TABLES:
        TABLES[name](log)


if __name__ == "__main__":
    machine.until_stopped(main)
