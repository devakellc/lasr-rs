#!/usr/bin/env python3
"""Run a part of the tests of the workspace, for CI (plan 2.5).

    tools/ci/tests.py <part>/<parts> [--no-default-features]
    tools/ci/tests.py list <parts>
    tools/ci/tests.py check

The parts together run what `cargo test --workspace` runs, each test program
once, and the tests in the examples, which that only builds. The test programs
come from `cargo metadata`, so that a new one is in a part without a change
here. Each goes to the part with the least to do so far, by the seconds in
SECONDS, the longest first; a wrong number there costs time and loses no test.
Every program of a part runs, also after one that failed.

`check` compares the jobs of the workflow with the parts: one that no job runs
would lose its tests without a word.
"""

import json
import re
import subprocess
import sys
from pathlib import Path

WORKFLOW = Path(__file__).parents[2] / ".github/workflows/ci.yml"
SYSTEMS = ("Linux x86-64", "macOS arm64", "Windows x86-64")
FLAGS = ("", " --no-default-features")

# How long the longest take on Windows, by the logs of CI (2026-12-24). The
# rest counts as REST. A name that is no test program any more is an error.
SECONDS = {
    "las": 90,
    "lax": 40,
    "catalog": 31,
    "copc": 30,
    "ept": 30,
    "pipeline": 30,
    "chunks": 25,
    "info": 20,
    "points": 20,
    "s3": 11,
    "remote": 10,
    "crs_hostile": 8,
}
REST = 3
# The unit tests of all crates and programs, and the examples of the
# documentation, are one entry each.
UNITS = ("units", 30)
DOCS = ("docs", 10)


def names():
    metadata = subprocess.run(
        ["cargo", "metadata", "--no-deps", "--format-version", "1"],
        check=True,
        stdout=subprocess.PIPE,
    )
    targets = [
        target
        for package in json.loads(metadata.stdout)["packages"]
        for target in package["targets"]
    ]
    # Asked for by name without its feature, one is an error for cargo.
    if any(t.get("required-features") for t in targets if t["kind"] == ["test"]):
        sys.exit("a test program has required-features: this script must learn of it")
    if any(t["test"] for t in targets if t["kind"] == ["bench"]):
        sys.exit("a benchmark has tests: this script must learn of it")
    # Programs of one name in several crates run together.
    found = {target["name"] for target in targets if target["kind"] == ["test"]}
    if not SECONDS.keys() <= found:
        sys.exit(f"no test program of the workspace: {sorted(SECONDS.keys() - found)}")
    return found


def parts_of(found, parts):
    entries = [(SECONDS.get(name, REST), name) for name in found]
    entries += [(seconds, name) for name, seconds in (UNITS, DOCS)]
    if len(entries) != len(set(name for _, name in entries)):
        sys.exit("a test program is called like an entry of this script")
    filled = [[0, []] for _ in range(parts)]
    # The same on each machine: by time, then by name.
    for seconds, name in sorted(entries, key=lambda e: (-e[0], e[1])):
        least = min(filled, key=lambda part: part[0])
        least[0] += seconds
        least[1].append(name)
    return filled


def commands(entries, flags):
    tests = [f"--test={name}" for name in entries if name not in (UNITS[0], DOCS[0])]
    if UNITS[0] in entries:
        tests = ["--lib", "--bins", "--examples", *tests]
    # Without a target named, cargo would run them all.
    runs = [tests] if tests else []
    if DOCS[0] in entries:
        runs.append(["--doc"])
    return [["cargo", "test", "--workspace", "--no-fail-fast", *flags, *run] for run in runs]


def check():
    workflow = WORKFLOW.read_text(encoding="utf-8")
    row = r"- { name: ([^,]+), os: [\w-]+, part: (\d+)/(\d+)(?:, flags: '([^']*)')? }\n"
    rows = re.findall(row, workflow)
    if len(rows) != workflow.count(" part: "):
        sys.exit(f"{WORKFLOW.name}: this script cannot read every job of the tests")
    jobs = {(system, flags): [] for system in SYSTEMS for flags in FLAGS}
    for system, part, parts, flags in rows:
        if (system, flags) not in jobs:
            sys.exit(f"{WORKFLOW.name}: unknown: {system}{flags}")
        jobs[system, flags].append((int(part), int(parts)))
    for (system, flags), found in jobs.items():
        parts = found[0][1] if found else 1
        if sorted(found) != [(part, parts) for part in range(1, parts + 1)]:
            sys.exit(f"{WORKFLOW.name}: not every part once: {system}{flags}, {found}")


def main():
    what, *rest = sys.argv[1:] or [""]
    if what == "check" and not rest:
        return check()
    if what == "list" and len(rest) == 1 and rest[0].isdigit() and int(rest[0]) > 0:
        for seconds, entries in parts_of(names(), int(rest[0])):
            print(f"{seconds:4} s", *entries)
        return
    asked = re.fullmatch(r"([1-9]\d*)/([1-9]\d*)", what)
    if not asked or rest not in ([], ["--no-default-features"]):
        sys.exit(__doc__)
    part, parts = int(asked[1]), int(asked[2])
    if part > parts:
        sys.exit(f"there is no part {part} of {parts}")
    failed = False
    for command in commands(parts_of(names(), parts)[part - 1][1], rest):
        print("+", *command, flush=True)
        failed |= subprocess.run(command).returncode != 0
    sys.exit(failed)


if __name__ == "__main__":
    main()
