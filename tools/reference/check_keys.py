#!/usr/bin/env python3
"""Check decision D8: compare the JSON keys of the corpus with the spec.

    python3 tools/reference/check_keys.py [--strict]

Reads docs/spec.md (appendix B; EN-4 to EN-7 of section 6.2; the phases of
the stage catalogue, section 8) and the pipelines of tests/corpus, and
prints:

1. every key that appears in the corpus but that the specification does not
   list, per algoname, for build_catalog, for processing, and at the top
   level;
2. every key that the specification lists for a phase 2 stage and that no
   corpus pipeline has (a token of appendix B also counts as present when it
   is the value of a key, as `outside_bbox` is the value of `condition`);
3. the same comparison for the result JSON of the golden files
   (tests/golden/*/result.json) against EN-9 and ST-3.

Needs Python 3 only. Exit status 0, or 1 with --strict when the corpus has a
key that the specification does not list.
"""

import argparse
import json
import re
import sys
from collections import defaultdict
from pathlib import Path

REPO = Path(__file__).resolve().parents[2]
SPEC = REPO / "docs" / "spec.md"
CORPUS = REPO / "tests" / "corpus"
GOLDEN = REPO / "tests" / "golden"

TICKS = re.compile(r"`([^`]+)`")


def section(text: str, start: str, end: str) -> str:
    i = text.index(start)
    j = text.index(end, i + len(start))
    return text[i:j]


def table_rows(text: str) -> list:
    rows = []
    for line in text.splitlines():
        if line.startswith("|") and not line.startswith("|---"):
            rows.append([c.strip() for c in line.strip().strip("|").split("|")])
    return rows[1:]  # without the header row


def item(text: str, ident: str) -> str:
    """The text of a requirement such as EN-7, up to the next one."""
    i = text.index(f"**{ident}.**")
    j = text.find("\n- **", i + 1)
    k = text.find("\n|", i + 1)
    ends = [x for x in (j, k) if x != -1]
    return text[i : min(ends)] if ends else text[i:]


def spec_keys(spec: str):
    """Keys per algoname, processing keys, top-level keys, phase 2 stages."""
    appendix = section(spec, "## Appendix B.", "## Appendix C.")
    per_stage = {}
    for name_cell, keys_cell in table_rows(appendix):
        names = TICKS.findall(name_cell)
        keys = set(TICKS.findall(keys_cell))
        for name in names:
            per_stage[name] = keys

    json_format = section(spec, "### 6.2 JSON format", "### 6.3")
    common = set(TICKS.findall(item(json_format, "EN-4").split("Appendix B")[0]))
    common -= {"processing", "pipeline", '""', "[]"}
    top = {"processing", "pipeline"}
    en6 = section(json_format, "**EN-6.**", "**EN-7.**")
    processing = set()
    for row in table_rows(en6):
        processing |= set(TICKS.findall(row[0]))
    en7 = item(json_format, "EN-7")
    catalog_extra = set(TICKS.findall(en7)) - {"build_catalog", "files"}
    catalog_extra.discard("type")
    per_stage.setdefault("build_catalog", set())
    per_stage["build_catalog"] |= set(TICKS.findall(en7)) - {"build_catalog"}

    catalogue = section(spec, "## 8. Stage catalogue", "### 8.1")
    phase2 = {}
    for row in table_rows(catalogue):
        if len(row) < 3 or row[2] != "2":
            continue
        excluded = set()
        cell = row[0]
        if "without" in cell:
            cell, after = cell.split("without", 1)
            excluded = set(TICKS.findall(after))
        for name in TICKS.findall(cell):
            phase2[name] = excluded
    return per_stage, common, processing, top, phase2


def corpus_keys():
    stage_keys = defaultdict(set)
    stage_values = defaultdict(set)
    processing = set()
    top = set()
    where = defaultdict(set)
    for path in sorted(CORPUS.glob("*.json")):
        if path.name == "index.json":
            continue
        doc = json.loads(path.read_text("utf-8"))
        top |= set(doc)
        processing |= set(doc.get("processing", {}))
        for stage in doc.get("pipeline", []):
            name = stage["algoname"]
            for key, value in stage.items():
                stage_keys[name].add(key)
                where[(name, key)].add(path.stem)
                if isinstance(value, str):
                    stage_values[name].add(value)
                elif isinstance(value, list):
                    stage_values[name] |= {v for v in value if isinstance(v, str)}
    return stage_keys, stage_values, processing, top, where


def report_pipeline(strict: bool) -> int:
    spec = SPEC.read_text("utf-8")
    per_stage, common, processing, top, phase2 = spec_keys(spec)
    c_keys, c_values, c_processing, c_top, where = corpus_keys()

    extra = []
    print("1. Keys of the corpus that the specification does not list")
    for key in sorted(c_top - top):
        extra.append(f"top level: `{key}`")
    for key in sorted(c_processing - processing):
        extra.append(f"processing: `{key}`")
    for name in sorted(c_keys):
        if name not in per_stage:
            extra.append(f"`{name}`: not in appendix B at all")
            continue
        known = per_stage[name] | common
        for key in sorted(c_keys[name] - known):
            cases = sorted(where[(name, key)])
            more = f" and {len(cases) - 3} more" if len(cases) > 3 else ""
            extra.append(
                f"`{name}`: `{key}` (in {', '.join(cases[:3])}{more})"
            )
    print("\n".join("   " + e for e in extra) if extra else "   none")

    print("\n2. Keys the specification lists for a phase 2 stage that no corpus")
    print("   pipeline has")
    missing = []
    for name in sorted(phase2):
        listed = (per_stage.get(name, set()) | common) - phase2[name]
        present = c_keys.get(name, set()) | c_values.get(name, set())
        if name not in c_keys:
            missing.append(f"`{name}`: no corpus pipeline has this algoname")
            continue
        for key in sorted(listed - present):
            if " " in key:
                # A value with a variable part, such as the filter `-depth N`.
                pattern = re.escape(key).replace("N", "[0-9]+")
                if any(re.fullmatch(pattern, v) for v in present):
                    continue
            missing.append(f"`{name}`: `{key}`")
    for key in sorted(processing - c_processing):
        missing.append(f"processing: `{key}`")
    print("\n".join("   " + m for m in missing) if missing else "   none")

    others = sorted(set(c_keys) - set(phase2))
    print("\n   Algonames of the corpus that are not phase 2 stages: ", end="")
    print(", ".join(f"`{o}`" for o in others) if others else "none")
    return 1 if (strict and extra) else 0


def report_results() -> None:
    spec = SPEC.read_text("utf-8")
    json_format = section(spec, "### 6.2 JSON format", "### 6.3")
    en9 = json_format[json_format.index("**EN-9.**") :]
    spec_result_keys = set()
    for row in table_rows(en9):
        spec_result_keys |= set(TICKS.findall(row[1]))
    st3 = item(spec, "ST-3")
    # Identifiers only: ST-3 also has notations such as `[key, count]`.
    spec_summary = {t for t in TICKS.findall(st3) if re.fullmatch(r"[a-z_]+", t)}
    spec_summary -= {"summarise"}

    result_keys = set()
    summary_keys = set()
    crs_keys = set()
    for path in sorted(GOLDEN.glob("*/result.json")):
        for element in json.loads(path.read_text("utf-8")):
            result_keys |= set(element)
            if "summary" in element:
                summary_keys |= set(element["summary"])
                crs_keys |= set(element["summary"].get("crs", {}))

    print("\n3. Result JSON of the golden files against EN-9 and ST-3")
    print("   result keys, golden only:", sorted(result_keys - spec_result_keys))
    print("   result keys, EN-9 only:", sorted(spec_result_keys - result_keys))
    summary_spec = spec_summary - {"wkt", "epsg", "bin", "count", "key"}
    print("   summary keys, golden only:", sorted(summary_keys - summary_spec))
    print("   summary keys, ST-3 only:", sorted(summary_spec - summary_keys))
    print("   crs keys:", sorted(crs_keys))


def main() -> int:
    parser = argparse.ArgumentParser(description=__doc__.splitlines()[0])
    parser.add_argument(
        "--strict", action="store_true", help="exit 1 when the corpus has unlisted keys"
    )
    args = parser.parse_args()
    status = report_pipeline(args.strict)
    if GOLDEN.exists():
        report_results()
    return status


if __name__ == "__main__":
    sys.exit(main())
