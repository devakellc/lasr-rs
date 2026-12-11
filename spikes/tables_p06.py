#!/usr/bin/env python3
"""The P0-6 tables of docs/benchmarks.md, computed from a log of
spikes/run_p06.sh.

    python3 spikes/tables_p06.py LOG TABLE

TABLE is one of: setup, link, loads, check, fetch, steps, requests, decode,
baselines, lasr, sizes, qr4, budget, sign, depcost, licenses, phases, drift,
warmups, threads, edges, populated, tlsroots, or all. Rates are in megabytes
(10^6 bytes) and millions of points per second. Medians are of the rounds;
ranges are the lowest and highest round; ratios are taken per round,
between runs of the same round. Standard library only.
"""

import json
import re
import statistics
import sys
import textwrap

POINTS = 58636837
CONNS = [1, 2, 4, 8, 16, 32, 64]


def parse(path):
    """Sections of the log: label, time, load average, busy CPUs, lines."""
    sections = []
    current = None
    for line in open(path, encoding="utf-8", errors="replace"):
        line = re.sub(r"\x1b\[[0-9;]*m", "", line.rstrip("\n"))
        m = re.match(r"^== (.*?) at (\S+)$", line)
        if m:
            current = {"label": m.group(1), "at": m.group(2), "load": None,
                       "busy": {}, "lines": []}
            sections.append(current)
            continue
        if current is None:
            continue
        m = re.search(r"load average: ([\d.]+)", line)
        if m and current["load"] is None:
            current["load"] = float(m.group(1))
        if line.strip().startswith("busy before:"):
            for c, b in re.findall(r"(\d+):(\d+)%", line):
                current["busy"][int(c)] = int(b)
        current["lines"].append(line)
    return sections


def kv(text):
    """key=value pairs of a line."""
    out = {}
    for k, v in re.findall(r"(\w+)=(\S+)", text):
        try:
            out[k] = float(v) if re.fullmatch(r"-?[\d.]+(e[-+]?\d+)?|NaN", v) else v
        except ValueError:
            out[k] = v
    return out


def runs(sections):
    """Every run of the check and of the sweep: setting, round, values."""
    out = []
    for s in sections:
        m = re.match(r"^(sweep (\w+) round=(\d+)|check)$", s["label"])
        if not m:
            continue
        setting = m.group(2) or "check"
        rnd = int(m.group(3)) if m.group(3) else 0
        run = {"setting": setting, "round": rnd, "at": s["at"],
               "load": s["load"], "busy": s["busy"]}
        dist = {}
        for line in s["lines"]:
            if line.startswith("RESULT ept "):
                run.update(kv(line))
            elif line.startswith("RESULT pdal "):
                run.update(kv(line))
                run["kind"] = "pdal"
            elif line.startswith("DIST "):
                dist.update(kv(line))
            elif line.startswith("TIME "):
                t = line.split()
                run["process_s"], run["puser_s"], run["psys_s"] = map(float, t[1:4])
                run["maxrss_kb"] = int(t[4])
            elif line.startswith(("CHECK FAIL", "ABORT")):
                raise SystemExit(f"failed run in the log: {line}")
        run["dist"] = dist
        run.setdefault("kind", "ept")
        # A run still going when the log was read has no result yet.
        if "wall_s" in run:
            out.append(run)
    return out


def say(text):
    """A line of prose, wrapped at 76 characters."""
    print(textwrap.fill(text, 76, break_long_words=False, break_on_hyphens=False))


def bullet(text):
    """An item of a list, wrapped at 76 characters."""
    print(textwrap.fill(text, 76, initial_indent="- ", subsequent_indent="  ",
                        break_long_words=False, break_on_hyphens=False))


def table(header, rows):
    print("| " + " | ".join(header) + " |")
    print("|" + "---|" * len(header))
    for row in rows:
        print("| " + " | ".join(str(x) for x in row) + " |")
    print()


def med(v):
    return statistics.median(v)


def mr(v, fmt="{:.1f}"):
    """Median (lowest to highest)."""
    if len(v) == 1:
        return fmt.format(v[0])
    return f"{fmt.format(med(v))} ({fmt.format(min(v))} to {fmt.format(max(v))})"


def mbps(r):
    return r["tile_bytes"] / r["tiles_s"] / 1e6


def by(rs, setting):
    return sorted((r for r in rs if r["setting"] == setting), key=lambda r: r["round"])


def t_setup(sections):
    s = next(s for s in sections if s["label"] == "setup")
    for line in s["lines"]:
        if re.match(r"^(COMMIT|CPU|SYSTEM|RUST|CRATE|R |LASR|GDAL|PDAL|CURL|LINK)", line):
            print(line)
    print()


def t_link(sections):
    s = next(s for s in sections if s["label"] == "setup")
    pings = [kv(l) for l in s["lines"] if l.startswith("PING ")]
    rows = [
        ["TCP connection", mr([p["connect"] - p["lookup"] for p in pings], "{:.3f}")],
        ["TLS handshake", mr([p["tls"] - p["connect"] for p in pings], "{:.3f}")],
        ["Request to first byte", mr([p["first_byte"] - p["tls"] for p in pings], "{:.3f}")],
    ]
    say(f"{len(pings)} requests of ept.json with curl, seconds, median (lowest to highest):")
    print()
    table(["Step", "Seconds"], rows)


def t_loads(sections):
    rows = []
    for s in sections:
        if not s["busy"]:
            continue
        p = [b for c, b in s["busy"].items() if c < 16]
        e = [b for c, b in s["busy"].items() if c >= 16]
        rows.append([s["label"], s["at"][11:16], f"{s['load']:.1f}",
                     f"{statistics.mean(p):.0f} %", f"{statistics.mean(e):.0f} %"])
    table(["Run", "Start", "Load average", "Busy, CPUs 0-15", "Busy, CPUs 16-31"], rows)


def tiles_of(sections):
    s = next(s for s in sections if s["label"] == "check")
    tiles, hier = [], []
    ept = rect = None
    for line in s["lines"]:
        m = re.match(r"^TILE (\d+)-(\d+)-(\d+)-(\d+) points=(\d+) bytes=(\d+)$", line)
        if m:
            tiles.append(tuple(int(x) for x in m.groups()))
        elif line.startswith("HIER "):
            hier.append(kv(line))
        elif line.startswith("EPT "):
            b = re.search(r"bounds=\[(.*?)\]", line).group(1)
            ept = [float(x) for x in b.split(",")]
        elif line.startswith("RECT "):
            nums = [float(x) for x in re.findall(r"-?[\d.]+", line)]
            rect = nums
    return tiles, hier, ept, rect


def t_check(sections):
    rs = runs(sections)
    c = next(r for r in rs if r["setting"] == "check")
    tiles, hier, ept, rect = tiles_of(sections)
    every = [r for r in rs if r["kind"] == "ept"]
    bullet(f"Rectangle: {rect}; EPT cube: {ept}")
    bullet(f"Hierarchy: {int(c['hier_files'])} files, {int(c['hier_bytes']):,} bytes, "
          f"{int(c['hier_keys']):,} keys, {int(c['hier_rounds'])} rounds of requests")
    bullet(f"Tiles touching the rectangle: {int(c['tiles']):,}, holding "
          f"{int(c['points_hier']):,} points, {int(c['tile_bytes']):,} bytes")
    bullet(f"Decoded: {int(c['decoded']):,}; inside, edges included: {int(c['inside']):,} "
          f"(expected {POINTS:,}); on the west or south edge {int(c['on_min_edge'])}, "
          f"on the east or north edge {int(c['on_max_edge'])}")
    checked = sum(1 for r in every if r.get("checked") == 1)
    decoded = [r for r in every if r.get("decode", 0) > 0]
    bullet(f"Fetcher runs: {len(every)}, every one checked: {checked == len(every)}; "
          f"runs that decoded: {len(decoded)}, all with {POINTS:,} inside: "
          f"{all(int(r['inside']) == POINTS for r in decoded)}")
    pdal = [r for r in rs if r["kind"] == "pdal"]
    bullet(f"PDAL runs: {len(pdal)}, all with {POINTS:,} points: "
          f"{all(int(r['npoints']) == POINTS for r in pdal)}")
    total = sum(r["bytes"] for r in every)
    bullet(f"Bytes received by the fetcher in this log: {total / 1e9:.2f} GB in "
          f"{len(every)} passes")
    print()
    assert checked == len(every) and all(int(r["inside"]) == POINTS for r in decoded)


def t_fetch(sections):
    rs = runs(sections)
    rows = []
    for n in CONNS:
        f = by(rs, f"f{n}")
        if not f:
            continue
        statuses = {}
        for r in f:
            for kvp in str(r["statuses"]).split(","):
                code, cnt = kvp.split(":")
                statuses[code] = statuses.get(code, 0) + int(cnt)
        rows.append([
            n, len(f),
            mr([mbps(r) for r in f], "{:.2f}"),
            mr([r["tiles_s"] for r in f]),
            mr([r["wall_s"] for r in f]),
            mr([r["connections"] for r in f], "{:.0f}"),
            f"{med([r['requests'] for r in f]):.0f}",
            f"{sum(r['retries'] for r in f):.0f}",
            f"{sum(r['throttled'] for r in f):.0f}",
            mr([r["server_closes"] for r in f], "{:.0f}"),
            ", ".join(f"{k}: {v}" for k, v in sorted(statuses.items())),
            f"{med([(r['user_s'] + r['sys_s']) for r in f]):.1f}",
        ])
    table(["Connections", "Rounds", "MB/s of tiles", "Tile phase (s)", "Whole run (s)",
           "Connections opened", "Requests per run", "Retries, all rounds",
           "429 and 503, all rounds", "Answers with `Connection: close`",
           "Answers, all rounds", "CPU (s)"], rows)


def t_steps(sections):
    """Gain of doubling the connections, per round, and the share of the
    rate one connection would give times the connections."""
    rs = runs(sections)
    rows = []
    for a, b in zip(CONNS, CONNS[1:]):
        fa, fb = {r["round"]: r for r in by(rs, f"f{a}")}, {r["round"]: r for r in by(rs, f"f{b}")}
        ratios = [mbps(fb[k]) / mbps(fa[k]) for k in sorted(fa) if k in fb]
        if not ratios:
            continue
        one = {r["round"]: mbps(r) for r in by(rs, "f1")}
        eff = [mbps(fb[k]) / (b * one[k]) for k in sorted(fb) if k in one]
        rows.append([f"{a} to {b}", mr(ratios, "{:.2f}"), mr(eff, "{:.2f}")])
    table(["Connections", "Rate ratio, same round", "Rate over N times the rate at 1"], rows)


def t_requests(sections):
    rs = runs(sections)
    rows = []
    for n in CONNS:
        f = by(rs, f"f{n}")
        if not f:
            continue
        d = lambda k: med([r["dist"][k] for r in f])
        rows.append([
            n,
            f"{d('headers_p50'):.3f}", f"{d('total_p50'):.3f}", f"{d('total_p90'):.3f}",
            f"{d('total_p99'):.3f}", f"{max(r['dist']['total_max'] for r in f):.2f}",
            f"{med([r['connect_s'] / max(r['connections'], 1) for r in f]):.3f}",
            f"{med([r['resolve_s'] / r['resolves'] * 1e3 for r in f]):.2f}",
            f"{med([r['last_start_s'] for r in f]):.1f} / {med([r['tiles_s'] for r in f]):.1f}",
        ])
    say("Per tile request, seconds, median over the rounds of each quantile; the "
          "maximum over all rounds:")
    print()
    table(["Connections", "To headers, p50", "Whole, p50", "p90", "p99", "Max",
           "Opening a connection (s)", "Name resolution per request (ms)",
           "Last request issued / tile phase (s)"], rows)


def t_phases(sections):
    rs = runs(sections)
    rows = []
    for n in CONNS:
        f = by(rs, f"f{n}")
        if not f:
            continue
        v = lambda k, fmt="{:.3f}": mr([r["dist"][k] for r in f], fmt)
        rows.append([n, v("headers_p50"), v("headers_p90"), v("total_p50"), v("total_p90"),
                     v("body_mbps_p50", "{:.1f}"), v("body_mbps_p10", "{:.2f}")])
    say("Per tile request, fetching only: the time to the headers and to the end of the "
        "body, and the rate of the body after the headers for tiles of 200 kB or more "
        "(MB/s); median of the rounds (lowest to highest round):")
    print()
    table(["Connections", "To headers, p50 (s)", "To headers, p90 (s)", "Whole, p50 (s)",
           "Whole, p90 (s)", "Body rate, p50", "Body rate, p10"], rows)


def t_drift(sections):
    rs = sorted((r for r in runs(sections) if r["kind"] == "ept"), key=lambda r: r["at"])
    rows = [[r["setting"], r["round"], r["at"][11:16], f"{r['dist']['headers_p50']:.3f}",
             f"{r['dist']['total_p50']:.3f}"] for r in rs]
    say("Every run of the fetcher in the order it ran: the median time of its tile "
        "requests to the headers and to the end (s):")
    print()
    table(["Setting", "Round", "Start (UTC)", "To headers, p50", "Whole, p50"], rows)


def t_decode(sections):
    rs = runs(sections)
    rows = []
    for n in (16, 64):
        f = {r["round"]: r for r in by(rs, f"f{n}")}
        d = by(rs, f"d{n}")
        if not d:
            continue
        ratio = [r["tiles_s"] / f[r["round"]]["tiles_s"] for r in d if r["round"] in f]
        rows.append([
            n, len(d),
            mr([r["wall_s"] for r in d]),
            mr([POINTS / r["wall_s"] / 1e6 for r in d], "{:.2f}"),
            mr([mbps(r) for r in d]),
            mr(ratio, "{:.2f}"),
            f"{max(r['peak_waiting'] for r in d) / 1e6:.1f}",
            f"{sum(r['stalls'] for r in d):.0f}",
            mr([r["user_s"] + r["sys_s"] for r in d]),
            f"{max(r['maxrss_kb'] for r in d) / 1024:.0f}",
        ])
    c = next(r for r in rs if r["setting"] == "check")
    rows.append([f"16 (check run)", 1, f"{c['wall_s']:.1f}",
                 f"{POINTS / c['wall_s'] / 1e6:.2f}", f"{mbps(c):.1f}", "",
                 f"{c['peak_waiting'] / 1e6:.1f}", f"{c['stalls']:.0f}",
                 f"{c['user_s'] + c['sys_s']:.1f}", f"{c['maxrss_kb'] / 1024:.0f}"])
    table(["Connections", "Rounds", "Wall (s)", "M points/s", "MB/s of tiles",
           "Tile phase over fetch only, same round", "Peak bytes waiting (MB)",
           "Waits on the 512 MiB limit", "CPU (s)", "Peak memory (MiB)"], rows)


def t_baselines(sections):
    rs = runs(sections)
    rows = []
    for n in (4, 16):
        p = by(rs, f"p{n}")
        if not p:
            continue
        f = {r["round"]: r for r in by(rs, f"f{n}")}
        d = {r["round"]: r for r in by(rs, f"d{n}")}
        rows.append([
            f"PDAL `requests` {n}", len(p), mr([r["wall_s"] for r in p]),
            mr([POINTS / r["wall_s"] / 1e6 for r in p], "{:.2f}"),
            mr([r["puser_s"] + r["psys_s"] for r in p]),
            f"{max(r['maxrss_kb'] for r in p) / 1024:.0f}",
            mr([r["wall_s"] / f[r["round"]]["process_s"] for r in p if r["round"] in f], "{:.2f}"),
            mr([r["wall_s"] / d[r["round"]]["process_s"] for r in p if r["round"] in d], "{:.2f}")
            if d else "",
        ])
    for n in (4, 16, 64):
        f = by(rs, f"f{n}")
        if not f:
            continue
        rows.append([f"fetcher, fetch only, {n} connections", len(f),
                     mr([r["process_s"] for r in f]),
                     mr([POINTS / r["process_s"] / 1e6 for r in f], "{:.2f}"),
                     mr([r["puser_s"] + r["psys_s"] for r in f]),
                     f"{max(r['maxrss_kb'] for r in f) / 1024:.0f}", "", ""])
    for n in (16, 64):
        d = by(rs, f"d{n}")
        if not d:
            continue
        rows.append([f"fetcher, decoding, {n} connections", len(d),
                     mr([r["process_s"] for r in d]),
                     mr([POINTS / r["process_s"] / 1e6 for r in d], "{:.2f}"),
                     mr([r["puser_s"] + r["psys_s"] for r in d]),
                     f"{max(r['maxrss_kb'] for r in d) / 1024:.0f}", "", ""])
    say("Process wall time, seconds; PDAL's time over the fetcher's in the same round, "
          "fetching only and decoding, at the same number of connections:")
    print()
    table(["Program", "Runs", "Wall (s)", "M points/s", "CPU (s)", "Peak memory (MiB)",
           "Over fetch only", "Over decoding"], rows)


def network_stats(lines):
    """The JSON GDAL prints at exit: HEAD and GET counts, bytes."""
    text = "\n".join(lines)
    i = text.find("Network statistics:")
    if i < 0:
        return None
    j = json.JSONDecoder().raw_decode(text[i + len("Network statistics:"):].lstrip())[0]
    m = j["methods"]
    files = j.get("handlers", {}).get("vsicurl", {}).get("files", {})
    return {"head": m.get("HEAD", {}).get("count", 0), "get": m.get("GET", {}).get("count", 0),
            "bytes": m.get("GET", {}).get("downloaded_bytes", 0), "files": files}


def spread(counts):
    """{requests: files} as 'n: files' pairs in the order of n."""
    return ", ".join(f"{k}: {v}" for k, v in sorted(counts.items(), key=lambda x: int(x[0])))


def gets(f):
    """GET requests over the files of one kind."""
    return sum(int(k) * v for k, v in f.get("get", {}).items())


def lasr_stats(sections):
    """Per lasR section: network statistics, RESULT, TIME and WARMUP."""
    stats = {}
    for s in sections:
        if not s["label"].startswith("lasr "):
            continue
        stats[s["label"]] = {
            "net": network_stats(s["lines"]),
            "res": next((kv(l) for l in s["lines"] if l.startswith("RESULT lasr ")), None),
            "time": next((l.split() for l in s["lines"] if l.startswith("TIME ")), None),
            "warm": next((kv(l) for l in s["lines"] if l.startswith("WARMUP")), None),
            "at": s["at"],
        }
    return stats


LASR_RUNS = [
    ("lasr ref default", "lasr warmup ref default",
     "lasR 0.23.0, reference, default strategy"),
    ("lasr pea concurrent_files 16", "lasr warmup pea concurrent_files 16",
     "lasR 0.22.0, `parallel-ept-acquisition`, `concurrent_files(16)`"),
]


def t_lasr(sections):
    stats = lasr_stats(sections)
    rows, per_file = [], []
    kinds = {"tile": "tiles", "hierarchy": "hierarchy", "other": "`ept.json`"}
    for label, warm, name in LASR_RUNS:
        if label not in stats or warm not in stats:
            continue
        q, w = stats[label], stats[warm]
        st, wt, res = q["net"], w["net"], q["res"]
        qf, wf = st["files"], wt["files"]
        diff = lambda kind, key: (gets(qf.get(kind, {})) - gets(wf.get(kind, {}))
                                  if key == "get" else
                                  qf.get(kind, {}).get("get_bytes", 0)
                                  - wf.get(kind, {}).get("get_bytes", 0))
        rows.append([
            name, f"{res['wall_s']:.1f}", f"{float(q['time'][1]):.1f}",
            f"{float(w['time'][1]):.1f}",
            f"{res['npoints'] / res['wall_s'] / 1e6:.2f}", f"{int(res['npoints']):,}",
            f"{res['user_s'] + res['sys_s']:.1f}",
            f"{st['get'] - wt['get']}", f"{st['head'] - wt['head']}",
            f"{(st['bytes'] - wt['bytes']) / 1e6:.1f}",
            f"{diff('tile', 'get')}", f"{diff('tile', 'bytes') / 1e6:.1f}",
            f"{diff('hierarchy', 'get')}", f"{diff('hierarchy', 'bytes') / 1e6:.2f}",
            f"{int(q['time'][4]) / 1024:.0f}",
        ])
        for kind, f in sorted(qf.items()):
            per_file.append([name, kinds.get(kind, kind), f["files"], spread(f["get"]),
                             f"{f['get_bytes']:,}"])
    say("The query alone: `exec()` and CPU from lasR's RESULT line; requests and bytes "
        "are those of the query process minus those of a process that runs the warm-up "
        "alone with the same strategy; peak memory is that of the query process:")
    print()
    table(["lasR", "`exec()` (s)", "Process (s)", "Warm-up process (s)", "M points/s",
           "Points", "CPU (s)", "GET", "HEAD", "MB", "Tile GET", "Tile MB",
           "Hierarchy GET", "Hierarchy MB", "Peak memory (MiB)"], rows)
    say("GET requests per file in the query process, warm-up included (the warm-up "
        "reads `ept.json`, hierarchy files and the root tile), as requests: files:")
    print()
    table(["lasR", "Files", "Number", "GET per file", "Bytes"], per_file)


def t_warmups(sections):
    stats = lasr_stats(sections)
    rows = []
    for label, v in stats.items():
        if "warmup" not in label:
            continue
        net, f = v["net"], v["net"]["files"]
        strategy = (f"{v['warm']['strategy']}({int(v['warm']['n'])})"
                    if v["warm"] and "strategy" in v["warm"] else "default")
        rows.append([f"`{label}`", v["at"][:16].replace("T", " "), strategy,
                     f"{float(v['time'][1]):.1f}", f"{float(v['time'][2]):.1f}",
                     net["get"], net["head"], f"{net['bytes']:,}",
                     f.get("hierarchy", {}).get("files", 0), f.get("tile", {}).get("files", 0)])
    say("Processes that run the warm-up alone (`reader(depth = 0) + summarise()`): the "
        "first two with the default strategy, from the first run; the last two with the "
        "strategy of the query they belong to, added after the review:")
    print()
    table(["Section", "Start (UTC)", "Strategy", "Process (s)", "CPU (s)", "GET", "HEAD",
           "Bytes", "Hierarchy files", "Tile files"], rows)


def t_threads(sections):
    rows = []
    for s in sections:
        if s["label"] == "threads":
            for line in s["lines"]:
                if line.startswith("THREADS "):
                    v = kv(line)
                    rows.append([v["lib"], v["cpus"], int(v["ncores"]), int(v["half_cores"])])
    say("What lasR sees, from `ncores()` and `half_cores()`; exec()'s default strategy "
        "is `concurrent_points(half_cores())`:")
    print()
    table(["Library", "CPUs", "`ncores()`", "`half_cores()`"], rows)


def t_edges(sections):
    rows = []
    for s in sections:
        m = re.match(r"^edge (\w+)$", s["label"])
        if not m:
            continue
        v = next(kv(l) for l in s["lines"] if l.startswith("RESULT ept "))
        rows.append([m.group(1), int(v["tiles"]), f"{int(v['tile_bytes']):,}",
                     f"{int(v['decoded']):,}", int(v["inside"])])
    say("Points on each edge of the rectangle: the fetcher decodes the tiles that touch "
        "the edge, given as a degenerate rectangle, and counts the points on it:")
    print()
    table(["Edge", "Tiles", "Bytes", "Points decoded", "Points on the edge"], rows)


def t_sizes(sections):
    tiles, hier, ept, rect = tiles_of(sections)
    sizes = sorted(t[5] for t in tiles)
    q = lambda p: sizes[max(0, min(len(sizes) - 1, round(p * (len(sizes) - 1))))]
    say(f"{len(tiles)} tiles, {sum(sizes):,} bytes, {sum(t[4] for t in tiles):,} points: "
          f"{sum(sizes) / sum(t[4] for t in tiles):.3f} bytes per point")
    say(f"Tile sizes (kB): min {sizes[0] / 1e3:.1f}, p10 {q(0.1) / 1e3:.0f}, "
          f"p25 {q(0.25) / 1e3:.0f}, median {q(0.5) / 1e3:.0f}, p75 {q(0.75) / 1e3:.0f}, "
          f"p90 {q(0.9) / 1e3:.0f}, p99 {q(0.99) / 1e3:.0f}, max {sizes[-1] / 1e3:.0f}; "
          f"mean {statistics.mean(sizes) / 1e3:.0f}")
    over = [s for s in sizes if s > 8 * 2**20]
    say(f"Tiles above 8 MiB: {len(over)}; above 1 MB: {sum(1 for s in sizes if s > 1e6)}")
    print()
    rows = []
    for d in sorted({t[0] for t in tiles}):
        ts = [t for t in tiles if t[0] == d]
        b = sum(t[5] for t in ts)
        p = sum(t[4] for t in ts)
        bpp = sorted(t[5] / t[4] for t in ts)
        pick = lambda q: bpp[max(0, min(len(bpp) - 1, round(q * (len(bpp) - 1))))]
        rows.append([d, len(ts), f"{p:,}", f"{b:,}", f"{b / p:.2f}",
                     f"{pick(0.1):.2f}", f"{pick(0.5):.2f}", f"{pick(0.9):.2f}",
                     f"{statistics.median(t[5] for t in ts) / 1e3:.0f}"])
    table(["Depth", "Tiles", "Points", "Bytes", "Bytes per point",
           "Per tile, p10", "Per tile, median", "Per tile, p90", "Median tile (kB)"], rows)
    say(f"Hierarchy files: {len(hier)}, {sum(h['bytes'] for h in hier):,.0f} bytes")
    print()


def cube(ept, t):
    n = 2 ** t[0]
    sx, sy = (ept[3] - ept[0]) / n, (ept[4] - ept[1]) / n
    return ept[0] + sx * t[1], ept[1] + sy * t[2], ept[0] + sx * (t[1] + 1), ept[1] + sy * (t[2] + 1)


def touches(c, r, grow=0.0):
    return (c[0] <= r[2] + grow and c[2] >= r[0] - grow
            and c[1] <= r[3] + grow and c[3] >= r[1] - grow)


def split(rect, k):
    dx, dy = (rect[2] - rect[0]) / k, (rect[3] - rect[1]) / k
    out = []
    for j in range(k):
        for i in range(k):
            x0, y0 = rect[0] + dx * i, rect[1] + dy * j
            x1 = rect[2] if i == k - 1 else x0 + dx
            y1 = rect[3] if j == k - 1 else y0 + dy
            out.append((x0, y0, x1, y1))
    return out


def split_table(tiles, cubes, rect, ks):
    """For each split of `rect` in k by k chunks: the QR-4 numbers, the IO-12
    peak in row order and the tiles needed by every or by several chunks."""
    rows, notes = [], []
    for k in ks:
        chunks = split(rect, k)
        need = [[i for i, c in enumerate(cubes) if touches(c, ch)] for ch in chunks]
        count = {}
        for n in need:
            for i in n:
                count[i] = count.get(i, 0) + 1
        fetches = sum(len(n) for n in need)
        extra_bytes = sum(tiles[i][5] * (c - 1) for i, c in count.items())
        shared = [i for i, c in count.items() if c > 1]
        # IO-12: chunks in row order; a tile needed by several chunks is kept
        # from the first chunk that needs it to the last.
        first, last = {}, {}
        for j, n in enumerate(need):
            for i in n:
                first.setdefault(i, j)
                last[i] = j
        peak = max((sum(tiles[i][5] for i in shared if first[i] <= j < last[i])
                    for j in range(len(need))), default=0)
        union_bytes = sum(tiles[i][5] for i in count)
        no_deep = sum(1 for n in need if not any(tiles[i][0] >= 6 for i in n))
        everywhere = [i for i, c in count.items() if c == len(need)]
        if k > 1:
            depths = sorted({tiles[i][0] for i in shared})
            notes.append([
                f"{k} by {k}", len(everywhere),
                ", ".join(str(d) for d in sorted({tiles[i][0] for i in everywhere})),
                ", ".join(f"{d}: {sum(1 for i in shared if tiles[i][0] == d)}"
                          for d in depths)])
        rows.append([
            f"{k} by {k}", len(count), f"{union_bytes / 1e6:.1f}", fetches,
            fetches - len(count), f"{extra_bytes / 1e6:.1f}",
            f"{extra_bytes / union_bytes * 100:.1f} %", len(shared),
            f"{sum(tiles[i][5] for i in shared) / 1e6:.1f}", f"{peak / 1e6:.1f}",
            f"{no_deep} of {k * k}",
        ])
    return rows, notes


SPLIT_HEADER = ["Chunks", "Tiles needed", "Their MB", "Fetches without a shared cache",
                "Fetches beyond the first", "Their MB", "Share of the bytes needed",
                "Tiles needed by several chunks", "Their MB",
                "Peak MB kept, row order (IO-12)", "Chunks without a tile of depth 6 or more"]


def t_qr4(sections):
    tiles, hier, ept, rect = tiles_of(sections)
    total = sum(t[5] for t in tiles)
    cubes = [cube(ept, t) for t in tiles]
    rows, notes = split_table(tiles, cubes, rect, (1, 2, 4, 8))
    say(f"The query as run: {len(tiles)} tiles, {total / 1e6:.1f} MB. Chunks are the parts "
        "of the rectangle, without buffer; a tile is needed by a chunk when its cube "
        "touches it (the closed test):")
    print()
    table(SPLIT_HEADER, rows)
    table(["Chunks", "Tiles needed by every chunk", "Their depths",
           "Tiles needed by several chunks, per depth"], notes)


def t_populated(sections):
    """Where the points of the query lie, the split of the populated part,
    and a model of the rectangle at the same density, which is not gap-free."""
    tiles, hier, ept, rect = tiles_of(sections)
    deep = [t for t in tiles if t[0] >= 6]
    dc = [cube(ept, t) for t in deep]
    x0, x1 = min(c[0] for c in dc), max(c[2] for c in dc)
    y0, y1 = min(c[1] for c in dc), max(c[3] for c in dc)
    cols = sorted({t[1] >> (t[0] - 6) for t in deep})
    n6 = 2 ** 6
    side6 = (ept[3] - ept[0]) / n6
    rect_cols = list(range(int((rect[0] - ept[0]) // side6), int((rect[2] - ept[0]) // side6) + 1))
    say(f"Tiles of depth 6 to 11: {len(deep)} of {len(tiles)}, holding "
        f"{sum(t[4] for t in deep):,} of {sum(t[4] for t in tiles):,} points. Their cubes "
        f"span X {x0:,.1f} to {x1:,.1f} ({x1 - x0:,.0f} m) and Y {y0:,.1f} to {y1:,.1f}; "
        f"the rectangle spans X {rect[0]:,.1f} to {rect[2]:,.1f} ({rect[2] - rect[0]:,.0f} m). "
        f"In depth-6 columns: tiles in {cols}, rectangle over {rect_cols}.")
    print()
    # The populated part of the rectangle, split in turn.
    part = (rect[0], rect[1], min(rect[2], x1), rect[3])
    idx = [i for i, t in enumerate(tiles) if touches(cube(ept, t), part)]
    ptiles = [tiles[i] for i in idx]
    rows, _ = split_table(ptiles, [cube(ept, t) for t in ptiles], part, (1, 2, 4, 8))
    say(f"The populated part alone, X {part[0]:,.1f} to {part[2]:,.1f} "
        f"({part[2] - part[0]:,.0f} m) by the height of the rectangle, split the same way:")
    print()
    table(SPLIT_HEADER, rows)
    # Model: the tiles of depth 6 and more of the populated column repeated in
    # every depth-6 column the rectangle covers; shallower tiles as they are.
    model = [t for t in tiles if t[0] < 6]
    for t in deep:
        for c in rect_cols:
            shift = (c - cols[0]) << (t[0] - 6)
            model.append((t[0], t[1] + shift, t[2], t[3], t[4], t[5]))
    mc = [cube(ept, t) for t in model]
    keep = [i for i, c in enumerate(mc) if touches(c, rect)]
    model = [model[i] for i in keep]
    mc = [mc[i] for i in keep]
    rows, _ = split_table(model, mc, rect, (1, 2, 4, 8))
    say(f"A model of the rectangle at the same density, not gap-free (see above): the tiles of depth 6 and "
        f"more of column {cols[0]} repeated in columns {rect_cols}, the shallower tiles "
        f"as they are: {len(model)} tiles, {sum(t[5] for t in model) / 1e6:.1f} MB, "
        f"{sum(t[4] for t in model):,} points in the tiles:")
    print()
    table(SPLIT_HEADER, rows)


def t_sign(sections):
    s = [s for s in sections if s["label"] == "sign"][-1]
    rows, info = [], []
    for line in s["lines"]:
        if line.startswith("REQUEST "):
            parts = line.split()
            v = kv(line)
            rows.append([parts[1], f"`{parts[2]}`", f"`{v.get('query', '-')}`", v["signed"],
                         v["range"], v["sent_range"], int(v["status"]), int(v["bytes"]),
                         line.split("content_range=")[1]])
        elif line.startswith(("IMAGE", "MINIO", "CONTAINER", "COMMIT")):
            key, _, rest = line.partition(" ")
            info.append([key.capitalize(), rest])
        elif line.startswith("RESULT s3sign"):
            result = dict(re.findall(r"(\w+)=(\S+)", line))
    table(["Item", "Value"], info)
    table(["Method", "Path", "Query", "Signed", "Range signed", "Range sent", "Status",
           "Bytes", "Content-Range"], rows)
    table(["Check", "Result"], [[k, v] for k, v in result.items()])


def t_depcost(sections):
    s = [s for s in sections if s["label"] == "depcost"][-1]
    lines = s["lines"]
    variants = ["base", "ureq", "ureq-ring"]
    crates = {kv(l)["variant"]: kv(l) for l in lines if l.startswith("CRATES ")}
    builds = {}
    for l in lines:
        if l.startswith("BUILD "):
            v = kv(l)
            builds.setdefault(v["variant"], []).append(v["wall_s"])
    sizes = {kv(l)["variant"]: kv(l) for l in lines if l.startswith("SIZE ")}
    rows = []
    for v in variants:
        rows.append([v, int(crates[v]["linux_x86_64"]), int(crates[v]["all_targets"]),
                     mr(builds[v]), f"{sizes[v]['bytes'] / 1e6:.2f}",
                     f"{sizes[v]['stripped'] / 1e6:.2f}"])
    table(["Binary", "Crates, Linux x86-64", "Crates, every target", "Clean release build (s)",
           "Binary (MB)", "Stripped (MB)"], rows)
    info = []
    for l in lines:
        if l.startswith(("TOOLS", "AWSLC", "RING", "RUNS", "RUST")):
            key, _, rest = l.partition(" ")
            info.append([key, rest])
    table(["Item", "Value"], info)


def t_licenses(sections):
    s = [s for s in sections if s["label"] == "depcost"][-1]
    lines = s["lines"]
    for v in ("ureq", "ureq-ring"):
        by_license = {}
        for l in lines:
            m = re.match(rf"^LICENSE variant={re.escape(v)} (\S+) (.*)$", l)
            if m:
                by_license.setdefault(m.group(2), []).append(m.group(1))
        tree = {l.split()[2] for l in lines if l.startswith(f"TREE variant={v} ")}
        say(f"Licenses of the packages of `{v}` (cargo metadata; those built for Linux "
              f"x86-64 in bold):")
        print()
        rows = []
        for lic, pkgs in sorted(by_license.items()):
            names = []
            for p in sorted(pkgs):
                name, ver = p.split("@")
                names.append(f"**{name}**" if name in tree else name)
            rows.append([lic, ", ".join(names)])
        table(["License", "Packages"], rows)


def t_tlsroots(sections):
    s = [s for s in sections if s["label"] == "tlsroots"][-1]
    counts, added, lic, native, ring = {}, {}, {}, {}, ""
    for line in s["lines"]:
        v = kv(line)
        if line.startswith("TARGETCRATES "):
            counts[(v["variant"], v["target"])] = int(v["crates"])
        elif line.startswith("ADDED "):
            added[(v["variant"], v["target"])] = (int(v["count"]), v["crates"])
        elif line.startswith("ADDEDLICENSES "):
            lic[(v["variant"], v["target"])] = line.split(" ", 3)[3].replace("_", " ")
        elif line.startswith("NATIVE "):
            native[(v["variant"], v["target"])] = line.split(" ", 3)[3]
        elif line.startswith("RINGPATH "):
            ring = line.split(" ", 2)[2]
        elif line.startswith("COMMIT "):
            commit = line
    variants = sorted({v for v, _ in counts}, key=lambda v: list(dict.fromkeys(
        ["base", "ureq", "ureq-ring", "ureq-root-certs", "ureq-platform",
         "ureq-own-rustls"])).index(v))
    targets = ["x86_64-unknown-linux-gnu", "aarch64-unknown-linux-gnu",
               "aarch64-apple-darwin", "x86_64-pc-windows-msvc", "all"]
    say("Crates of `cargo tree` (normal and build dependencies) per target, from "
        "lock files resolved when this section ran:")
    print()
    table(["Variant"] + [f"`{t}`" for t in targets],
          [[v] + [counts.get((v, t), "") for t in targets] for v in variants])
    rows = []
    for (v, t), (n, crates) in added.items():
        rows.append([v, f"`{t}`", n, crates.replace(",", ", "), lic.get((v, t), ""),
                     native.get((v, t), "").replace(",", ", ")])
    say("What each variant adds to `ureq` per target, the licenses of what it adds, and "
        "the crates in its tree that compile C (a build dependency on cc or cmake: "
        "aws-lc-sys, ring) or bind a system library (`links`, or a name ending in -sys); "
        "aws-lc-rs appears through aws-lc-sys:")
    print()
    table(["Variant", "Target", "Crates added", "Which", "Their licenses",
           "Native code in the tree"], rows)
    say(f"`cargo tree --target all -e all -i ring` in the `ureq` binary: {ring}")
    print()


def t_budget(sections):
    rs = runs(sections)
    fetcher = sum(r["bytes"] for r in rs if r["kind"] == "ept")
    one = next(r for r in rs if r["setting"] == "check")["bytes"]
    pdal = sum(1 for r in rs if r["kind"] == "pdal")
    lasr = 0
    for s in sections:
        if s["label"].startswith("lasr "):
            st = network_stats(s["lines"])
            if st:
                lasr += st["bytes"]
    edges = [kv(l) for s in sections if s["label"].startswith("edge ")
             for l in s["lines"] if l.startswith("RESULT ept ")]
    edge_bytes = sum(e["bytes"] for e in edges)
    rows = [
        ["Fetcher", sum(1 for r in rs if r["kind"] == "ept"), f"{fetcher / 1e9:.2f}", "counted"],
        ["Fetcher, edge counts (after the review)", len(edges), f"{edge_bytes / 1e9:.3f}",
         "counted"],
        ["PDAL", pdal, f"{pdal * one / 1e9:.2f}", "one pass each, estimated"],
        ["lasR, warm-ups included", "", f"{lasr / 1e9:.2f}", "GDAL's statistics"],
        ["Total", "", f"{(fetcher + edge_bytes + pdal * one + lasr) / 1e9:.2f}", ""],
    ]
    say(f"One pass of the fetcher: {one:,.0f} bytes, metadata included.")
    print()
    table(["Program", "Runs", "GB downloaded", "How"], rows)


TABLES = {
    "setup": t_setup, "link": t_link, "loads": t_loads, "check": t_check,
    "fetch": t_fetch, "steps": t_steps, "requests": t_requests, "decode": t_decode,
    "baselines": t_baselines, "lasr": t_lasr, "sizes": t_sizes, "qr4": t_qr4,
    "budget": t_budget, "sign": t_sign, "depcost": t_depcost, "licenses": t_licenses,
    "phases": t_phases, "drift": t_drift, "warmups": t_warmups, "threads": t_threads,
    "edges": t_edges, "populated": t_populated, "tlsroots": t_tlsroots,
}


def main():
    sections = parse(sys.argv[1])
    name = sys.argv[2] if len(sys.argv) > 2 else "all"
    for n, f in TABLES.items():
        if name in (n, "all"):
            print(f"### {n}")
            print()
            f(sections)


if __name__ == "__main__":
    main()
