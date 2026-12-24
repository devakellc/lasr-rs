"""Counts what run.sh wrote: table.py <directory of the runs>"""
import collections
import json
import re
import sys

at = sys.argv[1]


def read(name):
    rows = [line.rstrip("\n").split("\t") for line in open(f"{at}/{name}.tsv")]
    # `setup.R` runs with every file and has one test of its own.
    rows = [r for r in rows if r[1] != "Has openmp support"]
    keys = collections.Counter()
    out = {}
    for file, test, status, *why in rows:
        keys[file, test] += 1
        out[file, test, keys[file, test]] = (status, why[0] if why else "")
    return out


lasr, ours = read("lasr"), read("ours")
calls = collections.defaultdict(list)
for line in open(f"{at}/calls.jsonl"):
    test, stages, status, told = json.loads(line)
    calls[test].append((stages, status, told))


def why(text):
    found = re.findall(r"'(\w+)' is not supported (yet: it is planned for phase \d|and not planned)", text)
    if found:
        stage, when = found[0]
        return ("waits: " if when.startswith("yet") else "not planned: ") + stage
    if "of a `type` other than" in text:
        return "not planned: points of R as input"
    if ".copc.laz` file is not supported yet" in text:
        return "waits: write_copc"
    later = re.findall(r"'(\w+)' is not supported: it is deferred", text)
    if later or ".pcd: an input is" in text:
        return "later: " + (later[0] if later else "reader of PCD")
    parts = [p for p in text.split(" | ") if p]
    if parts and all(p.startswith("TEXT") for p in parts):
        return "another text of an error"
    return "other"


for suite in ("R", "Python"):
    keys = [k for k in lasr if k[0].endswith(".R") == (suite == "R")]
    good = [k for k in keys if lasr[k][0] == "pass"]
    called = lambda k: any(t == f"{k[0]}: {k[1]}" or t.startswith(f"python: {k[0]}.") and t.endswith("." + k[1]) for t in calls)
    print(f"== {suite}: {len(keys)} tests; through lasR", dict(collections.Counter(lasr[k][0].split()[0] for k in keys)))
    counts, others = collections.Counter(), []
    for k in good:
        status, text = ours.get(k, ("missing", ""))
        if status == "pass":
            counts["pass, with a run of lasr" if called(k) else "pass, without a run"] += 1
        else:
            reason = why(text) if status == "fail" else status
            counts[reason] += 1
            if reason in ("other", "another text of an error", "missing"):
                others.append((reason, *k[:2], text[:int(sys.argv[2]) if len(sys.argv) > 2 else 300]))
    for reason, n in counts.most_common():
        print(f"{n:5} {reason}")
    for o in others:
        print("   ", *o, sep=" # ")
    if len(sys.argv) > 3:
        for k in keys:
            if lasr[k][0] != "pass":
                print("  lasR:", *k[:2], lasr[k][0], lasr[k][1][:160], sep=" # ")
