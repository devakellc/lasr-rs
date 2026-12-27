#!/usr/bin/env python3
"""Runs the scheduler against public hosts, runs 3 to 6 of the plan's note on P2b-4
(OQ-6), and prints their table.

    python3 tools/bench/hosts.py run LOG [--hosts usgs noaa] [--runs headers slow stops absent long]
        [--seconds 3600] [--tiles NAME=FILE]
    python3 tools/bench/hosts.py tables LOG

The runs are those of crates/lasrust-io/src/scheduler/hosts.rs, with the defaults of the
product, against tiles of the datasets of the remote benchmark, as a public server
gives them to anybody:

- headers: 16 KiB of each of 3,000 tiles, or of the 1,586 of `usgs`, as the headers of
  a catalog; then beside limits that stay at 32 and at 64;
- slow: 60 whole tiles and 120 headers through a link of 256 KiB a second, made by a
  proxy on this machine;
- stops: 100 whole tiles and 200 headers through one of 2 MiB a second that stops for
  8 of each 20 seconds;
- absent: 1,000 reads of 8 KiB, 200 of them of objects that are not there;
- long: an hour in which every 10 seconds 150 reads of 8 KiB are handed over, with the
  limit written down each second. All hosts at once, the other runs one by one.

A run ends when it has fetched 600 MB, or with its time: 5 minutes, 10 for the links
and 5 beyond the hour. By the numbers of reads it is some 440 MB for `long`, 150 for
`headers` and 10 for `absent`; the two links depend on the size of the tiles, and
carry at most 155 and 760 MB in their time.

The tiles of `usgs` are those of tools/data/manifest.json; those of `noaa` are found in
the first pages of its hierarchy. --tiles names a file with a URL on each line, for a
trial against a server of one's own: SSL_CERT_FILE is then the root that it needs.
"""

import argparse
import contextlib
import json
import os
import re
import signal
import subprocess
import sys
import tempfile
import urllib.request
from pathlib import Path

import machine
from readers import table

ROOT = Path(__file__).resolve().parents[2]
RUNS = ("headers", "slow", "stops", "absent", "long")
NOAA = "https://noaa-nos-coastal-lidar-pds.s3.amazonaws.com/entwine/geoid12b/10418"
AGENT = "lasrust-fetch/1"
# So many tiles and pages at most; and the least points of a tile, which has 16 KiB then.
TILES, PAGES, POINTS = 3000, 12, 20_000


def usgs() -> list:
    sets = json.loads((ROOT / "tools/data/manifest.json").read_text("utf-8"))["sets"]
    [one] = [s for s in sets if s["group"] == "replay"]
    return [f"{one['url']}/{path}" for path, size, _ in one["files"]
            if path.startswith("ept-data/") and size >= 16384]


def noaa() -> list:
    pages, found = ["0-0-0-0"], []
    for page in pages:
        request = urllib.request.Request(f"{NOAA}/ept-hierarchy/{page}.json",
                                         headers={"User-Agent": AGENT})
        with urllib.request.urlopen(request, timeout=60) as answer:
            nodes = json.loads(answer.read(64 << 20))
        for key, points in nodes.items():
            if not re.fullmatch(r"\d+(-\d+){3}", key):
                sys.exit("the hierarchy names a node that is none")
            if points == -1 and len(pages) < PAGES and key not in pages:
                pages.append(key)
            elif points >= POINTS:
                found.append(f"{NOAA}/ept-data/{key}.laz")
        if len(found) >= TILES:
            break
    return found[:TILES]


# The seconds after which a run hangs that should have ended by its own bounds.
OVERDUE = 1500
HOSTS = {"usgs": usgs, "noaa": noaa}


@contextlib.contextmanager
def ended(begun: list):
    """Ends what was begun when this is stopped by hand: each has a session of its own,
    which Ctrl-C does not reach."""
    try:
        yield
    except KeyboardInterrupt:
        machine.stopping()
        for process in begun:
            if process.returncode is None:
                os.killpg(process.pid, signal.SIGKILL)
                process.wait()
        raise


def run(arguments) -> None:
    os.chdir(ROOT)
    given = dict(pair.split("=", 1) for pair in arguments.tiles)
    build = ["cargo", "test", "--release", "-p", "lasrust-io", "--lib"]
    subprocess.run([*build, "--no-run"], check=True)
    failed, begun = False, []
    with ended(begun), tempfile.TemporaryDirectory() as work, open(arguments.log, "x", encoding="utf-8") as log:
        print(f"MACHINE {machine.told(machine.describe())}", file=log, flush=True)
        files = {}
        for host in [*arguments.hosts, *given]:
            files[host] = given.get(host) or f"{work}/{host}.txt"
            if host not in given:
                Path(files[host]).write_text("\n".join(HOSTS[host]()), "utf-8")
            tiles = len(Path(files[host]).read_text("utf-8").split())
            print(f"HOST {host} tiles={tiles}", file=log, flush=True)

        def begin(host: str, name: str):
            env = os.environ | {"HOST_TILES": files[host], "HOST_RUN": name,
                                "HOST_SECONDS": str(arguments.seconds)}
            return subprocess.Popen([*build, "scheduler::hosts::run_against_a_host", "--", "--ignored",
                                     "--nocapture"], env=env, text=True, stdout=subprocess.PIPE,
                                    stderr=subprocess.STDOUT, start_new_session=True)

        for name in arguments.runs:
            for group in [list(files)] if name == "long" else [[host] for host in files]:
                running = []
                for host in group:
                    running.append((host, begin(host, name)))
                    begun.append(running[-1][1])
                for host, process in running:
                    try:
                        out, _ = process.communicate(timeout=OVERDUE + (arguments.seconds if name == "long" else 0))
                    except subprocess.TimeoutExpired:
                        os.killpg(process.pid, signal.SIGKILL)
                        out, _ = process.communicate()
                    # The first may follow what the harness prints on its line.
                    lines = re.findall(r"(?:LIMITS|ERROR|RESULT) run=.*", out)
                    for line in lines:
                        print(line.replace(" ", f" host={host} ", 1), file=log, flush=True)
                    if process.returncode != 0 or not lines:
                        failed = True
                        print(f"FAILED host={host} run={name}", file=log, flush=True)
                        print(out[-2000:], file=sys.stderr)
                    print(f"{host}: {name}: {'done' if lines else 'failed'}", file=sys.stderr)
    if failed:
        sys.exit("not every run ended")


def tables(arguments) -> None:
    rows = []
    for line in Path(arguments.log).read_text("utf-8").splitlines():
        word, _, rest = line.partition(" ")
        if word == "MACHINE":
            print(f"Machine: {rest}. Figures of another machine do not belong beside these.\n")
        if word not in ("RESULT", "FAILED"):
            continue
        f = dict(part.split("=", 1) for part in rest.split())
        if word == "FAILED":
            rows.append([f["run"], f["host"], "failed", *[""] * 9])
            continue
        rows.append([f["run"], f["host"], f["rule"], f["seconds"], f["done"], f["failed"], f["requests"],
                     f["retries"], f["throttled"], f"{int(f['bytes']) / 1e6:.1f}",
                     f["falls"] + ("" if f["falls"] == "0" else ", one of them for good" if f["back_after"] == "never"
                                   else f", back after {f['back_after']} s at most"),
                     f["ended"].replace("-", " ")])
    table("The scheduler against public hosts",
          ["Run", "Host", "Limit", "Seconds", "Reads", "Failed", "Requests", "Retries", "Throttled",
           "MB", "Falls of the limit", "Ended by"], rows)


def main() -> None:
    parser = argparse.ArgumentParser(description=__doc__, formatter_class=argparse.RawTextHelpFormatter)
    commands = parser.add_subparsers(required=True, dest="command")
    one = commands.add_parser("run")
    one.add_argument("log")
    one.add_argument("--hosts", nargs="*", choices=list(HOSTS), default=list(HOSTS))
    one.add_argument("--runs", nargs="+", choices=RUNS, default=list(RUNS))
    one.add_argument("--seconds", type=int, default=3600)
    one.add_argument("--tiles", nargs="+", action="extend", default=[], metavar="NAME=FILE")
    commands.add_parser("tables").add_argument("log")
    arguments = parser.parse_args()
    (run if arguments.command == "run" else tables)(arguments)


if __name__ == "__main__":
    machine.until_stopped(main)
