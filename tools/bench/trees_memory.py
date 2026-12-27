"""The memory of runs with the stages for trees and vectors, beside its plan.

    trees_memory.py LASRUST DIR

LASRUST is the program, DIR a directory with 5 GB free for the cloud and the outputs of one
run at a time. The cloud is the same in every run: 160,000 points at random on 100 by
100 m, among them 400 cones for trees, and 100 copies of that side by side, each up to
1 cm higher or lower. Prints a row for each run, in MiB: the peak is what the system noted
of the process, and that of the report stands beside it. The first is never below what this
script held when it started the run, about 80 MiB.
"""

import json
import math
import os
import random
import struct
import subprocess
import sys
from pathlib import Path

COUNT, SIDE, COPIES = 160_000, 100.0, 10


def write_cloud(path):
    u = random.Random(5).random
    trees = [(u() * SIDE, u() * SIDE, 6 + 20 * u()) for _ in range(400)]
    near = {}
    for x, y, height in trees:
        reach = 2 + 0.15 * height
        for i in range(int((x - reach) // 5), int((x + reach) // 5) + 1):
            for j in range(int((y - reach) // 5), int((y + reach) // 5) + 1):
                near.setdefault((i, j), []).append((x, y, height))
    points = []
    for _ in range(COUNT):
        x, y, z = u() * SIDE, u() * SIDE, 0.0
        for a, b, height in near.get((int(x // 5), int(y // 5)), ()):
            z = max(z, height * (1 - math.hypot(x - a, y - b) / (2 + 0.15 * height)))
        points.append([int(v * 1000) for v in (x, y, z + 0.5 * u())])
    header = bytearray(227)
    header[:4], header[24:26] = b"LASF", b"\1\2"
    struct.pack_into("<HI", header, 94, 227, 227)
    struct.pack_into("<HI", header, 105, 20, COUNT * COPIES**2)
    for axis, high in enumerate([SIDE * COPIES, SIDE * COPIES, 40.0]):
        struct.pack_into("<d", header, 131 + 8 * axis, 0.001)
        struct.pack_into("<dd", header, 179 + 16 * axis, high, 0.0)
    record = struct.Struct("<iiiHBBBBH")
    with open(path, "wb") as file:
        file.write(header)
        for i in range(COPIES):
            for j in range(COPIES):
                dx, dy, dz = i * 100_000, j * 100_000, (i * 7 + j * 3) % 11
                rows = (
                    record.pack(x + dx, y + dy, z + dz, z % 251, 9, 1, 0, 0, 0)
                    for x, y, z in points
                )
                file.write(b"".join(rows))


def stages(out):
    raster = {"algoname": "rasterize", "res": 0.5, "method": "max", "uid": "r"}
    tops = {"algoname": "local_maximum", "ws": 5, "min_height": 2, "uid": "t"}
    tops_file = {**tops, "output": f"{out}/tops.geojson"}
    crowns = {
        "algoname": "region_growing", "connect1": "r", "connect2": "t", "max_cr": 10,
        "output": f"{out}/crowns.tif",
    }
    around = {
        "algoname": "neighborhood_metrics", "connect": "t", "k": 0, "r": 5,
        "metrics": ["count", "z_mean", "z_p95"], "output": f"{out}/around.geojson",
    }
    svd = {"algoname": "svd", "k": 8, "r": 1, "features": "*"}
    of_svd = {
        "algoname": "rasterize", "res": 1, "method": ["sphericity_max"],
        "output": f"{out}/svd.tif",
    }
    mesh = {
        "algoname": "triangulate", "uid": "m", "max_edge": 2, "use_attribute": "Z",
        "output": f"{out}/mesh.geojson",
    }
    hulls = {"algoname": "hulls", "connect": "m", "output": f"{out}/hulls.geojson"}
    ways = [(0, "8G", 8), (200, "1G", 8), (200, "2G", 8), (100, "1G", 4)]
    return [
        ("tops of cells, crowns", [raster, {**tops_file, "connect": "r"}, crowns], ways),
        ("tops of points, crowns", [raster, tops_file, crowns], ways),
        ("metrics around trees", [tops, around], ways),
        ("`svd`, `rasterize`", [svd, of_svd], ways),
        ("`triangulate`, `hulls`", [mesh, hulls], [(200, "2G", 8), (100, "1G", 8)]),
    ]


def main(program, directory):
    directory = Path(directory).resolve()
    out = directory / "out"
    out.mkdir(parents=True, exist_ok=True)
    names = ("cloud.las", "p.json", "report.json")
    cloud, pipeline, report = (directory / name for name in names)
    write_cloud(cloud)
    print(
        "| Stages | Chunks | Threads | Budget | Plan of the largest chunk | Peak "
        "| Peak in the report | Peak of the budget |"
    )
    print("|---|---|---|---|---|---|---|---|")
    for name, some, ways in stages(out):
        for chunk, budget, threads in ways:
            first = {"algoname": "build_catalog", "files": [str(cloud)], "chunk": chunk}
            pipeline.write_text(json.dumps({"pipeline": [first, {"algoname": "reader"}, *some]}))
            options = [str(pipeline), "--memory", budget, "--threads", str(threads)]
            planned = subprocess.run(
                [program, "plan", *options, "--json"], check=True, capture_output=True
            )
            plan = json.loads(planned.stdout)
            with open(directory / "log", "wb") as log:
                run = subprocess.Popen(
                    [program, "run", *options, "--report", str(report)], stdout=log, stderr=log
                )
                _, status, used = os.wait4(run.pid, 0)
            if status != 0:
                sys.exit(f"{name}, {chunk}: status {status}, see {directory / 'log'}")
            memory = json.loads(report.read_text())["memory"]
            # In KiB on Linux.
            peak = used.ru_maxrss * 1024
            sizes = (memory["budget"], plan["estimate"]["largest_memory"], peak, memory["peak"])
            cells = [
                name, f"{chunk} m" if chunk else "one", threads,
                *(round(v / 2**20) for v in sizes), f"{100 * peak / memory['budget']:.0f} %",
            ]
            print("|", " | ".join(map(str, cells)), "|", flush=True)
            for file in out.iterdir():
                file.unlink()
    cloud.unlink()


if __name__ == "__main__":
    if len(sys.argv) != 3:
        sys.exit(__doc__)
    main(*sys.argv[1:])
