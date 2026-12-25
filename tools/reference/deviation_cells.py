#!/usr/bin/env python3
"""List the raster cells in which lasr-rs is expected to differ from lasR.

Runs inside the reference image (see run.sh), after run_corpus.py and before
golden.py:

    python3 tools/reference/deviation_cells.py           # write the lists
    python3 tools/reference/deviation_cells.py --check   # fail if one changes

For each raster case of CASES, it computes the raster the specification
asks for from the input points, on the grid of lasR's raster: one grid for
the whole raster (DM-28, DM-29, DM-32), the metrics of FX-11, the windows of
FX-15, the mask of DM-31 for circles, unless the disc holds the box it is clipped to, which is
then that box (DM-19), a VRT that lists the file of every chunk (IO-58). It
compares that raster with lasR's (the file in /runs/<id>/out) and writes the
cells that differ, per band, to tests/corpus/cells/<id>.json:

    [{"ids": ["V21"], "field": "bcts_max_1m.tif#band:max",
      "cells": [[row, column], ...]}, ...]

"cells" is "all" when the expected raster has another grid than lasR's, so
that no cell can be compared (a VRT that lists other files).

A cell differs when exactly one of the two is no-data, or when the values
differ: exactly for max, min and count, beyond a relative 1e-5 otherwise
(VF-2). golden.py attaches these lists to the Deviations entries of the
manifest whose fields name the band. A band listed with no identifier must
not differ: the script fails when it does, which checks the specification's
rules against lasR on the cases where they agree.
"""

import argparse
import json
import math
import subprocess
import sys
import tempfile
from pathlib import Path

import numpy as np
from osgeo import gdal

sys.path.insert(0, str(Path(__file__).resolve().parent))
import golden  # noqa: E402  (las_header, FORMATS, unpack)

gdal.UseExceptions()

REPO = Path(__file__).resolve().parents[2]
CELLS = REPO / "tests" / "corpus" / "cells"
TESTDATA = REPO / "tests" / "data"
DATA = Path("/data")
BCTS = [DATA / "lasr" / "bcts" / f"bcts_{i}.laz" for i in range(1, 5)]
TOPO = [DATA / "lasr" / "Topography.las"]
CELL_LINES = [TESTDATA / "synthetic" / "edges" / "cell_lines.las"]
SCALES = [TESTDATA / "synthetic" / "edges" / "scales" / n
          for n in ("coarse.las", "fine.las")]
# Two rectangles of Megaplot.las, whose lower edge is that of the raster.
RIM = [(684850.0, 5017900.0, 684860.5, 5017919.0), (684860.5, 5017900.0, 684870.0, 5017919.0)]
CONIFER = [DATA / "lasr" / "MixedConifer.las"]
FOCAL_QUERY = (481280.0, 3812940.0, 481287.0, 3812947.0)
WINDOW = [TESTDATA / "synthetic" / "edges" / "window.las"]
L_SHAPE, L_SHAPE_NEGATIVE = (
    [TESTDATA / "synthetic" / "edges" / folder / f"{n}.las"
     for n in ("se", "ne", "nw")] for folder in ("l_shape", "l_shape_negative"))
MODE = ["V26"]
MOMENT = ["V44"]
CHUNKED = ["V1", "V8", "V21"]
WINDOWS = ["V21", "V161", "V162"]

# case: (output file, inputs, {band: identifiers, [] when no cell may differ},
# rule), or a list of them for a case of several files. Bands are those of the
# file, in order.
CASES = {
    "rasterize_bcts_max_1m": ("bcts_max_1m.tif", BCTS, {"max": ["V21"]}, "grid"),
    "rasterize_cell_lines_7m": (
        "cell_lines_7m.tif", CELL_LINES, {"count": ["V21"], "z_mean": ["V21"]}, "grid"),
    "rasterize_cell_lines_grid": (
        "cell_lines_grid.tif", CELL_LINES, {"count": ["V8"]}, "grid"),
    "rasterize_grid_chunks_streaming": (
        "bcts_grid_streaming.tif", BCTS, {"max": CHUNKED, "count": CHUNKED}, "grid"),
    "rasterize_all_metrics": (
        "topo_metrics_10m.tif", TOPO,
        {"z_median": [], "z_cv": [], "z_sum": [], "z_mode": MODE, "z_skew": MOMENT,
         "z_kurt": MOMENT, "z_p10": [], "i_median": [], "i_sum": [], "i_mode": MODE,
         "c_mode": MODE, "z_sd": []}, "grid"),
    "rasterize_metrics_sparse": (
        "example_sparse.tif", [TESTDATA / "lasr" / "Example.las"],
        {"count": [], "z_mean": [], "z_sd": [], "z_cv": [], "z_skew": MOMENT,
         "z_kurt": MOMENT, "z_median": [], "z_mode": MODE}, "grid"),
    "rasterize_vrt_empty": ("bcts_high.vrt", BCTS, {"max": ["V34"]}, "vrt"),
    # Merged rasters where the specification and lasR agree.
    "rasterize_streaming_metrics": (
        "topo_5m.tif", TOPO, {"max": [], "min": [], "count": [], "z_max": []}, "grid"),
    "rasterize_metrics": (
        "bcts_metrics_5m.tif", BCTS,
        {"z_mean": [], "z_sd": [], "i_mean": [], "z_p95": [], "z_above340": []},
        "grid"),
    "rasterize_grid_chunks": (
        "bcts_grid_7m.tif", BCTS, {"z_mean": [], "max": []}, "grid"),
    "rasterize_dsm": (
        "mixedconifer_dsm.tif", [DATA / "lasr" / "MixedConifer.las"], {"max": []}, "grid"),
    "rasterize_cell_lines_1m": (
        "cell_lines_1m.tif", CELL_LINES, {"max": [], "count": []}, "grid"),
    "rasterize_negative": (
        "negative_1m.tif", [TESTDATA / "synthetic" / "edges" / "negative.las"],
        {"max": [], "count": []}, "grid"),
    # Two files of other scales in chunks: the cells of the coordinates that the
    # files give, whatever chunk reads them (DM-29, D136).
    "rasterize_scales_chunks": (
        "scales_count.tif", SCALES, {"count": ["V8", "V160"]}, "grid"),
    # Windows (FX-15), in one chunk and in three.
    "rasterize_window": (
        "topo_window.tif", TOPO, {"z_mean": []}, ("window", 11.0)),
    "rasterize_window_whole": (
        "window_whole.tif", WINDOW, {"z_mean": []}, ("window", 12.0)),
    "rasterize_window_chunks": (
        "window_chunks.tif", WINDOW, {"z_mean": ["V161"]}, ("window", 12.0)),
    # Tiles around an empty corner, by file, by grid and in one chunk: the same
    # raster, whatever the chunks (DM-32, D142).
    "rasterize_l_shape": (
        "l_shape.tif", L_SHAPE, {"z_mean": ["V21"]}, "grid"),
    "rasterize_l_shape_negative": (
        "l_shape_negative.tif", L_SHAPE_NEGATIVE, {"z_mean": ["V8", "V21"]}, "grid"),
    "rasterize_l_shape_window": (
        "l_shape_window.tif", L_SHAPE, {"z_mean": WINDOWS}, ("window", 15.0)),
    "rasterize_l_shape_window_chunks": (
        "l_shape_window_chunks.tif", L_SHAPE, {"z_mean": WINDOWS}, ("window", 15.0)),
    "rasterize_l_shape_window_whole": (
        "l_shape_window_whole.tif", L_SHAPE, {"z_mean": []}, ("window", 15.0)),
    "rasterize_l_shape_negative_window": (
        "l_shape_negative_window.tif", L_SHAPE_NEGATIVE, {"z_mean": WINDOWS},
        ("window", 15.0)),
    "rasterize_l_shape_negative_window_whole": (
        "l_shape_negative_window_whole.tif", L_SHAPE_NEGATIVE, {"z_mean": []},
        ("window", 15.0)),
    # Rectangles, each writing the cells of its own region (DM-30).
    "rasterize_l_shape_window_queries": (
        "l_shape_window_queries.tif", L_SHAPE, {"z_mean": []},
        ("rectangles", 15.0, [(1011.0, 2023.0, 1014.0, 2031.0),
                              (1026.0, 2004.0, 1034.0, 2012.0)])),
    # Rectangles with a buffer of 10 m: the points of the queries on the south
    # edge of the raster are in its last row (DM-29), and lasR loses them.
    "rasterize_rectangles_rim": [
        ("rectangles_rim.tif", [DATA / "lasr" / "Megaplot.las"],
         {"max": ["V21"], "min": ["V21"], "count": ["V21"]}, ("rectangles", 1.0, RIM)),
        ("rectangles_rim_mean.tif", [DATA / "lasr" / "Megaplot.las"],
         {"z_mean": ["V21"]}, ("rectangles", 1.0, RIM))],
    "rasterize_rectangles_rim_streaming": (
        "rectangles_rim.tif", [DATA / "lasr" / "Megaplot.las"],
        {"max": ["V21"], "min": [], "count": ["V21"]},
        ("rectangles", 1.0, RIM, "first")),
    # A rectangle with a point of its buffer on the south line of its raster:
    # that point is in the cell beyond (DM-29).
    "rasterize_l_shape_query_edge": (
        "l_shape_query_edge.tif", L_SHAPE, {"z_mean": []},
        ("rectangles", 5.0, [(1001.0, 2023.0, 1009.0, 2031.0)])),
    # Circles: one that crosses the box of the file (V16 until lasR v0.23),
    # one whose disc holds that box.
    "rasterize_circle_edge": (
        "megaplot_circle_edge.tif", [DATA / "lasr" / "Megaplot.las"],
        {"z_mean": []}, ("circle", 684770.0, 5017900.0, 15.0, 10.0)),
    "rasterize_circle_covering": (
        "megaplot_circle_covering.tif", [DATA / "lasr" / "Megaplot.las"],
        {"z_mean": []}, ("circle", 684880.0, 5017890.0, 163.5, 10.0)),
    # The raster of a query, of its own points alone (DM-30), and focal with max
    # over discs of its cells (ST-10).
    "focal_small_cells": [
        ("max.tif", CONIFER, {"max": ["V21", "V368"]}, ("core", FOCAL_QUERY)),
        ("size_03.tif", CONIFER, {"max": ["V21", "V295"]},
         ("disc", 0.3, FOCAL_QUERY)),
        ("size_05.tif", CONIFER, {"max": ["V21"]}, ("disc", 0.5, FOCAL_QUERY))],
    # The raster of another case, in one chunk (ST-10).
    "pit_fill_chunks": (
        "filled.tif", [], {"max": ["V311"]}, ("case", "pit_fill_chm")),
    # That of a run that is not told to run its file alone (D457).
    "focal_load_raster_independent": (
        "mean.tif", [], {"mean": ["V481"]}, ("case", "focal_load_raster")),
}


def of_query(pts: dict, q: tuple) -> np.ndarray:
    """Which points lie in a rectangle, its edges included."""
    x, y = pts["x"], pts["y"]
    return (x >= q[0]) & (x <= q[2]) & (y >= q[1]) & (y <= q[3])


def disc_max(gt, shape, pts: dict, size: float, query: tuple) -> np.ndarray:
    """The highest point within the cells of a disc around each cell, those
    beyond the raster included, which lasR reads as its buffer. A point of the
    query on the outer lines of the raster is in its last cells (DM-29)."""
    r = gt[1]
    k = math.ceil(size / 2 / r)
    h, w = shape
    own, pts = of_query(pts, query), dict(pts)
    on_east = own & (snap((pts["x"] - gt[0]) / r) == w)
    on_south = own & (snap((gt[3] - pts["y"]) / r) == h)
    pts["x"] = np.where(on_east, pts["x"] - r / 2, pts["x"])
    pts["y"] = np.where(on_south, pts["y"] + r / 2, pts["y"])
    wide = (gt[0] - k * r, r, 0.0, gt[3] + k * r, 0.0, -r)
    (v,) = expected_grid(wide, (h + 2 * k, w + 2 * k), ["max"], pts)
    discs = [v[k + i:k + i + h, k + j:k + j + w] for i in range(-k, k + 1)
             for j in range(-k, k + 1)
             if (i * i + j * j) * r * r <= (size / 2) ** 2 * (1 + 1e-6)]
    return np.max(discs, 0)  # -9999, no data, is below every height


def catalog_box(paths: list) -> tuple:
    """xmin, ymin, xmax, ymax of the header bounds of the files."""
    boxes = []
    for path in paths:
        with open(path, "rb") as f:
            b = golden.las_header(f.read(375))["bounds"]
        boxes.append((b[0], b[1], b[3], b[4]))
    return (min(b[0] for b in boxes), min(b[1] for b in boxes),
            max(b[2] for b in boxes), max(b[3] for b in boxes))


def holds_clipped_box(circle, box) -> bool:
    """DM-19, as lasR since v0.23 (issue 147): whether the four corners of
    the box of the circle clipped to the catalog box lie strictly inside the
    circle (lasR's Circle::contains)."""
    _, xc, yc, radius, _ = circle
    x0, y0 = max(xc - radius, box[0]), max(yc - radius, box[1])
    x1, y1 = min(xc + radius, box[2]), min(yc + radius, box[3])
    if not (x0 < x1 and y0 < y1):
        return False
    return all((x - xc) ** 2 + (y - yc) ** 2 < radius ** 2
               for x in (x0, x1) for y in (y0, y1))


def points(paths: list, scratch: Path) -> dict:
    """x, y, z, intensity, classification, return number of every point of the files."""
    cols = {k: [] for k in ("x", "y", "z", "i", "c", "r")}
    for path in paths:
        data = path.read_bytes()
        h = golden.las_header(data)
        if h["compressed"]:
            las = scratch / (path.stem + ".las")
            subprocess.run(["laszip", "-i", str(path), "-o", str(las)], check=True,
                           capture_output=True)
            data = las.read_bytes()
            h = golden.las_header(data)
        fmt, length = h["point_format"], h["point_record_length"]
        n = h.get("point_count") or h["legacy_point_count"]
        fields = golden.FORMATS[fmt]
        extra = length - np.dtype(fields).itemsize
        dtype = np.dtype(fields + ([("_extra", f"V{extra}")] if extra else []))
        p = np.frombuffer(data, dtype=dtype, count=n, offset=h["offset_to_point_data"])
        u = golden.unpack(p, fmt)
        sc, of = h["scale"], h["offset"]
        cols["x"].append(of[0] + sc[0] * u["X"].astype(np.float64))
        cols["y"].append(of[1] + sc[1] * u["Y"].astype(np.float64))
        cols["z"].append(of[2] + sc[2] * u["Z"].astype(np.float64))
        cols["i"].append(u["Intensity"].astype(np.float64))
        cols["c"].append(u["Classification"].astype(np.float64))
        cols["r"].append(u["ReturnNumber"].astype(np.float64))
    return {k: np.concatenate(v) for k, v in cols.items()}


def snap(q: np.ndarray) -> np.ndarray:
    """DM-29: the nearest integer within 1e-6, else the floor."""
    n = np.round(q)
    return np.where(np.abs(q - n) <= 1e-6, n, np.floor(q)).astype(np.int64)


def percentile(v: np.ndarray, p: float) -> float:
    """FX-11: linear between the sorted values around h = p / 100 × (n − 1),
    with the rank computed in single precision, as lasR does."""
    v = np.sort(v)
    f32 = np.float32
    rank = float(f32(f32(p) / f32(100)) * f32(len(v) - 1) + f32(1))
    lo, hi = int(math.floor(rank)) - 1, int(math.ceil(rank)) - 1
    return v[lo] + (v[hi] - v[lo]) * (rank - math.floor(rank))


def metric(name: str, v: np.ndarray) -> float:
    """FX-11, computed in 64 bits; None is no-data."""
    n = len(v)
    if name == "max":
        return v.max()
    if name == "min":
        return v.min()
    if name == "count":
        return float(n)
    if name == "mean":
        return v.mean()
    if name == "sum":
        return v.sum()
    if name == "median":
        return percentile(v, 50)
    if name.startswith("p") and name[1:].isdigit():
        return percentile(v, float(name[1:]))
    if name.startswith("above"):
        return float((v > float(name[5:])).sum()) / n
    if name == "mode":  # the smallest of the most frequent values (FX-11)
        values, counts = np.unique(v, return_counts=True)
        return values[np.argmax(counts)]
    if n < 2:
        return None
    if name == "sd":
        return v.std(ddof=1)
    if name == "cv":
        m = v.mean()
        return None if m == 0 else v.std(ddof=1) / m
    if v.min() == v.max():  # equal values: no-data (FX-11, V56)
        return None
    d = v - v.mean()
    var = (d**2).mean()
    if name == "skew":
        return (d**3).mean() / var**1.5
    if name == "kurt":
        return (d**4).mean() / var**2
    raise ValueError(name)


def compute(band: str, cell: np.ndarray, pts: dict, ncells: int) -> np.ndarray:
    attr, fn = band.split("_", 1) if "_" in band else ("z", band)
    values = pts[attr]
    out = np.full(ncells, np.float32(-9999))
    order = np.argsort(cell, kind="stable")
    ids, v = cell[order], values[order]
    keys, starts = np.unique(ids, return_index=True)
    ends = np.append(starts[1:], len(ids))
    for k, a, b in zip(keys, starts, ends):
        r = metric(fn, v[a:b])
        if r is not None:
            out[k] = np.float32(r)
    return out


def differing(band: str, mine: np.ndarray, gold: np.ndarray) -> np.ndarray:
    nd_m, nd_g = mine == -9999, gold == -9999
    diff = nd_m != nd_g
    both = ~nd_m & ~nd_g
    if band in ("max", "min", "count", "z_max", "z_min"):
        diff |= both & (mine != gold)
    else:
        rel = np.abs(mine.astype(np.float64) - gold) / np.maximum(np.abs(gold), 1e-30)
        diff |= both & (rel > 1e-5)
    return diff


def read_raster(path: Path):
    ds = gdal.Open(str(path))
    gt = ds.GetGeoTransform()
    bands = [ds.GetRasterBand(i + 1).ReadAsArray().astype(np.float32)
             for i in range(ds.RasterCount)]
    return gt, bands


def expected_grid(gt, shape, bands: list, pts: dict, circle=None,
                  rects=None) -> list:
    h, w = shape
    x0, r, y1 = gt[0], gt[1], gt[3]
    x, y = pts["x"], pts["y"]
    keep = (x >= x0) & (x <= x0 + w * r) & (y <= y1) & (y >= y1 - h * r)
    if circle:
        _, xc, yc, radius, buffer = circle
        keep &= (x - xc) ** 2 + (y - yc) ** 2 <= (radius + buffer) ** 2  # DM-23
    # DM-29: on the outer lines, with queries, only the points of a query.
    query = np.ones(len(x), bool)
    if circle:
        query = (x - xc) ** 2 + (y - yc) ** 2 <= radius ** 2
    elif rects:
        query = np.any([(x >= q[0]) & (x <= q[2]) & (y >= q[1]) & (y <= q[3])
                        for q in rects], axis=0)
    keep &= query | ((snap((x - x0) / r) < w) & (snap((y1 - y) / r) < h))
    col = np.minimum(snap((x[keep] - x0) / r), w - 1)  # east outer edge
    row = np.minimum(snap((y1 - y[keep]) / r), h - 1)  # south outer edge
    sub = {k: v[keep] for k, v in pts.items()}
    out = [compute(b, row * w + col, sub, w * h).reshape(h, w) for b in bands]
    if circle:
        # DM-31: the window of the whole circle, without buffer cells and
        # without the catalog; the grid of DM-27 holds the box of the whole
        # circle, so cells outside the catalog are no-data.
        _, xc, yc, radius, _ = circle
        wx0 = golden_align(xc - radius, r)
        wy1 = golden_align(yc + radius, r, upper=True)
        nc = round((golden_align(xc + radius, r, upper=True) - wx0) / r)
        nr = round((wy1 - golden_align(yc - radius, r)) / r)
        c0, r0 = round((x0 - wx0) / r), round((wy1 - y1) / r)
        cc, rr = np.meshgrid(np.arange(w) + c0, np.arange(h) + r0)
        dist = np.sqrt(((cc - nc / 2) ** 2 + (rr - nr / 2) ** 2).astype(np.float32))
        masked = dist > np.float32(nc / 2)
        out = [np.where(masked, np.float32(-9999), o) for o in out]
    return out


def expected_window(gt, shape, bands: list, pts: dict, window: float) -> list:
    """FX-15: each point in every cell that the square around it meets, clipped
    to the grid."""
    h, w = shape
    x0, r, y1 = gt[0], gt[1], gt[3]
    half = (window - r) / 2
    x, y = pts["x"], pts["y"]
    c0 = np.maximum(np.floor((x - half - x0) / r).astype(np.int64), 0)
    c1 = np.minimum(np.floor((x + half - x0) / r).astype(np.int64), w - 1)
    r0 = np.maximum(np.floor((y1 - y - half) / r).astype(np.int64), 0)
    r1 = np.minimum(np.floor((y1 - y + half) / r).astype(np.int64), h - 1)
    cells, index = [], []
    for dc in range(int((c1 - c0).max()) + 1):
        for dr in range(int((r1 - r0).max()) + 1):
            keep = (c0 + dc <= c1) & (r0 + dr <= r1)
            cells.append(((r0 + dr) * w + c0 + dc)[keep])
            index.append(np.nonzero(keep)[0])
    cell, index = np.concatenate(cells), np.concatenate(index)
    sub = {k: v[index] for k, v in pts.items()}
    return [compute(b, cell, sub, w * h).reshape(h, w) for b in bands]


def written_by_boxes(gt, shape, boxes: list) -> np.ndarray:
    """DM-30: the cells that the chunks of rectangles write, those of the
    aligned box of each and those of its closed box (DM-29)."""
    h, w = shape
    x0, r, y1 = gt[0], gt[1], gt[3]
    out = np.zeros(shape, bool)
    for bx0, by0, bx1, by1 in boxes:
        c0, c1 = golden_align(bx0, r), golden_align(bx1, r, upper=True)
        r0, r1 = golden_align(by1, r, upper=True), golden_align(by0, r)
        sides = [round((c0 - x0) / r), round((c1 - x0) / r) - 1,
                 round((y1 - r0) / r), round((y1 - r1) / r) - 1]
        cell = [int(snap(np.float64(q))) for q in (
            (bx0 - x0) / r, (bx1 - x0) / r, (y1 - by1) / r, (y1 - by0) / r)]
        west, north = min(sides[0], cell[0]), min(sides[2], cell[2])
        east, south = max(sides[1], cell[1]), max(sides[3], cell[3])
        out[max(north, 0):south + 1, max(west, 0):east + 1] = True
    return out


def golden_align(v: float, r: float, upper: bool = False) -> float:
    """DM-28: round((v - r/2) / r) * r, plus r for an upper edge."""
    q = (v - r / 2) / r
    n = math.floor(q + 0.5) if q >= 0 else -math.floor(-q + 0.5)
    return n * r + (r if upper else 0)


def expected_vrt(gt, shape, out_dir: Path, vrt: Path):
    """The mosaic of the file of every chunk, in chunk order (IO-58).

    Returns None when its grid is not the grid of lasR's VRT: the cells of
    the two cannot be compared one by one, and the whole band differs.
    """
    tiles = [read_raster(t) for t in sorted(out_dir.glob(f"*_{vrt.stem}.tif"))]
    r = gt[1]
    x0 = min(t[0][0] for t in tiles)
    y1 = max(t[0][3] for t in tiles)
    x1 = max(t[0][0] + t[1][0].shape[1] * r for t in tiles)
    y0 = min(t[0][3] - t[1][0].shape[0] * r for t in tiles)
    h, w = round((y1 - y0) / r), round((x1 - x0) / r)
    if (h, w) != shape or (x0, y1) != (gt[0], gt[3]):
        return None
    mosaic = np.full((h, w), np.float32(-9999))
    for tgt, (band,) in tiles:
        c0, r0 = round((tgt[0] - x0) / r), round((y1 - tgt[3]) / r)
        sub = mosaic[r0 : r0 + band.shape[0], c0 : c0 + band.shape[1]]
        valid = band != -9999
        sub[valid] = band[valid]
    return [mosaic]


def case_cells(case_id: str, spec, runs: Path, scratch: Path) -> list:
    name, inputs, bands, rule = spec
    out_dir = runs / case_id / "out"
    gt, gold = read_raster(out_dir / name)
    shape = gold[0].shape
    if rule[0] == "disc":
        mine = [disc_max(gt, shape, points(inputs, scratch), rule[1], rule[2])]
    elif rule[0] == "core":
        pts = points(inputs, scratch)
        own = of_query(pts, rule[1])
        mine = expected_grid(gt, shape, list(bands), {k: v[own] for k, v in pts.items()})
    elif rule[0] == "case":
        mine = read_raster(runs / rule[1] / "out" / name)[1]
    elif rule == "vrt":
        mine = expected_vrt(gt, shape, out_dir, out_dir / name)
        if mine is None:
            ((band, ids),) = bands.items()
            return [{"ids": ids, "field": f"{name}#band:{band}", "cells": "all"}]
    else:
        pts = points(inputs, scratch)
        kind = rule[0] if isinstance(rule, tuple) else rule
        circle = rule if kind == "circle" else None
        if circle and holds_clipped_box(circle, catalog_box(inputs)):
            circle = None  # the clipped box, a rectangle: no mask (DM-19)
        if rule[3:] == ("first",):  # the filter keep_first() of the stage
            pts = {k: v[pts["r"] == 1] for k, v in pts.items()}
        if kind == "rectangles":
            # The buffer that holds every point of the cells written is read.
            box = catalog_box(inputs)
            rects = [(max(q[0], box[0]), max(q[1], box[1]),
                      min(q[2], box[2]), min(q[3], box[3])) for q in rule[2]]
            written = written_by_boxes(gt, shape, rects)
            mine = [np.where(written, m, np.float32(-9999)) for m in
                    (expected_window(gt, shape, list(bands), pts, rule[1])
                     if rule[1] > gt[1] else
                     expected_grid(gt, shape, list(bands), pts, rects=rects))]
        elif kind == "window":
            mine = expected_window(gt, shape, list(bands), pts, rule[1])
        else:
            mine = expected_grid(gt, shape, list(bands), pts, circle)
    entries = []
    for (band, ids), m, g in zip(bands.items(), mine, gold):
        cells = [[int(r), int(c)] for r, c in np.argwhere(differing(band, m, g))]
        if cells and not ids:
            raise SystemExit(f"{case_id} {band}: {len(cells)} cells differ: {cells[:10]}")
        if ids:
            entries.append({"ids": ids, "field": f"{name}#band:{band}", "cells": cells})
    return entries


def main() -> int:
    parser = argparse.ArgumentParser(description=__doc__.splitlines()[0])
    parser.add_argument("--runs", default="/runs", help="directory of runs")
    parser.add_argument("--check", action="store_true", help="change nothing")
    args = parser.parse_args()
    runs = Path(args.runs)
    changed = []
    with tempfile.TemporaryDirectory() as tmp:
        for case_id, specs in CASES.items():
            specs = specs if isinstance(specs, list) else [specs]
            entries = [e for spec in specs
                       for e in case_cells(case_id, spec, runs, Path(tmp))]
            path = CELLS / f"{case_id}.json"
            if not entries:
                continue
            text = json.dumps(entries) + "\n"
            if not path.exists() or path.read_text("utf-8") != text:
                changed.append(case_id)
                if not args.check:
                    CELLS.mkdir(exist_ok=True)
                    path.write_text(text, encoding="utf-8")
            counts = ", ".join(
                f"{e['field']}: {e['cells'] if e['cells'] == 'all' else len(e['cells'])}"
                for e in entries
            )
            print(f"{case_id}: {counts}")
    if args.check and changed:
        print("out of date: " + ", ".join(changed), file=sys.stderr)
        return 1
    return 0


if __name__ == "__main__":
    sys.exit(main())
