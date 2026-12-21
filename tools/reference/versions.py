#!/usr/bin/env python3
"""Print, as JSON, the versions of the tools in the reference image.

Run once when the image is built; the result is /opt/lasr/versions.json,
which the runner copies into the manifest of every run.
"""

import argparse
import hashlib
import json
import os
import platform
import subprocess
from pathlib import Path


def run(*cmd: str) -> str:
    out = subprocess.run(cmd, capture_output=True, text=True, check=True)
    return (out.stdout + out.stderr).strip()


def dpkg(package: str) -> str:
    return run("dpkg-query", "-W", "-f=${Version}", package)


def main() -> None:
    parser = argparse.ArgumentParser()
    parser.add_argument("--ubuntu-snapshot", required=True)
    parser.add_argument("--lastools", required=True)
    parser.add_argument(
        "--sources", required=True, help="directory of the tools/reference files"
    )
    args = parser.parse_args()

    r_versions = run(
        "Rscript",
        "-e",
        "cat(R.version.string, as.character(packageVersion('Rcpp')),"
        " as.character(packageVersion('lasR')), sep = '\\n')",
    ).splitlines()

    import pylasr

    versions = {
        "lasr_commit": os.environ["LASR_COMMIT"],
        "lasr_r_package": r_versions[2],
        "pylasr_module_version": pylasr.__version__,
        "pylasr_openmp": bool(pylasr.has_omp_support()),
        "r": r_versions[0],
        "rcpp": r_versions[1],
        "gdal": run("gdal-config", "--version"),
        "proj": run("pkg-config", "--modversion", "proj"),
        "pdal": run("pdal-config", "--version"),
        "lastools_commit": args.lastools,
        "python": platform.python_version(),
        "pybind11": dpkg("pybind11-dev"),
        "gcc": run("gcc", "-dumpfullversion"),
        "ubuntu": run("sh", "-c", ". /etc/os-release && echo $VERSION"),
        "ubuntu_snapshot": args.ubuntu_snapshot,
        "platform": f"{platform.system().lower()}/{platform.machine()}",
        # SHA-256 of the files of tools/reference the image was built from.
        "reference_sources": {
            p.name: hashlib.sha256(p.read_bytes()).hexdigest()
            for p in sorted(Path(args.sources).iterdir())
        },
    }
    print(json.dumps(versions, indent=2))


if __name__ == "__main__":
    main()
