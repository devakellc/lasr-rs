#!/usr/bin/env python3
"""Measures the program `lasrust` beside lasR for the end of phase 2b (QR-3, QR-5 to QR-7),
and prints the tables of docs/benchmarks.md.

    tools/bench/whole.sh OUT [TILES]
    python3 tools/bench/whole.py run LOG [--parts cells raster memory remote] [--rounds 7]
        [--threads 1 8 16] [--data DIRECTORY] [--cpus LIST] [--query FILE]
    python3 tools/bench/whole.py tables LOG [--all-rounds] [--cut] [TABLE ...]

whole.sh is the measurement of record; the rest is for trials and for a part of it. It
works as tools/bench/engine.py does, whose rounds, CPUs, wait for a quiet machine and
rule for a disturbed round it uses. It needs, beside docker and the image of
tools/reference, `cargo build --release -p lasrust-cli` and
`cargo build --release -p lasrust-engine --example compute`, and for `remote` the image
of tools/bench/lasr-ept.

Of `lasrust` the whole process is timed, from its start to its end, and of lasR `exec()`
alone, after one over a small file: what R takes to start is not held against it. Nor
is the memory that R and the library take before anything runs: a peak is no more than
lasR's when it is no more than what lasR added to that. Both write the raster into
memory, `lasrust` with Deflate at level 6 and lasR with ZSTD at level 9: neither can be told
to write as the other does.
The parts:

- cells: the 1 m `max` raster of the four tiles has the same bytes with the fewest and
  the most threads and with 4 GiB, and in every timed run, and its cells are compared
  with those of lasR. QR-3, QR-6 and QR-7 have a verdict only when none differs. The
  points that `lasrust` writes to LAZ files are compared with those of the tiles, by their
  number and a hash of each record (tools/bench/points.py): not with lasR's files, which
  have the points on the edges twice (V13). What writes them has a verdict only when they
  are the same;
- raster: in each round, for each number of threads, the loop that only computes, the
  raster by `lasrust`, by lasR with each strategy that uses so many threads, on as many CPUs
  and on one more, for its main thread, and `lasrust` that writes the raster and the points
  to one LAZ file for each tile (QR-3, QR-6). One strategy cuts the tiles into chunks of
  500 m, as many at once as there are threads.
  lasR has an index beside each tile, made before anything is timed;
- memory: the peak of both pipelines of `lasrust` with a budget of 4 GiB, in five runs with
  the most threads (QR-7);
- remote: the benchmark query, or that of --query, in rounds of its own (--passes,
  five): `lasrust run --threads 16` at default settings, then lasR's branch
  parallel-ept-acquisition with its best strategy, in turn on 17 CPUs and on 16, so that
  the best of its runs is that beside both (QR-5). A run that fails is written
  down and the others go on, since how many complete is what is asked. Each round
  fetches 391 MB with `lasrust` and some 570 with lasR. --connections 8 16 32 64 adds
  runs of `lasrust` with so many requests in flight at most (OQ-6);
- second: a square of 750 m of a dataset of NOAA on S3 in another region, about 400 MB,
  by `lasrust` alone at default settings, as many times (OQ-6, OQ-344).

The part `raster` ends when in five rounds nothing was disturbed, after --rounds at the
latest. --lean leaves out the timed runs that write points, which no target asks for.

A file for --query is JSON: `files`, a list of URLs; `rectangle`, xmin, ymin, xmax and
ymax; `points`, how many the query has, or null; and `lasrust`, whether lasR runs it too.
"""

import argparse
import hashlib
import json
import os
import shutil
import subprocess
import sys
import time
from functools import partial
from pathlib import Path
from statistics import median

import engine
import machine
import readers
from engine import BUDGET, IMAGE, OVER, ROOT, Bench, in_turn, spread, table, wall

RELEASE = engine.TARGET.parent
EPT_IMAGE = os.environ.get("LASR_EPT_IMAGE", "lasr-rs-ept:67b1cb14")
PARTS = ("cells", "raster", "memory", "remote", "second")
# The query of lasR's EPT benchmark (plan 2.3), and what it gives.
QUERY = {
    "files": ["https://s3-us-west-2.amazonaws.com/usgs-lidar-public/"
              "AZ_BrawleyRillito_TL_2018/ept.json"],
    "rectangle": [-12416511.5, 3755441.5, -12410150.5, 3761802.5],
    "points": 58_636_837,
    "lasr": True,
}
# NOAA Coastal Lidar Data, https://registry.opendata.aws/noaa-coastal-lidar: open to the
# public, to be used as desired. How many points the square has was not known before.
SECOND = {
    "files": ["https://noaa-nos-coastal-lidar-pds.s3.amazonaws.com/entwine/geoid12b/10418/ept.json"],
    "rectangle": [599_625, 6_589_625, 600_375, 6_590_375],
    "points": None,
}
SCALING = 0.7  # of the speed-up of the loop (QR-6)
RETRIES = 0.01  # of the requests (QR-5)
# The least time that IO-8 gives an attempt before it ends it: 80 s before the body.
# A run that is over sooner had no attempt that lasted longer.
ATTEMPT = 80


class Whole(Bench):
    def lasr_run(self, name: str, stages: list, threads: int, *options, files=None, query=None,
                 may_fail=False, cut=(0, 0), **what) -> dict:
        """Runs a pipeline with the program, into a directory that was empty."""
        out, path = self.work / "ours", self.work / f"{name}.json"
        shutil.rmtree(out, ignore_errors=True)
        out.mkdir()
        report = self.work / "report.json"
        report.unlink(missing_ok=True)
        text = json.dumps({"pipeline": [
            {"algoname": "build_catalog", "files": files or self.tiles, "buffer": cut[0],
             "chunk": cut[1]},
            {"algoname": "reader", **(query or {})}, *stages]})
        path.write_text(text.replace("@OUT@", str(out)), "utf-8")
        command = [RELEASE / "lasrust", "run", path, "--threads", threads, "--no-progress",
                   "--report", report, "--result", self.work / "result.json", *options]

        def read(done, seconds: float, cpu: float) -> dict:
            if done.returncode != 0 and not may_fail:
                sys.exit(f"{command}: {done.stdout}{done.stderr}")
            fields = {"wall_s": seconds, "cpu_s": cpu, "status": done.returncode}
            if done.returncode != 0:
                fields["error"] = done.stderr[-2000:]
            if report.exists():
                told = json.loads(report.read_text("utf-8"))
                fields |= {"budget_mib": told["memory"]["budget"] / 2**20,
                           "kept": told["plan"]["measured"]["points_kept"],
                           "outcome": told["outcome"], "io": told["io"]["total"]}
            return fields

        return self.process(command, threads, read=read, who="lasr-rs", case=name, **what)

    def raster(self, threads: int, *options, written=False, **what) -> dict:
        stages = [{"algoname": "rasterize", "res": 1, "window": 1, "method": ["max"],
                   "output": "@OUT@/max.tif"}]
        if written:
            stages.append({"algoname": "write_las", "output": "@OUT@/*_out.laz"})
        run = self.lasr_run("written" if written else "raster", stages, threads, *options, **what)
        # Every run gives the same points and the same raster, that of `cells`.
        made = (self.work / "ours" / "max.tif").read_bytes()
        gave = run["fields"].get("kept"), hashlib.sha256(made).hexdigest()
        if self.points.setdefault("raster", gave) != gave:
            sys.exit(f"the raster depends on the run: {threads} threads, {options}: {gave}, "
                     f"and before {self.points['raster']}")
        if run["fields"]["outcome"] != "completed":
            sys.exit(f"the raster is {run['fields']['outcome']}")
        return run

    def raster_of_lasr(self, threads: int, strategy: str, spare=False, **what) -> Path:
        output = self.work / "lasr" / "max.tif"
        output.unlink(missing_ok=True)
        cut, how = ("half", "files") if strategy == "chunks" else ("file", strategy)
        self.lasr("raster", self.tiles, f"raster:{output}", cut, threads, how, spare,
                  strategy=NAMES[strategy] if threads > 1 else "sequential", **what)
        if not output.exists():
            sys.exit("lasR wrote no raster")
        return output

    def compute(self, threads: int, **what) -> None:
        self.process([RELEASE / "examples/compute", f"threads={threads}"], threads,
                     read=loop_fields, who="loop", case="compute", **what)

    def in_image(self, image: str, network: str, mounts: list, command: list, *env) -> list:
        """A command in a container that says at its end what CPU time it took."""
        full = ["docker", "run", "--rm", "--network", network, "--user",
                f"{os.getuid()}:{os.getgid()}", "-e", "HOME=/tmp"]
        for one in env:
            full += ["-e", one]
        for path in mounts:
            full += ["--mount", f"type=bind,src={path},dst={path},readonly"]
        return [*full, image, "bash", "-c",
                'echo "RESULT commit=$LASR_COMMIT"; "$@"; status=$?; '
                'sed -n "s/^usage_usec/CONTAINER/p" /sys/fs/cgroup/cpu.stat; exit $status',
                "lasr", *engine.in_time(command)]


NAMES = {"time": "concurrent_points", "files": "concurrent_files", "nested": "nested",
         "chunks": "concurrent_files, chunks of 500 m"}
engine.CUTS["half"] = (0, 500)


def loop_fields(done, _seconds: float, cpu: float) -> dict:
    if done.returncode != 0:
        sys.exit(done.stderr)
    # The line RESULT was read before.
    return {"cpu_s": cpu}


def cells(bench: Whole) -> None:
    """The raster is one, whatever the threads and the memory, and that of lasR."""
    kept = bench.work / "max-ours.tif"
    least, most = min(bench.threads), max(bench.threads)
    for threads, *options in ((least,), (most,), (most, "--memory", f"{BUDGET}M")):
        bench.raster(threads, *options, part="check")
    shutil.copy(bench.work / "ours" / "max.tif", kept)
    theirs = bench.raster_of_lasr(most, "time", part="check")
    command = bench.in_image(IMAGE, "none", [ROOT / "tools/bench", bench.work, bench.data],
                             ["python3", ROOT / "tools/bench/cells.py", kept, theirs, *bench.tiles])
    found = bench.process(command, 1, who="cells", case="raster", part="cells")["fields"]
    print(f"cells: {found}", file=sys.stderr)
    bench.raster(most, written=True, part="check")
    written = sorted((bench.work / "ours").glob("*_out.laz"))
    command = bench.in_image(IMAGE, "none", [ROOT / "tools/bench", bench.data],
                             ["taskset", "-c", bench.of_threads(8), "python3", ROOT / "tools/bench/points.py",
                              "all", *written, "--", *bench.tiles])
    found = bench.process(command, 8, who="points", case="written", part="points")["fields"]
    print(f"points: {found}", file=sys.stderr)


def raster(bench: Whole, n: int) -> None:
    steps = []
    for threads in bench.threads:
        of = {"part": "raster", "round": n}
        steps += [partial(bench.compute, threads, **of), partial(bench.raster, threads, **of)]
        steps += [partial(bench.raster_of_lasr, threads, strategy, spare, **of)
                  for strategy in (NAMES if threads > 1 else ("time",))
                  for spare in ((False, True) if threads > 1 else (False,))]
        if not bench.lean:
            steps.append(partial(bench.raster, threads, written=True, **of))
    in_turn(n, steps)


def memory(bench: Whole, n: int) -> None:
    in_turn(n, [partial(bench.raster, max(bench.threads), "--memory", f"{BUDGET}M", written=written,
                        part="memory", round=n) for written in (False, True)])


def second(bench: Whole, n: int) -> None:
    remote(bench, n, SECOND, "second")


def remote(bench: Whole, n: int, query=None, part="remote") -> None:
    query = query or bench.query
    corners = zip(("xmin", "ymin", "xmax", "ymax"), query["rectangle"])
    reader = {name: [value] for name, value in corners}
    stages = [{"algoname": "summarise"}]
    of = {"part": part, "round": n}

    def ours(case: str, *options) -> None:
        run = bench.lasr_run(case, stages, 16, *options, files=query["files"], query=reader,
                             may_fail=True, **of)
        print(f"{part}: {case}: {run['fields']['wall_s']:.1f} s, "
              f"{run['fields'].get('outcome', 'no report')}", file=sys.stderr)

    def theirs() -> None:
        # Its main thread has a CPU of its own in every second run.
        spare = n % 2 == 1
        cpus = bench.of_threads(16 + spare)
        command = bench.in_image(
            EPT_IMAGE, "bridge", [ROOT / "spikes/lasr"],
            ["taskset", "-c", cpus, "Rscript", ROOT / "spikes/lasr/ept.R",
             "/opt/lasr/rlib-pea", *query["files"], *query["rectangle"], "concurrent_files", 16])

        def read(done, seconds: float, cpu: float) -> dict:
            fields = {"process_s": seconds, "cpu_s": cpu, "status": done.returncode}
            return fields | ({"error": done.stderr[-2000:]} if done.returncode else {})

        bench.process(command, 16, read=read, cpus=cpus, who="lasr-spare" if spare else "lasr",
                      case="concurrent_files", **of)
    steps = [partial(ours, "defaults"), *([theirs] if query.get("lasr") else [])]
    in_turn(n, steps + [partial(ours, f"at most {most} in flight", "--io-concurrency", most)
                        for most in (bench.connections if part == "remote" else ())])


def run(arguments) -> None:
    os.chdir(ROOT)
    there = machine.order()["logical"]
    arguments.threads = machine.rows(arguments.threads, there)
    # QR-5 names 16 threads, and lasR has one more.
    if set(arguments.parts) & {"remote", "second"} and not arguments.cpus and there < 17:
        sys.exit(f"the remote queries need 17 CPUs, and {there} are there")
    bench = Whole(arguments)
    bench.query = json.loads(Path(arguments.query).read_text("utf-8")) if arguments.query else QUERY
    bench.connections = arguments.connections
    git = {name: subprocess.run(["git", *command], check=True, text=True, capture_output=True).stdout
           for name, command in (("commit", ["rev-parse", "HEAD"]), ("changes", ["status", "--porcelain"]))}
    bench.write({"part": "setup", "commit": git["commit"].strip(),
                 "changes": len(git["changes"].splitlines()), "system": " ".join(os.uname()[::2]),
                 "machine": machine.describe(), "image": IMAGE,
                 "ept_image": EPT_IMAGE, "query": bench.query, "on": arguments.cpus or "own",
                 "rounds": arguments.rounds, "passes": arguments.passes,
                 "at": time.strftime("%FT%TZ", time.gmtime())})
    try:
        if arguments.nothing:
            bench.write({"part": "done", "at": time.strftime("%FT%TZ", time.gmtime())})
            return
        if set(arguments.parts) & {"cells", "raster"}:
            # By file lasR also reads what lies on the edge of a file from those that
            # touch it: an index spares it the rest of them.
            bench.index()

        def do(name: str) -> None:
            if name == "cells":
                cells(bench)
                return
            rounds = {"memory": readers.LEAST, "remote": arguments.passes, "second": arguments.passes}.get(name, bench.rounds)
            for n in range(rounds):
                globals()[name](bench, n + 1)
                print(f"{name}: round {n + 1} of {rounds}", file=sys.stderr)
                if name == "raster" and bench.enough(name):
                    break

        engine.each_part(bench, arguments.parts, do, ("memory", "second"))
        bench.write({"part": "done", "at": time.strftime("%FT%TZ", time.gmtime())})
    except engine.Hung as why:
        sys.exit(f"not measured: {why}")
    finally:
        shutil.rmtree(bench.work)


class Log(engine.Log):
    """The runs by part, who, case, strategy and threads, round by round."""

    def __init__(self, path: str, every: bool, cut: bool):
        super().__init__(path, every, cut)
        self.cells = next((e["fields"] for e in self.entries if e["part"] == "cells"), None)
        self.written = next((e["fields"] for e in self.entries if e["part"] == "points"), None)

    def key(self, e: dict) -> tuple:
        return (e["part"], e["who"], e["case"], e.get("strategy"), e["threads"])

    def threads(self) -> list:
        return sorted({key[4] for key in self.runs if key[0] == "raster"})

    def apart(self, of: str) -> str:
        if not self.cells:
            return "the cells were not compared with lasR's"
        # Cells that differ as V21 says are declared: lasR's are the wrong ones. A log from
        # before that was looked at has no such field, and there none may differ.
        off = self.cells.get("not_by_v21", self.cells["differ"])
        if self.cells["same_place"] != "yes" or int(self.cells["alone"]) or int(off):
            return "the cells are not lasR's"
        if not int(self.cells["ours"]):
            return "the rasters have no cells"
        if of != "written":
            return ""
        if not self.written:
            return "the points that were written were not compared"
        return "" if self.written["same_points"] == "yes" else "the points that were written are not those of the tiles"


def compared_later(log: Log, path: str) -> None:
    """Takes the comparison of the cells from another log, of the part `cells` alone: of the
    same program and of the same two rasters. Nothing is timed for it."""
    other = Log(path, every=False, cut=False)
    one, two = log.setup, other.setup
    programs = ["crates", "Cargo.toml", "Cargo.lock", "rust-toolchain.toml"]
    if one["changes"] or two["changes"] or subprocess.run(
            ["git", "-C", ROOT, "diff", "--quiet", one["commit"], two["commit"], "--", *programs],
            stderr=subprocess.DEVNULL, check=False).returncode:
        sys.exit(f"{path} compared the cells of another program")
    if not (log.cells and other.cells):
        sys.exit("one of the logs has no comparison of the cells")
    for name in ("commit", "same_place", "ours", "lasr", "alone", "differ", "beyond_1_mm", "most", "bytes"):
        if log.cells[name] != other.cells[name]:
            sys.exit(f"{path} compared other rasters: {name} is {other.cells[name]}, and was {log.cells[name]}")
    log.cells = log.cells | {name: v for name, v in other.cells.items() if name not in log.cells}


def tell_cells(log: Log) -> None:
    if log.cells:
        print("The cells against lasR's: " + ", ".join(f"{k} {v}" for k, v in log.cells.items()) + ".\n")
    if log.written:
        print("The points written to LAZ against those of the tiles: "
              + ", ".join(f"{k} {v}" for k, v in log.written.items()) + ".\n")


def of_raster(log: Log) -> None:
    tell_cells(log)
    rows, verdicts = [], []
    for threads in log.threads():
        theirs = {}
        for key, runs in log.runs.items():
            part, who, case, strategy, of = key
            if part != "raster" or of != threads or who == "loop":
                continue
            name = {"raster": "lasrust", "written": "lasrust, and points"}.get(case, f"lasR, {strategy}")
            if who.startswith("lasr") and who != "lasr-rs":
                # Each strategy has to be there on one CPU more too.
                theirs[(part, "lasr", case, strategy, of)] = name
                if threads > 1:
                    theirs[(part, "lasr-spare", case, strategy, of)] = f"{name}, on one CPU more"
                name += ", on one CPU more" if who == "lasr-spare" else ""
            counted = log.counted(key)
            rows.append([name, str(threads), spread([wall(e) for e in counted]),
                         spread(log.field(key, "cpu_s"), 1), engine.highest(runs),
                         f"{len(counted)} of {len(runs)}"])
        ours = ("raster", "lasr-rs", "raster", None, threads)
        if theirs and ours in log.runs:
            name, speed, time, whole, added, room = engine.beside(
                log, "raster", [(name, key) for key, name in theirs.items()], ours)
            verdicts.append([str(threads), name, spread(speed), time, spread(whole), spread(added), room])
    table("The 1 m `max` raster of the four tiles",
          ["What", "Threads", "Seconds", "CPU seconds", "Highest peak, MiB", "Rounds that count"], rows)
    table("QR-3: beside the strategy of lasR that is the fastest with so many threads",
          ["Threads", "Strategy", "lasrust is faster by", "No more time",
           "Its peak over lasR's", "Over lasR's without R", "No more memory"], verdicts)
    if rows:
        print("Of `lasrust` the whole process is timed, of lasR `exec()` alone. The peaks are of all "
              "rounds; lasR's includes R, and what R and the library took before the run is taken "
              "off beside it: both must hold.\n")
        alone = log.field(("raster", "lasr-rs", "raster", None, min(log.threads())), "cpu_s")
        engine.tell_codecs(log.cells, median(alone) if alone else None)


def of_scaling(log: Log) -> None:
    rows = []
    loop = lambda t: ("raster", "loop", "compute", None, t)
    for threads in log.threads()[1:]:
        for case, name in (("raster", "the raster"), ("written", "the raster and the points")):
            def key(t, case=case):
                return ("raster", "lasr-rs", case, None, t)
            # All four of a round count, or the round does not.
            four = [[wall(e) for e in of] for of in log.rounds(key(1), key(threads), loop(1), loop(threads))]
            ours, theirs = [a / b for a, b, _, _ in four], [c / d for _, _, c, d in four]
            parts = [a / b for a, b in zip(ours, theirs)]
            rows.append([name, str(threads), spread(ours), spread(theirs), spread(parts),
                         log.verdict(case, lambda v: v >= SCALING, parts) if threads == engine.MOST else ""])
    table("QR-6: speed-up over one thread, beside that of a loop that only computes",
          ["Pipeline", "Threads", "Its speed-up", "The loop's", "Part of it", f"At least {SCALING}"], rows)


def of_memory(log: Log) -> None:
    if not any(key[0] == "raster" for key in log.runs):
        tell_cells(log)
    rows = [[key[2], str(key[4]), engine.highest(runs), str(len(runs)),
             log.below(key[2], "memory", runs, BUDGET, key[4])]
            for key, runs in log.runs.items() if key[0] == "memory"]
    table(f"QR-7: the highest peak with a budget of {BUDGET:,} MiB",
          ["Pipeline", "Threads", "MiB", "Runs", f"Below {BUDGET * OVER:,.0f}"], rows)


def of_second(log: Log) -> None:
    of_remote(log, "second", "OQ-6: the query of the second host, run by run")


def found(entry: dict):
    """The points that a remote run gave, or None when it failed."""
    fields = entry["fields"]
    given = fields.get("kept") if entry["who"] == "lasr-rs" else fields.get("npoints")
    return int(given) if fields["status"] == 0 and given is not None else None


def of_remote(log: Log, part="remote", title="QR-5: the remote query, run by run") -> None:
    known = log.setup["query"]["points"] if part == "remote" else None
    every = [(key, e) for key, runs in log.runs.items() if key[0] == part for e in runs]
    if known is None:
        known = next((found(e) for _, e in every if found(e) is not None), None)

    def whole(e: dict) -> bool:
        return found(e) is not None and found(e) == known

    def asked(e: dict) -> list:
        kinds = [e["fields"]["io"][kind] for kind in ("metadata", "points")]
        return [sum(kind[name] for kind in kinds) for name in ("requests", "retries", "throttled", "bytes")]

    rows = []
    for key, e in every:
        f, ours = e["fields"], key[1] == "lasr-rs"
        row = ["lasrust" if ours else "lasR", key[2] + (", on 17 CPUs" if key[1] == "lasr-spare" else ""), str(e["round"]), "yes" if whole(e) else "no",
               f"{wall(e):.1f}" if "wall_s" in f else "-", f"{float(f['cpu_s']):.1f}"]
        if ours:
            row += [*map(str, asked(e)[:3]), f"{asked(e)[3] / 1e6:.1f}"] if "io" in f else ["not known"] * 4
            row.append("none" if wall(e) < ATTEMPT else "not known")
        rows.append(row + [""] * (11 - len(row)))
    table(title, ["Who", "Case", "Round", "Complete", "Seconds",
          "CPU seconds", "Requests", "Retries", "Throttled", "MB", "Attempts beyond IO-8"], rows)
    # Every run of ours counts, also one that failed; of lasR those that are complete.
    ours = log.runs.get((part, "lasr-rs", "defaults", None, 16), [])
    if not ours:
        return
    done, judge = [e for e in ours if whole(e)], part == "remote"
    theirs = [wall(e) for key, e in every if key[1] != "lasr-rs" and whole(e)]
    beside_both = {key[1] for key, e in every if key[1] != "lasr-rs" and whole(e)} == {"lasr", "lasr-spare"}
    why = ("a trial, on CPUs that were given" if log.setup["on"] != "own" else
           "not the query of QR-5" if log.setup["query"] != QUERY else
           f"fewer than {readers.LEAST} runs" if len(ours) < readers.LEAST else "")

    def verdict(asks: str, holds: bool, lacks="") -> str:
        """What QR-5 asks for, and whether it holds. What is not known cannot fulfil it."""
        if not judge:
            return ""
        lack = why or (lacks if holds else "")
        return f"; QR-5 asks for {asks}: " + (f"not judged: {lack}" if lack else "yes" if holds else "no")

    print(f"- Complete: {len(done)} of {len(ours)}{verdict('all of five', len(done) == len(ours))}.")
    counts = [asked(e) for e in ours if "io" in e["fields"]]
    requests, again = (sum(one[i] for one in counts) for i in (0, 1))
    if requests:
        lacks = "" if len(counts) == len(ours) else "of a run that failed they are not known"
        told = verdict(f"less than {100 * RETRIES:.0f}", again < RETRIES * requests, lacks)
        print(f"- Retries: {100 * again / requests:.2f} % of the {requests} requests of all runs{told}.")
    slowest = max(map(wall, ours))
    beside = (f"lasR's best complete run {min(theirs):.1f} s, its `exec()` alone" if theirs else
              "no run of lasR is complete")
    # A run that failed took no time that could be held against lasR's.
    holds = len(done) == len(ours) and (not theirs or slowest <= min(theirs))
    told = verdict("no more time than lasR's best", holds, "" if beside_both else
                   "there is no time of lasR on 16 CPUs and on 17")
    print(f"- The slowest run took {slowest:.1f} s, the whole process; {beside}{told}.")
    long = [e for e in ours if wall(e) >= ATTEMPT]
    print(f"- Attempts longer than IO-8 allows: {'not known' if long else 'none'}"
          f"{verdict('none', True, 'a run took longer than the least bound' if long else '')}.\n")


TABLES = {"raster": of_raster, "scaling": of_scaling, "memory": of_memory, "remote": of_remote,
          "second": of_second}


def main() -> None:
    parser = argparse.ArgumentParser(description=__doc__, formatter_class=argparse.RawTextHelpFormatter)
    commands = parser.add_subparsers(required=True, dest="command")
    one = commands.add_parser("run")
    one.add_argument("log")
    one.add_argument("--nothing", action="store_true",
                     help="begin and end, and measure nothing: for tools/bench/machine.py")
    one.add_argument("--parts", nargs="+", choices=PARTS, default=list(PARTS))
    one.add_argument("--rounds", type=int, default=7)
    one.add_argument("--passes", type=int, default=5, help="rounds of the remote query")
    one.add_argument("--threads", nargs="+", type=int, default=[1, 8, 16])
    one.add_argument("--lean", action="store_true", help="only what a target asks for")
    one.add_argument("--connections", nargs="+", type=int, default=[], help="for `remote`")
    one.add_argument("--query", help="a file that names another remote query")
    one.add_argument("--data", default=f"{os.environ.get('LASRUST_DATA', 'data')}/benchmark")
    one.add_argument("--cpus", help="a list for taskset in place of every set, for a trial")
    two = commands.add_parser("tables")
    two.add_argument("log")
    two.add_argument("tables", nargs="*", metavar="TABLE", help=", ".join(TABLES))
    two.add_argument("--all-rounds", action="store_true", help="for a trial: no round is left out")
    two.add_argument("--cut", action="store_true", help="a log whose script was stopped")
    two.add_argument("--cells", metavar="LOG", help="a later log of the part `cells` alone, which looked at V21")
    arguments = parser.parse_args()
    if arguments.command == "run":
        run(arguments)
        return
    if unknown := set(arguments.tables) - set(TABLES):
        parser.error(f"no such table: {', '.join(sorted(unknown))}")
    log = Log(arguments.log, arguments.all_rounds, arguments.cut)
    if arguments.cells:
        compared_later(log, arguments.cells)
    engine.tell(log)
    parts = {key[0] for key in log.runs}
    needs = {"scaling": "raster"}
    for name in arguments.tables or TABLES:
        if needs.get(name, name) in parts:
            TABLES[name](log)


if __name__ == "__main__":
    machine.until_stopped(main)
