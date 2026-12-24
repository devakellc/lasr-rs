#!/usr/bin/env python3
"""Measures the program `lasr` beside lasR for the end of phase 2b (QR-3, QR-5 to QR-7),
and prints the tables of docs/benchmarks.md.

    tools/bench/whole.sh OUT [TILES]
    python3 tools/bench/whole.py run LOG [--parts cells raster memory remote] [--rounds 7]
        [--threads 1 8 16] [--data DIRECTORY] [--cpus LIST] [--query FILE]
    python3 tools/bench/whole.py tables LOG [--all-rounds] [--cut] [TABLE ...]

whole.sh is the measurement of record; the rest is for trials and for a part of it. It
works as tools/bench/engine.py does, whose rounds, CPUs, wait for a quiet machine and
rule for a disturbed round it uses. It needs, beside docker and the image of
tools/reference, `cargo build --release -p lasr-cli` and
`cargo build --release -p lasr-engine --example compute`, and for `remote` the image
of tools/bench/lasr-ept.

Of `lasr` the whole process is timed, from its start to its end, and of lasR `exec()`
alone, after one over a small file: what R takes to start is not held against it.
The parts:

- cells: the 1 m `max` raster of the four tiles has the same bytes with the fewest and
  the most threads and with 4 GiB, and its cells are compared with those of lasR;
- raster: in each round, for each number of threads, the loop that only computes, the
  raster by `lasr`, by lasR with each strategy that uses so many threads, and `lasr`
  that writes the raster and the points to one LAZ file for each tile (QR-3, QR-6).
  lasR has an index beside each tile, made before anything is timed;
- memory: the peak of both pipelines of `lasr` with a budget of 4 GiB (QR-7);
- remote: the benchmark query, or that of --query, in rounds of its own (--passes,
  five): `lasr run --threads 16` at default settings, then lasR's branch
  parallel-ept-acquisition with its best strategy (QR-5). A run that fails is written
  down and the others go on, since how many complete is what is asked. Each round
  fetches 391 MB with `lasr` and some 570 with lasR. --connections 8 16 32 64 adds
  runs of `lasr` with so many requests in flight at most (OQ-6);
- second: a square of 750 m of a dataset of NOAA on S3 in another region, about 400 MB,
  by `lasr` alone at default settings, as many times (OQ-6, OQ-344).

A file for --query is JSON: `files`, a list of URLs; `rectangle`, xmin, ymin, xmax and
ymax; `points`, how many the query has, or null; and `lasr`, whether lasR runs it too.
"""

import argparse
import hashlib
import json
import os
import shutil
import subprocess
import sys
import time
from pathlib import Path
from statistics import median

import engine
import readers
from engine import IMAGE, ROOT, Bench, spread, table, wall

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
BUDGET = 4096  # MiB, of QR-7
OVER = 1.15  # of the budget, the most that the process may take
SCALING = 0.7  # of the speed-up of the loop (QR-6)
RETRIES = 0.01  # of the requests (QR-5)
# The least time that IO-8 gives an attempt before it ends it: 80 s before the body.
# A run that is over sooner had no attempt that lasted longer.
ATTEMPT = 80


class Whole(Bench):
    def lasr_run(self, name: str, stages: list, threads: int, *options, files=None, query=None,
                 may_fail=False, **what) -> dict:
        """Runs a pipeline with the program, into a directory that was empty."""
        out, path = self.work / "ours", self.work / f"{name}.json"
        shutil.rmtree(out, ignore_errors=True)
        out.mkdir()
        report = self.work / "report.json"
        report.unlink(missing_ok=True)
        text = json.dumps({"pipeline": [
            {"algoname": "build_catalog", "files": files or self.tiles, "buffer": 0, "chunk": 0},
            {"algoname": "reader", **(query or {})}, *stages]})
        path.write_text(text.replace("@OUT@", str(out)), "utf-8")
        command = [RELEASE / "lasr", "run", path, "--threads", threads, "--no-progress",
                   "--report", report, "--result", self.work / "result.json", *options]

        def read(done, seconds: float, cpu: float) -> dict:
            if done.returncode != 0 and not may_fail:
                sys.exit(f"{command}: {done.stdout}{done.stderr}")
            fields = {"wall_s": seconds, "cpu_s": cpu, "status": done.returncode}
            if done.returncode != 0:
                fields["error"] = done.stderr[-2000:]
            if report.exists():
                told = json.loads(report.read_text("utf-8"))
                fields |= {"peak_mib": (told["memory"]["peak"] or 0) / 2**20,
                           "budget_mib": told["memory"]["budget"] / 2**20,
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
        kept = run["fields"].get("kept")
        if self.points.setdefault("raster", kept) != kept:
            sys.exit(f"{kept} points, and before {self.points['raster']}")
        return run

    def raster_of_lasr(self, threads: int, strategy: str, **what) -> Path:
        output = self.work / "lasr" / "max.tif"
        output.unlink(missing_ok=True)
        self.lasr("raster", self.tiles, f"raster:{output}", "file", threads, strategy,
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


NAMES = {"time": "concurrent_points", "files": "concurrent_files", "nested": "nested"}


def loop_fields(done, _seconds: float, cpu: float) -> dict:
    if done.returncode != 0:
        sys.exit(done.stderr)
    # The line RESULT was read before.
    return {"cpu_s": cpu}


def cells(bench: Whole) -> None:
    """The raster is one, whatever the threads and the memory, and that of lasR."""
    hashes, kept = {}, bench.work / "max-ours.tif"
    least, most = min(bench.threads), max(bench.threads)
    for threads, *options in ((least,), (most,), (most, "--memory", f"{BUDGET}M")):
        run = bench.raster(threads, *options, part="check")
        made = bench.work / "ours" / "max.tif"
        hashes[(threads, *options)] = hashlib.sha256(made.read_bytes()).hexdigest()
        if run["fields"]["outcome"] != "completed":
            sys.exit(f"the raster is {run['fields']['outcome']}")
    if len(set(hashes.values())) > 1:
        sys.exit(f"the raster depends on the threads or the memory: {hashes}")
    shutil.copy(bench.work / "ours" / "max.tif", kept)
    theirs = bench.raster_of_lasr(most, "time", part="check")
    command = bench.in_image(IMAGE, "none", [ROOT / "tools/bench", bench.work],
                             ["python3", ROOT / "tools/bench/cells.py", kept, theirs])
    found = bench.process(command, 1, who="cells", case="raster", part="cells")["fields"]
    print(f"cells: {found}", file=sys.stderr)


def raster(bench: Whole, n: int) -> None:
    for threads in bench.threads:
        of = {"part": "raster", "round": n}
        bench.compute(threads, **of)
        bench.raster(threads, **of)
        for strategy in NAMES if threads > 1 else ("time",):
            bench.raster_of_lasr(threads, strategy, **of)
        bench.raster(threads, written=True, **of)


def memory(bench: Whole, n: int) -> None:
    # One thread takes long, and what is asked for is no time.
    for threads in bench.threads if n == 1 else (max(bench.threads),):
        for written in (False, True):
            bench.raster(threads, "--memory", f"{BUDGET}M", written=written, part="memory", round=n)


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

    ours("defaults")
    if query.get("lasr"):
        command = bench.in_image(
            EPT_IMAGE, "bridge", [ROOT / "spikes/lasr"],
            ["taskset", "-c", bench.of_threads(16), "Rscript", ROOT / "spikes/lasr/ept.R",
             "/opt/lasr/rlib-pea", *query["files"], *query["rectangle"], "concurrent_files", 16])

        def read(done, seconds: float, cpu: float) -> dict:
            fields = {"process_s": seconds, "cpu_s": cpu, "status": done.returncode}
            return fields | ({"error": done.stderr[-2000:]} if done.returncode else {})

        bench.process(command, 16, read=read, who="lasr", case="concurrent_files", **of)
    for most in bench.connections if part == "remote" else ():
        ours(f"at most {most} in flight", "--io-concurrency", most)


def run(arguments) -> None:
    os.chdir(ROOT)
    bench = Whole(arguments)
    bench.query = json.loads(Path(arguments.query).read_text("utf-8")) if arguments.query else QUERY
    bench.connections = arguments.connections
    git = {name: subprocess.run(["git", *command], check=True, text=True, capture_output=True).stdout
           for name, command in (("commit", ["rev-parse", "HEAD"]), ("changes", ["status", "--porcelain"]))}
    model = next(line for line in Path("/proc/cpuinfo").read_text("utf-8").splitlines()
                 if line.startswith("model name"))
    bench.write({"part": "setup", "commit": git["commit"].strip(),
                 "changes": len(git["changes"].splitlines()), "system": " ".join(os.uname()[::2]),
                 "cpu": model.split(": ")[1], "cpus": os.cpu_count(), "image": IMAGE,
                 "ept_image": EPT_IMAGE, "query": bench.query, "on": arguments.cpus or "own",
                 "rounds": arguments.rounds, "passes": arguments.passes,
                 "at": time.strftime("%FT%TZ", time.gmtime())})
    try:
        if set(arguments.parts) & {"cells", "raster"}:
            # By file lasR also reads what lies on the edge of a file from those that
            # touch it: an index spares it the rest of them.
            bench.index()

        def do(name: str) -> None:
            if name == "cells":
                cells(bench)
                return
            rounds = {"memory": 3, "remote": arguments.passes, "second": arguments.passes}.get(name, bench.rounds)
            for n in range(rounds):
                globals()[name](bench, n + 1)
                print(f"{name}: round {n + 1} of {rounds}", file=sys.stderr)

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
        self.runs, self.cells = {}, None
        for e in map(json.loads, Path(path).read_text("utf-8").splitlines()):
            if e["part"] == "cells":
                self.cells = e["fields"]
            if "round" in e:
                key = (e["part"], e["who"], e["case"], e.get("strategy"), e["threads"])
                self.runs.setdefault(key, []).append(e)

    def counted(self, key: tuple) -> list:
        return [e for e in self.runs.get(key, []) if not self.disturbed(e)]

    def threads(self) -> list:
        return sorted({key[4] for key in self.runs if key[0] == "raster"})

    def verdict(self, values: list, holds) -> str:
        """Whether the median meets a target: of enough rounds, or not judged."""
        if self.every or len(values) < readers.LEAST:
            return "not judged"
        return "yes" if holds(median(values)) else "no"


def of_raster(log: Log) -> None:
    if log.cells:
        print("The cells against lasR's: " + ", ".join(f"{k} {v}" for k, v in log.cells.items()) + ".\n")
    rows, verdicts = [], []
    for threads in log.threads():
        best = None
        for key, runs in log.runs.items():
            part, who, case, strategy, of = key
            if part != "raster" or of != threads or case not in ("raster", "raster-raster", "written"):
                continue
            name = f"lasR, {strategy}" if who == "lasr" else {"raster": "lasr-rs", "written": "lasr-rs, and points"}[case]
            counted = log.counted(key)
            rows.append([name, str(threads), spread([wall(e) for e in counted]),
                         spread(log.field(key, "cpu_s"), 1), spread(log.field(key, "peak_mib"), 0),
                         f"{len(counted)} of {len(runs)}"])
            if who == "lasr" and counted:
                best = min(best or (float("inf"), key), (median(wall(e) for e in counted), key))
        if not best:
            continue
        ours = ("raster", "lasr-rs", "raster", None, threads)
        speed = log.ratio(best[1], ours)
        pairs = zip(log.runs[ours], log.runs[best[1]])
        peaks = [float(a["fields"]["peak_mib"]) / float(b["fields"]["peak_mib"]) for a, b in pairs]
        verdicts.append([str(threads), best[1][3], spread(speed), log.verdict(speed, lambda v: v >= 1),
                         spread(peaks), log.verdict(peaks, lambda v: v <= 1)])
    table("The 1 m `max` raster of the four tiles",
          ["What", "Threads", "Seconds", "CPU seconds", "Peak, MiB", "Rounds that count"], rows)
    table("QR-3: beside the strategy of lasR that is the fastest with so many threads",
          ["Threads", "Strategy", "lasr-rs is faster by", "No more time",
           "Its peak over lasR's", "No more memory"], verdicts)


def of_scaling(log: Log) -> None:
    rows = []
    loop = lambda t: ("raster", "loop", "compute", None, t)
    for threads in log.threads()[1:]:
        for case, name in (("raster", "the raster"), ("written", "the raster and the points")):
            def key(t, case=case):
                return ("raster", "lasr-rs", case, None, t)
            # All four of a round count, or the round does not.
            four = zip(*(log.runs.get(k, []) for k in (key(1), key(threads), loop(1), loop(threads))))
            four = [[wall(e) for e in of] for of in four if not any(map(log.disturbed, of))]
            ours, theirs = [a / b for a, b, _, _ in four], [c / d for _, _, c, d in four]
            parts = [a / b for a, b in zip(ours, theirs)]
            rows.append([name, str(threads), spread(ours), spread(theirs), spread(parts),
                         log.verdict(parts, lambda v: v >= SCALING) if threads == 16 else ""])
    table("QR-6: speed-up over one thread, beside that of a loop that only computes",
          ["Pipeline", "Threads", "Its speed-up", "The loop's", "Part of it", f"At least {SCALING}"], rows)


def of_memory(log: Log) -> None:
    rows = []
    for key, runs in log.runs.items():
        if key[0] == "memory":
            # A peak is one, whatever else the machine did.
            peak = max(float(e["fields"]["peak_mib"]) for e in runs)
            rows.append([key[2], str(key[4]), f"{peak:.0f}", str(len(runs)),
                         "yes" if peak < BUDGET * OVER else "no"])
    table(f"QR-7: the highest peak with a budget of {BUDGET:,} MiB",
          ["Pipeline", "Threads", "MiB", "Runs", f"Below {BUDGET * OVER:,.0f}"], rows)


def of_second(log: Log) -> None:
    of_remote(log, "second", "OQ-6: the query of the second host, run by run", None)


def of_remote(log: Log, part="remote", title="QR-5: the remote query, run by run", points=0) -> None:
    rows, points = [], log.setup["query"]["points"] if points == 0 else points
    for key, runs in log.runs.items():
        if key[0] != part:
            continue
        ours = key[1] == "lasr-rs"
        for e in runs:
            f = e["fields"]
            found = f.get("kept") if ours else f.get("npoints")
            points = found if points is None and f["status"] == 0 else points
            whole = f["status"] == 0 and found is not None and int(points) == int(found)
            row = ["lasr-rs" if ours else "lasR", key[2], str(e["round"]), "yes" if whole else "no",
                   f"{wall(e):.1f}" if "wall_s" in f else "-", f"{float(f['cpu_s']):.1f}"]
            if ours and "io" in f:
                kinds = [f["io"]["metadata"], f["io"]["points"]]
                asked, again, refused, size = (sum(k[name] for k in kinds)
                                               for name in ("requests", "retries", "throttled", "bytes"))
                row += [str(asked), str(again), str(refused), f"{size / 1e6:.1f}",
                        "none" if wall(e) < ATTEMPT else "not known"]
            rows.append(row + [""] * (11 - len(row)))
    table(title, ["Who", "Case", "Round", "Complete", "Seconds",
          "CPU seconds", "Requests", "Retries", "Throttled", "MB", "Attempts beyond IO-8"], rows)
    ours = [e for e in log.runs.get((part, "lasr-rs", "defaults", None, 16), [])]
    theirs = [wall(e) for key, runs in log.runs.items() if key[:2] == (part, "lasr")
              for e in runs if e["fields"]["status"] == 0]
    done = [r for r in rows if r[0] == "lasr-rs" and r[1] == "defaults" and r[3] == "yes"]
    asked, again = (sum(int(r[i]) for r in done) for i in (6, 7))
    print(f"- Complete: {len(done)} of {len(ours)}; QR-5 asks for 5 of 5.")
    if asked:
        print(f"- Retries: {100 * again / asked:.2f} % of {asked} requests; QR-5 asks for less than "
              f"{100 * RETRIES:.0f}: {'yes' if again < RETRIES * asked else 'no'}.")
    if done and theirs:
        print(f"- The slowest run took {max(float(r[4]) for r in done):.1f} s, the whole process; lasR's best "
              f"{min(theirs):.1f} s, its `exec()` alone: "
              f"{'yes' if max(float(r[4]) for r in done) <= min(theirs) else 'no'}.")
    print()


TABLES = {"raster": of_raster, "scaling": of_scaling, "memory": of_memory, "remote": of_remote,
          "second": of_second}


def main() -> None:
    parser = argparse.ArgumentParser(description=__doc__, formatter_class=argparse.RawTextHelpFormatter)
    commands = parser.add_subparsers(required=True, dest="command")
    one = commands.add_parser("run")
    one.add_argument("log")
    one.add_argument("--parts", nargs="+", choices=PARTS, default=list(PARTS))
    one.add_argument("--rounds", type=int, default=7)
    one.add_argument("--passes", type=int, default=5, help="rounds of the remote query")
    one.add_argument("--threads", nargs="+", type=int, default=[1, 8, 16])
    one.add_argument("--connections", nargs="+", type=int, default=[], help="for `remote`")
    one.add_argument("--query", help="a file that names another remote query")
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
    setup = log.setup
    print(f"Commit {setup['commit'][:12]}, {setup['changes']} files changed, {setup['at']}, "
          f"{setup['cpu']}, {setup['cpus']} CPUs, {setup['rounds']} rounds.\n")
    engine.tell_given_up(log)
    parts = {key[0] for key in log.runs}
    needs = {"scaling": "raster"}
    for name in arguments.tables or TABLES:
        if needs.get(name, name) in parts:
            TABLES[name](log)


if __name__ == "__main__":
    main()
