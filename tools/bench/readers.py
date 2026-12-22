#!/usr/bin/env python3
"""Prints the tables of a log of tools/bench/readers.sh, as Markdown.

    python3 tools/bench/readers.py LOG [TABLE ...]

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
- batches: rates of an uncompressed file by size of batch.

A ratio is the median of those of the rounds, then the lowest and highest.
"""

import re
import sys
from pathlib import Path
from statistics import median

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


def table(title: str, head: list, rows: list) -> None:
    if not rows:
        return
    print(f"**{title}**\n")
    print("| " + " | ".join(head) + " |")
    print("|" + "---|" * len(head))
    for row in rows:
        print("| " + " | ".join(row) + " |")
    print()


def paired(found: list, slow: str, fast: str, section: str) -> dict:
    """Per number of threads, the ratios time of `slow` / time of `fast` of the
    rounds of a section that have both."""
    times = {}
    for r in found:
        if r["round"] is not None and r["section"].startswith(section):
            times[r["threads"], r["round"], r["name"]] = float(r["fields"]["median_s"])
    ratios = {}
    for (threads, n, name), seconds in sorted(times.items()):
        if name == slow and (threads, n, fast) in times:
            ratios.setdefault(threads, []).append(seconds / times[threads, n, fast])
    # Every number of threads that was measured has every round.
    measured = {t for t, _, _ in times}
    rounds = max((n for _, n, _ in times), default=0)
    for threads in sorted(measured):
        if len(ratios.get(threads, [])) != rounds:
            sys.exit(f"{slow} and {fast} at {threads} threads: {len(ratios.get(threads, []))} "
                     f"rounds of {rounds} have both")
    return ratios


def ratio_rows(label: str, ratios: dict, target) -> list:
    rows = []
    for threads, values in ratios.items():
        met = "" if target is None else ("yes" if median(values) >= target else "no")
        rows.append([label, str(threads), f"{median(values):.3f}",
                     f"{min(values):.3f} to {max(values):.3f}", str(len(values)), met])
    return rows


RATIO = ["Pair", "Threads", "Median", "Range", "Rounds", "Target met"]


def qr1(found: list) -> None:
    rows = ratio_rows("load / lasR `nothing(read = TRUE)`",
                      paired(found, "lasr-read", "readers-load-all", "paired rounds"), 1.0)
    rows += ratio_rows("load from memory, as the baseline / lasR `nothing(read = TRUE)`",
                       paired(found, "lasr-read", "readers-memory-all", "paired rounds"), None)
    rows += ratio_rows("stream / lasR `nothing(stream = TRUE)`",
                       paired(found, "lasr-stream", "readers-stream-all", "paired rounds"), None)
    table("QR-1, speed of the readers over that of lasR (target 1)", RATIO, rows)


def qr2(found: list) -> None:
    runs = {(r["name"], r["threads"]): [float(s) for s in r["fields"]["runs"][1:-1].split()]
            for r in found if r["section"].startswith("series")}
    layered = all(r["format"] >= 6 for r in found if r["section"].startswith("series"))
    rows = []
    for mode, label, target in (("load", "load", 1.5 if layered else None),
                                ("memory", "load from memory, as the baseline", None)):
        ratios = {threads: [a / b for a, b in zip(seconds, runs[f"readers-{mode}-zc", threads])]
                  for (name, threads), seconds in sorted(runs.items())
                  if name == f"readers-{mode}-all"}
        rows += ratio_rows(f"{label}: X, Y, Z and classification / all", ratios, target)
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


def rates(found: list) -> None:
    series = [r for r in found if r["round"] is None and r["section"].startswith("series")]
    threads = sorted({r["threads"] for r in series})
    cells = {(r["name"], r["threads"]):
             f"{rate(r, 'median_s')} ({rate(r, 'best_s')})" for r in series}
    names = list(dict.fromkeys(r["name"] for r in series))
    table("Million points per second, median (best)", ["Series", *map(str, threads)],
          [[n, *(cells.get((n, t), "") for t in threads)] for n in names])


def decoder(found: list) -> None:
    rows = []
    for select in ("all", "zc"):
        rows += ratio_rows(f"readers / decoder, {select}",
                           paired(found, f"decode-load-{select}", f"readers-memory-{select}",
                                  "paired with the decoder"), None)
    table("Speed of the readers over that of the decoder of phase 0", RATIO, rows)


def batches(found: list) -> None:
    lines = [r for r in found if r["section"].startswith("sizes of batch")]
    columns = list(dict.fromkeys((r["name"], r["threads"]) for r in lines))
    sizes = list(dict.fromkeys(r["fields"]["batch"] for r in lines))
    cells = {(r["name"], r["threads"], r["fields"]["batch"]): rate(r, "median_s")
             for r in lines}
    table("Uncompressed, million points per second by points in a batch",
          ["Batch", *(f"{n}, {t} threads" for n, t in columns)],
          [[s, *(cells.get((n, t, s), "") for n, t in columns)] for s in sizes])


TABLES = {"qr1": qr1, "qr2": qr2, "rates": rates, "decoder": decoder, "batches": batches}


def main() -> int:
    if len(sys.argv) < 2 or any(name not in TABLES for name in sys.argv[2:]):
        print(__doc__, file=sys.stderr)
        return 2
    log = Path(sys.argv[1]).read_text("utf-8")
    if "== done at " not in log:
        print("the log is cut: the script did not reach its end", file=sys.stderr)
        return 1
    found = results(log)
    for name in sys.argv[2:] or TABLES:
        TABLES[name](found)
    return 0


if __name__ == "__main__":
    sys.exit(main())
