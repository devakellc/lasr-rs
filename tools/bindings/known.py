"""Compares what lasR's own tests gave through lasr-rs with known.tsv, or writes
that list anew: known.py check|write|update <directory of the runs>

A line of the list has the file, the test, its class, why, and what it gives: the
expectations that fail with their values, or the error, and what lasr-rs told on
standard error beside it. The classes:
  pass          with at least one run of lasr-rs; a reason that begins with "no value"
                is written by hand, for a test that looks at no value of a stage: it
                would not notice a wrong one
  builds        passes without a run: the test only makes pipelines
  aside         passes, but lasR alone ran: what it reads with `callback` is no
                output of lasr-rs
  lasr          does not pass through lasR in this image, so that it says nothing of
                lasr-rs; a reason that begins with "at times" stays when it passes once
  waits:<stage> the stage is planned and not there yet
  refused:<what> not supported by decision
  text          fails by the words of errors alone (D402): each is one, and each is seen
  gpkg:<class>  asks for GeoPackage, which lasr-rs refuses (IO-61). The class is what the
                test gives when lasr-rs writes GeoJSON, of which sf makes the .gpkg
  differs       anything else; the reason is written by hand, and begins with "open"
                while it is not known whole
`check` fails when a test is not of its class any more or gives something else,
unless it passes now; when a test came or went; when a reason is missing; and for
every panic, signal or run without an end, whatever the list says. `write` takes from
lasR which tests pass there, `update` from the list. Both keep the reasons of what
stays as it was, put `?` where one is to be written, and `? ` before the reason of a
test that differs in another way: it is for a person to say that it still holds.
"""
import collections
import hashlib
import json
import re
import sys
from pathlib import Path

LIST = Path(__file__).with_name("known.tsv")


def read(path, width=2):
    tests, seen = {}, collections.Counter()
    for line in open(path, encoding="utf-8"):
        file, test, *rest = line.rstrip("\n").split("\t")
        seen[file, test] += 1
        if seen[file, test] > 1:  # a name can occur twice in a file
            test += f" #{seen[file, test]}"
        tests[file, test] = rest + [""] * (width - len(rest))
    return tests


def classify(status, why, ran):
    if status == "pass":
        return ran or "builds"
    if status == "skip":
        return "skipped"
    if found := re.search(r"'(\w+)' is not supported yet: it is planned", why):
        return "waits:" + found[1]
    if found := re.search(r"'(\w+)'(?:: this version of lasr-rs does not run this stage| with an `output` is not supported) yet", why):
        return "waits:" + found[1]
    if ".copc.laz` file is not supported yet" in why:
        return "waits:write_copc"
    if found := re.search(r"'(\w+)' is not supported and not planned|'(\w+)' is not supported: it is (?:deferred|optional)", why):
        return "refused:" + (found[1] or found[2])
    if "of a `type` other than" in why:
        return "refused:data_frame"
    if ".pcd: an input is" in why:
        return "refused:pcd"
    words = re.match(r"AssertionError: '.*' not found in ['\"]Execution failed: error: ", why)
    return "text" if status == "text" or words else "differs"


def steady(text):
    """Without what changes from run to run or by the machine: temporary names, ports,
    the digits of a number after the sixth. Of a long text the begin, and a sum of all of it."""
    text = re.sub(r"/tmp/(Rtmp|tmp)\w+", "<tmp>", " ".join(text.split()))
    text = re.sub(r"\bfile[0-9a-f]{8,}", "file", text)
    text = re.sub(r"127\.0\.0\.1:\d+", "127.0.0.1", text)
    text = re.sub(r"\d+\.\d{4,}(e[+-]?\d+)?", lambda n: f"{float(n[0]):.6g}", text)
    if len(text) <= 400:
        return text
    return f"{text[:300]} ... ({len(text)} characters, {hashlib.sha256(text.encode()).hexdigest()[:16]})"


def results(runs):
    """The class of each test and what it gives, and the runs that broke."""
    ran, told, broken, turned = {}, collections.defaultdict(list), [], set()
    for number, line in enumerate(open(runs / "calls.jsonl", encoding="utf-8"), 1):
        try:
            test, stages, status, error, as_geojson = json.loads(line)
        except ValueError as why:
            sys.exit(f"calls.jsonl, line {number} is no record of a run ({why}): {line.rstrip()[:400]}")
        if as_geojson:
            turned.add(test)
        if stages != "lasR":
            ran[test] = "pass"
        ran.setdefault(test, "aside")
        if status not in (0, 1, 2) or "internal error" in error or "panicked at" in error:
            broken.append((test, status, error[-500:]))
        for said in error.splitlines():
            if said.strip() and said not in told[test]:
                told[test].append(said)
    out = {}
    for key, (status, why) in read(runs / "ours.tsv").items():
        test = f"{key[0]}: {key[1]}".replace('"', "'")
        gives, said = (steady(why), told[test]) if status != "pass" else ("", told[test])
        # Beside what fails, all that it does not repeat: a warning can come there too.
        beside = [line for line in said if " ".join(line.split()) not in " ".join(why.split())]
        if beside:
            gives = " | said: ".join(filter(None, [gives, steady(" | ".join(beside))]))
        kind = classify(status, why, ran.get(test))
        out[key] = (f"gpkg:{kind}" if test in turned else kind, gives)
    return out, broken


NO_VALUE = "no value"
BY_HAND = ("text", "differs", "missing", "skipped", "gpkg:text", "gpkg:differs")


def write(runs, from_lasr=True):
    ours, broken = results(runs)
    known = read(LIST, 3) if LIST.exists() else {}
    if from_lasr:
        lasr = read(runs / "lasr.tsv")
    else:  # A test that the list does not have asks for `write`.
        lasr = {key: ["lasr", ""] if of[0] == "lasr" else ["pass", ""] for key, of in known.items()}
    lines = []
    for key in sorted(lasr.keys() | ours.keys()):
        status, why = lasr.get(key, ("missing", ""))
        kind, gives = ours.get(key, ("missing", ""))
        old_kind, old_reason, old_gives = known.get(key, ("", "", ""))
        reason = ""
        if status != "pass":
            kind = "lasr"
            # What a person wrote stays; the text of lasR is asked anew.
            keeps = not from_lasr or not old_reason.startswith(("fail: ", "skip: "))
            reason = old_reason if keeps and old_kind == "lasr" else f"{status}: {steady(why)[:160]}"
        elif old_reason.startswith("at times"):
            kind, reason = old_kind, old_reason
        elif kind in BY_HAND:
            reason = "?"
            if old_kind == kind:
                reason = old_reason or "?"
                if gives != old_gives and not reason.startswith("?"):
                    reason = "? " + reason
            if reason.startswith("?"):
                print(kind, *key, reason, gives, sep=" # ")
        elif kind == old_kind and old_reason.startswith(NO_VALUE):
            reason = old_reason
        lines.append("\t".join([*key, kind, reason, gives]) + "\n")
    LIST.write_text("".join(lines), encoding="utf-8")
    for kind, n in collections.Counter(line.split("\t")[2] for line in lines).most_common():
        print(f"{n:4} {kind}")
    return tell_broken(broken)


def tell_broken(broken):
    for test, status, error in broken:
        print(f"lasr-rs broke, exit status {status}: {test}: {error}")
    return 1 if broken else 0


def check(runs):
    known, (ours, broken) = read(LIST, 3), results(runs)
    wrong, better, still_open = [], [], []
    for key in sorted(known.keys() | ours.keys()):
        kind, reason, gives = known.get(key, ("not listed", "", ""))
        now, found = ours.get(key, ("not run", ""))
        if kind in (*BY_HAND, "lasr") and (not reason.strip() or reason.startswith("?")):
            wrong.append((*key, f"{kind}: no reason in the list"))
        elif reason.startswith("open"):
            still_open.append((*key, reason))
        # In the classes of the list that a person chose it is what the test gives that counts.
        same = kind == now or kind == "lasr" and now != "not run"
        if same and found == gives:
            continue
        what = f"{kind} -> {now}\n    listed: {gives}\n    now:    {found}"
        passes = now in ("pass", "gpkg:pass") and kind not in ("pass", "gpkg:pass", "builds", "not listed")
        (better if passes else wrong).append((*key, what))
    for title, tests in (("with a reason that is open", still_open), ("pass now, which the list may say (run.sh update)", better), ("not as listed", wrong)):
        if tests:
            print(f"{len(tests)} tests {title}:")
            for file, test, what in tests:
                print(f"  {file}: {test}: {what}")
    counts = collections.Counter(kind.split(":")[0] for kind, _ in ours.values())
    print(f"{len(ours)} tests:", ", ".join(f"{n} {k}" for k, n in counts.most_common()))
    blind = sum(kind in ("pass", "gpkg:pass") and known.get(key, ("", ""))[1].startswith(NO_VALUE) for key, (kind, _) in ours.items())
    print(f"{blind} of those that pass look at no value of a stage, builds and aside at none of lasr-rs")
    return tell_broken(broken) or (1 if wrong else 0)


if __name__ == "__main__":
    what, runs = sys.argv[1], Path(sys.argv[2])
    sys.exit(check(runs) if what == "check" else write(runs, what == "write"))
