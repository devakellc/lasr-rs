#!/usr/bin/env python3
"""Put the large test and benchmark files of lasr-rs in the data directory.

The files are listed in tools/data/manifest.json with their URL, size and
SHA-256. The data directory is $LASR_RS_DATA when it is set, else the
directory `data` at the root of the repository (ignored by git). Each file
goes to <data directory>/<path of the manifest entry>. A set of the manifest
is many files of one origin, each at its own path below that of the set: they
are fetched a few at a time, and the first that fails ends the set, so that a
server that refuses is not asked for the others.

A file already present with the right size and SHA-256 is skipped. Any other
file is fetched to a temporary name next to its destination, checked, then
renamed, so that an interrupted run never leaves a wrong file under the final
name.

Usage:
  fetch.py                         download every file
  fetch.py --group lasr            only lasR's large fixtures
  fetch.py --group replay          only the recording of the remote query
  fetch.py --group benchmark --from-dir /mnt/disk/tiles
                                   copy the benchmark tiles from a local
                                   directory instead of downloading them
  fetch.py --list                  print the manifest and what is present

With --from-dir, a file is looked for as DIR/<path> and then as
DIR/<file name>. Standard library only.
"""

import argparse
import hashlib
import json
import os
import sys
import time
import urllib.error
import urllib.request
from concurrent.futures import ThreadPoolExecutor, as_completed
from pathlib import Path

REPO = Path(__file__).resolve().parents[2]
MANIFEST = Path(__file__).resolve().with_name("manifest.json")
CHUNK = 1 << 20
USER_AGENT = "lasr-rs-fetch/1"
AT_ONCE = 4  # files of a set fetched at a time
RETRIES = 4  # attempts per download; waits of 5, 20 and 60 seconds between


def data_dir():
    env = os.environ.get("LASR_RS_DATA")
    return Path(env).expanduser() if env else REPO / "data"


def file_sha256(path):
    digest = hashlib.sha256()
    with open(path, "rb") as f:
        while block := f.read(CHUNK):
            digest.update(block)
    return digest.hexdigest()


def is_present(path, entry):
    return (path.is_file() and path.stat().st_size == entry["size"]
            and file_sha256(path) == entry["sha256"])


def copy_stream(source, dest):
    """Copy a binary stream into `dest`, returning (size, SHA-256)."""
    digest = hashlib.sha256()
    size = 0
    with open(dest, "wb") as out:
        while block := source.read(CHUNK):
            digest.update(block)
            out.write(block)
            size += len(block)
    return size, digest.hexdigest()


def download(entry, part):
    """Download the URL of `entry` into `part`, retrying on the errors a busy
    server gives (HTTP 429 and 5xx, timeouts)."""
    waits = [5, 20, 60]
    for attempt in range(RETRIES):
        request = urllib.request.Request(entry["url"],
                                         headers={"User-Agent": USER_AGENT})
        try:
            with urllib.request.urlopen(request, timeout=60) as response:
                return copy_stream(response, part)
        except urllib.error.HTTPError as e:
            retry = e.code == 429 or e.code >= 500
            error = f"HTTP {e.code}"
        except (urllib.error.URLError, TimeoutError, ConnectionError) as e:
            retry = True
            error = str(getattr(e, "reason", e))
        if not retry or attempt == RETRIES - 1:
            raise RuntimeError(f"{error} from {entry['url']}")
        wait = waits[min(attempt, len(waits) - 1)]
        print(f"  {error}, retrying in {wait} s", flush=True)
        time.sleep(wait)
    raise AssertionError("unreachable")


def copy_local(entry, part, from_dir):
    for candidate in (from_dir / entry["path"],
                      from_dir / Path(entry["path"]).name):
        if candidate.is_file():
            with open(candidate, "rb") as source:
                return copy_stream(source, part)
    raise RuntimeError(f"not found in {from_dir}")


def check_path(path):
    """Refuse a path of the manifest that could leave the data directory, on any
    system: one that is absolute, or has a drive, a backslash or a `..`."""
    parts = path.split("/")
    if any(part in ("", ".", "..") for part in parts) or "\\" in path or ":" in path:
        sys.exit(f"the manifest has a path that is refused: {path!r}")


def fetch(entry, root, from_dir):
    """Make <root>/<path> hold the file of `entry`. Returns a status word."""
    dest = root / entry["path"]
    if is_present(dest, entry):
        return "present"
    dest.parent.mkdir(parents=True, exist_ok=True)
    part = dest.with_name(dest.name + ".part")
    try:
        if from_dir is not None:
            size, sha = copy_local(entry, part, from_dir)
        else:
            size, sha = download(entry, part)
        if size != entry["size"]:
            raise RuntimeError(f"{size} bytes, expected {entry['size']}")
        if sha != entry["sha256"]:
            raise RuntimeError(f"SHA-256 {sha}, expected {entry['sha256']}")
        os.replace(part, dest)
    finally:
        if part.exists():
            part.unlink()
    return "copied" if from_dir is not None else "downloaded"


def fetch_set(entry, root, from_dir):
    """Fetch the files of a set, AT_ONCE at a time, until one fails."""
    counts = {}
    with ThreadPoolExecutor(AT_ONCE) as pool:
        waiting = [pool.submit(fetch, e, root, from_dir) for e in files_of(entry)]
        try:
            for done in as_completed(waiting):
                status = done.result()
                counts[status] = counts.get(status, 0) + 1
                if sum(counts.values()) % 200 == 0:
                    print(f"  {entry['path']}: {sum(counts.values())} of "
                          f"{len(waiting)} files", flush=True)
        except BaseException:
            pool.shutdown(wait=False, cancel_futures=True)
            raise
    return ", ".join(f"{n} files {status}" for status, n in sorted(counts.items()))


def files_of(entry):
    """The files of a set, each as an entry of its own."""
    return [{"path": f"{entry['path']}/{path}", "url": f"{entry['url']}/{path}",
             "size": size, "sha256": sha} for path, size, sha in entry["files"]]


def main():
    parser = argparse.ArgumentParser(
        description="Put the files of tools/data/manifest.json in the data "
                    "directory ($LASR_RS_DATA, else <repository>/data).")
    parser.add_argument("--from-dir", type=Path, metavar="DIR",
                        help="copy from this directory instead of downloading")
    parser.add_argument("--group", action="append",
                        help="only the files of this group (repeatable)")
    parser.add_argument("--list", action="store_true",
                        help="list the files and whether they are present")
    args = parser.parse_args()

    manifest = json.loads(MANIFEST.read_text(encoding="utf-8"))
    entries = manifest["files"] + manifest["sets"]
    # All of them, before anything is read or written.
    for e in entries:
        for file in files_of(e) if "files" in e else [e]:
            check_path(file["path"])
    groups = sorted({e["group"] for e in entries})
    if args.group:
        unknown = set(args.group) - set(groups)
        if unknown:
            parser.error(f"unknown group {sorted(unknown)}; groups: {groups}")
        entries = [e for e in entries if e["group"] in args.group]
    root = data_dir()
    print(f"data directory: {root}")

    if args.list:
        for e in entries:
            if "files" in e:
                files = files_of(e)
                present = sum(is_present(root / f["path"], f) for f in files)
                print(f"  {'present' if present == len(files) else 'missing':8} "
                      f"{sum(f['size'] for f in files):>11} {e['path']}: "
                      f"{present} of {len(files)} files")
                continue
            state = "present" if is_present(root / e["path"], e) else "missing"
            print(f"  {state:8} {e['size']:>11} {e['path']}")
        return

    if args.from_dir is not None and not args.from_dir.is_dir():
        parser.error(f"{args.from_dir} is not a directory")
    failures = 0
    for e in entries:
        try:
            get = fetch_set if "files" in e else fetch
            status = get(e, root, args.from_dir)
        except (RuntimeError, OSError) as error:
            status = f"FAILED: {error}"
            failures += 1
        print(f"  {e['path']}: {status}", flush=True)
    if failures:
        sys.exit(f"{failures} of {len(entries)} entries failed")


if __name__ == "__main__":
    main()
