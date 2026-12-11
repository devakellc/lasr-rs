#!/usr/bin/env python3
"""The P0-6 tables of docs/benchmarks.md, computed from a log of
spikes/run_p06.sh.

    python3 spikes/tables_p06.py LOG TABLE

TABLE is one of: setup, link, loads, check, fetch, steps, requests, decode,
baselines, lasr, sizes, qr4, budget, sign, depcost, licenses, or all. Rates are in megabytes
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


def t_lasr(sections):
    rows, per_file = [], []
    stats = {}
    for s in sections:
        if not s["label"].startswith("lasr "):
            continue
        st = network_stats(s["lines"])
        res = next((kv(l) for l in s["lines"] if l.startswith("RESULT lasr ")), None)
        t = next((l.split() for l in s["lines"] if l.startswith("TIME ")), None)
        stats[s["label"]] = (st, res, t)
    for label, warm, name in [
        ("lasr ref default", "lasr warmup ref", "lasR 0.23.0, reference, default strategy"),
        ("lasr pea concurrent_files 16", "lasr warmup pea",
         "lasR 0.22.0, `parallel-ept-acquisition`, `concurrent_files(16)`"),
    ]:
        if label not in stats:
            continue
        st, res, t = stats[label]
        w = stats[warm][0]
        tiles = st["files"].get("tile", {})
        hier = st["files"].get("hierarchy", {})
        rows.append([
            name, f"{res['wall_s']:.1f}", f"{float(t[1]):.1f}",
            f"{res['npoints'] / res['wall_s'] / 1e6:.2f}",
            f"{int(res['npoints']):,}", f"{res['user_s'] + res['sys_s']:.1f}",
            f"{st['get'] - w['get']}", f"{st['head'] - w['head']}",
            f"{(st['bytes'] - w['bytes']) / 1e6:.1f}",
            f"{tiles.get('get_bytes', 0) / 1e6:.1f}",
            f"{sum(n for k, n in tiles.get('get', {}).items() if int(k) > 1)}",
            f"{hier.get('files', 0)}",
            f"{int(t[4]) / 1024:.0f}",
        ])
        for kind, f in sorted(st["files"].items()):
            kinds = {"tile": "tiles", "hierarchy": "hierarchy", "other": "`ept.json`"}
            per_file.append([name, kinds.get(kind, kind), f["files"], spread(f["get"]),
                             f"{f['get_bytes']:,}"])
    say("Requests and bytes of the run: those of its process minus those of a process "
          "that runs the warm-up alone:")
    print()
    table(["lasR", "`exec()` (s)", "Process (s)", "M points/s", "Points", "CPU (s)", "GET",
           "HEAD", "MB downloaded", "Of which tiles (MB)", "Tiles with more than one GET",
           "Hierarchy files", "Peak memory (MiB)"], rows)
    say("GET requests per file, for the whole process, warm-up included, as "
        "requests: files with that number of requests:")
    print()
    table(["lasR", "Files", "Number", "GET per file", "Bytes"], per_file)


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
        rows.append([d, len(ts), f"{p:,}", f"{b:,}", f"{b / p:.2f}",
                     f"{statistics.median(t[5] for t in ts) / 1e3:.0f}"])
    table(["Depth", "Tiles", "Points", "Bytes", "Bytes per point", "Median tile (kB)"], rows)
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


def t_qr4(sections):
    tiles, hier, ept, rect = tiles_of(sections)
    total = sum(t[5] for t in tiles)
    cubes = [cube(ept, t) for t in tiles]
    rows, notes = [], []
    for k in (1, 2, 4, 8):
        for grow in (0.0,):
            chunks = split(rect, k)
            need = [[i for i, c in enumerate(cubes) if touches(c, ch, grow)] for ch in chunks]
            count = {}
            for n in need:
                for i in n:
                    count[i] = count.get(i, 0) + 1
            fetches = sum(len(n) for n in need)
            extra = fetches - len(count)
            extra_bytes = sum(tiles[i][5] * (c - 1) for i, c in count.items())
            shared = [i for i, c in count.items() if c > 1]
            # IO-12: chunks in row order; a tile needed by several chunks is
            # kept from the first to the last that needs it.
            first, last = {}, {}
            for j, n in enumerate(need):
                for i in n:
                    first.setdefault(i, j)
                    last[i] = j
            peak = 0
            for j in range(len(need)):
                held = sum(tiles[i][5] for i in shared if first[i] <= j < last[i])
                peak = max(peak, held)
            union_bytes = sum(tiles[i][5] for i in count)
            everywhere = [i for i, c in count.items() if c == len(need)]
            if k > 1:
                depths = sorted({tiles[i][0] for i in shared})
                notes.append([
                    f"{k} by {k}", len(everywhere),
                    ", ".join(str(d) for d in sorted({tiles[i][0] for i in everywhere})),
                    ", ".join(f"{d}: {sum(1 for i in shared if tiles[i][0] == d)}"
                              for d in depths)])
            rows.append([
                f"{k} by {k}", len(count), fetches, extra,
                f"{extra_bytes / 1e6:.1f}", f"{extra_bytes / union_bytes * 100:.1f} %",
                len(shared), f"{sum(tiles[i][5] for i in shared) / 1e6:.1f}",
                f"{peak / 1e6:.1f}",
            ])
    say(f"One pass: {len(tiles)} tiles, {total / 1e6:.1f} MB. Chunks are the parts of the "
          "rectangle, without buffer; a tile is needed by a chunk when its cube touches it "
          "(the closed test).")
    print()
    table(["Chunks", "Tiles needed", "Fetches without a shared cache",
           "Fetches beyond the first", "Their MB", "Share of the bytes needed",
           "Tiles needed by several chunks", "Their MB", "Peak MB kept, row order (IO-12)"],
          rows)
    table(["Chunks", "Tiles needed by every chunk", "Their depths",
           "Tiles needed by several chunks, per depth"], notes)


def t_sign(sections):
    s = next(s for s in sections if s["label"] == "sign")
    rows, info = [], []
    for line in s["lines"]:
        if line.startswith("REQUEST "):
            parts = line.split()
            v = kv(line)
            rows.append([parts[1], f"`{parts[2]}`", v["signed"], v["range"],
                         v["sent_range"], int(v["status"]), int(v["bytes"]),
                         line.split("content_range=")[1]])
        elif line.startswith(("IMAGE", "MINIO", "CONTAINER")):
            key, _, rest = line.partition(" ")
            info.append([key.capitalize(), rest])
        elif line.startswith("RESULT s3sign"):
            result = dict(re.findall(r"(\w+)=(\S+)", line))
    table(["Item", "Value"], info)
    table(["Method", "Path", "Signed", "Range signed", "Range sent", "Status", "Bytes",
           "Content-Range"], rows)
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
    rows = [
        ["Fetcher", sum(1 for r in rs if r["kind"] == "ept"), f"{fetcher / 1e9:.2f}", "counted"],
        ["PDAL", pdal, f"{pdal * one / 1e9:.2f}", "one pass each, estimated"],
        ["lasR, warm-ups included", "", f"{lasr / 1e9:.2f}", "GDAL's statistics"],
        ["Total", "", f"{(fetcher + pdal * one + lasr) / 1e9:.2f}", ""],
    ]
    say(f"One pass of the fetcher: {one:,.0f} bytes, metadata included.")
    print()
    table(["Program", "Runs", "GB downloaded", "How"], rows)


TABLES = {
    "setup": t_setup, "link": t_link, "loads": t_loads, "check": t_check,
    "fetch": t_fetch, "steps": t_steps, "requests": t_requests, "decode": t_decode,
    "baselines": t_baselines, "lasr": t_lasr, "sizes": t_sizes, "qr4": t_qr4,
    "budget": t_budget, "sign": t_sign, "depcost": t_depcost, "licenses": t_licenses,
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
