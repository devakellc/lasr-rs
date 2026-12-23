#!/usr/bin/env python3
"""Prints the tables of a log of tools/bench/readers.sh, as Markdown.

    python3 tools/bench/readers.py [--all-rounds] LOG [TABLE ...]

Tables, all by default:

- qr1: per number of threads, how many times faster than lasR's
  `nothing(read = TRUE)` the readers load the file, by paired rounds, with the
  target of QR-1, at least 1; the same from memory, as the baselines of QR-1
  were measured; and beside lasR's `nothing(stream = TRUE)`;
- qr2: how many times faster than every attribute the readers load X, Y, Z
  and the classification, by the rounds of the series, whose untimed runs leave
  both the same memory, as in P0-7, with the target of QR-2, at least 1.5, and
  from memory, as its baselines were measured. Only point formats 6 and above
  have layers to leave out: for another file no target applies;
- rates: million points per second of every series, median (best);
- decoder: the readers against the decoder of phase 0, when the log has them;
- batches: rates of an uncompressed file by size of batch;
- quiet: what the machine did beside each series and each set of rounds, from
  the lines WATCH of the log.

A ratio is the median of those of the rounds, then the lowest and highest.

A round of QR-1 or of the decoder, and a series of QR-2, that was disturbed
does not count (`disturbed`): the tables give the rounds that count and those
there were, and no verdict on a target when fewer than LEAST of them count.
The rates and the batches are of whole series, and name those that were
disturbed with a star. With --all-rounds everything counts, for a trial, and no
target is judged. A log without lines WATCH has no round to leave out.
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

FIELD = re.compile(r"(\w+)=(\[[^\]]*\]|\S+)")


def results(log: str) -> list:
    """The RESULT lines: their name, round (None in a series), section and
    fields."""
    found = []
    section = ""
    points = point_format = 0
    for line in log.splitlines():
        if line.startswith("FILE "):
            facts = dict(FIELD.findall(line))
            points, point_format = int(facts["points"]), int(facts["format"])
        if line.startswith("== "):
            section = line[3:].split(" threads=")[0]
        m = re.match(r"(?:ROUND (\d+) )?RESULT (\S+) (.*)", line)
        if m:
            fields = dict(FIELD.findall(m[3]))
            found.append({"round": m[1] and int(m[1]), "name": m[2], "section": section,
                          "threads": int(fields["threads"]), "fields": fields,
                          "points": points, "format": point_format})
    return found


def watched(log: str) -> dict:
    """The WATCH lines: fields by section, number of threads and round (None for
    a series)."""
    found = {}
    section, threads = "", 0
    for line in log.splitlines():
        m = re.match(r"== (.*) threads=(\d+) ", line)
        if m:
            section, threads = m[1], int(m[2])
        if line.startswith("WATCH "):
            fields = dict(FIELD.findall(line))
            n = fields.get("round")
            found[section, threads, n and int(n)] = fields
    return found


def disturbed(fields: dict, threads: int) -> bool:
    return (float(fields["steal_pct"]) > STEAL
            or float(fields["foreign_cpus"]) > FOREIGN + FOREIGN_PER_THREAD * threads)


class Rounds:
    """Which rounds count."""

    def __init__(self, watch: dict, every: bool):
        self.watch, self.every = watch, every

    def count(self, section: str, threads: int, n=None) -> bool:
        fields = self.watch.get((section, threads, n))
        return self.every or fields is None or not disturbed(fields, threads)


def table(title: str, head: list, rows: list) -> None:
    if not rows:
        return
    print(f"**{title}**\n")
    print("| " + " | ".join(head) + " |")
    print("|" + "---|" * len(head))
    for row in rows:
        print("| " + " | ".join(row) + " |")
    print()


def paired(found: list, rounds: Rounds, slow: str, fast: str, section: str) -> dict:
    """Per number of threads, the ratios time of `slow` / time of `fast` of the
    rounds of a section that have both, None for a round that does not count."""
    times, counts = {}, {}
    for r in found:
        if r["round"] is not None and r["section"].startswith(section):
            times[r["threads"], r["round"], r["name"]] = float(r["fields"]["median_s"])
            counts[r["threads"], r["round"]] = rounds.count(r["section"], r["threads"], r["round"])
    ratios = {}
    for (threads, n, name), seconds in sorted(times.items()):
        if name == slow and (threads, n, fast) in times:
            ratios.setdefault(threads, []).append(
                seconds / times[threads, n, fast] if counts[threads, n] else None)
    # Every number of threads that was measured has every round.
    measured = {t for t, _, _ in times}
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
        elif every:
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
    table("QR-1, speed of the readers over that of lasR (target 1)", RATIO, rows)


def qr2(found: list, rounds: Rounds) -> None:
    runs = {(r["name"], r["threads"]): [float(s) for s in r["fields"]["runs"][1:-1].split()]
            for r in found if r["section"].startswith("series")}
    layered = all(r["format"] >= 6 for r in found if r["section"].startswith("series"))
    rows = []
    for mode, label, target in (("load", "load", 1.5 if layered else None),
                                ("memory", "load from memory, as the baseline", None)):
        ratios = {threads: [a / b if rounds.count("series, readers", threads) else None for a, b in zip(seconds, runs[f"readers-{mode}-zc", threads])]
                  for (name, threads), seconds in sorted(runs.items())
                  if name == f"readers-{mode}-all"}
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
    return "" if rounds.count(result["section"], result["threads"]) else " *"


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
    groups = {}
    for (section, threads, _), fields in rounds.watch.items():
        groups.setdefault((section, threads), []).append(fields)
    rows = []
    for (section, threads), lines in groups.items():
        # The lowest and highest frequency over all, the median of the medians.
        mhz = [[float(v) for v in f["mhz"][1:-1].split()] for f in lines if f["mhz"] != "-"]
        rows.append([
            section, str(threads), f"{sum(float(f['seconds']) for f in lines):.0f}",
            f"{max(float(f['steal_pct']) for f in lines):.2f}",
            f"{max(float(f['foreign_cpus']) for f in lines):.2f}",
            f"{median(m[0] for m in mhz):.0f} ({min(m[1] for m in mhz):.0f} to "
            f"{max(m[2] for m in mhz):.0f})" if mhz else "-",
            f"{sum(disturbed(f, threads) for f in lines)} of {len(lines)}"])
    table(f"What else the machine did (disturbed: steal above {STEAL} %, or others above "
          f"{FOREIGN} CPUs and {FOREIGN_PER_THREAD} for each thread)",
          ["Section", "Threads", "Seconds", "Steal, % of the worst CPU", "CPUs busy with others",
           "MHz", "Disturbed"], rows)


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
    rounds = Rounds(watched(log), every)
    if every:
        print("Every round counts, disturbed or not: the figures of a trial, not a result.\n")
    for name in arguments[1:] or TABLES:
        TABLES[name](found, rounds)
    return 0


if __name__ == "__main__":
    sys.exit(main())
