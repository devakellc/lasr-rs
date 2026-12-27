"""The numbers of the exit of phase 3 (docs/plan.md, section 8), beside lasR.

tools/bench/terrain.sh runs the parts one after another in a directory W:

    terrain.py cut W TILE LASRUST      W/square.las, cut from the tile by lasrust
    terrain.py distinct W           W/distinct.las (numpy)
    terrain.py lasr W PROGRAM       the rasters and points of lasR, on one thread
    terrain.py lasrust W PROGRAM    those of lasrust
    terrain.py table W              the table (numpy, GDAL); fails when a line does

Both programs get the same JSON but for the paths of their results.
"""

import json
import subprocess
import sys
from fractions import Fraction
from pathlib import Path

# 200 by 200 m of the first benchmark tile.
SQUARE = {"xmin": [502500.0], "ymin": [4378500.0], "xmax": [502700.0], "ymax": [4378700.0]}
SQUARE_POINTS = 1_601_917
# Of lasR, whose range is taken, and one more that is held against it as lasrust is.
RUNS = 20
# By how much a normalised height may differ, in metres.
MOST = 0.1
# The square of the distance beside a triangle that lasR counts as inside (V329).
INSIDE_OF_LASR = Fraction(2, 10**8)

CLOUDS = {
    "topography": "Topography.las",
    "mixed": "MixedConifer.las",
    "square": "200 m square",
    "distinct": "Topography.las, the first point of each height",
}
THREE = ("topography", "mixed", "square")


def cloud(work: Path, name: str) -> str:
    files = {"topography": "Topography.las", "mixed": "MixedConifer.las"}
    if name in files:
        return str(work / "clouds" / files[name])
    return str(work / f"{name}.las")


def surface(filters: list, res: float) -> list:
    return [
        {"algoname": "triangulate", "uid": "t", "filter": filters, "max_edge": 0.0,
         "use_attribute": "Z", "output": ""},
        {"algoname": "rasterize", "uid": "r", "connect": "t", "res": res, "filter": [],
         "output": "@.tif"},
    ]


def pit_fill() -> dict:
    return {"algoname": "pit_fill", "uid": "p", "connect": "r", "lap_size": 3,
            "thr_lap": 0.1, "thr_spk": -0.1, "med_size": 3, "dil_radius": 0,
            "filter": [], "output": "@_filled.tif"}


def written() -> dict:
    return {"algoname": "write_las", "uid": "w", "filter": [""], "keep_buffer": False,
            "output": "@.las"}


GROUND = ["Classification %in% 2 9"]


def pipelines():
    """The name of each result, its cloud, its stages and how often lasR runs."""
    for name in THREE:
        yield f"{name}_dtm_1", name, surface(GROUND, 1.0), 1
        yield f"{name}_dtm_0.5", name, surface(GROUND, 0.5), 1
        yield f"{name}_heights", name, [
            surface(GROUND, 1.0)[0],
            {"algoname": "transform_with", "uid": "h", "connect": "t", "operator": "-",
             "store_in_attribute": "", "bilinear": True, "filter": [], "output": ""},
            written(),
        ], 1
        res = 2.0 if name == "topography" else 0.5
        yield f"{name}_max", name, [
            {"algoname": "rasterize", "uid": "r", "res": res, "window": res,
             "method": ["max"], "filter": [""], "output": "@.tif"},
            pit_fill(),
        ], 1
        yield f"{name}_first", name, [
            *surface(["ReturnNumber == 1"], 0.5), pit_fill()], RUNS + 1
        yield f"{name}_csf", name, [
            {"algoname": "classify_with_csf", "uid": "c", "slope_smooth": False,
             "class_threshold": 0.5, "cloth_resolution": 0.5, "iterations": 500,
             "time_step": 0.65, "class": 2, "filter": [""], "output": ""},
            written(),
        ], 1
        yield f"{name}_ptd", name, [
            {"algoname": "classify_with_ptd", "uid": "c", "distance": 2.0, "angle": 30.0,
             "res": 10.0, "spacing": 0.25, "max_iter": 50, "class": 2,
             "filter": ["Classification %out% 7 18"],
             "output": ""},
            written(),
        ], 1
    for name in ("distinct", *THREE):
        yield f"{name}_spikefree", name, [
            {"algoname": "spikefree", "uid": "s", "res": 0.5, "freeze_distance": 1.0,
             "height_buffer": 0.5, "filter": [""], "output": "@.tif"},
        ], 1


def document(files: list, reader: dict, stages: list, stem: str) -> str:
    first = [
        {"algoname": "build_catalog", "uid": "a", "files": files, "buffer": 0.0,
         "chunk": 0.0, "filter": [], "output": ""},
        {"algoname": "reader", "uid": "b", "filter": [""], "output": "", **reader},
    ]
    processing = {"ncores": [1, 0], "strategy": "sequential", "buffer": 0.0, "chunk": 0.0,
                  "progress": False, "verbose": False}
    text = json.dumps({"processing": processing, "pipeline": first + stages}, indent=1)
    return text.replace("@", stem)


def execute(path: Path, text: str, command: list) -> str:
    """Runs a pipeline and returns what went wrong, or nothing."""
    path.write_text(text)
    ran = subprocess.run([*command, str(path)], capture_output=True, text=True)
    return "" if ran.returncode == 0 else (ran.stderr or ran.stdout).strip()[-400:]


def cut(work: Path, tile: str, program: str) -> None:
    stages = [{**written(), "output": str(work / "square.las")}]
    error = execute(work / "cut.json", document([tile], SQUARE, stages, ""),
                    [program, "run", "--no-progress"])
    if error:
        sys.exit(error)


def apart(stages: list, out: Path) -> list:
    """`max` alone, and then `pit_fill` of its file. lasR gives the points a buffer when
    both are in one pipeline, and a point on the southern edge is then in no cell (V21)."""
    load = {"algoname": "load_raster", "uid": "r", "file": f"{out}.tif", "band": 1,
            "filter": [], "output": ""}
    return [stages[:1], [load, *stages[1:]]]


def run(work: Path, who: str, program: str) -> None:
    command = [program] if who == "lasr" else [program, "run", "--no-progress"]
    failed = {}
    for name, of, stages, runs in pipelines():
        for at in range(runs if who == "lasr" else 1):
            out = work / who / f"{name}.{at}"
            out.parent.mkdir(exist_ok=True)
            steps = [stages]
            if who == "lasr" and name.endswith("_max"):
                steps = apart(stages, out)
            errors = (execute(Path(f"{out}.json"),
                              document([cloud(work, of)], {}, step, str(out)), command)
                      for step in steps)
            error = next(filter(None, errors), "")
            if error:
                failed[name] = error
                print(f"{who} {name}: {error}", file=sys.stderr, flush=True)
                break
        else:
            print(f"{who} {name}", file=sys.stderr, flush=True)
    (work / who / "failed.json").write_text(json.dumps(failed))


# --- What needs numpy, and for the table GDAL: in the reference image. ---


def points(path):
    """The header, the point format and the records of a LAS file."""
    import numpy as np

    data = Path(path).read_bytes()
    word = lambda at, size: int.from_bytes(data[at:at + size], "little")
    start, form, size = word(96, 4), data[104] & 63, word(105, 2)
    count = word(247, 8) if data[25] >= 4 else word(107, 4)
    records = np.frombuffer(data, np.uint8, count * size, start).reshape(count, size)
    return data[:start], form, records


def places(records):
    return records[:, :12].copy().view("<i4").astype("i8")


def distinct(work: Path) -> None:
    import numpy as np

    count = len(points(work / "square.las")[2])
    if count != SQUARE_POINTS:
        sys.exit(f"the square has {count} points, not {SQUARE_POINTS}")
    head, _, records = points(cloud(work, "topography"))
    if head[25] >= 4:
        sys.exit("Topography.las is LAS 1.4: write its number of points there too")
    _, first = np.unique(places(records)[:, 2], return_index=True)
    head = bytearray(head)
    head[107:111] = len(first).to_bytes(4, "little")
    (work / "distinct.las").write_bytes(bytes(head) + records[np.sort(first)].tobytes())


def raster(path):
    from osgeo import gdal

    gdal.UseExceptions()
    file = gdal.Open(str(path))
    return file.GetGeoTransform(), file.ReadAsArray().astype("f8")


def two_rasters(work, name, suffix=""):
    (at, theirs), (ours_at, ours) = (
        raster(work / who / f"{name}.0{suffix}.tif") for who in ("lasr", "lasrust"))
    if at != ours_at or theirs.shape != ours.shape:
        raise ValueError(f"grids {at} {theirs.shape} and {ours_at} {ours.shape}")
    return theirs, ours


def cells(work, name, suffix, relative, allowed, most):
    """The cells that differ by more than 1 mm, or 1e-5 of the value, or have data in
    one only: the row of the table and whether the exit allows them."""
    import numpy as np

    a, b = two_rasters(work, name, suffix)
    has, has_too = a != -9999, b != -9999
    by = np.where(has & has_too, np.abs(a - b), 0.0)
    limit = 1e-5 * np.abs(a) if relative else 1e-3
    alone, beyond = int((has != has_too).sum()), int((by > limit).sum())
    count, largest = int((has | has_too).sum()), by.max()
    is_met = (alone + beyond) * allowed[1] <= allowed[0] * count
    is_met = is_met and (most is None or largest <= most)
    return count, f"{beyond}, and {alone} with data in one only", f"{largest:.3g} m", is_met


def outside(work, name, suffix):
    """The cells outside the range of the runs of lasR, widened by 1 mm, and those of a
    further run of lasR."""
    import numpy as np

    _, ours = two_rasters(work, name, suffix)
    more = raster(work / "lasr" / f"{name}.{RUNS}{suffix}.tif")[1]
    runs = np.array([raster(work / "lasr" / f"{name}.{at}{suffix}.tif")[1]
                     for at in range(RUNS)])
    has = runs != -9999
    low = np.where(has, runs, np.inf).min(0)
    high = np.where(has, runs, -np.inf).max(0)

    def beyond(of):
        is_out = ~has.any(0) | (of < low - 1e-3) | (of > high + 1e-3)
        return int(np.where(of == -9999, has.all(0), is_out).sum())

    both = (ours != -9999) & has.any(0)
    far = np.where(both, np.maximum(low - ours, ours - high), 0.0).max()
    count = int(((ours != -9999) | has.any(0)).sum())
    differ = f"{beyond(ours)} outside; of a further run of lasR {beyond(more)}"
    return count, differ, f"{max(far, 0.0):.3g} m", beyond(ours) * 1000 <= count


def two_clouds(work, name):
    (head, form, a), (_, form_too, b) = (
        points(work / who / f"{name}.0.las") for who in ("lasr", "lasrust"))
    if form != form_too or len(a) != len(b) or (places(a)[:, :2] != places(b)[:, :2]).any():
        raise ValueError("not the same points in the same order")
    return head, form, a, b


def class_of(form, records):
    return records[:, 16] if form >= 6 else records[:, 15] & 31


def turn(a, b, c) -> int:
    return (b[0] - a[0]) * (c[1] - a[1]) - (b[1] - a[1]) * (c[0] - a[0])


def hull(places) -> list:
    """The corners of the hull of places of whole numbers, against the clock."""
    ordered = sorted({(int(x), int(y)) for x, y in places})

    def half(places):
        line = []
        for place in places:
            while len(line) > 1 and turn(line[-2], line[-1], place) <= 0:
                line.pop()
            line.append(place)
        return line[:-1]

    return half(ordered) + half(ordered[::-1])


def is_beside_the_hull(point, height, ground, corners, scale) -> bool:
    """Whether a point lies outside the hull of the ground points, by no more than lasR
    takes for inside, and its height is that above the nearest of them (D429). All in whole
    numbers and fractions; `height` is in steps of Z."""
    import numpy as np

    x, y, z = (int(v) for v in point)
    step = Fraction(repr(float(scale[0])))
    if len(corners) < 3 or scale[0] != scale[1]:
        return False
    is_near = False
    for a, b in zip(corners, corners[1:] + corners[:1]):
        beyond = -turn(a, b, (x, y))
        along = (x - a[0]) * (b[0] - a[0]) + (y - a[1]) * (b[1] - a[1])
        length = (b[0] - a[0]) ** 2 + (b[1] - a[1]) ** 2
        # Between the ends of the side.
        if beyond > 0 and 0 <= along <= length:
            is_near |= Fraction(beyond**2, length) * step**2 <= INSIDE_OF_LASR
    away = ((ground[:, :2] - np.array([x, y])) ** 2).sum(1)
    nearest = ground[away == away.min(), 2]
    return is_near and any(z - int(of) == height for of in nearest)


def heights(work, name):
    import numpy as np

    head, _, a, b = two_clouds(work, name)
    scale, offset = np.frombuffer(head, "<f8", 6, 131).reshape(2, 3)
    ours = places(b)[:, 2]
    by = np.abs(places(a)[:, 2] - ours)
    beyond, largest = int((by > 1).sum()), by.max() * scale[2]
    # In steps, of which a product with the scale can be a little more.
    far = np.flatnonzero(by > round(MOST / scale[2]))
    explained = 0
    if len(far):
        head, form, records = points(cloud(work, name.removesuffix("_heights")))
        if (np.frombuffer(head, "<f8", 6, 131) != [*scale, *offset]).any():
            raise ValueError("the scale or the offset is not that of the source")
        whole = places(records)
        ground = whole[np.isin(class_of(form, records), (2, 9))]
        corners, zero = hull(ground[:, :2]), round(offset[2] / scale[2])
        explained = sum(
            is_beside_the_hull(whole[at], int(ours[at]) + zero, ground, corners, scale)
            for at in far)
    is_met = beyond * 10_000 <= len(a) and explained == len(far)
    is_met = is_met and explained * 1_000_000 <= 10 * len(a)
    differ = f"{beyond} by more than a step"
    if len(far):
        differ += f"; {len(far)} by more than {MOST} m, {explained} of them explained (**)"
    return len(a), differ, f"{largest:.3g} m", is_met


def classes(work, name, allowed):
    """The points that are ground or an outlier in one only (D320), and those that are
    each of the two in one only."""
    import numpy as np

    _, form, a, b = two_clouds(work, name)
    a, b = class_of(form, a), class_of(form, b)
    ground, outlier = (int(((a == c) != (b == c)).sum()) for c in (2, 7))
    count = int((np.isin(a, (2, 7)) != np.isin(b, (2, 7))).sum())
    if allowed is None:
        is_met = (a == b).all()
    else:
        is_met = count * allowed[1] <= allowed[0] * len(a)
    return len(a), f"{count}; ground {ground}, outliers {outlier}", "", is_met


def rows(work: Path):
    dtm = lambda name: cells(work, name, "", False, (1, 5000), 0.1)
    for name in THREE:
        yield "DTM of 1 m", name, "1 in 5,000, 0.1 m", f"{name}_dtm_1", dtm
        yield "DTM of 0.5 m", name, "1 in 5,000, 0.1 m", f"{name}_dtm_0.5", dtm
    for name in THREE:
        yield ("Normalised heights", name, "1 in 10,000, 0.1 m", f"{name}_heights",
               lambda name: heights(work, name))
    for name in THREE:
        res = 2 if name == "topography" else 0.5
        for what, suffix in (("`max`", ""), ("`max`, `pit_fill`", "_filled")):
            yield (f"{what}, {res} m", name, "none", f"{name}_max",
                   lambda name, suffix=suffix: cells(work, name, suffix, True, (0, 1), None))
    for name in ("distinct", *THREE):
        allowed = (1, 10_000) if name == "distinct" else (1, 200)
        yield ("`spikefree`", name, f"1 in {allowed[1]:,}", f"{name}_spikefree",
               lambda name, allowed=allowed: cells(work, name, "", True, allowed, None))
    for name in THREE:
        for what, suffix in (("First returns", ""), ("First returns, `pit_fill`", "_filled")):
            yield (what, name, "1 in 1,000 (*)", f"{name}_first",
                   lambda name, suffix=suffix: outside(work, name, suffix))
    for name in THREE:
        yield ("`classify_with_csf`", name, "none", f"{name}_csf",
               lambda name: classes(work, name, None))
    for name in THREE:
        yield ("`classify_with_ptd`", name, "1 in 1,000", f"{name}_ptd",
               lambda name: classes(work, name, (1, 1000)))


def table(work: Path) -> int:
    failed = {who: json.loads((work / who / "failed.json").read_text())
              for who in ("lasr", "lasrust")}
    print("| Line | Cloud | Cells or points | Differ | Largest | Allowed | Met |")
    print("|---|---|---|---|---|---|---|")
    all_met = True
    for line, of, allowed, name, measure in rows(work):
        who = next((who for who in failed if name in failed[who]), None)
        try:
            if who:
                raise ValueError(f"{who} failed")
            count, differ, largest, is_met = measure(name)
            result = f"{count:,} | {differ} | {largest} | {allowed}"
        except (ValueError, RuntimeError, OSError) as error:
            result, is_met = f"| {error} | | {allowed}", False
        all_met = all_met and is_met
        print(f"| {line} | {CLOUDS[of]} | {result} | {'yes' if is_met else 'no'} |")
    print(f"\n(*) Outside the range of {RUNS} runs of lasR, widened by 1 mm. Evidence beside "
          "the exit, which\nthe ten runs of the golden file chm_tin_first decide (D413). "
          "docs/benchmarks.md, P3-2,\nsays how far the choice of the runs moves these numbers.")
    print("\n(**) Outside the hull of the ground points, by no more than the 0.14 mm that lasR "
          "takes for\ninside, with the height above the nearest ground point: up to 10 in "
          "1,000,000 points count\nas explained. Any other fails the line (D429).")
    return 0 if all_met else 1


def main() -> int:
    part, work, rest = sys.argv[1], Path(sys.argv[2]), sys.argv[3:]
    if part == "cut":
        cut(work, *rest)
    elif part == "distinct":
        distinct(work)
    elif part in ("lasr", "lasrust"):
        run(work, part, *rest)
    elif part == "table":
        return table(work)
    else:
        sys.exit(__doc__)
    return 0


if __name__ == "__main__":
    sys.exit(main())
