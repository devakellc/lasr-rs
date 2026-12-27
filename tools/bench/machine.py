#!/usr/bin/env python3
"""What the machine is that measures, and whether it has what a measurement needs.

    python3 tools/bench/machine.py show
    python3 tools/bench/machine.py cpus THREADS
    python3 tools/bench/machine.py check [PIECE ...] [--data TILES] [--out DIRECTORY]
        [--octree FILE] [--offline] [--busy]

`show` prints the processor, its cores, which of them share a cache, the memory and the
system. `cpus` prints the CPUs that so many threads run on, as a list for taskset.

`check` looks for all that the pieces of tools/bench/night.sh need, `exits` by default,
and `octree`, the making of the file for the piece `numbers`. It measures nothing, ends
within some three minutes, and names everything that is missing at once: programs, CPUs, memory,
room on the disk and in memory, the tiles by their checksum, the images, whether a
container sees the files and counts its CPU time, the public datasets, and, for ten
seconds, whether the machine stands still. A line `look` is no obstacle, but may spoil the
figures. It ends with 1 when something is missing. --busy is for a trial: others may use
the machine, and the tiles may be cut. --offline leaves the datasets out.

WORK_IN is the directory for the tiles and the outputs of a measurement, /dev/shm by
default: a file system in memory, which a container has to see.
"""

import argparse
import contextlib
import hashlib
import importlib.util
import itertools
import json
import os
import shutil
import signal
import subprocess
import sys
import tempfile
import time
from pathlib import Path

# Every script of the measurements loads this one, and says so before anything else.
if sys.version_info < (3, 11):
    sys.exit(f"Python 3.11 or later is needed, and this is {sys.version.split()[0]}")

ROOT = Path(__file__).resolve().parents[2]
# lasr-rs is the name that lasrust had: of these images, and in the logs (D484).
IMAGE = os.environ.get("LASR_IMAGE", "lasr-rs-reference:c16f7aa9")
EPT_IMAGE = os.environ.get("LASR_EPT_IMAGE", "lasr-rs-ept:67b1cb14")
COPC_IMAGE = os.environ.get("LASR_COPC_IMAGE", "lasr-rs-copc:4c33c16a")
WORK_IN = os.environ.get("WORK_IN", "/dev/shm")
# The CPUs that others may keep busy, and the seconds for which that is looked at.
QUIET, WATCH = 0.5, 10
DATASETS = {
    "USGS": "https://s3-us-west-2.amazonaws.com/usgs-lidar-public/AZ_BrawleyRillito_TL_2018/ept.json",
    "NOAA": "https://noaa-nos-coastal-lidar-pds.s3.amazonaws.com/entwine/geoid12b/10418/ept.json",
}
# What each piece needs: CPUs, GB of memory that are available, that in WORK_IN among
# them, GB in WORK_IN, whether docker, a still machine, and which datasets. The CPUs are
# those of the targets, not of a machine: QR-5 and QR-6 are set for 16 threads, the exits
# of the phases 3 and 4 for 8, and lasR also runs on one CPU more than it has workers.
NEEDS = {
    "exits": (17, 24, 6, True, True, ("USGS",)),
    "readers": (17, 16, 3, True, True, ()),
    "tiles": (9, 24, 6, True, True, ()),
    "raster": (17, 24, 6, True, True, ()),
    "surfaces": (9, 24, 6, True, True, ()),
    "terrain": (9, 24, 6, True, True, ()),
    "copc": (17, 16, 3, True, True, ()),
    "copc-orders": (9, 16, 3, True, True, ()),
    "numbers": (16, 24, 6, True, True, ()),
    "rest": (9, 24, 6, True, True, ()),
    "second": (16, 24, 6, True, True, ("NOAA",)),
    "hosts": (2, 4, 0, False, False, ("USGS", "NOAA")),
    # PDAL holds every point at once: 25 GB, and some room.
    "octree": (8, 27, 0, True, False, ()),
}
# The scripts of each piece as tools/bench/night.sh runs them, with their parts.
SCRIPTS = {
    "exits": (("whole", "cells raster memory remote"), ("terrain_time", "dtm trees"), ("engine", "tile memory")),
    "tiles": (("engine", "tiles"),),
    "raster": (("whole", "cells raster"),),
    "surfaces": (("terrain_time", "surfaces ground noise"),),
    "terrain": (("terrain_time", "tiles"),),
    "copc": (("copc", "tile"),),
    "copc-orders": (("copc", "orders"),),
    "numbers": (("engine", "most split"),),
    "rest": (("engine", "fine beyond small look"),),
    "second": (("whole", "second"),),
}
# What the scripts call in each image.
INSIDE = {
    IMAGE: "Rscript -e 'library(lasR, lib.loc = \"/opt/lasr/rlib\")' && test -x /usr/local/bin/las2las && "
           "pdal --version && python3 -c 'import numpy; from osgeo import gdal'",
    EPT_IMAGE: "Rscript -e 'library(lasR, lib.loc = \"/opt/lasr/rlib-pea\")'",
    COPC_IMAGE: "Rscript -e 'library(lasR, lib.loc = \"/opt/lasr/rlib-pea\")'",
}
# GB on the disk: of the builds and of the logs, and of the files of the pieces `copc`.
DISK, WRITTEN = 6, 4


STARTED = itertools.count(1)


@contextlib.contextmanager
def container(command: list):
    """Gives a command with `docker run` a name for its container, and ends the container of
    that name, and no other, when it is stopped by hand or hangs: docker's own end does not
    end it. Any other command stays as it is."""
    command, name = list(command), None
    if "docker" in command and command[command.index("docker") + 1] == "run":
        name = f"lasrust-{os.getpid()}-{next(STARTED)}"
        at = command.index("docker") + 2
        command[at:at] = ["--name", name]
    try:
        yield command
    except (KeyboardInterrupt, subprocess.TimeoutExpired, TimeoutError) as why:
        if isinstance(why, KeyboardInterrupt):
            stopping()
        if name:
            remove(name)
        raise


def remove(name: str) -> None:
    """Ends the container of that name: twice, for one that docker was still making. A docker
    that hangs does not keep the script from ending."""
    for wait in (0, 1):
        time.sleep(wait)
        try:
            done = subprocess.run(["docker", "rm", "-f", name], text=True, capture_output=True,
                                  timeout=int(os.environ.get("RM_LIMIT", 30)), check=False)
            if not done.returncode or "No such container" in done.stderr:
                continue
        except (OSError, subprocess.TimeoutExpired):
            pass
        print(f"docker did not end the container {name}, which may be left: docker rm -f {name}", file=sys.stderr)
        return


def stopping() -> None:
    """After a stop by hand another one does not keep a script from cleaning up."""
    signal.signal(signal.SIGINT, signal.SIG_IGN)


def until_stopped(main) -> None:
    """Runs a script, whose end after Ctrl-C is no fault of it."""
    try:
        main()
    except KeyboardInterrupt:
        sys.exit(130)


def order() -> dict:
    """The CPUs in the order in which they are used, and those that share a cache."""
    done = subprocess.run([ROOT / "tools/bench/readers.sh", "-", "-", "-"], check=True, text=True,
                          capture_output=True, env=os.environ | {"PARTS": "order"})
    first, *groups = done.stdout.splitlines()
    fields = dict(part.split("=", 1) for part in first.split())
    found = [dict(part.split("=", 1) for part in line.split()[1:]) for line in groups if line.startswith("group ")]
    return {"cores": int(fields["cores"]), "logical": int(fields["logical"]),
            "order": [int(cpu) for cpu in fields["order"].split(",")],
            "groups": [{"cache_mib": int(one["cache_kib"]) // 1024,
                        "cpus": sorted(map(int, one["cpus"].split(",")))} for one in found]}


def ranges(cpus: list) -> str:
    """A list for taskset, such as 0-7,16."""
    runs = []
    for cpu in sorted(cpus):
        if runs and cpu == runs[-1][1] + 1:
            runs[-1][1] = cpu
        else:
            runs.append([cpu, cpu])
    return ",".join(str(a) if a == b else f"{a}-{b}" for a, b in runs)


def memory(what: str) -> int:
    """MiB of MemTotal or MemAvailable."""
    line = next(line for line in Path("/proc/meminfo").read_text("utf-8").splitlines()
                if line.startswith(f"{what}:"))
    return int(line.split()[1]) // 1024


def describe() -> dict:
    """The machine as each log names it. Nothing that tells whose it is."""
    model = next((line.split(": ", 1)[1] for line in Path("/proc/cpuinfo").read_text("utf-8").splitlines()
                  if line.startswith("model name")), "unknown")
    release = os.uname().release
    try:
        virtual = subprocess.run(["systemd-detect-virt"], text=True, capture_output=True,
                                 check=False).stdout.strip() or "unknown"
    except FileNotFoundError:
        virtual = "unknown"
    if "microsoft" in release.lower():
        virtual = "wsl"
    governor = Path("/sys/devices/system/cpu/cpu0/cpufreq/scaling_governor")
    found = order()
    return {"cpu": model, "cores": found["cores"], "logical": found["logical"],
            "groups": [f"{ranges(one['cpus'])}: {one['cache_mib']} MiB" for one in found["groups"]],
            "memory_mib": memory("MemTotal"), "system": f"{os.uname().sysname} {release}",
            "virtual": virtual,
            "governor": governor.read_text("utf-8").strip() if governor.exists() else "unknown"}


def same(one, other) -> bool:
    """Whether two logs are of the same kind of machine: figures of two do not mix. The
    memory that a system gives may change by a little, and its kernel by an update."""
    keys = ("cpu", "cores", "logical", "groups", "virtual")
    return bool(one and other) and all(one.get(key) == other.get(key) for key in keys)


def told(machine: dict) -> str:
    """The machine in a line above the tables."""
    groups = machine["groups"]
    shared = f"; CPUs by the cache that they share: {', '.join(groups)}" if len(groups) > 1 else ""
    return (f"{machine['cpu']}, {machine['cores']} cores, {machine['logical']} logical CPUs, "
            f"{machine['memory_mib'] / 1024:.0f} GiB of memory, {machine['system']}, "
            f"virtualization: {machine['virtual']}, governor: {machine['governor']}{shared}")


def rows(threads: tuple, logical: int) -> list:
    """Those of some numbers of threads for which the machine has CPUs."""
    return [n for n in threads if n <= logical] or [logical]


def budgets(wanted: tuple, total_mib: int) -> list:
    """Those of some budgets, in MiB, that leave half of the memory to others."""
    return [one for one in wanted if one <= total_mib // 2]


def enough(piece: str, has: dict) -> list:
    """What a machine lacks for a piece, by its sizes: `logical`, and in MiB `total`,
    `available` and `work`, the free room in WORK_IN."""
    cpus, gb, room, *_ = NEEDS[piece]
    lacks = []
    if has["logical"] < cpus:
        lacks.append(f"{piece} needs {cpus} CPUs, and {has['logical']} are there")
    if has["available"] < gb * 1000:
        why = (f"only {has['total'] / 1000:.0f} GB in all" if has["total"] < gb * 1000 else
               "close other programs")
        lacks.append(f"{piece} needs {gb} GB of memory available, and there are "
                     f"{has['available'] / 1000:.0f}: {why}")
    if has["work"] < room * 1000:
        lacks.append(f"{piece} needs {room} GB free in {WORK_IN}, and there are {has['work'] / 1000:.1f}")
    return lacks


def usable(directory: str) -> bool:
    return Path(directory).is_dir() and os.access(directory, os.W_OK)


def free(path: Path) -> int:
    """MiB free where a path is, or will be."""
    while not path.exists():
        path = path.parent
    return shutil.disk_usage(path).free >> 20


def busy() -> float:
    """How many CPUs are busy, over WATCH seconds."""
    def used():
        fields = Path("/proc/stat").read_text("utf-8").split("\n", 1)[0].split()[1:]
        # Without what is idle and what waits for a disk; the time of guests is in the first two.
        return sum(int(fields[i]) for i in (0, 1, 2, 5, 6)) / os.sysconf("SC_CLK_TCK")
    before, start = used(), time.monotonic()
    time.sleep(WATCH)
    return (used() - before) / (time.monotonic() - start)


def tiles(data: Path, trial: bool) -> list:
    """What is wrong with the four tiles, which may be cut for a trial."""
    lacks = []
    for entry in json.loads((ROOT / "tools/data/manifest.json").read_text("utf-8"))["files"]:
        if entry["group"] != "benchmark":
            continue
        path = data / Path(entry["path"]).name
        if not path.is_file():
            lacks.append(f"no {path}: python3 tools/data/fetch.py --group benchmark")
            continue
        if trial:
            continue
        with path.open("rb") as file:
            if hashlib.file_digest(file, "sha256").hexdigest() != entry["sha256"]:
                lacks.append(f"{path} is not the tile of tools/data/manifest.json")
    return lacks


def docker(images: dict, cpu: int) -> list:
    """What is wrong with docker: `images` are those needed, and how each is built."""
    def run(*command):
        try:
            with container(["docker", *command]) as named:
                return subprocess.run(named, text=True, capture_output=True, timeout=180, check=False)
        except (FileNotFoundError, subprocess.TimeoutExpired) as why:
            return subprocess.CompletedProcess(command, 1, "", str(why))
    if (done := run("version", "--format", "{{.Server.Version}}")).returncode:
        return [f"docker does not answer: {done.stderr.strip()[:200]}"]
    lacks = [f"no image {image}: {how}" for image, how in images.items()
             if run("image", "inspect", image).returncode]
    for image in images:
        if not any(image in one for one in lacks):
            done = run("run", "--rm", "--network", "none", image, "sh", "-c", INSIDE[image])
            if done.returncode:
                lacks.append(f"the image {image} lacks what the scripts call: {last(done)}")
    if any(IMAGE in one for one in lacks):
        return lacks
    if not usable(WORK_IN):
        return lacks
    # The two ways in which a docker of another kind, as that of a desktop, would spoil a
    # measurement: it does not see the files, or its containers do not count their time.
    with tempfile.TemporaryDirectory(prefix="lasrust-check-", dir=WORK_IN) as work:
        Path(work, "seen").write_text("seen", "utf-8")
        done = run("run", "--rm", "--network", "none", "--mount", f"type=bind,src={work},dst={work},readonly", IMAGE,
                   "taskset", "-c", str(cpu), "sh", "-c",
                   f"cat {work}/seen; echo; grep ^usage_usec /sys/fs/cgroup/cpu.stat")
    if "seen" not in done.stdout:
        lacks.append(f"a container does not see {WORK_IN} or may not use CPU {cpu}: {done.stderr.strip()[:200]}")
    elif "usage_usec" not in done.stdout:
        lacks.append("a container has no /sys/fs/cgroup/cpu.stat (control groups of version 2), so that "
                     "lasR's work would be taken for that of others")
    return lacks


def last(done) -> str:
    """The last lines that a process gave."""
    lines = (done.stdout + done.stderr).strip().splitlines()
    return " / ".join(lines[-3:])[-300:] if lines else f"it ended with {done.returncode} and said nothing"


def begun(pieces: list) -> list:
    """Which scripts of the pieces do not come from their command line to their tables, on
    files that are no tiles: nothing is built or measured."""
    lacks = []
    for name, parts in dict.fromkeys(one for piece in pieces for one in SCRIPTS.get(piece, ())):
        with tempfile.TemporaryDirectory(prefix="lasrust-check-", dir=WORK_IN, ignore_cleanup_errors=True) as work:
            for entry in json.loads((ROOT / "tools/data/manifest.json").read_text("utf-8"))["files"]:
                if entry["group"] == "benchmark":
                    Path(work, Path(entry["path"]).name).write_bytes(b"no tile")
            more = {"NOTHING": "1", "PARTS": parts, "UNCHECKED": "1", "NO_REPLAY": "1", "WORK_IN": work}
            if "split" in parts:
                Path(work, "octree").write_bytes(b"no tile")
                more["OCTREE"] = f"{work}/octree"
            environment = {key: value for key, value in os.environ.items() if key not in ("CHECKED", "OCTREE")}
            command = [ROOT / f"tools/bench/{name}.sh", f"{work}/out", work]
            try:
                done = subprocess.run(command, text=True, capture_output=True, timeout=120, check=False,
                                      env=environment | more)
            except subprocess.TimeoutExpired:
                lacks.append(f"tools/bench/{name}.sh does not end when it has nothing to do")
                continue
            if done.returncode or not Path(work, "out/tables.md").is_file():
                lacks.append(f"tools/bench/{name}.sh with the parts {parts} does not begin: {last(done)}")
    # These two have no such argument: as far as they go without a build.
    others = {"readers": (["readers.sh", "-", "-", "-"], {"PARTS": "sets"}), "hosts": (["hosts.py", "--help"], {})}
    for piece in set(pieces) & set(others):
        (script, *options), more = others[piece]
        path = ROOT / "tools/bench" / script
        done = subprocess.run([*([sys.executable] if script.endswith(".py") else []), path, *options], text=True,
                              capture_output=True, timeout=120, check=False, env=os.environ | more)
        if done.returncode:
            lacks.append(f"tools/bench/{script} does not begin: {last(done)}")
    return lacks


def look(machine: dict) -> list:
    """What is no obstacle, and may spoil the figures."""
    found = []
    if machine["virtual"] == "wsl":
        found.append("WSL: what Windows does beside it cannot be seen from here, nor be told in the tables: end "
                     "other programs there, and keep it from sleeping. It has half of the memory unless "
                     ".wslconfig says otherwise, and may not say which cores share a cache")
    elif machine["virtual"] not in ("none", "unknown"):
        found.append(f"a virtual machine ({machine['virtual']}): what its host does shows only as stolen time")
    if machine["cores"] < 17 <= machine["logical"]:
        found.append("it has fewer than 17 cores: the CPU that lasR has beside its 16 workers shares a core "
                     "with one of them")
    if machine["governor"] not in ("performance", "unknown"):
        found.append(f"the governor of the CPUs is {machine['governor']}: the figures name it")
    return found


def check(arguments) -> int:
    pieces = arguments.pieces or ["exits"]
    machine, found = describe(), order()
    print(told(machine))
    lacks = []
    for program in ("git", "cargo", "curl", "taskset", "timeout"):
        if not shutil.which(program):
            lacks.append(f"no program {program}")
    if not shutil.which((os.environ.get("CC") or "cc").split()[0]):
        lacks.append("no C compiler, cc, which a build of lasrust needs")
    if not importlib.util.find_spec("resource"):
        lacks.append("Python's module resource")
    allowed = os.sched_getaffinity(0)
    if hidden := set(found["order"]) - allowed:
        lacks.append(f"this shell may not use the CPUs {ranges(hidden)}")
    if not usable(WORK_IN):
        lacks.append(f"WORK_IN, {WORK_IN}, is no directory that can be written to")
    has = {"logical": machine["logical"], "total": machine["memory_mib"], "available": memory("MemAvailable"),
           "work": free(Path(WORK_IN))}
    for piece in pieces:
        lacks += enough(piece, has)
    needs = [NEEDS[piece] for piece in pieces]
    for where in {str(ROOT), arguments.out}:
        need = DISK + (WRITTEN if {"copc", "copc-orders"} & set(pieces) else 0)
        if free(Path(where).absolute()) < need * 1000:
            lacks.append(f"less than {need} GB free on the disk of {where}")
    if any(docker_ for _, _, _, docker_, _, _ in needs):
        images = {IMAGE: "tools/reference/build.sh"}
        if set(pieces) & {"exits", "raster", "second"}:
            images[EPT_IMAGE] = "tools/bench/lasr-ept/build.sh"
        if set(pieces) & {"copc", "copc-orders"}:
            images[COPC_IMAGE] = "tools/bench/lasr-copc/build.sh"
        lacks += docker(images, found["order"][-1])
        lacks += tiles(Path(arguments.data), arguments.busy)
    if usable(WORK_IN):
        lacks += begun(pieces)
    if "numbers" in pieces and not Path(arguments.octree or "").is_file():
        lacks.append("no octree file: python3 tools/bench/engine.py octree FILE.copc.laz")
    if not arguments.offline:
        for name in sorted({name for *_, names in needs for name in names}):
            try:
                done = subprocess.run(["curl", "-sfI", "--max-time", "20", "-o", "/dev/null", DATASETS[name]],
                                      check=False).returncode
            except FileNotFoundError:
                break
            if done:
                lacks.append(f"the dataset of the {name} does not answer: {DATASETS[name]}")
    if any(still for *_, still, _ in needs) and not arguments.busy and (now := busy()) >= QUIET:
        lacks.append(f"the machine does not stand still: {now:.1f} CPUs are busy, and {QUIET} is the most")
    for one in look(machine):
        print(f"look: {one}")
    for one in lacks:
        print(f"missing: {one}")
    print(f"{', '.join(pieces)}: " + (f"{len(lacks)} things are missing" if lacks else "nothing is missing"))
    return 1 if lacks else 0


def main() -> None:
    parser = argparse.ArgumentParser(description=__doc__, formatter_class=argparse.RawTextHelpFormatter)
    commands = parser.add_subparsers(required=True, dest="command")
    commands.add_parser("show")
    one = commands.add_parser("cpus")
    one.add_argument("threads", type=int)
    two = commands.add_parser("check")
    two.add_argument("pieces", nargs="*", metavar="PIECE", help=", ".join(NEEDS))
    two.add_argument("--data", default=f"{os.environ.get('LASRUST_DATA', ROOT / 'data')}/benchmark")
    two.add_argument("--out", default=".")
    two.add_argument("--octree")
    two.add_argument("--offline", action="store_true")
    two.add_argument("--busy", action="store_true")
    arguments = parser.parse_args()
    if arguments.command == "show":
        print(told(describe()))
    elif arguments.command == "cpus":
        print(ranges(order()["order"][:arguments.threads]))
    elif unknown := set(arguments.pieces) - set(NEEDS):
        parser.error(f"no such piece: {', '.join(sorted(unknown))}")
    else:
        sys.exit(check(arguments))


if __name__ == "__main__":
    until_stopped(main)
