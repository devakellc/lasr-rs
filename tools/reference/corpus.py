#!/usr/bin/env python3
"""Regenerate the JSON of the corpus pipelines with lasR (plan 2.4).

Runs inside the reference image, from the root of the repository mounted at
/work, with the data directory mounted at /data (see run.sh):

    python3 tools/reference/corpus.py           # write tests/corpus/*.json
    python3 tools/reference/corpus.py --check   # fail if a file would change

For every tests/corpus/<id>.R, corpus.R writes the JSON lasR's exec() writes.
This script then replaces the absolute paths of inputs and outputs by
placeholders (PLACEHOLDERS below; the runner substitutes them back) and
writes tests/corpus/<id>.json and tests/corpus/index.json.

Apart from the placeholders the JSON is lasR's own output, byte for byte.
lasR gives each stage a random `uid`, so two generations never give the same
bytes: when the new JSON equals the committed one once uids are replaced by
their position, the committed file is kept.

tests/corpus/handwritten/<id>.json are pipelines written by hand, not by
lasR, to pin the defaults of keys that lasR's builders always write. Their
top-level keys starting with "_" hold what the header of an R case holds;
lasR ignores them. index.json lists them with "handwritten": true.
"""

import argparse
import json
import os
import re
import subprocess
import sys
import tempfile
from pathlib import Path

REPO = Path(__file__).resolve().parents[2]
CORPUS = REPO / "tests" / "corpus"
HANDWRITTEN = CORPUS / "handwritten"

# Roots used while the JSON is generated, and their placeholders. TESTDATA is
# tests/data of the repository; DATA is the data directory (LASR_RS_DATA);
# OUT is the output directory of one case, made by the runner, and COPY its
# directory of copies: COPY/<path> is a copy of tests/data/<path> that the case
# may change, with the .lax file beside it.
TESTDATA_ROOT = str(REPO / "tests" / "data")
DATA_ROOT = "/data"
OUT_ROOT = "/lasr-rs-out"
COPY_ROOT = "/lasr-rs-copy"
PLACEHOLDERS = [
    (TESTDATA_ROOT, "@TESTDATA@"),
    (DATA_ROOT, "@DATA@"),
    (OUT_ROOT, "@OUT@"),
    (COPY_ROOT, "@COPY@"),
]

# Room for all cases without a garbage collection. lasR's `+` of pipelines
# reads objects that R may have collected: with one during a case it fails with
# std::bad_alloc or crashes (seen in dtm_max_edge, at the same place each time,
# and with gctorture2() in other cases).
NO_COLLECTION = {"R_NSIZE": "20000000", "R_VSIZE": "1000000000"}


def substitute(text: str) -> str:
    """Replace each root, at the start of a JSON string, by its placeholder."""
    for root, placeholder in PLACEHOLDERS:
        text = re.sub('(?<=")' + re.escape(root) + '(?=[/"])', placeholder, text)
    return text


def absolute_paths(value) -> list:
    """Strings of a JSON value that still look like absolute paths."""
    if isinstance(value, str):
        return [value] if value.startswith("/") or "/tmp" in value else []
    if isinstance(value, list):
        return [p for v in value for p in absolute_paths(v)]
    if isinstance(value, dict):
        return [p for v in value.values() for p in absolute_paths(v)]
    return []


def changes_inputs(pipeline: dict) -> list:
    """The inputs that a stage of the pipeline writes beside or into and that are
    no copies."""
    stages = pipeline["pipeline"]
    if all(stage.get("algoname") != "write_lax" for stage in stages):
        return []
    files = [f for stage in stages for f in stage.get("files", [])]
    return [f for f in files if not f.startswith("@COPY@/")]


def without_uids(pipeline: dict) -> dict:
    """The pipeline with every uid replaced by the position of its stage."""
    names = {}
    for i, stage in enumerate(pipeline["pipeline"]):
        names[stage.get("uid")] = f"stage{i}"
    out = json.loads(json.dumps(pipeline))
    for stage in out["pipeline"]:
        for key in ("uid", "connect", "connect1", "connect2"):
            if key in stage and stage[key] in names:
                stage[key] = names[stage[key]]
    return out


KEYS = ("Golden", "Covers", "Shows", "Expect", "Deviations", "Runs")


def parse_expect(value: str) -> dict:
    """`ok`, `error, "<part of the message>"` or `crash, signal <n>`."""
    m = re.fullmatch(r'(ok|error|crash)(?:, *(?:"(.*)"|signal (\d+)))?', value.strip())
    if not m:
        raise ValueError(f"bad Expect: {value!r}")
    expect = {"outcome": m.group(1)}
    if m.group(2):
        expect["message"] = m.group(2)
    if m.group(3):
        expect["signal"] = int(m.group(3))
    return expect


ID = r"(?:V|[A-Z]{2}-)\d+"


def parse_deviations(value: str) -> list:
    """`none`, or entries separated by `; `, each `<ids>: <text> [<fields>]`.

    <ids> is one identifier or several separated by `, ` (a row of section
    12 of the specification such as V21, an open question such as OQ-15, a
    requirement such as FX-5). <fields> lists, separated by `, `, what the
    entry touches, in the forms of tests/corpus/README.md: JSON pointers
    into result.json (`/0/summary/npoints`), and `<output file>#<part>` for
    the outputs (`a.las#header:global_encoding`, `a.las#records`,
    `a.las#attribute:ReturnNumber`, `a.las#points`, `a.tif#band:max`,
    `a.tif#header:extent`, or the file name alone for the whole file).
    """
    value = value.strip()
    if value in ("", "none"):
        return []
    entries = []
    for part in value.split("; "):
        m = re.fullmatch(rf"({ID}(?:, {ID})*): (.+) \[(.+)\]", part.strip(), re.S)
        if not m:
            raise ValueError(f"bad Deviations entry: {part!r}")
        entries.append(
            {
                "ids": m.group(1).split(", "),
                "touches": m.group(2).strip(),
                "fields": [f.strip() for f in m.group(3).split(", ")],
            }
        )
    return entries


def parse_golden(value: str) -> dict:
    """`no`, `yes`, or `yes, with standard output`."""
    value = value.strip().lower()
    if value not in ("no", "yes", "yes, with standard output"):
        raise ValueError(f"bad Golden: {value!r}")
    return {
        "golden": value.startswith("yes"),
        "golden_stdout": value.endswith("standard output"),
    }


# Every row of section 12 that a Shows line cites must be named by the
# Deviations line, except those that leave no trace in the golden files (V4:
# lasR writes .lax files beside its inputs, which the runner records apart).
SIDE_EFFECTS = {"V4"}


def parse_runs(value: str) -> dict:
    """`<n>, <why>` or `<n>, two values, <why>`: how many runs give the range
    that golden.py keeps of a result that lasR does not repeat, and whether a
    cell must be at one end of its range."""
    m = re.fullmatch(r"(\d+), (two values, )?(.+)", value.strip())
    if not m or int(m.group(1)) < 2:
        raise ValueError(f"bad Runs: {value!r}")
    return {"runs": int(m.group(1)), "two_values": bool(m.group(2)), "runs_why": m.group(3)}


def entry(case_id: str, description: str, flags: dict, handwritten: bool) -> dict:
    if "deviations" not in flags:
        raise ValueError(f"{case_id}: the header has no Deviations line")
    deviations = parse_deviations(flags["deviations"])
    cited = set(re.findall(r"\bV\d+\b", flags.get("shows", "")))
    named = {i for d in deviations for i in d["ids"]}
    golden = parse_golden(flags.get("golden", "no"))["golden"]
    # For a case with golden files, golden.py makes this check once it has
    # derived the deviations of the CRS.
    if not golden and cited - named - SIDE_EFFECTS:
        raise ValueError(
            f"{case_id}: the Shows line cites {sorted(cited - named - SIDE_EFFECTS)},"
            " which the Deviations line does not name"
        )
    return {
        "id": case_id,
        "file": f"tests/corpus/{'handwritten/' if handwritten else ''}{case_id}.json",
        "handwritten": handwritten,
        "description": description,
        "covers": flags.get("covers", ""),
        "shows": flags.get("shows", ""),
        **parse_golden(flags.get("golden", "no")),
        "expect": parse_expect(flags.get("expect", "ok")),
        "deviations": deviations,
        **(parse_runs(flags["runs"]) if "runs" in flags else {}),
    }


def header(path: Path) -> dict:
    """Description and flags from the leading comment block of a case."""
    lines = []
    for line in path.read_text(encoding="utf-8").splitlines():
        if not line.startswith("#"):
            break
        lines.append(line[1:].strip())
    # A paragraph of text, then lines "Key: value"; a value may continue on
    # the next lines until an empty line or another key.
    flags = {}
    text = []
    current = None
    for line in lines:
        m = re.match(r"^(" + "|".join(KEYS) + r"): *(.*)$", line)
        if m:
            current = m.group(1).lower()
            flags[current] = m.group(2)
        elif current and line:
            flags[current] += " " + line
        else:
            current = None
            text.append(line)
    description = " ".join(t for t in text if t).strip()
    return entry(path.stem, description, flags, handwritten=False)


def handwritten_header(path: Path) -> dict:
    doc = json.loads(path.read_text("utf-8"))
    label = doc.get("_comment", "")
    if not label.startswith("Hand-written"):
        raise ValueError(f"{path.name}: _comment must say it is hand-written")
    if changes_inputs(doc):
        raise ValueError(f"{path.name}: write_lax on files that are no copies")
    flags = {k.lower(): doc["_" + k.lower()] for k in KEYS if "_" + k.lower() in doc}
    return entry(path.stem, doc.get("_description", ""), flags, handwritten=True)


def main() -> int:
    parser = argparse.ArgumentParser(description=__doc__.splitlines()[0])
    parser.add_argument("--check", action="store_true", help="change nothing")
    args = parser.parse_args()

    cases = sorted(CORPUS.glob("*.R"))
    changed = []
    with tempfile.TemporaryDirectory() as staging:
        r = subprocess.run(
            [
                "Rscript",
                str(REPO / "tools" / "reference" / "corpus.R"),
                str(CORPUS),
                TESTDATA_ROOT,
                DATA_ROOT,
                OUT_ROOT,
                COPY_ROOT,
                staging,
            ],
            env=dict(os.environ, **NO_COLLECTION),
        )
        if r.returncode != 0:
            return 1

        for case in cases:
            case_id = case.stem
            text = substitute(Path(staging, case_id + ".json").read_text("utf-8"))
            new = json.loads(text)
            leftover = absolute_paths(new)
            if leftover:
                print(f"{case_id}: absolute paths left: {leftover}", file=sys.stderr)
                return 1
            if changes_inputs(new):
                print(f"{case_id}: write_lax on files that are no copies (copy()):"
                      f" {changes_inputs(new)}", file=sys.stderr)
                return 1
            target = CORPUS / (case_id + ".json")
            if target.exists():
                old = json.loads(target.read_text("utf-8"))
                if without_uids(old) == without_uids(new):
                    continue
            changed.append(case_id)
            if not args.check:
                target.write_text(text, encoding="utf-8")

    stale = [p for p in CORPUS.glob("*.json") if p.name != "index.json"]
    stale = [p for p in stale if not (CORPUS / (p.stem + ".R")).exists()]
    index = {
        "comment": "Written by tools/reference/corpus.py from the headers of"
        " the cases. Do not edit.",
        "placeholders": {
            "@TESTDATA@": "tests/data of the repository",
            "@DATA@": "the data directory, LASR_RS_DATA",
            "@OUT@": "the output directory of the case",
            "@COPY@": "copies of files of tests/data, made for the case",
        },
        "cases": [header(c) for c in cases]
        + [handwritten_header(p) for p in sorted(HANDWRITTEN.glob("*.json"))],
    }
    ids = [c["id"] for c in index["cases"]]
    if len(ids) != len(set(ids)):
        print("two cases have the same identifier", file=sys.stderr)
        return 1
    index_text = json.dumps(index, indent=2) + "\n"
    index_path = CORPUS / "index.json"
    index_changed = (
        not index_path.exists() or index_path.read_text("utf-8") != index_text
    )

    if args.check:
        problems = changed + [p.name for p in stale]
        if index_changed:
            problems.append("index.json")
        if problems:
            print("out of date: " + ", ".join(problems), file=sys.stderr)
            return 1
        print(f"{len(ids)} cases up to date ({len(cases)} made by lasR)")
        return 0

    for p in stale:
        p.unlink()
    if index_changed:
        index_path.write_text(index_text, encoding="utf-8")
    print(f"{len(ids)} cases ({len(cases)} made by lasR), {len(changed)} written:"
          f" {', '.join(changed)}")
    return 0


if __name__ == "__main__":
    os.umask(0o022)
    sys.exit(main())
