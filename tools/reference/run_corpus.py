#!/usr/bin/env python3
"""Run the corpus pipelines through lasR and record what they produce.

Runs inside the reference image (see run.sh), with the repository at /work,
the data directory read-only at /data and the directory of runs at /runs:

    python3 tools/reference/run_corpus.py              # every case
    python3 tools/reference/run_corpus.py summarise_bcts reader_flags

lasR writes files beside its inputs (spec V4: .lax files when a buffer or
several queries need an index that is missing). So that it never writes into
tests/data or the data directory, each case reads its inputs through a tree
of symbolic links made for it, /runs/<id>/in, which mirrors tests/data
(in/testdata) and the top directories of the data directory that the case
uses (in/data). For each case <id> of tests/corpus, the placeholders of its
JSON are replaced (@TESTDATA@ by /runs/<id>/in/testdata, @DATA@ by
/runs/<id>/in/data, @OUT@ by /runs/<id>/out), the pipeline is written to
/runs/<id>/pipeline.json and run with lasr-run, the driver of the image. Each
case directory then holds:

    pipeline.json   the pipeline as run
    result.json     the result JSON lasR returned (absent on error)
    error.txt       lasR's error message (on error only)
    log.txt         standard output and standard error of the run
    in/             the links to the inputs, and what lasR wrote beside them
    out/            the files the pipeline wrote

/runs/manifest.json records the lasR commit, the image, the versions of the
tools, the SHA-256 of every input and, per case, the exit status, the time
and the files written. Running some cases only updates their entries.
"""

import argparse
import datetime
import hashlib
import json
import os
import re
import shutil
import subprocess
import sys
import time
from pathlib import Path

REPO = Path(__file__).resolve().parents[2]
CORPUS = REPO / "tests" / "corpus"
ROOTS = {
    "@TESTDATA@": str(REPO / "tests" / "data"),
    "@DATA@": "/data",
}


def sha256(path: Path) -> str:
    h = hashlib.sha256()
    with open(path, "rb") as f:
        for block in iter(lambda: f.read(1 << 20), b""):
            h.update(block)
    return h.hexdigest()


def substitute(text: str, roots: dict) -> str:
    for placeholder, root in roots.items():
        text = text.replace(placeholder, str(root))
    return text


def mirror(source: Path, target: Path) -> None:
    """Make target a tree of directories and links to the files of source."""
    for directory, _, files in os.walk(source):
        rel = Path(directory).relative_to(source)
        (target / rel).mkdir(parents=True, exist_ok=True)
        for name in files:
            os.symlink(Path(directory, name), target / rel / name)


def written_beside_inputs(inputs: Path) -> list:
    """Files lasR created in the tree of links: they are not links."""
    found = []
    for directory, _, files in os.walk(inputs):
        for name in files:
            p = Path(directory, name)
            if not p.is_symlink():
                found.append(str(p.relative_to(inputs)))
    return sorted(found)


def inputs_of(pipeline: dict) -> list:
    """The input files of a pipeline, with the placeholders, expanded."""
    found = []
    for stage in pipeline["pipeline"]:
        if stage.get("algoname") != "build_catalog":
            continue
        for name in stage.get("files", []):
            found.append(name)
    files = []
    for name in found:
        path = Path(substitute(name, ROOTS))
        if path.is_dir():
            # A directory, or the directory of an EPT dataset.
            members = sorted(p for p in path.rglob("*") if p.is_file())
        elif path.name == "ept.json":
            members = sorted(p for p in path.parent.rglob("*") if p.is_file())
        elif path.suffix.lower() == ".vpc":
            members = [path] + vpc_members(path)
        else:
            members = [path]
            lax = path.with_suffix(".lax")
            if lax.exists():
                members.append(lax)
        files.extend(members)
    return files


def vpc_members(vpc: Path) -> list:
    doc = json.loads(vpc.read_text("utf-8"))
    members = []
    for feature in doc.get("features", []):
        for asset in feature.get("assets", {}).values():
            href = asset.get("href", "")
            p = (vpc.parent / href).resolve()
            if p.exists():
                members.append(p)
                if p.with_suffix(".lax").exists():
                    members.append(p.with_suffix(".lax"))
    return members


def with_placeholder(path: Path) -> str:
    text = str(path)
    for placeholder, root in ROOTS.items():
        if text.startswith(root + "/"):
            return placeholder + text[len(root) :]
    return text


def outcome(status) -> str:
    """ok, error (lasR reported an error), crash (a signal) or timeout."""
    if status == "timeout":
        return "timeout"
    if status == 0:
        return "ok"
    if status == 1:
        return "error"
    return "crash"


def run_case(case_id: str, runs: Path, timeout: float) -> dict:
    case_dir = runs / case_id
    if case_dir.exists():
        shutil.rmtree(case_dir)
    out = case_dir / "out"
    out.mkdir(parents=True)

    text = (CORPUS / (case_id + ".json")).read_text("utf-8")
    inputs = case_dir / "in"
    mirror(Path(ROOTS["@TESTDATA@"]), inputs / "testdata")
    for top in sorted(set(re.findall(r'"@DATA@/([^/"]+)', text))):
        mirror(Path(ROOTS["@DATA@"], top), inputs / "data" / top)
    roots = {
        "@TESTDATA@": inputs / "testdata",
        "@DATA@": inputs / "data",
        "@OUT@": out,
    }
    pipeline_file = case_dir / "pipeline.json"
    pipeline_file.write_text(substitute(text, roots), encoding="utf-8")

    start = time.monotonic()
    with open(case_dir / "log.txt", "wb") as log:
        try:
            proc = subprocess.run(
                [
                    "lasr-run",
                    str(pipeline_file),
                    "-o",
                    str(case_dir / "result.json"),
                    "--error",
                    str(case_dir / "error.txt"),
                ],
                stdout=log,
                stderr=subprocess.STDOUT,
                timeout=timeout,
                cwd=case_dir,
            )
            status = proc.returncode
        except subprocess.TimeoutExpired:
            status = "timeout"
    seconds = round(time.monotonic() - start, 3)

    entry = {"status": status, "seconds": seconds}
    if (case_dir / "error.txt").exists():
        entry["error"] = (case_dir / "error.txt").read_text("utf-8").strip()
    beside = written_beside_inputs(inputs)
    if beside:
        entry["written_beside_inputs"] = beside
    entry["outputs"] = [
        {
            "path": str(p.relative_to(out)),
            "size": p.stat().st_size,
            "sha256": sha256(p),
        }
        for p in sorted(out.rglob("*"))
        if p.is_file()
    ]
    return entry


def main() -> int:
    parser = argparse.ArgumentParser(description=__doc__.splitlines()[0])
    parser.add_argument("cases", nargs="*", help="case identifiers (default: all)")
    parser.add_argument("--runs", default="/runs", help="directory of runs")
    parser.add_argument(
        "--timeout", type=float, default=1800, help="seconds allowed per case"
    )
    args = parser.parse_args()

    runs = Path(args.runs)
    all_cases = sorted(p.stem for p in CORPUS.glob("*.json") if p.name != "index.json")
    cases = args.cases or all_cases
    unknown = [c for c in cases if c not in all_cases]
    if unknown:
        print("unknown cases: " + ", ".join(unknown), file=sys.stderr)
        return 2

    manifest_path = runs / "manifest.json"
    if args.cases and manifest_path.exists():
        manifest = json.loads(manifest_path.read_text("utf-8"))
    else:
        manifest = {"cases": {}, "inputs": {}}

    versions = json.loads(Path("/opt/lasr/versions.json").read_text("utf-8"))
    manifest.update(
        {
            "comment": "Written by tools/reference/run_corpus.py.",
            "lasr_commit": versions["lasr_commit"],
            "image": os.environ.get("LASR_RS_REFERENCE_IMAGE", ""),
            "image_id": os.environ.get("LASR_RS_REFERENCE_IMAGE_ID", ""),
            "versions": versions,
            "date": datetime.datetime.now(datetime.timezone.utc).isoformat(
                timespec="seconds"
            ),
        }
    )

    index = json.loads((CORPUS / "index.json").read_text("utf-8"))
    expected = {c["id"]: c["expect"] for c in index["cases"]}

    failures = 0
    for case_id in cases:
        pipeline = json.loads((CORPUS / (case_id + ".json")).read_text("utf-8"))
        for path in inputs_of(pipeline):
            key = with_placeholder(path)
            if key not in manifest["inputs"]:
                manifest["inputs"][key] = {
                    "size": path.stat().st_size,
                    "sha256": sha256(path),
                }
        entry = run_case(case_id, runs, args.timeout)
        entry["inputs"] = sorted(with_placeholder(p) for p in inputs_of(pipeline))
        manifest["cases"][case_id] = entry
        entry["outcome"] = outcome(entry["status"])
        entry["expected"] = expected.get(case_id, "ok")
        mark = entry["outcome"]
        if entry["outcome"] != entry["expected"]:
            mark += f" (expected {entry['expected']})"
            failures += 1
        detail = re.sub(r"\s+", " ", entry.get("error", ""))[:120]
        print(f"{case_id:36s} {mark:24s} {entry['seconds']:7.2f} s  {detail}")

    manifest["cases"] = dict(sorted(manifest["cases"].items()))
    manifest["inputs"] = dict(sorted(manifest["inputs"].items()))
    manifest_path.write_text(json.dumps(manifest, indent=2) + "\n", encoding="utf-8")
    # A case whose outcome is not the one its header expects (Expect: ok,
    # error or crash) fails the run.
    if failures:
        print(f"{failures} cases did not give the expected outcome", file=sys.stderr)
    return 1 if failures else 0


if __name__ == "__main__":
    sys.exit(main())
