"""Calls whose JSON is that of pylasr, and those that only lasrust has.

    python cases.py <module> <commit> [<file>]

writes what a module, `pylasr`, makes of each call to a file, pylasr.json beside this one:
of those in PYLASR the module of lasR, and of those in FORK that of `devakellc/lasR`, whose
other stages lasR does not have. tools/bindings/pylasr.sh does it with both."""

import importlib
import json
import sys
from pathlib import Path

GOLDEN = Path(__file__).with_name("pylasr.json")

# Each stage with its defaults, and with another value for every argument.
PYLASR = """
reader_coverage()
reader_coverage(["Classification == 2", "Z > 3"], "xyz", 3)
reader_circles([1.5, 2], [3, 4], [5])
reader_circles([1.5, 2], [3, 4], [5, 6], ["Z > 3"], "xyz", 0)
reader_rectangles([1], [2], [3], [4])
reader_rectangles([1, 5], [2, 6], [3, 7], [4, 8], ["Z > 3"], "xyz", 2)
add_attribute("float", "HAG", "Height above ground")
add_attribute("int", "HAG", "Height above ground", 0.01, 5)
add_rgb()
edit_attribute(["Z > 3"], "UserData")
edit_attribute(["Z > 3"], "UserData", 7)
remove_attribute("Intensity")
remove_attributes(["Intensity", "gpstime"])
keep_attributes(["Intensity", "gpstime"])
remove_rgb()
classify_with_sor()
classify_with_sor(10, 3, 7)
classify_with_ipf()
classify_with_ipf(2.5, 3, 7)
classify_with_ivf()
classify_with_ivf(3.0, 4, 7)
classify_with_ivf([3.0, 4.0, 5.0], 4, 7, ["Z > 3"])
classify_with_csf()
classify_with_csf(True, 0.4, 0.6, 1, 400, 0.5, 9, ["Z > 3"])
classify_with_ptd()
classify_with_ptd(20, 25, 2, 0.5, 9, ["Z > 3"])
geometry_features(8, 0)
geometry_features(8, 2.5, "Ean", True)
delete_points(["Z > 3"])
filter_with_grid(2)
filter_with_grid(2, "max", ["Z > 3"])
sampling_voxel()
sampling_voxel(3, ["Z > 3"], "random", 100)
sampling_pixel()
sampling_pixel(3, ["Z > 3"], "max", "Intensity", 100)
sampling_poisson()
sampling_poisson(3, ["Z > 3"], 100)
sort_points()
sort_points(False)
triangulate()
triangulate(50, ["Z > 3"], "tin.geojson", "Intensity")
hull()
hull("hulls.geojson")
(t := triangulate()) + hull_triangulation(t)
(t := triangulate()) + hull_triangulation(t, "hulls.geojson")
rasterize(1, 2)
rasterize(1, 2, ["z_mean", "i_max"], ["Z > 3"], "chm.tif", -1)
(t := triangulate()) + rasterize_triangulation(t, 2)
(t := triangulate()) + rasterize_triangulation(t, 2, "dtm.tif")
dtm(2, "dtm.tif")
dsm(2, "dsm.tif")
spikefree()
spikefree(1, 2, 0.4, ["Z > 3"], "chm.tif")
(r := rasterize(1, 1)) + focal(r, 3)
(r := rasterize(1, 1)) + focal(r, 3, "max", "smooth.tif")
(r := rasterize(1, 1)) + pit_fill(r)
(r := rasterize(1, 1)) + pit_fill(r, 5, 0.2, -0.2, 7, 1, "filled.tif")
load_raster("dtm.tif")
load_raster("dtm.tif", 2)
local_maximum(5)
local_maximum(5, 3, ["Z > 3"], "tops.geojson", "HAG", True, "top", [3, 4, 5], 2, 1)
(r := rasterize(1, 1)) + local_maximum_raster(r, 5)
(r := rasterize(1, 1)) + local_maximum_raster(r, 5, 3, ["Z > 3"], "tops.geojson", [3, 4], 2, 1)
(r := rasterize(1, 1)) + (m := local_maximum_raster(r, 5)) + region_growing(r, m)
(r := rasterize(1, 1)) + (m := local_maximum(5)) + region_growing(r, m, 3, 0.4, 0.5, 15, "c.tif")
load_matrix([1, 0, 0, 5, 0, 1, 0, 6, 0, 0, 1, 7, 0, 0, 0, 1])
load_matrix([2, 0, 0, 5, 0, 1, 0, 6, 0, 0, 1, 7, 0, 0, 0, 1], False)
(t := triangulate()) + transform_with(t)
add_attribute("int", "HAG", "") + (r := rasterize(1, 1)) + transform_with(r, "=", "HAG", False)
set_crs(26917)
set_crs("EPSG:26917")
info()
summarise()
summarise(1, 10, ["z_mean", "count"], ["Z > 3"])
stop_if_outside(1, 2, 3, 4)
stop_if_chunk_id_below(3)
nothing()
nothing(True, True, True)
write_las("points.laz")
write_las("points.laz", ["Z > 3"], True, 4, 6)
write_copc("points.copc.laz")
write_copc("points.copc.laz", ["Z > 3"], True, 5, "normal")
write_vpc("points.vpc")
write_vpc("points.vpc", True, True)
write_lax()
write_lax(True, True)
(r := rasterize(1, 1)) + write_cog(r, "chm.tif")
(r := rasterize(1, 1)) + write_cog(r, "chm.tif", "average")
""".strip().splitlines()

FORK = """
reader_polygons("POLYGON ((0 0, 9 0, 9 9, 0 0))", ["Z > 3"], "xyz", 2)
keep_latest()
keep_latest(2, 60, "UserData", ["Z > 3"])
multichm()
multichm(2, 5, 3, 0.4, 2, 4, True, ["Z > 3"], "t.fgb", [3, 4], 2, 1, 6, 1, 3, 4, True, 0.5, "zrep")
(r := rasterize(1, 1)) + (m := multichm()) + random_walker(r, m)
(r := rasterize(1, 1)) + (m := multichm()) + random_walker(r, m, 3, 0.5, 15, 10, "crowns.tif")
transform_crs(26917)
transform_crs("EPSG:26917+5703")
""".strip().splitlines()

# What pylasr does not have.
OURS = """
callback(len, "zt", (1,), True, True)
classify_with_sor(filter="Z > 3")
classify_with_ipf(filter="Z > 3")
classify_with_csf(rigidness=3)
classify_with_ptd(max_iter=10, buffer_size=20)
geometry_features(8, 0, "n", filter="Z > 3")
write_las("points.laz", gps_time_type="week")
write_copc("p.copc.laz", max_extra_depth=2, max_points_per_chunk=500, bbox=[0, 0, 0, 9, 9, 9])
(m := local_maximum(5)) + neighborhood_metrics(m, "count", 8, 2, "t.geojson", "Z > 3")
""".strip().splitlines()


def made(call, module):
    """The stages, each `uid` the number of its stage, behind the reader."""
    names = {name: getattr(module, name) for name in dir(module) if not name.startswith("__")}
    pipeline = eval(call, names)
    path = Path(pipeline.write_json())
    try:
        text = path.read_text(encoding="utf-8")
    finally:
        path.unlink()
    for number, stage in enumerate(json.loads(text)["pipeline"], 1):
        text = text.replace(stage["uid"], f"stage {number}")
    return json.loads(text)


def main():
    module, commit, *file = sys.argv[1:]
    module, path = importlib.import_module(module), Path(file[0]) if file else GOLDEN
    golden = json.loads(path.read_text(encoding="utf-8")) if path.exists() else {}
    fork = hasattr(module, "keep_latest")
    for call in FORK if fork else PYLASR:
        golden[call] = made(call, module)["pipeline"]
    golden["fork" if fork else "lasR"] = commit
    text = json.dumps(golden, indent=1, sort_keys=True, ensure_ascii=False)
    path.write_text(text + "\n", encoding="utf-8")


if __name__ == "__main__":
    main()
