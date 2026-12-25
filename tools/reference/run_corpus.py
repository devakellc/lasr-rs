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
uses (in/data). A case of write_lax, which with `embedded` writes through such a
link, names copies (@COPY@), made in /runs/<id>/copy. For each case <id> of tests/corpus/index.json (the cases made by lasR and
the hand-written ones), the placeholders of its JSON are replaced (@TESTDATA@ by /runs/<id>/in/testdata, @DATA@ by
/runs/<id>/in/data, @OUT@ by /runs/<id>/out, @COPY@ by /runs/<id>/copy), the pipeline is written to
/runs/<id>/pipeline.json and run with lasr-run, the driver of the image. Each
case directory then holds:

    pipeline.json   the pipeline as run
    result.json     the result JSON lasR returned (absent on error)
    error.txt       lasR's error message (on error only)
    stdout.txt      what lasR printed on standard output (info, for example)
    stderr.txt      what it printed on standard error (warnings, progress)
    in/             the links to the inputs, and what lasR wrote beside them
    copy/           copies of inputs, as the case left them (@COPY@)
    out/            the files the pipeline wrote
    again/<n>/      those of its further runs (--ranges)

/runs/manifest.json records the lasR commit, the image, the versions of the
tools, the number of CPUs the run could use, the SHA-256 of every input and,
per case, the exit status, the outcome and the expected one, the time and
the files written. Running some cases only updates their entries.

The script refuses to run when the image is stale: when the files of
tools/reference the image was built from (Dockerfile, lasr_run.py,
versions.py, whose SHA-256 the image records) differ from the repository.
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
    # For what a case reads: its copies are of these.
    "@COPY@": str(REPO / "tests" / "data"),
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


def copies(text: str, target: Path) -> dict:
    """Copy the files of tests/data that a pipeline names under @COPY@, with the
    .lax file beside each, for a case that changes its inputs. Gives their digests."""
    root = Path(ROOTS["@TESTDATA@"])
    made = {}
    for name in sorted(set(re.findall(r'"@COPY@/([^"]+)"', text))):
        for path in (root / name, (root / name).with_suffix(".lax")):
            if path.exists():
                to = target / path.relative_to(root)
                to.parent.mkdir(parents=True, exist_ok=True)
                shutil.copyfile(path, to)
                made[str(to.relative_to(target))] = sha256(to)
    return made


def changed_copies(target: Path, made: dict) -> list:
    """The files among the copies that are new or not as they were."""
    found = {str(p.relative_to(target)): sha256(p) for p in target.rglob("*") if p.is_file()}
    return sorted(name for name in found if found[name] != made.get(name))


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


def stale_sources() -> list:
    """Files of tools/reference that differ from those the image was built from."""
    versions = json.loads(Path("/opt/lasr/versions.json").read_text("utf-8"))
    built = versions.get("reference_sources", {})
    stale = []
    for name in ("Dockerfile", "lasr_run.py", "versions.py"):
        path = REPO / "tools" / "reference" / name
        if built.get(name) != sha256(path):
            stale.append(name)
    return stale


def cpus() -> dict:
    return {"cpu_count": os.cpu_count(), "cpus_usable": len(os.sched_getaffinity(0))}


def matches(entry: dict, expect: dict) -> bool:
    """Whether the outcome of a case is the one its header expects."""
    if entry["outcome"] != expect["outcome"]:
        return False
    if "message" in expect and expect["message"] not in entry.get("error", ""):
        return False
    if "signal" in expect and entry["status"] != -expect["signal"]:
        return False
    return True


def repeat(case_id: str, runs: Path, times: int, timeout: float) -> None:
    """Run a case that has run once `times` times more. The outputs of each
    time go to again/<n>, for the ranges of golden.py (Runs, corpus README)."""
    case_dir = runs / case_id
    out = case_dir / "out"
    first = case_dir / "first"
    out.rename(first)
    try:
        for n in range(1, times + 1):
            out.mkdir()
            subprocess.run(
                ["lasr-run", str(case_dir / "pipeline.json"),
                 "-o", str(case_dir / "again.json"),
                 "--error", str(case_dir / "again.txt")],
                check=True, timeout=timeout, cwd=case_dir,
                stdout=subprocess.DEVNULL, stderr=subprocess.DEVNULL,
            )
            target = case_dir / "again" / str(n)
            target.parent.mkdir(exist_ok=True)
            out.rename(target)
    finally:
        if out.exists():
            shutil.rmtree(out)
        first.rename(out)


def outcome(status) -> str:
    """ok, error (lasR reported an error), crash (a signal) or timeout."""
    if status == "timeout":
        return "timeout"
    if status == 0:
        return "ok"
    if status == 1:
        return "error"
    return "crash"


def run_case(case_id: str, source: Path, runs: Path, timeout: float) -> dict:
    case_dir = runs / case_id
    if case_dir.exists():
        shutil.rmtree(case_dir)
    out = case_dir / "out"
    out.mkdir(parents=True)

    text = source.read_text("utf-8")
    inputs = case_dir / "in"
    mirror(Path(ROOTS["@TESTDATA@"]), inputs / "testdata")
    for top in sorted(set(re.findall(r'"@DATA@/([^/"]+)', text))):
        mirror(Path(ROOTS["@DATA@"], top), inputs / "data" / top)
    copied = case_dir / "copy"
    made = copies(text, copied)
    roots = {
        "@COPY@": copied,
        "@TESTDATA@": inputs / "testdata",
        "@DATA@": inputs / "data",
        "@OUT@": out,
    }
    pipeline_file = case_dir / "pipeline.json"
    pipeline_file.write_text(substitute(text, roots), encoding="utf-8")

    start = time.monotonic()
    with open(case_dir / "stdout.txt", "wb") as so, open(
        case_dir / "stderr.txt", "wb"
    ) as se:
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
                stdout=so,
                stderr=se,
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
    changed = changed_copies(copied, made)
    if changed:
        entry["changed_copies"] = changed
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
    parser.add_argument(
        "--ranges",
        action="store_true",
        help="run each case with a Runs line that many times, so that golden.py"
        " writes the range of each cell anew",
    )
    args = parser.parse_args()

    stale = stale_sources()
    if stale:
        print(
            "the image is stale: rebuild it (tools/reference/build.sh), these"
            " files changed since it was built: " + ", ".join(stale),
            file=sys.stderr,
        )
        return 2

    runs = Path(args.runs)
    index = json.loads((CORPUS / "index.json").read_text("utf-8"))
    by_id = {c["id"]: c for c in index["cases"]}
    all_cases = sorted(by_id)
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
            "cpus": cpus(),
            "date": datetime.datetime.now(datetime.timezone.utc).isoformat(
                timespec="seconds"
            ),
        }
    )

    failures = 0
    for case_id in cases:
        source = REPO / by_id[case_id]["file"]
        pipeline = json.loads(source.read_text("utf-8"))
        for path in inputs_of(pipeline):
            key = with_placeholder(path)
            if key not in manifest["inputs"]:
                manifest["inputs"][key] = {
                    "size": path.stat().st_size,
                    "sha256": sha256(path),
                }
        entry = run_case(case_id, source, runs, args.timeout)
        entry["inputs"] = sorted(with_placeholder(p) for p in inputs_of(pipeline))
        manifest["cases"][case_id] = entry
        entry["outcome"] = outcome(entry["status"])
        entry["expected"] = by_id[case_id]["expect"]
        entry["as_expected"] = matches(entry, entry["expected"])
        if args.ranges and entry["as_expected"] and by_id[case_id].get("runs"):
            repeat(case_id, runs, by_id[case_id]["runs"] - 1, args.timeout)
        mark = entry["outcome"]
        if not entry["as_expected"]:
            mark += f" (expected {entry['expected']['outcome']})"
            failures += 1
        detail = re.sub(r"\s+", " ", entry.get("error", ""))[:120]
        print(f"{case_id:36s} {mark:24s} {entry['seconds']:7.2f} s  {detail}")

    manifest["cases"] = dict(sorted(manifest["cases"].items()))
    manifest["inputs"] = dict(sorted(manifest["inputs"].items()))
    manifest_path.write_text(json.dumps(manifest, indent=2) + "\n", encoding="utf-8")
    # A case whose outcome is not the one its header expects (Expect: ok,
    # error with a part of its message, or crash with its signal) fails the
    # run.
    if failures:
        print(f"{failures} cases did not give the expected outcome", file=sys.stderr)
    return 1 if failures else 0


if __name__ == "__main__":
    sys.exit(main())
