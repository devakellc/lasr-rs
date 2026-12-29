"""Builds the shared library of the engine and puts it into the wheel, with the notices
of what it holds. The wheel is for every Python and one platform (`py3-none-...`), since
Python reaches the library by `ctypes`.

$LASRUST_LIBRARY is the absolute path of a library that is built already, to pack in place of a new one."""

import os
import re
import shutil
import subprocess
import sys
import sysconfig
from pathlib import Path

from hatchling.builders.hooks.plugin.interface import BuildHookInterface

ROOT = Path(__file__).resolve().parents[1]
NAMES = {"win32": "lasrust_capi.dll", "darwin": "liblasrust_capi.dylib"}
NAME = NAMES.get(sys.platform, "liblasrust_capi.so")
# The oldest macOS that Rust supports on arm64, and on x86-64.
MACOS = {"arm64": "11.0", "x86_64": "10.12"}


def build():
    """The library, as a release has it."""
    environment = dict(os.environ)
    if sys.platform == "darwin":
        environment["MACOSX_DEPLOYMENT_TARGET"] = MACOS[os.uname().machine]
    if sys.platform == "win32":
        # With the C runtime in the library, which not every machine has (QR-11).
        environment.setdefault("RUSTFLAGS", "-C target-feature=+crt-static")
    command = ("cargo", "build", "--release", "--locked", "--package", "lasrust-capi")
    subprocess.run(command, cwd=ROOT, env=environment, check=True)
    target = Path(environment.get("CARGO_TARGET_DIR", "target"))
    return ROOT / target / "release" / NAME


def platform_tag(library):
    """The machines that the library runs on. On Linux its own words say which glibc it
    needs, whatever this machine has."""
    if sys.platform == "darwin":
        machine = os.uname().machine
        return f"macosx_{MACOS[machine].replace('.', '_')}_{machine}"
    platform = re.sub(r"[-.]", "_", sysconfig.get_platform())
    found = re.findall(rb"\0GLIBC_2\.(\d+)(?=[.\0])", library.read_bytes())
    if platform.startswith("linux_") and found:
        return f"manylinux_2_{max(map(int, found))}_{platform.removeprefix('linux_')}"
    return platform


class Hook(BuildHookInterface):
    def initialize(self, version, build_data):
        given = os.environ.get("LASRUST_LIBRARY")
        library = Path(given) if given else build()
        # Beside the sources, so that an editable installation has it too.
        shutil.copyfile(library, Path(self.root, "src/lasrust", NAME))
        sysroot = subprocess.run(
            ("rustc", "--print", "sysroot"), cwd=ROOT, check=True, stdout=subprocess.PIPE, text=True
        ).stdout.strip()
        # D13. The list names the systems that each crate is on.
        notices = {
            ROOT / "LICENSE": "LICENSE",
            ROOT / "THIRD_PARTY.md": "THIRD_PARTY.md",
            ROOT / "crates/lasrust-cli/licenses/notices.txt": "THIRD-PARTY-NOTICES.txt",
            Path(sysroot, "share/doc/rust/COPYRIGHT-library.html"): "RUST-LIBRARY-NOTICES.html",
        }
        for path, name in notices.items():
            build_data["force_include"][str(path)] = f"lasrust/licenses/{name}"
        build_data["pure_python"] = False
        build_data["tag"] = f"py3-none-{platform_tag(library)}"
