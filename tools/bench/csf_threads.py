"""Do the threads of `classify_with_csf` that sleep while they wait gain or lose?

    python3 tools/bench/csf_threads.py

It builds the example `csf` of lasr-algo twice, all of it as in HEAD but for one file:
`simulation.rs` of the commit d111a971, whose threads give their turn away again and
again, and that of HEAD, whose threads sleep. Both have the same loop over the
particles, so that only the waiting differs. It makes a cloud of a square kilometre from
numbers, and runs the two in turns with 8, 16 and 1 threads. Nothing else should run meanwhile. The
arguments ask for other series. After Ctrl-C it gives the table of the pairs so far.

It runs on Linux and in WSL2 only, and needs git with the history of the repository, tar
and cargo. All it writes is in `target/csf-threads`, which it removes at the end.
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
# It has the old way of waiting, and the loop over the particles that HEAD has.
BEFORE = "d111a971"
# Width and height in metres, points, cloth_resolution, iterations.
CLOUDS = {
    "square": (1000, 1000, 3_000_000, 0.25, 20),
    "narrow": (2500, 200, 300_000, 0.5, 100),
}


# One thread never waits, and still differed by as much between the two programs.
NOISE = 0.02


def processors():
    """How many this program may use."""
    return len(os.sched_getaffinity(0))


def check(names):
    """Ends with a sentence when something is missing, before anything is built."""
    if sys.platform != "linux":
        sys.exit("This runs on Linux and in WSL2 only.")
    for name in names:
        if name not in CLOUDS:
            sys.exit(f"There is no cloud '{name}', only {' and '.join(CLOUDS)}.")
    for program in ("git", "tar", "cargo"):
        if not shutil.which(program):
            sys.exit(f"The program {program} is not found.")
    for commit in (BEFORE, "HEAD"):
        known = ["git", "cat-file", "-e", f"{commit}:{FILE}"]
        if subprocess.run(known, cwd=ROOT, stderr=subprocess.DEVNULL).returncode:
            sys.exit(
                f"The commit {commit} is not in this clone: `git fetch --unshallow`"
                " gets the history of a shallow one."
            )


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


def verdict(ratios):
    """What the pairs say by the clock."""
    if len(ratios) < 5:
        return "too few pairs to tell"
    middle, most = statistics.median(ratios), 0.8 * len(ratios)
    if middle > 1 + NOISE and sum(r > 1 for r in ratios) >= most:
        return f"SLOWER now by {middle - 1:.0%}"
    if middle < 1 - NOISE and sum(r < 1 for r in ratios) >= most:
        return f"faster now by {1 - middle:.0%}"
    return "no clear difference"


def table(rows):
    print("\nMedians in seconds: wall, user, system time\n")
    print("| Cloud | Threads | Before | Now | Now to before, wall | Slower now |")
    print("|---|---|---|---|---|---|")
    said = []
    for (name, count), row in rows.items():
        # The last pair may lack one of the two.
        pairs = list(zip(row.get("before", []), row.get("now", [])))
        if not pairs:
            continue
        middle = [
            ", ".join(f"{statistics.median(p[w][i] for p in pairs):.2f}" for i in range(3))
            for w in (0, 1)
        ]
        ratios = [now[0] / before[0] for before, now in pairs]
        spread = f"{statistics.median(ratios):.3f} ({min(ratios):.2f} to {max(ratios):.2f})"
        slower = f"{sum(r > 1 for r in ratios)} of {len(ratios)}"
        print(f"| {name} | {count} | {middle[0]} | {middle[1]} | {spread} | {slower} |")
        said.append(f"{name} with {count} threads: {verdict(ratios)}")
    if not said:
        print("\nNo pair is done, so this shows nothing.")
        return
    print(
        f"\nBy the clock, {'; '.join(said)}. This holds for this machine and the load"
        " beside each run above, and says nothing about other machines or about one that"
        " other programs keep busy."
    )


def series(given, names, threads, rows):
    programs = build()
    paths = {name: cloud(name) for name in names}
    now = output("git", "rev-parse", "--short=8", "HEAD", cwd=ROOT, text=True).strip()
    print(f"before: {FILE} of {BEFORE}; now: that of {now}")
    print(f"{processors()} processors, load {os.getloadavg()[0]:.1f}", flush=True)
    results = {}
    for pair in range(given.pairs):
        for name in names:
            for count in threads:
                for which in ("before", "now") if pair % 2 == 0 else ("now", "before"):
                    load = os.getloadavg()[0]
                    steps = given.iterations or CLOUDS[name][4]
                    one = run(programs[which], paths[name], name, count, steps)
                    if results.setdefault(name, one[3]) != one[3]:
                        sys.exit("The two find other ground points.")
                    rows.setdefault((name, count), {}).setdefault(which, []).append(one)
                    wall, user, system, _ = one
                    print(
                        f"pair {pair + 1} {name} {count} threads {which}: wall {wall:.2f}"
                        f" user {user:.2f} system {system:.2f} load {load:.1f}",
                        flush=True,
                    )


def main():
    parser = argparse.ArgumentParser()
    parser.add_argument("--clouds", default="square", help=", ".join(CLOUDS))
    parser.add_argument("--threads", default="8,16,1")
    parser.add_argument("--pairs", type=int, default=10)
    parser.add_argument("--iterations", type=int, help="instead of those of the cloud")
    given = parser.parse_args()
    names, threads = given.clouds.split(","), [int(t) for t in given.threads.split(",")]
    check(names)
    over = ", ".join(str(t) for t in threads if t > processors())
    over = over and (
        f"There are only {processors()} processors for {over} threads: those runs show"
        " threads that share processors, not what more processors bring."
    )
    if over:
        print(over, flush=True)
    rows = {}
    try:
        series(given, names, threads, rows)
    except KeyboardInterrupt:
        print("\nStopped. The pairs so far:")
    finally:
        shutil.rmtree(WORK, ignore_errors=True)
    table(rows)
    if over:
        print(over)


if __name__ == "__main__":
    main()
