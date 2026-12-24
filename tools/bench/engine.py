#!/usr/bin/env python3
"""Measures the engine beside lasR, and prints the tables of docs/benchmarks.md.

    tools/bench/engine.sh OUT [TILES]
    python3 tools/bench/engine.py run LOG [--parts tile tiles memory most fine beyond small look]
        [--rounds 7] [--threads 1 4 8 16] [--data DIRECTORY] [--cpus LIST]
    python3 tools/bench/engine.py tables LOG [--all-rounds] [TABLE ...]

engine.sh is the measurement of record: it builds, runs every part and prints the
tables. The rest is for trials and for a part of it.

`run` adds a line of JSON for each process to LOG. It needs the release builds of
the examples `run` of lasr-engine and `readers` of lasr-io, the four benchmark
tiles in DIRECTORY, on a memory file system for a measurement of record, and docker
with the image of tools/reference for lasR (tools/bench/engine.R):

    cargo build --release -p lasr-engine --example run -p lasr-io --example readers
    sg docker -c 'python3 tools/bench/engine.py run NAME.log --data /dev/shm/tiles'

Before anything is timed it checks that both give the same points: the number of
core and of buffer points, the sums of their coordinates and how many are of class
2; and that the engine gives them in the same order with the fewest and the most
threads, one tile with each number of them, by a sum of every value of every point
with its place. A timed run of the engine with another number of points ends the
script.

The parts, each in rounds that run every process once, one after the other, so
that what is compared ran at nearly the same time:

- tile: one tile, loaded and streaming: lasR's `nothing`, the engine, the readers
  alone, and the engine with X, Y, Z and the classification alone (QR-1, QR-2);
- tiles: four tiles, by file, by file with a buffer of 20 m, and by a grid of
  250 m with one of 10 m: the engine, and lasR for those by file, with 8 threads.
  lasR has an index of each file for the buffer, made before anything is timed.
  In the first three rounds it also runs them, the grid and the squares of `fine` with 8
  chunks at once (`concurrent_files`): which of its strategies is the faster over
  several files depends on them;
- most: the grid by the most chunks that run at once and by the memory for points
  that wait (D214, OQ-193), with 4 and 16 threads;
- memory: the peak of the process on the four tiles beside a budget of 4 GiB and
  beside what was estimated, with 1 and 16 threads (QR-7);
- fine: squares of 20 m with a buffer of 5 m, by the budget: what does not fit in
  the memory for points that wait is decoded again, and is counted;
- beyond: the four tiles as one loaded chunk, by the budget: beyond it, a chunk has
  fewer units in work at once (EN-26);
- small: 10,000 files of 1,000 points, by file, there beside lasR, with a buffer,
  and by a grid;
- look: a query of 2 % and one of 35 % of a tile, with and without the look at X and
  Y before a piece is decoded (IO-49), on one thread; and the same over 2.5 million
  points of it whose pieces each lie everywhere, so that no look spares anything.

N threads run on N CPUs, those of tools/bench/readers.sh. What disturbed a process
is told as there, also that a run on one thread waited for its CPU: a round counts
for a ratio when neither process was disturbed. lasR and the engine each run once
over the same small file, untimed, before a process times anything.
Before it begins, and before each part, it waits until others keep fewer than
QUIET CPUs busy, for PATIENCE seconds at most, and then ends: without --cpus it
does not measure on a machine that others use. A process that takes LIMIT seconds
hangs: it is ended, its part is given up, which the tables say, and the next begins.
"""

import argparse
import json
import os
import resource
import shutil
import struct
import subprocess
import sys
import tempfile
import time
from pathlib import Path
from statistics import median

import readers
from readers import table

ROOT = Path(__file__).resolve().parents[2]
TARGET = Path(os.environ.get("CARGO_TARGET_DIR", ROOT / "target")) / "release/examples"
IMAGE = os.environ.get("LASR_IMAGE", "lasr-rs-reference:c16f7aa9")
TILES = [f"USGS_LPC_CA_NorthCoastRanges_B23_{name}.laz"
         for name in ("502378", "502379", "503378", "503379")]
PARTS = ("tile", "tiles", "memory", "most", "fine", "beyond", "small", "look")
# The CPUs that others may keep busy, over WATCH seconds, and the time to wait.
QUIET, WATCH, PATIENCE = 0.5, 10, 600
# The seconds after which a process hangs: many times what the longest of them takes.
LIMIT = int(os.environ.get("LIMIT", 3300))
# The scale of the tiles, whose offsets are 0.
SCALE = 0.01
# What the sum of a coordinate may be off by, in metres, since R adds it up in floating
# point: less than the coordinate of any one point.
ROUNDED = 1

ALL = {"algoname": "write_las", "output": "/nowhere/*_all.las", "keep_buffer": True}
LOADS = {"algoname": "summarise", "metrics": ["z_p50"]}
GROUND = {"filter": "Classification == 2"}
# The stages by what they need: every attribute, or X, Y, Z and the classification,
# as a `max` raster of the ground; loaded or streaming.
STAGES = {
    "load": [ALL, LOADS],
    "stream": [ALL],
    "load-zc": [LOADS | GROUND],
    "stream-zc": [{"algoname": "rasterize", "res": 1, "window": 1, "method": ["max"],
                   "output": "/nowhere/*_max.tif"} | GROUND],
}
# Buffer and chunk, in metres.
CUTS = {"file": (0, 0), "buffer": (20, 0), "grid": (10, 250), "fine": (5, 20), "one": (0, 100_000)}
# Those of the part tiles.
COARSE = ("file", "buffer", "grid")
# What warms the engine up: lasR's small example, which warms lasR up.
SMALL = ROOT / "tests/data/lasr/las14_pdrf6.laz"


class Hung(Exception):
    """A process that did not end in time."""


def in_time(command: list) -> list:
    """A command in a container that is ended there, and the container with it."""
    return ["timeout", "-k", "30", str(LIMIT), *command]


def finished(command: list, **options):
    """Runs a command, and ends it when it hangs: one in a container a little later
    than `in_time`, for when docker is what hangs."""
    limit = LIMIT + 120 if "docker" in command else LIMIT
    try:
        done = subprocess.run(command, timeout=limit, **options)
    except subprocess.TimeoutExpired:
        raise Hung(f"no end after {limit} s: {' '.join(command)}") from None
    if done.returncode == 124 and "docker" in command:
        raise Hung(f"no end after {LIMIT} s: {' '.join(command)}")
    return done


def docker_answers() -> bool:
    command = ["docker", "run", "--rm", "--network", "none", IMAGE, "true"]
    try:
        return subprocess.run(command, timeout=180, check=False).returncode == 0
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
        self.log = Path(arguments.log).open("a", encoding="utf-8")
        self.data = Path(arguments.data).resolve()
        self.tiles = [str(self.data / name) for name in TILES]
        self.rounds, self.threads = arguments.rounds, arguments.threads
        self.cpus_given = arguments.cpus
        self.cpus = {}
        # The core and buffer points of each case, which every run must give.
        self.points = {}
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

    def process(self, command: list, threads: int, read=None, **what) -> dict:
        """Runs a command on the CPUs of `threads`, and logs its line RESULT with
        what else the machine did. `read` gives the fields, and says what a failure
        is, for a program without such a line: from the process, its seconds and
        those of its CPUs."""
        used = self.of_threads(threads)
        before, start = cpu_times(), time.monotonic()
        own = children()
        done = finished(command_on(used, command), text=True, capture_output=True, check=False)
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
        steal = [100 * (after[cpu][1] - before[cpu][1]) / seconds for cpu in expand(used)]
        busy = sum(after[cpu][0] - before[cpu][0] for cpu in after)
        entry = what | {"threads": threads, "fields": fields, "at": time.strftime("%FT%TZ", time.gmtime()),
                        "watch": {"steal_pct": max(steal), "foreign_cpus": (busy - own) / seconds}}
        self.write(entry)
        return entry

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

    def lasr(self, name: str, files: list, case: str, cut: str, threads: int, how="time", **what):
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
                        ["taskset", "-c", self.of_threads(threads), "Rscript",
                         ROOT / "tools/bench/engine.R", "/opt/lasr/rlib", how, threads, case,
                         *CUTS[cut], *files])]
        return self.process(command, threads, who="lasr", case=f"{name}-{case.split(':')[0]}", **what)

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

    def index(self) -> None:
        """Has lasR make its index of each tile, which it does in the first run with a
        buffer, so that no timed run does."""
        self.lasr("index", self.tiles, "stream", "buffer", 8, part="index")
        if missing := [path for path in map(Path, self.tiles)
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
    cases = [("tile", bench.tiles[:1], "file")] if "tile" in parts else []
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
        # By a grid lasR reads each file whole for each chunk.
        if cut == "grid":
            continue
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
        print(f"{name}: the points of lasR, in one order", file=sys.stderr)


def tile(bench: Bench, n: int) -> None:
    one = bench.tiles[:1]
    for threads in bench.threads:
        for case in ("load", "stream"):
            of = {"part": "tile", "round": n}
            bench.lasr("tile", one, case, "file", threads, **of)
            bench.engine("tile", one, case, "file", threads, **of)
            bench.readers(threads, case, **of)
            bench.engine("tile", one, f"{case}-zc", "file", threads, **of)


def lasr_by_chunks(bench: Bench, n: int, part: str, cut: str, **what) -> None:
    """lasR over many chunks: several at once, which suits them, and in the first three
    rounds alone, since each decodes for itself what others decode too."""
    if n <= 3:
        for case in ("load", "stream") if cut in ("file", "buffer") else ("stream",):
            bench.lasr(f"{cut}-at-once", bench.tiles, case, cut, 8, "files", part=part, round=n,
                       **what)


def tiles(bench: Bench, n: int) -> None:
    for cut in COARSE:
        for case in ("load", "stream"):
            of = {"part": "tiles", "round": n}
            if cut != "grid":
                bench.lasr(cut, bench.tiles, case, cut, 8, **of)
            bench.engine(cut, bench.tiles, case, cut, 8, **of)
        lasr_by_chunks(bench, n, "tiles", cut)


def most(bench: Bench, n: int) -> None:
    for threads in {4, 16}.intersection(bench.threads):
        for case in ("load", "stream"):
            for chunks in (2, 4, 8):
                bench.engine("grid", bench.tiles, case, "grid", threads, f"most={chunks * threads}",
                             part="most", round=n, most=chunks * threads, shared=256)
            for shared in (64, 1024):
                bench.engine("grid", bench.tiles, case, "grid", threads, f"most={4 * threads}",
                             f"shared={shared}", part="most", round=n, most=4 * threads, shared=shared)


def memory(bench: Bench, n: int) -> None:
    # One thread takes long, and what is asked for is no time.
    for threads in (1, 16) if n == 1 else (16,):
        for cut in COARSE:
            for case in ("load", "stream"):
                bench.engine(cut, bench.tiles, case, cut, threads, part="memory", round=n)


def fine(bench: Bench, n: int) -> None:
    for budget in (1024, 4096, 16384):
        bench.engine("fine", bench.tiles, "stream", "fine", 8, f"budget={budget}", part="fine",
                     round=n, budget=budget)
    lasr_by_chunks(bench, n, "fine", "fine")


def beyond(bench: Bench, n: int) -> None:
    for budget in (4096, 16384) if n <= 2 else ():
        bench.engine("one", bench.tiles, "load", "one", 8, f"budget={budget}", part="beyond",
                     round=n, budget=budget)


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
    files = [str(path) for path in files]
    for cut, size in {"file": (0, 0), "buffer": (1, 0), "grid": (1, 100)}.items():
        CUTS[f"small-{cut}"] = size
        if cut == "file":
            bench.lasr(f"small-{cut}", files, "stream", f"small-{cut}", 8, part="small", round=n)
        bench.engine(f"small-{cut}", files, "stream", f"small-{cut}", 8, part="small", round=n)


def look(bench: Bench, n: int) -> None:
    for name, path in {"sorted": bench.tiles[0], "mixed": str(bench.mixed())}.items():
        with open(path, "rb") as file:
            xmax, xmin, ymax, ymin = struct.unpack("<4d", file.read(211)[179:])
        west = xmin + 0.3 * (xmax - xmin)
        for share in (2, 35):
            query = {"xmin": [west], "xmax": [west + share / 100 * (xmax - xmin)], "ymin": [ymin],
                     "ymax": [ymax]}
            for stages in ("stream", "stream-zc"):
                for below in (0, 0.4):
                    bench.engine(f"{name}-{share}", [path], stages, "file", 1, f"look={below}",
                                 query=query, part="look", round=n, look=below)


def run(arguments) -> None:
    os.chdir(ROOT)
    bench = Bench(arguments)
    commit = subprocess.run(["git", "rev-parse", "HEAD"], check=True, text=True, capture_output=True)
    dirty = subprocess.run(["git", "status", "--porcelain"], check=True, text=True, capture_output=True)
    model = next(line for line in Path("/proc/cpuinfo").read_text("utf-8").splitlines()
                 if line.startswith("model name"))
    bench.write({"part": "setup", "commit": commit.stdout.strip(),
                 "changes": len(dirty.stdout.splitlines()), "system": " ".join(os.uname()[::2]),
                 "cpu": model.split(": ")[1], "cpus": os.cpu_count(), "image": IMAGE,
                 "on": arguments.cpus or "own", "rounds": arguments.rounds,
                 "at": time.strftime("%FT%TZ", time.gmtime())})
    try:
        if not arguments.cpus:
            wait_for_quiet()
        if not arguments.unchecked:
            same_points(bench, arguments.parts)
        if set(arguments.parts) & {"tiles", "fine"}:
            bench.index()

        def do(name: str) -> None:
            for n in range(bench.rounds):
                globals()[name](bench, n + 1)
                print(f"{name}: round {n + 1} of {bench.rounds}", file=sys.stderr)

        each_part(bench, arguments.parts, do, ("most", "memory", "beyond"))
        bench.write({"part": "done", "at": time.strftime("%FT%TZ", time.gmtime())})
    except Hung as why:
        # What comes before the parts, without which none is of use.
        sys.exit(f"not measured: {why}")
    finally:
        shutil.rmtree(bench.work)


class Log:
    """The runs of a log, by part, who, case, threads and options, round by round."""

    def __init__(self, path: str, every: bool, cut: bool):
        entries = [json.loads(line) for line in Path(path).read_text("utf-8").splitlines()]
        if not entries or not cut and entries[-1]["part"] != "done":
            sys.exit("the log is cut: the script did not reach its end (--cut)")
        self.setup = entries[0]
        self.given_up = [e for e in entries if e["part"] == "given up"]
        self.every = every
        self.runs = {}
        for e in entries:
            if "round" in e:
                key = (e["part"], e["who"], e["case"], e["threads"], e.get("most"), e.get("shared"),
                       e.get("budget"), e.get("look"))
                self.runs.setdefault(key, []).append(e)

    def disturbed(self, entry: dict) -> bool:
        if self.every:
            return False
        watch = entry["watch"]
        cpu = float(entry["fields"].get("cpu_s", "nan"))
        if entry["threads"] == 1 and wall(entry) - cpu > readers.WAIT * wall(entry) + readers.ROUNDING:
            return True
        limit = readers.FOREIGN + readers.FOREIGN_PER_THREAD * entry["threads"]
        return watch["steal_pct"] > readers.STEAL or abs(watch["foreign_cpus"]) > limit

    def field(self, key: tuple, name: str) -> list:
        return [float(e["fields"][name]) for e in self.runs[key] if not self.disturbed(e)]

    def ratio(self, slow: tuple, fast: tuple) -> list:
        """Time over time, round by round, of the rounds that count."""
        pairs = zip(self.runs.get(slow, []), self.runs.get(fast, []))
        return [wall(a) / wall(b) for a, b in pairs if not self.disturbed(a) and not self.disturbed(b)]


def wall(entry: dict) -> float:
    fields = entry["fields"]
    return float(fields["wall_s"] if "wall_s" in fields else fields["median_s"])


def tell_given_up(log) -> None:
    for e in log.given_up:
        print(f"**The part `{e['of']}` was given up**, its rounds are not all here: {e['why'][:200]}\n")


def spread(values: list, digits: int = 2) -> str:
    if not values:
        return "-"
    return f"{median(values):.{digits}f} ({min(values):.{digits}f} to {max(values):.{digits}f})"


def of_tile(log: Log) -> None:
    threads = sorted({key[3] for key in log.runs if key[0] == "tile"})
    rows = []
    for case in ("load", "stream"):
        def key(who, name=case):
            return lambda t: ("tile", who, f"tile-{name}", t, None, None, None, None)
        lasr, engine, alone, pruned = key("lasr"), key("engine"), key("readers"), key("engine", f"{case}-zc")
        for label, slow, fast, target in (
                (f"{case}: the engine / lasR", lasr, engine, 1.0 if case == "load" else None),
                (f"{case}: the engine / the readers alone", alone, engine, None),
                (f"{case}: X, Y, Z and classification / all", engine, pruned, 1.5)):
            for t in threads:
                values = log.ratio(slow(t), fast(t))
                verdict = "" if target is None else "yes" if values and median(values) >= target else "no"
                if verdict and (log.every or len(values) < readers.LEAST or t not in readers.JUDGED):
                    verdict = "not judged"
                rows.append([label, str(t), spread(values), f"{len(values)} of {log.setup['rounds']}", verdict])
    table("One tile, speed of the first over that of the second",
          ["Pair", "Threads", "Median (range)", "Rounds that count", "Target met"], rows)
    names = {key[1:3] for key in log.runs if key[0] == "tile"}
    table("One tile, seconds", ["What", *map(str, threads)],
          [[f"{who}, {case}", *(spread([wall(e) for e in log.runs.get(("tile", who, case, t, None, None, None, None), [])
                                       if not log.disturbed(e)]) for t in threads)]
           for who, case in sorted(names)])


def of_runs(part: str, title: str):
    def show(log: Log) -> None:
        rows = []
        for key, runs in log.runs.items():
            if key[0] != part:
                continue
            _, who, case, threads, chunks, shared, budget, below = key
            fields = runs[0]["fields"]
            options = "" if chunks is None else f"{chunks} chunks, {shared} MiB"
            options += "" if budget is None else f"budget of {budget} MiB"
            options += "" if below is None else "with a look" if below else "without"
            counted = [e for e in runs if not log.disturbed(e)]
            decoded = [float(e["fields"]["units"]) for e in counted if "units" in e["fields"]]
            rows.append([who, case, str(threads), options, spread([wall(e) for e in counted]),
                         spread(log.field(key, "cpu_s"), 1), spread(decoded, 0) if decoded else "",
                         f"{median(looks):.0f}" if (looks := log.field(key, "looked")
                                                   if "looked" in fields else []) else "",
                         f"{max(log.field(key, 'peak_mib'), default=0):.0f}",
                         fields.get("estimated_mib", ""), fields.get("reserved_mib", ""),
                         f"{len(counted)} of {len(runs)}"])
        table(title, ["Who", "Case", "Threads", "Options", "Seconds", "CPU seconds", "Units decoded",
                      "X and Y first", "Highest peak, MiB", "Estimated for chunks", "Reserved",
                      "Rounds that count"], rows)
    return show


TABLES = {"tile": of_tile, "tiles": of_runs("tiles", "Four tiles, 8 threads"),
          "most": of_runs("most", "Four tiles by a grid, by the chunks at once"),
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
    one.add_argument("--parts", nargs="+", choices=PARTS, default=list(PARTS))
    one.add_argument("--rounds", type=int, default=7)
    one.add_argument("--threads", nargs="+", type=int, default=list(readers.JUDGED))
    one.add_argument("--data", default=f"{os.environ.get('LASR_RS_DATA', 'data')}/benchmark")
    one.add_argument("--cpus", help="a list for taskset in place of every set, for a trial")
    one.add_argument("--unchecked", action="store_true", help="for a trial: do not compare the points")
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
    setup = log.setup
    print(f"Commit {setup['commit'][:12]}, {setup['changes']} files changed, {setup['at']}, "
          f"{setup['cpu']}, {setup['cpus']} CPUs, {setup['rounds']} rounds.\n")
    tell_given_up(log)
    for name in arguments.tables or TABLES:
        TABLES[name](log)


if __name__ == "__main__":
    main()
