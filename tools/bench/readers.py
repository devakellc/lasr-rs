#!/usr/bin/env python3
"""Prints the tables of a log of tools/bench/readers.sh, as Markdown.

    python3 tools/bench/readers.py [--all-rounds] LOG [TABLE ...]

Tables, all by default:

- qr1: per number of threads, how many times faster than lasR's
  `nothing(read = TRUE)` the readers load the file, by paired rounds, with the
  target of QR-1, at least 1; the same from memory, as the baselines of QR-1
  were measured; beside lasR's `nothing(stream = TRUE)`; and beside lasR with
  one CPU more than it has workers, which is not judged;
- qr2: how many times faster than every attribute the readers load X, Y, Z
  and the classification, by the rounds of the series, whose untimed runs leave
  both the same memory, as in P0-7, with the target of QR-2, at least 1.5, and
  from memory, as its baselines were measured. Only point formats 6 and above
  have layers to leave out: for another file no target applies;
- rates: million points per second of every series, median (best);
- decoder: the readers against the decoder of phase 0, when the log has them;
- batches: rates of an uncompressed file by size of batch;
- quiet: what the machine did beside the readers and beside lasR, in each
  series and each set of rounds, from the lines WATCH of the log.

A ratio is the median of those of the rounds, then the lowest and highest.

A round of QR-1 or of the decoder does not count when one of the two processes
compared was disturbed (`disturbed`) or has no line WATCH where others have
one, nor does a series of QR-2: the tables give the rounds that count and those
there were, and no verdict on a target when fewer than LEAST of them count.
Only the numbers of threads of JUDGED get a verdict.
The rates and the batches are of whole series, and name those that were
disturbed with a star. With --all-rounds everything counts, for a trial, and no
target is judged. A log without any line WATCH has no round to leave out.
"""

import re
import sys
from pathlib import Path
from statistics import median

# What a round may see of others and still count. STEAL is in per cent of the
# time of the CPU that lost most to the hypervisor; FOREIGN in CPUs, busy with
# what the script did not start, and FOREIGN_PER_THREAD more for each thread,
# since the busy time of the machine and that of the processes are counted in
# two ways. LEAST is the fewest rounds that give a verdict, of the seven of a
# measurement of record. Set before anything was measured with them.
STEAL = 0.5
FOREIGN = 0.25
FOREIGN_PER_THREAD = 0.01
LEAST = 5
# At one thread a run that nobody disturbs is on its CPU all the time: in the
# trial on the quiet machine wall and CPU time differed by 0.04 % at most. WAIT
# is the most a run may wait and count, as a part of its wall time: that of
# STEAL, which moves a ratio by as much. ROUNDING, in seconds, is what the two
# printed times may differ by for nothing.
WAIT = 0.005
ROUNDING = 0.01
# The numbers of threads that decide QR-1 and QR-2 (D182).
JUDGED = (1, 4, 8, 16)

FIELD = re.compile(r"(\w+)=(\[[^\]]*\]|\S+)")


def process(result: dict) -> str:
    """Which process of a round a result is of: readers.sh runs `load` and
    `stream` of the readers in one, `memory` in another, and lasR in one or two.
    A series is one process."""
    if result["round"] is None:
        return ""
    name = result["name"]
    if name.startswith("lasr"):
        return "lasr-spare" if name.startswith("lasr-spare") else "lasr"
    return name.rsplit("-", 1)[0].replace("readers-stream", "readers-load")


def results(log: str) -> list:
    """The RESULT lines: their name, round (None in a series), section, fields,
    and the fields of the line WATCH after them, None when there is none before
    the results of the next process."""
    found, unwatched = [], []
    section = ""
    points = point_format = 0
    for line in log.splitlines():
        if line.startswith("FILE "):
            facts = dict(FIELD.findall(line))
            points, point_format = int(facts["points"]), int(facts["format"])
        if line.startswith("== "):
            section = line[3:].split(" threads=")[0]
            unwatched = []
        if line.startswith("WATCH "):
            fields = dict(FIELD.findall(line))
            for r in unwatched:
                r["watch"] = fields
            unwatched = []
        m = re.match(r"(?:ROUND (\d+) )?RESULT (\S+) (.*)", line)
        if m:
            fields = dict(FIELD.findall(m[3]))
            found.append({"round": m[1] and int(m[1]), "name": m[2], "section": section,
                          "threads": int(fields["threads"]), "fields": fields,
                          "points": points, "format": point_format, "watch": None})
            unwatched = [r for r in unwatched
                         if r["round"] == found[-1]["round"]
                         and process(r) == process(found[-1])] + [found[-1]]
    return found


def wall_and_cpu(result: dict):
    """Wall and CPU time of a result at one thread, else None."""
    if result["threads"] != 1 or "cpu_s" not in result["fields"]:
        return None
    return float(result["fields"]["median_s"]), float(result["fields"]["cpu_s"])


def disturbed(result: dict) -> bool:
    """Whether its line WATCH says so or is missing, or it waited for its CPU.
    The CPUs busy with others cannot be fewer than none: far below, the count is
    wrong."""
    fields = result["watch"]
    if fields is None or float(fields["steal_pct"]) > STEAL:
        return True
    if wall_and_cpu(result):
        wall, cpu = wall_and_cpu(result)
        if wall - cpu > WAIT * wall + ROUNDING:
            return True
    return (abs(float(fields["foreign_cpus"]))
            > FOREIGN + FOREIGN_PER_THREAD * result["threads"])


class Rounds:
    """Which results count: every one with `every`, or in a log without WATCH."""

    def __init__(self, found: list, every: bool):
        self.every = every
        self.all = every or not any(r["watch"] for r in found)

    def count(self, *results) -> bool:
        return self.all or not any(disturbed(r) for r in results)


def table(title: str, head: list, rows: list) -> None:
    if not rows:
        return
    print(f"**{title}**\n")
    print("| " + " | ".join(head) + " |")
    print("|" + "---|" * len(head))
    for row in rows:
        print("| " + " | ".join(row) + " |")
    print()


def paired(found: list, rounds: Rounds, slow: str, fast: str, section: str,
           optional: bool = False) -> dict:
    """Per number of threads, the ratios time of `slow` / time of `fast` of the
    rounds of a section that have both, None for a round that does not count.
    `optional`: some numbers of threads have no `slow`."""
    times = {}
    for r in found:
        if r["round"] is not None and r["section"].startswith(section):
            times[r["threads"], r["round"], r["name"]] = r
    ratios = {}
    for (threads, n, name), one in sorted(times.items(), key=lambda item: item[0]):
        other = times.get((threads, n, fast))
        if name == slow and other:
            ratios.setdefault(threads, []).append(
                float(one["fields"]["median_s"]) / float(other["fields"]["median_s"])
                if rounds.count(one, other) else None)
    # Every number of threads that was measured has every round.
    measured = {t for t, _, name in times if not optional or name == slow}
    expected = max((n for _, n, _ in times), default=0)
    for threads in sorted(measured):
        if len(ratios.get(threads, [])) != expected:
            sys.exit(f"{slow} and {fast} at {threads} threads: {len(ratios.get(threads, []))} "
                     f"rounds of {expected} have both")
    return ratios


def ratio_rows(label: str, ratios: dict, target, every: bool) -> list:
    rows = []
    for threads, measured in ratios.items():
        values = [v for v in measured if v is not None]
        if target is None:
            met = ""
        elif every or threads not in JUDGED:
            met = "not judged"
        elif len(values) < LEAST:
            met = "too few rounds"
        else:
            met = "yes" if median(values) >= target else "no"
        rows.append([label, str(threads), f"{median(values):.3f}" if values else "-",
                     f"{min(values):.3f} to {max(values):.3f}" if values else "-",
                     f"{len(values)} of {len(measured)}", met])
    return rows


RATIO = ["Pair", "Threads", "Median", "Range", "Rounds that count", "Target met"]


def qr1(found: list, rounds: Rounds) -> None:
    rows = ratio_rows("load / lasR `nothing(read = TRUE)`",
                      paired(found, rounds, "lasr-read", "readers-load-all", "paired rounds"), 1.0, rounds.every)
    rows += ratio_rows("load from memory, as the baseline / lasR `nothing(read = TRUE)`",
                       paired(found, rounds, "lasr-read", "readers-memory-all", "paired rounds"), None, rounds.every)
    rows += ratio_rows("stream / lasR `nothing(stream = TRUE)`",
                       paired(found, rounds, "lasr-stream", "readers-stream-all", "paired rounds"), None, rounds.every)
    rows += ratio_rows("load / lasR `nothing(read = TRUE)` with a CPU more than workers",
                       paired(found, rounds, "lasr-spare-read", "readers-load-all",
                              "paired rounds", optional=True), None, rounds.every)
    table("QR-1, speed of the readers over that of lasR (target 1)", RATIO, rows)


def qr2(found: list, rounds: Rounds) -> None:
    runs = {(r["name"], r["threads"]): (r, [float(s) for s in r["fields"]["runs"][1:-1].split()])
            for r in found if r["section"].startswith("series")}
    layered = all(r["format"] >= 6 for r in found if r["section"].startswith("series"))
    rows = []
    for mode, label, target in (("load", "load", 1.5 if layered else None),
                                ("memory", "load from memory, as the baseline", None)):
        ratios = {}
        for threads in sorted(t for name, t in runs if name == f"readers-{mode}-all"):
            whole, slow = runs[f"readers-{mode}-all", threads]
            pruned, fast = runs[f"readers-{mode}-zc", threads]
            ratios[threads] = [a / b if rounds.count(whole, pruned) else None
                               for a, b in zip(slow, fast)]
        rows += ratio_rows(f"{label}: X, Y, Z and classification / all", ratios, target, rounds.every)
    if rows and not layered:
        print("The file has a point format below 6, whose points are decoded whole: "
              "QR-2 says nothing of it.\n")
    table("QR-2, speed of a pruned load over that of a whole one (target 1.5)", RATIO, rows)


def rate(result: dict, time: str) -> str:
    """Million points per second. Not the rate that decode.R prints, which
    reads the point count of LAS 1.4 headers only."""
    seconds = float(result["fields"][time])
    # A trial on a small file can take less than the 0.1 ms that is printed.
    return f"{result['points'] / seconds / 1e6:.2f}" if seconds > 0 else "-"


def star(result: dict, rounds: Rounds) -> str:
    return "" if rounds.count(result) else " *"


def rates(found: list, rounds: Rounds) -> None:
    series = [r for r in found if r["round"] is None and r["section"].startswith("series")]
    threads = sorted({r["threads"] for r in series})
    cells = {(r["name"], r["threads"]):
             f"{rate(r, 'median_s')} ({rate(r, 'best_s')}){star(r, rounds)}" for r in series}
    names = list(dict.fromkeys(r["name"] for r in series))
    table("Million points per second, median (best)", ["Series", *map(str, threads)],
          [[n, *(cells.get((n, t), "") for t in threads)] for n in names])


def decoder(found: list, rounds: Rounds) -> None:
    rows = []
    for select in ("all", "zc"):
        rows += ratio_rows(f"readers / decoder, {select}",
                           paired(found, rounds, f"decode-load-{select}", f"readers-memory-{select}",
                                  "paired with the decoder"), None, rounds.every)
    table("Speed of the readers over that of the decoder of phase 0", RATIO, rows)


def batches(found: list, rounds: Rounds) -> None:
    lines = [r for r in found if r["section"].startswith("sizes of batch")]
    columns = list(dict.fromkeys((r["name"], r["threads"]) for r in lines))
    sizes = list(dict.fromkeys(r["fields"]["batch"] for r in lines))
    cells = {(r["name"], r["threads"], r["fields"]["batch"]):
             rate(r, "median_s") + star(r, rounds) for r in lines}
    table("Uncompressed, million points per second by points in a batch",
          ["Batch", *(f"{n}, {t} threads" for n, t in columns)],
          [[s, *(cells.get((n, t, s), "") for n, t in columns)] for s in sizes])


def quiet(found: list, rounds: Rounds) -> None:
    if not any(r["watch"] for r in found):
        return
    # The results of each line WATCH, by what it was of: the readers or lasR.
    groups, missing = {}, {}
    for r in found:
        key = r["section"].split(",")[0] + ", " + r["name"].split("-")[0], r["threads"]
        lines = groups.setdefault(key, {})
        if r["watch"] is None:
            missing[key] = missing.get(key, 0) + 1
        else:
            lines.setdefault(id(r["watch"]), []).append(r)
    rows = []
    for (section, threads), watched in groups.items():
        without = missing.get((section, threads), 0)
        if not watched:
            rows.append([section, str(threads), *"-----", f"no WATCH: {without} results"])
            continue
        lines = [of[0]["watch"] for of in watched.values()]
        # A time too short to be printed says nothing.
        waits = [wall / cpu for of in watched.values() for r in of if wall_and_cpu(r)
                 for wall, cpu in [wall_and_cpu(r)] if cpu > 0]
        foreign = [float(f["foreign_cpus"]) for f in lines]
        # The lowest and highest frequency over all, the median of the medians.
        mhz = [[float(v) for v in f["mhz"][1:-1].split()] for f in lines if f["mhz"] != "-"]
        rows.append([
            section, str(threads), f"{sum(float(f['seconds']) for f in lines):.0f}",
            f"{max(float(f['steal_pct']) for f in lines):.2f}",
            f"{min(foreign):.2f} to {max(foreign):.2f}",
            f"{median(m[0] for m in mhz):.0f} ({min(m[1] for m in mhz):.0f} to "
            f"{max(m[2] for m in mhz):.0f})" if mhz else "-",
            f"{max(waits):.4f}" if waits else "-",
            f"{sum(any(map(disturbed, of)) for of in watched.values())} of {len(lines)}"
            + (f", no WATCH: {without} results" if without else "")])
    table(f"What else the machine did (disturbed: steal above {STEAL} %, or others above "
          f"{FOREIGN} CPUs and {FOREIGN_PER_THREAD} for each thread, or as far below 0, or a wait "
          f"for the CPU above {100 * WAIT} % and {ROUNDING} s at one thread)",
          ["Section", "Threads", "Seconds", "Steal, % of the worst CPU", "CPUs busy with others",
           "MHz", "Wall over CPU at one thread, highest", "Disturbed"], rows)


TABLES = {"qr1": qr1, "qr2": qr2, "rates": rates, "decoder": decoder, "batches": batches,
          "quiet": quiet}


def main() -> int:
    arguments = sys.argv[1:]
    every = "--all-rounds" in arguments
    if every:
        arguments.remove("--all-rounds")
    if not arguments or any(name not in TABLES for name in arguments[1:]):
        print(__doc__, file=sys.stderr)
        return 2
    log = Path(arguments[0]).read_text("utf-8")
    if "== done at " not in log:
        print("the log is cut: the script did not reach its end", file=sys.stderr)
        return 1
    found = results(log)
    rounds = Rounds(found, every)
    if every:
        print("Every round counts, disturbed or not: the figures of a trial, not a result.\n")
    for name in arguments[1:] or TABLES:
        TABLES[name](found, rounds)
    return 0


if __name__ == "__main__":
    sys.exit(main())
