"""Compares what lasR's own tests gave through lasr-rs with known.tsv, or writes
that list anew: known.py check|write <directory of the runs>

A line of the list has the file, the test, its class and why. The classes:
  pass          with at least one run of lasr-rs
  builds        passes without a run: the test only makes pipelines
  lasr          does not pass through lasR in this image, so it is not compared
  waits:<stage> the stage is planned and not there yet
  refused:<what> not supported by decision
  text          fails by the words of an error alone (D402)
  differs       anything else; the reason is written by hand
`check` fails when a test is not of its class any more, unless it passes now, when
a test came or went, and when a reason is missing. `write` keeps the reasons of the
tests whose class is the same and puts `?` where one is to be written.
"""
import collections
import json
import re
import sys
from pathlib import Path

LIST = Path(__file__).with_name("known.tsv")


def read(path):
    tests, seen = {}, collections.Counter()
    for line in open(path, encoding="utf-8"):
        file, test, *rest = line.rstrip("\n").split("\t")
        seen[file, test] += 1
        if seen[file, test] > 1:  # a name can occur twice in a file
            test += f" #{seen[file, test]}"
        tests[file, test] = rest + [""] * (2 - len(rest))
    return tests


def classify(status, why, ran):
    if status == "pass":
        return "pass" if ran else "builds"
    if status == "skip":
        return "skipped"
    if found := re.search(r"'(\w+)' is not supported yet: it is planned", why):
        return "waits:" + found[1]
    if ".copc.laz` file is not supported yet" in why:
        return "waits:write_copc"
    if found := re.search(r"'(\w+)' is not supported and not planned|'(\w+)' is not supported: it is (?:deferred|optional)", why):
        return "refused:" + (found[1] or found[2])
    if "of a `type` other than" in why:
        return "refused:data_frame"
    if ".pcd: an input is" in why:
        return "refused:pcd"
    if ".gpkg" in why and "must end in" in why:
        return "refused:gpkg"
    return "differs"


def classes(runs):
    ran = set()
    for line in open(runs / "calls.jsonl", encoding="utf-8"):
        ran.add(json.loads(line)[0])
    return {key: (classify(status, why, f"{key[0]}: {key[1].split(' #')[0]}" in ran), why)
            for key, (status, why) in read(runs / "ours.tsv").items()}


def write(runs):
    lasr, ours = read(runs / "lasr.tsv"), classes(runs)
    known = read(LIST) if LIST.exists() else {}
    lines = []
    for key in sorted(lasr.keys() | ours.keys()):
        status, why = lasr.get(key, ("missing", ""))
        if status != "pass":
            kind, reason = "lasr", f"{status}: {why[:160]}"
        else:
            kind, text = ours.get(key, ("missing", ""))
            reason = ""
            if kind in ("differs", "missing", "skipped"):
                reason = "?"
                if key in known and known[key][0] in (kind, "text"):
                    kind, reason = known[key]
                print(kind, *key, reason, text[:700], sep=" # ")
        lines.append("\t".join([*key, kind, reason]) + "\n")
    LIST.write_text("".join(lines), encoding="utf-8")
    for kind, n in collections.Counter(line.split("\t")[2] for line in lines).most_common():
        print(f"{n:4} {kind}")


def check(runs):
    known, ours = read(LIST), classes(runs)
    wrong, better = [], []
    for key in sorted(known.keys() | ours.keys()):
        kind, reason = known.get(key, ("not listed", ""))
        now, text = ours.get(key, ("not run", ""))
        if reason.startswith("?"):
            wrong.append((*key, kind, "no reason in the list", ""))
        same = kind == now or kind == "text" and now == "differs"
        if kind == "lasr" and now != "not run" or same:
            continue
        (better if now == "pass" and kind != "builds" and kind != "not listed" else wrong).append((*key, kind, now, text[:500]))
    for title, tests in (("pass now, and the list may say so (run.sh write)", better), ("not as listed", wrong)):
        if tests:
            print(f"{len(tests)} tests {title}:")
            for file, test, kind, now, text in tests:
                print(f"  {file}: {test}: {kind} -> {now} {text}")
    counts = collections.Counter(kind.split(":")[0] for kind, _ in ours.values())
    print(f"{len(ours)} tests:", ", ".join(f"{n} {k}" for k, n in counts.most_common()))
    return 1 if wrong else 0


if __name__ == "__main__":
    sys.exit((check if sys.argv[1] == "check" else write)(Path(sys.argv[2])))
