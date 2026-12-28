#!/usr/bin/env python3
"""Tries a release binary and packs it, for the workflow of the releases.

    tools/release/pack.py <directory>    of the workspace on this machine, after
                                         `cargo build --release --locked -p lasrust-cli`
    tools/release/pack.py --version      the version of the workspace

The binary is started as a user would: `lasrust version`, `lasrust info` and a small `lasrust
run` on a fixture. What it needs of the system is looked up in the file: on Linux no
glibc later than GLIBC, on Windows no runtime of Visual C++, which not every machine
has. The archive, `lasrust-<version>-<system>.tar.gz` or `.zip`, holds one directory of
that name with the program, its license, the changelog, the notices of what it holds,
which it prints itself, and those of the standard library of Rust, which come with the
toolchain. The changelog names the documents by their addresses at the tag of the version. The
same files give the same bytes.
"""

import gzip
import io
import json
import platform
import re
import subprocess
import sys
import tarfile
import tempfile
import zipfile
from pathlib import Path

ROOT = Path(__file__).resolve().parents[2]
# The latest version of glibc that a program may ask for, that of the README.
GLIBC = (2, 35)
SYSTEMS = {
    ("Linux", "x86_64"): "linux-x86_64",
    ("Linux", "aarch64"): "linux-aarch64",
    ("Darwin", "arm64"): "macos-aarch64",
    ("Windows", "AMD64"): "windows-x86_64",
}


def output(*command, **options):
    done = subprocess.run(command, check=True, stdout=subprocess.PIPE, **options)
    return done.stdout.decode("utf-8")


def version():
    metadata = output(
        *("cargo", "metadata", "--no-deps", "--locked", "--format-version", "1"),
        cwd=ROOT,
    )
    metadata = json.loads(metadata)
    found = [p["version"] for p in metadata["packages"] if p["name"] == "lasrust-cli"]
    return found[0], Path(metadata["target_directory"])


def expect(what, holds):
    if not holds:
        sys.exit(f"not a program to release: {what}")


def try_out(program, number):
    """Starts it with each command, and gives the notices that it prints."""
    said = output(program, "version")
    print(said, end="")
    expect("its version", said.startswith(f"lasrust {number} (remote: on)\n"))
    fixtures = ROOT / "tests/data/synthetic/pdrf6"
    info = json.loads(output(program, "info", fixtures / "dataset.copc.laz", "--json"))
    expect("lasrust info", info["catalog"]["point_count"] == 3002)
    with tempfile.TemporaryDirectory() as directory:
        pipeline = Path(directory, "pipeline.json")
        stages = [
            {"algoname": "build_catalog", "files": [str(fixtures / "dataset.laz")]},
            {"algoname": "reader"},
            {"algoname": "summarise"},
        ]
        pipeline.write_text(json.dumps({"pipeline": stages}), encoding="utf-8")
        result = json.loads(output(program, "run", pipeline, "--no-progress"))
    expect("lasrust run", result[0]["summary"]["npoints"] == 3002)
    notices = output(program, "version", "--licenses")
    # D13: the text of the bundled root certificates goes with every binary.
    text = "Community Data License Agreement - Permissive - Version 2.0"
    expect("its notices", text in notices)
    return notices.replace("\r\n", "\n")


def changelog(number):
    """The changelog, whose links to files of the repository lead to the tag."""
    text = (ROOT / "CHANGELOG.md").read_text(encoding="utf-8")
    at = f"https://github.com/devakellc/lasrust/blob/v{number}/"
    text = re.sub(r"\]\((?!https?:)([^)#]+)", lambda link: f"]({at}{link[1]}", text)
    return text.encode("utf-8")


def look_into(program):
    """What it asks of the system, told and held against what the README says."""
    data = program.read_bytes()
    if sys.platform == "linux":
        asked = {
            tuple(map(int, found.split(b".")))
            for found in re.findall(rb"\0GLIBC_([0-9.]+)(?=\0)", data)
        }
        latest = max(asked)
        print("needs glibc " + ".".join(map(str, latest)))
        expect(f"it needs glibc {latest}, later than {GLIBC}", latest <= GLIBC)
    elif sys.platform == "win32":
        runtime = re.search(rb"(?i)(vcruntime|msvcp)\d+\w*\.dll", data)
        expect(f"it needs {runtime and runtime[0]}", runtime is None)


def tar(path, files, time):
    with path.open("wb") as raw, gzip.GzipFile("", "wb", 9, raw, mtime=0) as packed:
        with tarfile.open(fileobj=packed, mode="w", format=tarfile.PAX_FORMAT) as archive:
            for name, data, runs in files:
                entry = tarfile.TarInfo(name)
                entry.size, entry.mtime = len(data), time
                entry.mode = 0o755 if runs else 0o644
                archive.addfile(entry, io.BytesIO(data))


def zip_file(path, files):
    with zipfile.ZipFile(path, "w", zipfile.ZIP_DEFLATED) as archive:
        for name, data, _ in files:
            archive.writestr(zipfile.ZipInfo(name), data, zipfile.ZIP_DEFLATED)


def main():
    if len(sys.argv) != 2:
        sys.exit(__doc__)
    number, target = version()
    if sys.argv[1] == "--version":
        print(number)
        return
    system = SYSTEMS[platform.system(), platform.machine()]
    suffix = ".exe" if sys.platform == "win32" else ""
    program = target / "release" / f"lasrust{suffix}"
    notices = try_out(program, number)
    look_into(program)
    toolchain = Path(output("rustc", "--print", "sysroot", cwd=ROOT).strip())
    name = f"lasrust-{number}-{system}"
    files = [
        (f"lasrust{suffix}", program.read_bytes(), True),
        ("LICENSE", (ROOT / "LICENSE").read_bytes(), False),
        ("CHANGELOG.md", changelog(number), False),
        ("THIRD-PARTY-NOTICES.txt", notices.encode("utf-8"), False),
        (
            "RUST-LIBRARY-NOTICES.html",
            (toolchain / "share/doc/rust/COPYRIGHT-library.html").read_bytes(),
            False,
        ),
    ]
    files = [(f"{name}/{file}", data, runs) for file, data, runs in files]
    directory = Path(sys.argv[1])
    directory.mkdir(parents=True, exist_ok=True)
    if sys.platform == "win32":
        path = directory / f"{name}.zip"
        zip_file(path, files)
    else:
        path = directory / f"{name}.tar.gz"
        tar(path, files, int(output("git", "log", "-1", "--format=%ct", cwd=ROOT)))
    print(f"{path.name}: {path.stat().st_size} bytes")


if __name__ == "__main__":
    main()
