#!/usr/bin/env python3
"""Measures how long `lasrust run` takes to write a COPC file of a benchmark tile, beside
lasR (D370), and prints the tables of docs/benchmarks.md.

    tools/bench/copc.sh OUT [TILES]
    python3 tools/bench/copc.py run LOG [--parts tile orders] [--rounds 7] [--data DIRECTORY]
        [--disk DIRECTORY] [--cpus LIST]
    python3 tools/bench/copc.py tables LOG [--all-rounds] [--cut]

copc.sh is the measurement of record. Its way to time, its rounds, CPUs, wait for a quiet
machine and rule for a disturbed round are those of tools/bench/whole.py.

`write_las` to a `.copc.laz` name, one file from one tile of 45 million points, in one
chunk. `lasrust` has a budget of 600 MB, as D370 has it, and else its defaults. The tile
lies in memory; the files, and the scratch file of `lasrust` beside its own, are written to
DIRECTORY of --disk, the directory of LOG by default, which is to be a local disk. lasR
has two writers, and each runs with its own defaults:

- branch: the experimental writer of the branch `copc-stack`, whose rule for the octree
  `lasrust` follows (IO-63): the one that D370 means. It is in no release; the image is
  that of tools/bench/lasr-copc;
- release: the writer of lasR v0.23, of LASlib, which users have. It takes a denser
  grid, 256 where the others have 128, so that its nodes are not the same.

The parts, each in rounds until in five of them nothing was disturbed, --rounds at most:

- tile: the tile as it is, on 1, 8 and 16 threads, both writers;
- orders: the tile with its points shuffled and sorted by GPS time, on 1 and 8 threads,
  the writer of the branch alone. PDAL makes the two files before anything is timed.

lasR with N threads above one runs on N + 1 CPUs, to its advantage, and not on N as well,
to spare the hours. That a file holds the points of the tile, each once, whatever their
order, is looked at for each writer, order and number of threads in the first round, by a
sum of a hash of every record. `lasrust` has to write the same bytes in every run. A
target is met only when all that holds for both.
"""

import argparse
import hashlib
import json
import os
import shutil
import subprocess
import sys
import tempfile
import time
from functools import partial
from pathlib import Path
from statistics import median

import engine
import machine
import terrain_time
import whole
from engine import IMAGE, ROOT, in_turn, spread, table, wall

COPC_IMAGE = machine.COPC_IMAGE
MEMORY = "600M"
# The image, the library in it, and the stage as each version's own builder writes it.
WRITERS = {
    "branch": (COPC_IMAGE, "/opt/lasr/rlib-pea", {"density": 128, "experimental_writer": True, "max_extra_depth": 1}),
    "release": (IMAGE, "/opt/lasr/rlib", {"density": 256}),
}
ORDERS = {"as it is": None, "shuffled": {"type": "filters.randomize"},
          "by GPS time": {"type": "filters.sort", "dimension": "GpsTime"}}
# The orders, the threads and the writers of each part.
PARTS = {"tile": (("as it is",), (1, 8, 16), ("branch", "release")),
         "orders": (("shuffled", "by GPS time"), (1, 8), ("branch",))}


def stage(**more) -> list:
    return [{"algoname": "write_las", "filter": [""], "keep_buffer": False,
             "output": "@OUT@/made.copc.laz", **more}]


def looked_at(path: Path) -> dict:
    """The size of a file, whether it begins as COPC does, and what tells it from others."""
    with path.open("rb") as file:
        head = file.read(393)
        file.seek(0)
        return {"bytes": path.stat().st_size, "sha256": hashlib.file_digest(file, "sha256").hexdigest(),
                "copc": head[:4] == b"LASF" and head[377:381] == b"copc"}


class Copc(terrain_time.Terrain):
    def __init__(self, arguments):
        super().__init__(arguments)
        # What is written goes to the disk. The files that are read stay where they are.
        self.work.rmdir()
        self.work = Path(tempfile.mkdtemp(prefix="copc-", dir=Path(arguments.disk).resolve()))
        self.sources = {"as it is": Path(self.tiles[0])}

    def source(self, order: str) -> Path:
        """The tile in an order. PDAL makes it, and keeps every field."""
        if order not in self.sources:
            path = self.data / f"{order.replace(' ', '-')}.laz"
            text = json.dumps([self.tiles[0], ORDERS[order],
                               {"type": "writers.las", "filename": str(path), "forward": "all",
                                "compression": "true"}])
            engine.finished(["docker", "run", "--rm", "-i", "--network", "none", "--user",
                             f"{os.getuid()}:{os.getgid()}", "-e", "HOME=/tmp",
                             "--mount", f"type=bind,src={self.data},dst={self.data}", IMAGE,
                             *engine.in_time(["pdal", "pipeline", "--stdin"])],
                            input=text, text=True, check=True)
            self.sources[order] = path
            self.write({"part": "source", "case": order, "fields": self.compared(path, self.sources["as it is"])})
        return self.sources[order]

    def written(self, who: str, order: str, writer, threads: int, n: int) -> None:
        """What the run that just ended wrote, and in the first round whether its points are
        those of the tile."""
        made = self.work / ("ours" if who == "lasr-rs" else "theirs") / "made.copc.laz"
        found = looked_at(made)
        of = {"case": order, "strategy": writer, "threads": threads}
        self.write(of | {"part": "made", "who": who, "fields": found})
        if who == "lasr-rs" and self.points.setdefault(order, found["sha256"]) != found["sha256"]:
            sys.exit(f"{order}: another file with {threads} threads")
        if n > 1:
            return
        # The entry has the threads of the run, and that of the process its own.
        self.write(of | {"part": "same points", "who": who, "fields": self.compared(made, self.source(order))})

    def compared(self, made: Path, source: Path) -> dict:
        """Whether a file has the points of another, each once, in any order."""
        command = self.in_image(IMAGE, "none", [ROOT / "tools/bench", made, source], [
            "taskset", "-c", self.of_threads(8), "python3", ROOT / "tools/bench/points.py", "all", made, "--", source])
        return self.process(command, 8, who="points", case="", part="points")["fields"]

    def lasr_writes(self, order: str, writer: str, threads: int, n: int, **what) -> None:
        image, library, more = WRITERS[writer]
        spare = threads > 1
        cpus, out = self.of_threads(threads + spare), self.work / "theirs"
        shutil.rmtree(out, ignore_errors=True)
        (out / "warm").mkdir(parents=True)
        source = self.source(order)
        warm = self.document("warm", [engine.SMALL], stage(**more), threads, out / "warm")
        run = self.document("run", [source], stage(**more), threads, out)
        command = self.in_image(image, "none", [ROOT / "tools/bench", engine.SMALL, source], [
            "taskset", "-c", cpus, "Rscript", ROOT / "tools/bench/terrain_time.R", library, warm, run])
        at = command.index(image)
        command[at:at] = ["--mount", f"type=bind,src={out},dst={out}"]
        who = "lasr-spare" if spare else "lasr"
        self.process(command, threads, cpus=cpus, who=who, case=order, strategy=writer, round=n, **what)
        self.written(who, order, writer, threads, n)

    def ours_writes(self, order: str, threads: int, n: int, **what) -> None:
        run = self.lasr_run(order, stage(), threads, "--memory", MEMORY, files=[str(self.source(order))],
                            round=n, **what)
        if run["fields"].get("outcome") != "completed":
            sys.exit(f"{order}: {run['fields']}")
        self.written("lasr-rs", order, None, threads, n)


def do_part(bench: Copc, part: str) -> None:
    orders, threads, writers = PARTS[part]
    for order in orders:
        bench.source(order)
    if not bench.cpus_given:
        # PDAL is done, and the machine is to be still again.
        engine.wait_for_quiet()
    for n in range(1, bench.rounds + 1):
        in_turn(n, [step for order in orders for count in threads for step in (
            *(partial(bench.lasr_writes, order, writer, count, n, part=part) for writer in writers),
            partial(bench.ours_writes, order, count, n, part=part))])
        print(f"{part}: round {n} of {bench.rounds}", file=sys.stderr)
        if bench.enough(part):
            break


def run(arguments) -> None:
    os.chdir(ROOT)
    need = 1 + max(max(PARTS[part][1]) for part in arguments.parts)
    if not arguments.cpus and (there := machine.order()["logical"]) < need:
        sys.exit(f"{need} CPUs are needed, and {there} are there")
    arguments.threads, arguments.lean = [1, 8, 16], False
    arguments.disk = arguments.disk or str(Path(arguments.log).resolve().parent)
    bench = Copc(arguments)
    git = {name: subprocess.run(["git", *command], check=True, text=True, capture_output=True).stdout
           for name, command in (("commit", ["rev-parse", "HEAD"]), ("changes", ["status", "--porcelain"]))}
    bench.write({"part": "setup", "commit": git["commit"].strip(),
                 "changes": len(git["changes"].splitlines()), "machine": machine.describe(),
                 "image": IMAGE, "copc_image": COPC_IMAGE, "memory": MEMORY,
                 "on": arguments.cpus or "own", "rounds": arguments.rounds,
                 "at": time.strftime("%FT%TZ", time.gmtime())})
    try:
        if arguments.nothing:
            bench.write({"part": "done", "at": time.strftime("%FT%TZ", time.gmtime())})
            return
        engine.each_part(bench, arguments.parts, lambda part: do_part(bench, part), ())
        bench.write({"part": "done", "at": time.strftime("%FT%TZ", time.gmtime())})
    except engine.Hung as why:
        sys.exit(f"not measured: {why}")
    finally:
        shutil.rmtree(bench.work)


class Log(whole.Log):
    """The runs by part, who, order, writer and threads, round by round."""

    def __init__(self, path: str, every: bool, cut: bool):
        super().__init__(path, every, cut)
        self.made, self.held = {}, {}
        self.orders = {e["case"]: e["fields"] for e in self.entries if e["part"] == "source"}
        for e in self.entries:
            of = (e.get("who"), e.get("case"), e.get("strategy"), e.get("threads"))
            if e["part"] == "made":
                self.made.setdefault(of, []).append(e["fields"])
            elif e["part"] == "same points":
                self.held[of] = e["fields"]

    def apart(self, of: tuple) -> str:
        """`of`: the two runs that are compared, each as (who, order, writer, threads)."""
        order = of[0][1]
        if ORDERS[order] and self.orders.get(order, {}).get("same_points") != "yes":
            return f"the tile {order} has not the points of the tile"
        for one in of:
            name = "lasR's file" if one[0] != "lasr-rs" else "the file"
            if one not in self.held or one not in self.made:
                return f"the points of {name} were not compared with the tile's"
            if self.held[one].get("same_points") != "yes":
                return f"the points of {name} are not those of the tile"
            if not all(made["copc"] for made in self.made[one]):
                return f"{name} is not COPC"
        return ""


NAMES = {None: "lasrust", "branch": "lasR, branch copc-stack at 4c33c16a", "release": "lasR v0.23"}


def of_part(log: Log, part: str, title: str) -> None:
    rows, verdicts = [], []
    orders, counts, writers = PARTS[part]
    for order in orders:
        for threads in counts:
            ours = (part, "lasr-rs", order, None, threads)
            who = "lasr-spare" if threads > 1 else "lasr"
            theirs = [(part, who, order, writer, threads) for writer in writers]
            for key in (*theirs, ours):
                if key not in log.runs:
                    continue
                counted, made = log.counted(key), log.made.get(key[1:], [])
                held = log.held.get(key[1:], {}).get("same_points", "not compared")
                rows.append([order, str(threads), NAMES[key[3]], spread([wall(e) for e in counted], 1),
                             spread(log.field(key, "cpu_s"), 1), engine.highest(log.runs[key]),
                             f"{median([one['bytes'] for one in made]) / 1e6:.1f}" if made else "-",
                             held, f"{len(counted)} of {len(log.runs[key])}"])
            for key in theirs:
                if key in log.runs and ours in log.runs:
                    _, speed, time_, peak, added, _ = engine.beside(
                        log, (ours[1:], key[1:]), [(NAMES[key[3]], key)], ours)
                    if key[3] != "branch":
                        time_ = "" if time_ in ("yes", "no") else time_
                    verdicts.append([order, str(threads), NAMES[key[3]], spread(speed), time_, spread(peak),
                                     spread(added)])
    table(title, ["Points", "Threads", "Who", "Seconds", "CPU seconds", "Highest peak, MiB", "File, MB",
                  "The points of the tile", "Rounds that count"], rows)
    table("D370: beside each writer of lasR",
          ["Points", "Threads", "Writer", "lasrust is faster by", "No more time", "Its peak over lasR's",
           "Over lasR's without R"], verdicts)
    if rows:
        print(f"`lasrust` has a budget of {log.setup['memory']}B. Of it the whole process is timed, of lasR `exec()` "
              "alone. Above one thread lasR has one CPU more than threads. The verdict of D370 is against the "
              "writer of the branch copc-stack, which is in no release; that of v0.23 is shown beside it, with a "
              "denser grid, and reads a number of returns above 7 as 7 (V29). A peak is the highest of all rounds; "
              "lasR's includes R. The files are on the disk, the tile in memory.\n")


TABLES = {"tile": partial(of_part, part="tile", title="A COPC file of one tile"),
          "orders": partial(of_part, part="orders", title="A COPC file of the tile in other orders")}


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
    one.add_argument("--disk", help="where the files are written, beside LOG by default")
    one.add_argument("--cpus", help="a list for taskset in place of every set, for a trial")
    two = commands.add_parser("tables")
    two.add_argument("log")
    two.add_argument("--all-rounds", action="store_true", help="for a trial: no round is left out")
    two.add_argument("--cut", action="store_true", help="a log whose script was stopped")
    arguments = parser.parse_args()
    if arguments.command == "run":
        run(arguments)
        return
    log = Log(arguments.log, arguments.all_rounds, arguments.cut)
    engine.tell(log)
    for show in TABLES.values():
        show(log)


if __name__ == "__main__":
    machine.until_stopped(main)
