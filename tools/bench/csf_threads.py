"""Do the threads of `classify_with_csf` that sleep while they wait gain or lose?

    python3 tools/bench/csf_threads.py

It builds the example `csf` of lasr-algo twice, with `simulation.rs` as it was before
that change and as it is in HEAD, makes a cloud of a square kilometre from numbers, and
runs the two in turns with 8, 16 and 1 threads. Nothing else should run meanwhile. The
arguments ask for other series. All it writes is in `target/csf-threads`.
"""

import argparse
import math
import os
import random
import re
import shutil
import statistics
import struct
import subprocess
import sys

ROOT = os.path.dirname(os.path.dirname(os.path.dirname(os.path.abspath(__file__))))
WORK = os.path.join(ROOT, "target", "csf-threads")
FILE = "crates/lasr-algo/src/csf/simulation.rs"
# The parent of the commit that lets the threads sleep.
BEFORE = "f17a31d1"
# Width and height in metres, points, cloth_resolution, iterations.
CLOUDS = {
    "square": (1000, 1000, 3_000_000, 0.25, 20),
    "narrow": (2500, 200, 300_000, 0.5, 100),
}


def output(*command, **more):
    return subprocess.run(command, check=True, stdout=subprocess.PIPE, **more).stdout


def build():
    """Both programs from one directory, so that nothing but the file differs."""
    source, target = os.path.join(WORK, "source"), os.path.join(WORK, "target")
    shutil.rmtree(source, ignore_errors=True)
    os.makedirs(source)
    archive = output("git", "archive", "HEAD", cwd=ROOT)
    subprocess.run(["tar", "-x", "-C", source], input=archive, check=True)
    programs = {}
    for name, commit in (("before", BEFORE), ("now", "HEAD")):
        text = output("git", "show", f"{commit}:{FILE}", cwd=ROOT)
        with open(os.path.join(source, FILE), "wb") as file:
            file.write(text)
        cargo = ["cargo", "build", "--release", "-p", "lasr-algo", "--example", "csf"]
        environment = dict(os.environ, CARGO_TARGET_DIR=target)
        subprocess.run(cargo, cwd=source, env=environment, check=True)
        programs[name] = os.path.join(WORK, name)
        shutil.copy(os.path.join(target, "release", "examples", "csf"), programs[name])
    return programs


def cloud(name):
    """An uncompressed LAS file: hills, with a third of the points in trees above."""
    path = os.path.join(WORK, name + ".las")
    width, height, count = CLOUDS[name][:3]
    dice, record = random.Random(1), struct.Struct("<iiiHBBbBH").pack
    points = bytearray()
    for _ in range(count):
        x, y = dice.random() * width, dice.random() * height
        z = 100 + 12 * math.sin(x / 90) * math.cos(y / 70) + 0.03 * x
        if dice.random() < 0.33 and math.sin(x / 7) + math.sin(y / 9) > 0:
            z += 15 * dice.random()
        points += record(int(x * 100), int(y * 100), int(z * 100), 0, 9, 1, 0, 0, 0)
    head = bytearray(227)
    head[0:4], head[24], head[25] = b"LASF", 1, 2
    struct.pack_into("<H", head, 94, 227)
    struct.pack_into("<I", head, 96, 227)
    struct.pack_into("<H", head, 105, 20)
    struct.pack_into("<I", head, 107, count)
    struct.pack_into("<6d", head, 131, 0.01, 0.01, 0.01, 0, 0, 0)
    with open(path, "wb") as file:
        file.write(head + points)
    return path


def run(program, path, name, threads, iterations):
    """The time of the cloth, the user and system time of the program, its result."""
    resolution = CLOUDS[name][3]
    words = [f"resolution={resolution}", f"iterations={iterations}", "alone"]
    command = [program, path, *words, str(threads)]
    child = subprocess.Popen(command, stdout=subprocess.PIPE, text=True)
    text = child.stdout.read()
    _, status, usage = os.wait4(child.pid, 0)
    child.returncode = os.waitstatus_to_exitcode(status)
    found = re.search(r"threads: (\S+) s, (\d+) of", text)
    if child.returncode or not found:
        sys.exit(f"{command} failed: {text}")
    return float(found[1]), usage.ru_utime, usage.ru_stime, int(found[2])


def main():
    parser = argparse.ArgumentParser()
    parser.add_argument("--clouds", default="square")
    parser.add_argument("--threads", default="8,16,1")
    parser.add_argument("--pairs", type=int, default=10)
    parser.add_argument("--iterations", type=int, help="instead of those of the cloud")
    given = parser.parse_args()
    programs = build()
    names, threads = given.clouds.split(","), [int(t) for t in given.threads.split(",")]
    paths = {name: cloud(name) for name in names}
    print(f"{os.cpu_count()} processors, load {os.getloadavg()[0]:.1f}", flush=True)
    rows, results = {}, {}
    for pair in range(given.pairs):
        for name in names:
            for count in threads:
                for which in ("before", "now") if pair % 2 == 0 else ("now", "before"):
                    load = os.getloadavg()[0]
                    steps = given.iterations or CLOUDS[name][4]
                    one = run(programs[which], paths[name], name, count, steps)
                    if results.setdefault(name, one[3]) != one[3]:
                        sys.exit("the two find other ground points")
                    rows.setdefault((name, count), {}).setdefault(which, []).append(one)
                    wall, user, system, _ = one
                    print(
                        f"pair {pair + 1} {name} {count} threads {which}: wall {wall:.2f}"
                        f" user {user:.2f} system {system:.2f} load {load:.1f}",
                        flush=True,
                    )
    print("\nMedians in seconds: wall, user, system time\n")
    print("| Cloud | Threads | Before | Now | Now to before, wall | Slower now |")
    print("|---|---|---|---|---|---|")
    for (name, count), row in rows.items():
        before, now = row["before"], row["now"]
        middle = [
            ", ".join(f"{statistics.median(o[i] for o in of):.2f}" for i in range(3))
            for of in (before, now)
        ]
        ratios = [n[0] / b[0] for b, n in zip(before, now)]
        spread = f"{statistics.median(ratios):.3f} ({min(ratios):.2f} to {max(ratios):.2f})"
        slower = f"{sum(r > 1 for r in ratios)} of {len(ratios)}"
        print(f"| {name} | {count} | {middle[0]} | {middle[1]} | {spread} | {slower} |")


if __name__ == "__main__":
    main()
