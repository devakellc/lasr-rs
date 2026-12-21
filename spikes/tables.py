#!/usr/bin/env python3
"""The tables of docs/benchmarks.md, computed from a log of spikes/run.sh.

    python3 spikes/tables.py LOG TABLE
    python3 spikes/tables.py LOG pins OLD_LOG REFERENCE_LOG

TABLE is one of: setup, checks, loads, p04-rates, p04-times, p04-paired,
p04-references, p04-chunkapi, qr2, p05-unpack, p05-kernels, p05-ratios,
p05-masks, p05-bytes, p05-grids, or all. pins compares two lasR builds (P1-0):
LOG and OLD_LOG are logs of the part p04lasr, the first with the new build,
the second with the old one, and REFERENCE_LOG a complete run that has the laz
series and lasR at the old build (P0-7). Medians are of the runs of a series; ratios
are taken per round, between variants that ran in the same round; quartiles
are those of Python's statistics.quantiles (n = 4, exclusive method).
Standard library only.
"""

import json
import re
import statistics
import sys

POINTS = 45243335
THREADS = [1, 4, 8, 16]


def parse(path):
    """Sections of the log: label, threads, time, load average and lines."""
    sections = []
    current = None
    for line in open(path, encoding="utf-8", errors="replace"):
        # lasR colours its warnings: drop the escape sequences.
        line = re.sub(r"\x1b\[[0-9;]*m", "", line.rstrip("\n"))
        m = re.match(r"^== (.*?)(?: threads=(\d+) cpus=(\S+))? at (\S+)$", line)
        if m:
            current = {
                "label": m.group(1),
                "threads": int(m.group(2)) if m.group(2) else None,
                "at": m.group(4),
                "load": None,
                "lines": [],
            }
            sections.append(current)
            continue
        if current is None:
            continue
        m = re.search(r"load average: ([\d.]+)", line)
        if m and current["load"] is None:
            current["load"] = float(m.group(1))
        current["lines"].append(line)
    return sections


def results(section):
    """RESULT lines of a section: (round or None, name, threads, values, runs)."""
    out = []
    for line in section["lines"]:
        m = re.match(r"^(?:ROUND (\d+) )?RESULT (\S+) threads=(\d+) (.*)$", line)
        if not m:
            continue
        rest = m.group(4)
        runs = []
        r = re.search(r"runs=\[(.*?)\]", rest)
        if r:
            runs = [float(x) for x in r.group(1).split()]
            rest = rest[: r.start()]
        values = {}
        for kv in rest.split():
            k, _, v = kv.partition("=")
            values[k] = float(v)
        rnd = int(m.group(1)) if m.group(1) else None
        out.append((rnd, m.group(2), int(m.group(3)), values, runs))
    return out


def ratios(section):
    """RATIO lines of a section: name -> per-round ratios."""
    out = {}
    for line in section["lines"]:
        m = re.match(r"^RATIO (\S+) threads=\d+ .*rounds=\[(.*)\]$", line)
        if m:
            out[m.group(1)] = [float(x) for x in m.group(2).split()]
    return out


def find(sections, label, threads=None):
    return [
        s
        for s in sections
        if s["label"] == label and (threads is None or s["threads"] == threads)
    ]


def one(sections, label, threads=None):
    found = find(sections, label, threads)
    assert len(found) == 1, (label, threads, len(found))
    return found[0]


def by_name(section):
    return {name: (values, runs) for _, name, _, values, runs in results(section)}


def rate(seconds):
    return POINTS / seconds / 1e6


def q(v):
    """Median, first and third quartiles."""
    if len(v) < 2:
        return v[0], v[0], v[0]
    q1, _, q3 = statistics.quantiles(v, n=4)
    return statistics.median(v), q1, q3


def table(header, rows):
    print("| " + " | ".join(header) + " |")
    print("|" + "---|" * len(header))
    for row in rows:
        print("| " + " | ".join(row) + " |")
    print()


def t_setup(sections):
    for line in one(sections, "setup")["lines"]:
        if re.match(r"^(COMMIT|CPU|SYSTEM|RUST|LAZ|R |LASR|LASTOOLS|DATA|REFERENCE)", line):
            print(line)
    print()


def t_loads(sections):
    rows = []
    for s in sections:
        if s["label"] in ("setup", "done"):
            continue
        t = "" if s["threads"] is None else str(s["threads"])
        rows.append([s["label"], t, s["at"][11:16], f"{s['load']:.1f}"])
    table(["Series", "Threads", "Start", "Load average"], rows)


def t_checks(sections):
    checks = one(sections, "checks")
    for line in checks["lines"]:
        if line.startswith(("SELFTEST", "CHECK", "PDAL ", " Number", " Decoding")):
            print(line.strip())
    # The reference and the sums of the coordinates.
    reference = None
    for s in sections:
        for line in s["lines"]:
            if line.startswith("REFERENCE source="):
                reference = line
    # A log of the part p04lasr has no laz series, which print the reference.
    if reference is not None:
        print(reference)
        m = re.search(r"sum_x=(\d+) sum_y=(\d+) sum_z=(\d+)", reference)
        sums = [int(x) for x in m.groups()]
        print("exact sums of the coordinates (0.01 x stored):",
              ", ".join(f"{s // 100}.{s % 100:02d}" for s in sums))
        print("exact means:", ", ".join(f"{s / 100 / POINTS:.6f}" for s in sums))
    # PDAL.
    text = "\n".join(checks["lines"])
    m = re.search(r"PDAL-STATS-BEGIN\n(.*?)\nPDAL-STATS-END", text, re.S)
    stats = json.loads(m.group(1))["stats"]["statistic"]
    for s in stats:
        if s["name"] in ("X", "Y", "Z", "Classification"):
            print(f"PDAL {s['name']}: count {s['count']}, average {s['average']}")
    # Every run checked, untimed and timed: the merge alone has no check.
    total = checked = 0
    for s in sections:
        for _, name, _, values, runs in results(s):
            if "checked" in values and not name.startswith("maxz-merge"):
                total += 1
                checked += values["checked"] == values["untimed"] + len(runs)
    print(f"result lines with every untimed and timed run checked: {checked} of {total}")
    assert checked == total
    seen = {}
    for s in sections:
        for line in s["lines"]:
            if line.startswith(("SKIPPED", "CELLS", "RASTER", "MASK")):
                seen[line] = seen.get(line, 0) + 1
    for line, n in seen.items():
        print(f"{line} (in {n} series)")
    print()


LAZ_ROWS = [
    ("decode-seq-all", "`laz`, sequential decompressor, all"),
    ("decode-seq-zc", "`laz`, sequential decompressor, Z + classification"),
    ("decode-chunks-all", "`laz`, chunks, all"),
    ("decode-chunks-zc", "`laz`, chunks, Z + classification"),
    ("decode-load-all", "`laz`, load into columns, all"),
    ("decode-load-zc", "`laz`, load into pruned columns, Z + classification"),
]
LASR_ROWS = [
    ("lasr-read", "lasR, `nothing(read = TRUE)`"),
    ("lasr-stream", "lasR, `nothing(stream = TRUE)`"),
    ("lasr-summarise", "lasR, `summarise()`"),
]


def series(sections, threads):
    """Results of the laz and lasR series at a thread count, and of laz at 14.
    A series that the log does not hold gives nothing: a log of the part
    p04lasr of run.sh has the lasR series only."""
    if threads == 14:
        labels = ["P0-4 laz, one thread per online CPU"]
    else:
        labels = ["P0-4 laz", "P0-4 lasR"]
    out = {}
    for label in labels:
        found = find(sections, label, threads)
        assert len(found) <= 1, (label, threads, len(found))
        if found:
            out.update(by_name(found[0]))
    return out


def t_p04_rates(sections):
    per = {t: series(sections, t) for t in THREADS + [14]}
    rows = []
    for name, label in LAZ_ROWS + LASR_ROWS:
        row = [label]
        for t in THREADS + [14]:
            if name in per[t]:
                values, _ = per[t][name]
                row.append(f"{values['median_mpts']:.2f} ({values['best_mpts']:.2f})")
            else:
                row.append("")
        rows.append(row)
    table(["Variant", "1", "4", "8", "16", "14"], rows)


def t_p04_times(sections):
    per = {t: series(sections, t) for t in THREADS}
    rows = []
    for name, label in [LAZ_ROWS[2], LAZ_ROWS[4], LASR_ROWS[0], LASR_ROWS[1]]:
        row = [label]
        for t in THREADS:
            values, _ = per[t][name]
            row.append(f"{values['median_s']:.2f} s (CPU {values['cpu_s']:.1f})")
        rows.append(row)
    table(["Variant", "1", "4", "8", "16"], rows)
    rows = []
    for name, label in LASR_ROWS:
        row = [label]
        for t in THREADS:
            values, _ = per[t][name]
            share = values["main_cpu_s"] / values["median_s"]
            row.append(f"{values['main_cpu_s']:.2f} s ({share:.2f})")
        rows.append(row)
    print("lasR, CPU time of the main thread, median (share of the median wall time):")
    print()
    table(["Pipeline", "1", "4", "8", "16"], rows)
    rows = []
    for t in THREADS + [14]:
        for line in (
            one(sections, "P0-4 laz", t)
            if t != 14
            else one(sections, "P0-4 laz, one thread per online CPU", 14)
        )["lines"]:
            m = re.match(r"^FREE (\S+) threads=\d+ median_s=(\S+)", line)
            if m:
                rows.append([m.group(1), str(t), f"{float(m.group(2)):.3f} s"])
    print("Freeing the columns of a load, not in its time:")
    print()
    table(["Variant", "Threads", "Median"], rows)


def paired(sections):
    """Per round: name -> (wall, cpu). For LAStools the wall time is its own
    time of its read loop, and laszip-process is its process wall time."""
    rounds = {}
    for rnd, name, _, values, _ in results(one(sections, "P0-4 paired rounds", 1)):
        cpu = values.get("cpu_s", values.get("user_s", 0) + values.get("sys_s", 0))
        rounds.setdefault(rnd, {})[name] = (values["median_s"], cpu)
        if "process_s" in values:
            rounds[rnd]["laszip-process"] = (values["process_s"], cpu)
    return rounds


def t_p04_paired(sections):
    rounds = paired(sections)
    pairs = [
        ("decode-seq-all", "laszip-dry", "`laz` sequential decompressor / LAStools `laszip -dry`, its own time"),
        ("decode-seq-all", "laszip-process", "`laz` sequential decompressor / LAStools `laszip -dry`, process time"),
        ("decode-load-all", "lasr-read", "`laz` load into columns / lasR `nothing(read = TRUE)`"),
        ("decode-seq-all", "lasr-stream", "`laz` sequential decompressor / lasR `nothing(stream = TRUE)`"),
    ]
    rows = []
    for a, b, label in pairs:
        cells = [label]
        for k in (0, 1):
            v = [r[b][k] / r[a][k] for r in rounds.values() if a in r and b in r]
            cells.append(f"{statistics.median(v):.3f} ({min(v):.3f} to {max(v):.3f})")
        cells.append(str(len(v)))
        rows.append(cells)
    table(["Pair: speed of the first over the second", "Wall time", "CPU time", "Rounds"], rows)
    rows = []
    for name in ["decode-seq-all", "decode-load-all", "lasr-read", "lasr-stream", "laszip-dry",
                 "laszip-process"]:
        walls = [r[name][0] for r in rounds.values() if name in r]
        cpus = [r[name][1] for r in rounds.values() if name in r]
        rows.append([name, f"{statistics.median(walls):.2f} s", f"{min(walls):.2f} s",
                     f"{statistics.median(cpus):.2f} s"])
    table(["Program", "Wall, median", "Wall, best", "CPU, median"], rows)


def t_p04_references(sections):
    rows = []
    s = one(sections, "P0-4 LAStools laszip -dry", 1)
    walls = [v["median_s"] for _, _, _, v, _ in results(s)]
    process = [v["process_s"] for _, _, _, v, _ in results(s)]
    cpus = [v["user_s"] + v["sys_s"] for _, _, _, v, _ in results(s)]
    rows.append(["LAStools `laszip -dry`, its own time", f"{statistics.median(walls):.2f} s ({min(walls):.2f} s)",
                 f"{statistics.median(cpus):.2f} s (process)"])
    rows.append(["LAStools `laszip -dry`, process time", f"{statistics.median(process):.2f} s ({min(process):.2f} s)",
                 ""])
    s = one(sections, "P0-4 laz, release-lto profile", 1)
    for name, (values, _) in by_name(s).items():
        rows.append([f"`laz` `release-lto`, {name}",
                     f"{values['median_s']:.2f} s ({values['best_s']:.2f} s)",
                     f"{values['cpu_s']:.2f} s"])
    table(["Variant, one thread", "Wall time, median (best)", "CPU time, median"], rows)


def t_p04_chunkapi(sections):
    rows = []
    for t in (1, 16):
        s = one(sections, "P0-4 single-chunk decoders", t)
        named = by_name(s)
        r = ratios(s)
        for mode, label in [
            ("chunks", "`par_decompress_selective`, one-chunk table, on the pool"),
            ("direct", "record decompressor, on the pool"),
            ("directloop", "record decompressor, plain loop, no rayon"),
        ]:
            if f"decode-{mode}-all" not in named:
                continue
            row = [label, str(t)]
            for sel in ("all", "zc"):
                values, _ = named[f"decode-{mode}-{sel}"]
                row.append(f"{values['median_s']:.3f} s ({values['best_s']:.3f})")
                key = f"decode-{mode}-{sel}/decode-chunks-{sel}"
                if key in r:
                    m, q1, q3 = q(r[key])
                    row.append(f"{m:.3f} ({min(r[key]):.3f} to {max(r[key]):.3f})")
                else:
                    row.append("")
            rows.append(row)
    table(["Way", "Threads", "All", "Ratio", "Z + classification", "Ratio"], rows)


def t_qr2(sections):
    rows = []
    for mode in ("seq", "chunks", "load"):
        row = [mode]
        for t in THREADS + [14]:
            s = (
                one(sections, "P0-4 laz, one thread per online CPU", 14)
                if t == 14
                else one(sections, "P0-4 laz", t)
            )
            r = ratios(s).get(f"decode-{mode}-all/decode-{mode}-zc")
            row.append(f"{statistics.median(r):.2f} ({min(r):.2f} to {max(r):.2f})" if r else "")
        rows.append(row)
    row = ["direct (series of the single-chunk decoders)"]
    for t in THREADS + [14]:
        found = find(sections, "P0-4 single-chunk decoders", t)
        r = ratios(found[0]).get("decode-direct-all/decode-direct-zc") if found else None
        row.append(f"{statistics.median(r):.2f} ({min(r):.2f} to {max(r):.2f})" if r else "")
    rows.append(row)
    table(["Mode", "1", "4", "8", "16", "14"], rows)


P05_COLUMNS = [(1, "release"), (16, "release"), (1, "x86-64-v3/release"), (16, "x86-64-v3/release")]


def p05(sections, threads, build):
    found = [
        s
        for s in sections
        if s["label"].startswith("P0-5 round") and s["label"].endswith(f"target/{build}")
        and s["threads"] == threads
    ]
    assert len(found) == 3, (threads, build, len(found))
    return found


def p05_times(sections, names, kind):
    rows = []
    for name, label in names:
        row = [label]
        for threads, build in P05_COLUMNS:
            meds, bests = [], []
            for s in p05(sections, threads, build):
                values, _ = by_name(s)[name]
                meds.append(values["median_s"])
                bests.append(values["best_s"])
            m = statistics.median(meds)
            row.append(f"{m:.3f} s, {rate(m):,.0f} ({rate(min(bests)):,.0f})")
        rows.append(row)
    header = [kind, "1 thread", "16 threads", "1 thread, v3", "16 threads, v3"]
    table(header, rows)


def t_p05_unpack(sections):
    p05_times(sections, [("unpack-format6", "Format 6, 30 bytes"),
                         ("unpack-format7", "Format 7, 36 bytes")], "Records")


KERNELS = [
    ("maxz-i32", "`i32` columns, converted per point"),
    ("maxz-f64", "`f64` columns"),
    ("maxz-packed", "lasR's packed records"),
    ("maxz-i32-integer-z", "`i32` columns, Z as integer"),
    ("maxz-i32-inline", "`i32` columns, converted per point, inline rounding"),
    ("maxz-f64-inline", "`f64` columns, inline rounding"),
    ("maxz-integer-cell", "`i32` columns, integer cell"),
]


def t_p05_kernels(sections):
    p05_times(sections, KERNELS, "Layout")
    merges = [by_name(s)["maxz-merge"][0]["median_s"] for s in p05(sections, 16, "release")]
    print(f"Merging the 16 rasters alone, median of the three series: "
          f"{statistics.median(merges) * 1000:.1f} ms")
    print()


def t_p05_ratios(sections):
    rows = []
    for key, label in [
        ("maxz-i32/maxz-f64", "`i32` converted / `f64`"),
        ("maxz-packed/maxz-f64", "lasR packed / `f64`"),
        ("maxz-i32-integer-z/maxz-f64", "`i32`, Z as integer / `f64`"),
        ("maxz-integer-cell/maxz-f64", "`i32`, integer cell / `f64`"),
        ("maxz-i32-inline/maxz-f64-inline", "`i32` converted / `f64`, both inline rounding"),
        ("maxz-integer-cell/maxz-f64-inline", "`i32`, integer cell / `f64`, inline rounding"),
    ]:
        row = [label]
        for threads, build in P05_COLUMNS:
            pooled = []
            for s in p05(sections, threads, build):
                pooled += ratios(s)[key]
            m, q1, q3 = q(pooled)
            row.append(f"{m:.3f} ({q1:.3f} to {q3:.3f})")
        rows.append(row)
    table(["Ratio of times", "1 thread", "16 threads", "1 thread, v3", "16 threads, v3"], rows)
    n = len(p05(sections, 1, "release")) * len(ratios(p05(sections, 1, "release")[0])["maxz-i32/maxz-f64"])
    print(f"Median of the {n} rounds of the three series (first to third quartile).")
    print()


def t_p05_masks(sections):
    p05_times(sections, [("mask-u8", "`u8` column"), ("mask-packed", "lasR's packed records")], "Data")


def t_p05_bytes(sections):
    rows = []
    for line in p05(sections, 1, "release")[0]["lines"]:
        m = re.match(r"^BYTES (\S+) format6=(\d+) format7=(\d+) xyz_class=(\d+)", line)
        if m:
            rows.append(list(m.groups()))
    table(["Layout", "Format 6, all", "Format 7, all", "X, Y, Z, classification"], rows)


def t_p05_grids(sections):
    """Which resolutions take the integer path, from the first series."""
    rows = []
    for line in p05(sections, 1, "release")[0]["lines"]:
        m = re.match(r"^GRIDS scale=(\S+) offset=(\S+) accepted=(\S*) refused=(\S*) "
                     r"accepted_not_exact=(\d+)", line)
        if m:
            pairs = [r.split(":") for r in m.group(4).split(",") if r]
            reasons = {why for _, why in pairs}
            if not m.group(3) and len(reasons) == 1:
                refused = f"all {len(pairs)}, {reasons.pop()}"
            else:
                refused = ", ".join(f"{res} {why}" for res, why in pairs)
            rows.append([m.group(1), m.group(2), m.group(3).replace(",", ", ") or "none",
                         refused or "none", m.group(5)])
    table(["Scale", "Offset", "Accepted (m)", "Refused (m, reason)", "Accepted, not exact"], rows)


def lasr_series(sections):
    """{(name, threads): (median_mpts, slowest_mpts, fastest_mpts, main_cpu_s)}
    of the lasR series of P0-4 in a log."""
    out = {}
    for s in find(sections, "P0-4 lasR"):
        for _, name, threads, values, runs in results(s):
            out[(name, threads)] = (values["median_mpts"], rate(max(runs)),
                                    rate(min(runs)), values["main_cpu_s"])
    return out


def t_pins(new, old, reference):
    """lasR at two commits: the rates of the same session, those of the old
    commit in the reference run, and laz over the new commit."""
    a, b, c = lasr_series(new), lasr_series(old), lasr_series(reference)
    rows = []
    for name, label in LASR_ROWS:
        for t in THREADS:
            cells = [f"{label}, {t}"]
            for d in (a, b, c):
                m, lo, hi = d[(name, t)][:3]
                cells.append(f"{m:.2f} ({lo:.2f} to {hi:.2f})")
            cells.append(f"{a[(name, t)][0] / b[(name, t)][0]:.3f}")
            cells.append(f"{b[(name, t)][0] / c[(name, t)][0]:.3f}")
            rows.append(cells)
    print("Million points per second, median (slowest to fastest run):")
    print()
    table(["lasR, threads", "New", "Old, same session", "Old, reference run",
           "New / old", "Old / reference run"], rows)
    rows = []
    for name, label in LASR_ROWS[:2]:
        rows.append([label] + [f"{a[(name, t)][3]:.2f} s / {b[(name, t)][3]:.2f} s"
                               for t in THREADS])
    print("CPU time of lasR's main thread, median, new / old (same session):")
    print()
    table(["Pipeline", "1", "4", "8", "16"], rows)
    # laz load into columns over lasR read: paired rounds on one thread; at
    # more threads, the laz rates of the reference run over the lasR rates.
    laz = {t: by_name(one(reference, "P0-4 laz", t))["decode-load-all"][0]["median_mpts"]
           for t in THREADS[1:]}
    laz[14] = by_name(one(reference, "P0-4 laz, one thread per online CPU", 14))[
        "decode-load-all"][0]["median_mpts"]
    rows = []
    for label, d, log in (("New", a, new), ("Old, same session", b, old),
                          ("Old, reference run", c, reference)):
        rounds = paired(log)
        v = [r["lasr-read"][0] / r["decode-load-all"][0] for r in rounds.values()]
        cells = [label, f"{statistics.median(v):.3f} ({min(v):.3f} to {max(v):.3f})"]
        for t in THREADS[1:]:
            cells.append(f"{laz[t] / d[('lasr-read', t)][0]:.2f}")
        cells.append(f"{laz[14] / d[('lasr-read', 16)][0]:.2f}")
        rows.append(cells)
    print("`laz` load into columns over lasR `nothing(read = TRUE)`: paired rounds")
    print("on one thread (median, range); at 4, 8 and 16 threads the `laz` rates of")
    print("the reference run over the lasR rates; 14: `laz` with 14 workers over")
    print("lasR at 16:")
    print()
    table(["lasR", "1, paired", "4", "8", "16", "14"], rows)


COMPARISONS = {"pins": t_pins}

TABLES = {
    "setup": t_setup,
    "checks": t_checks,
    "loads": t_loads,
    "p04-rates": t_p04_rates,
    "p04-times": t_p04_times,
    "p04-paired": t_p04_paired,
    "p04-references": t_p04_references,
    "p04-chunkapi": t_p04_chunkapi,
    "qr2": t_qr2,
    "p05-unpack": t_p05_unpack,
    "p05-kernels": t_p05_kernels,
    "p05-ratios": t_p05_ratios,
    "p05-masks": t_p05_masks,
    "p05-bytes": t_p05_bytes,
    "p05-grids": t_p05_grids,
}


def main():
    if len(sys.argv) == 5 and sys.argv[2] in COMPARISONS:
        print(f"## {sys.argv[2]}\n")
        COMPARISONS[sys.argv[2]](*(parse(p) for p in (sys.argv[1], *sys.argv[3:])))
        return
    if len(sys.argv) != 3 or (sys.argv[2] not in TABLES and sys.argv[2] != "all"):
        sys.exit(__doc__)
    sections = parse(sys.argv[1])
    names = TABLES if sys.argv[2] == "all" else [sys.argv[2]]
    for name in names:
        print(f"## {name}\n")
        TABLES[name](sections)


if __name__ == "__main__":
    main()
