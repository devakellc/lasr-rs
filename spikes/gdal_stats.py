#!/usr/bin/env python3
"""Shortens the network statistics GDAL prints at exit
(CPL_VSIL_SHOW_NETWORK_STATS=YES) in the output of lasr/ept.R: copies every
line of standard input to standard output, except that the JSON after
"Network statistics:" becomes one line holding its totals per method and
handler and, per kind of file, the number of files and how many of them
needed how many HEAD and GET requests. GDAL's JSON lists every file, which
for the 1,592 tiles of the query runs to megabytes.

    ... | python3 spikes/gdal_stats.py > out

Standard library only.
"""

import json
import sys


def by_kind(files):
    """Per kind of file: the number of files, how many needed how many HEAD
    and GET requests, and the bytes received."""
    kinds = {}
    for path, f in files.items():
        kind = ("tile" if "/ept-data/" in path
                else "hierarchy" if "/ept-hierarchy/" in path else "other")
        k = kinds.setdefault(kind, {"files": 0, "head": {}, "get": {}, "get_bytes": 0})
        k["files"] += 1
        m = f.get("methods", {})
        for method, key in (("HEAD", "head"), ("GET", "get")):
            n = str(m.get(method, {}).get("count", 0))
            k[key][n] = k[key].get(n, 0) + 1
        k["get_bytes"] += m.get("GET", {}).get("downloaded_bytes", 0)
    return kinds


def summary(node):
    """The statistics with every list of files replaced by its summary."""
    if not isinstance(node, dict):
        return node
    return {k: by_kind(v) if k == "files" and isinstance(v, dict) else summary(v)
            for k, v in node.items()}


def main():
    text = sys.stdin.read()
    marker = "Network statistics:"
    while marker in text:
        i = text.index(marker)
        sys.stdout.write(text[: i + len(marker)] + "\n")
        rest = text[i + len(marker):].lstrip()
        stats, end = json.JSONDecoder().raw_decode(rest)
        sys.stdout.write(json.dumps(summary(stats), sort_keys=True) + "\n")
        text = rest[end:].lstrip("\n")
    sys.stdout.write(text)


if __name__ == "__main__":
    main()
