"""The stages, by the names and with the defaults of pylasr, whose defaults are not always
those of the engine. docs/pipelines.md has what each does and what its keys mean."""

from __future__ import annotations

import os
from collections.abc import Callable, Iterable, Sequence
from importlib.util import find_spec
from typing import Any, Literal, TypeAlias, overload

from ._pipeline import Pipeline, new_stage
from ._run import StrPath, headers

__all__ = [
    "add_attribute",
    "add_rgb",
    "callback",
    "classify_with_csf",
    "classify_with_ipf",
    "classify_with_ivf",
    "classify_with_ptd",
    "classify_with_sor",
    "delete_points",
    "dsm",
    "dtm",
    "edit_attribute",
    "filter_with_grid",
    "focal",
    "geometry_features",
    "hull",
    "hull_triangulation",
    "info",
    "keep_attributes",
    "keep_latest",
    "load_matrix",
    "load_raster",
    "local_maximum",
    "local_maximum_raster",
    "multichm",
    "neighborhood_metrics",
    "nothing",
    "pit_fill",
    "random_walker",
    "rasterize",
    "rasterize_triangulation",
    "reader_circles",
    "reader_coverage",
    "reader_polygons",
    "reader_rectangles",
    "region_growing",
    "remove_attribute",
    "remove_attributes",
    "remove_rgb",
    "sampling_pixel",
    "sampling_poisson",
    "sampling_voxel",
    "set_crs",
    "sort_points",
    "spikefree",
    "stop_if_chunk_id_below",
    "stop_if_outside",
    "summarise",
    "transform_crs",
    "transform_with",
    "triangulate",
    "write_cog",
    "write_copc",
    "write_las",
    "write_lax",
    "write_vpc",
]

#: A condition such as "Classification == 2", or several that a point has to meet.
Filter: TypeAlias = "str | Sequence[str]"
#: A pipeline of one stage, or the `uid` of a stage.
Connect: TypeAlias = "Pipeline | str"

# What pylasr writes for "at random, whatever the number of points".
_SHUFFLE = 2**31 - 1
_DENSITY = {"sparse": 64, "normal": 128, "dense": 256, "denser": 512}


def _texts(value: Filter) -> list[str]:
    several = [value] if isinstance(value, str) else value
    return [text for text in several if text]


def _numbers(value: float | Sequence[float]) -> list[float]:
    # An array of NumPy is no Sequence, and its numbers are not all of `float`.
    return list(value) if hasattr(value, "__len__") else [value]  # type: ignore[arg-type]


def _uid(connect: Connect) -> str:
    if isinstance(connect, str):
        return connect
    if not isinstance(connect, Pipeline):
        raise TypeError("a stage to connect to is a Pipeline or a uid")
    if len(connect) != 1:
        raise ValueError(
            f"a stage to connect to is one stage, and this pipeline has {len(connect)}: "
            "take one of them by its index, such as pipeline[-1]"
        )
    uid: str = connect._stages[0]["uid"]
    return uid


def _stage(algoname: str, *, filter: Filter = (), ofile: StrPath = "", **keys: Any) -> Pipeline:
    """Keys that are None are left out, so that the engine has its own default. `class_` is
    `class`, a word of Python."""
    given = {key.rstrip("_"): value for key, value in keys.items() if value is not None}
    output = os.fspath(ofile)
    return Pipeline([new_stage(algoname, **{"output": output, "filter": _texts(filter), **given})])


def _table(ws_lut: Sequence[float], ws_lut_min: float, ws_lut_step: float) -> dict[str, Any]:
    if len(ws_lut) == 0:
        return {}
    return {"ws_lut": list(ws_lut), "ws_lut_min": ws_lut_min, "ws_lut_step": ws_lut_step}


def _crs(crs: int | str) -> dict[str, Any]:
    if isinstance(crs, str):
        return {"epsg": 0, "wkt": crs}
    return {"epsg": crs, "wkt": ""}


def _depth(filter: Filter, depth: int) -> list[str]:
    return _texts(filter) + ([f"-depth {depth}"] if depth >= 0 else [])


# Readers


def reader_coverage(filter: Filter = (), select: str = "*", depth: int = -1) -> Pipeline:
    """Reads all points. `depth` is the deepest level of a COPC file or an EPT dataset, -1 for
    all. `select` has no effect here and in the other readers; pylasr has it."""
    return _stage("reader", filter=_depth(filter, depth))


def reader_circles(
    xc: Sequence[float],
    yc: Sequence[float],
    r: float | Sequence[float],
    filter: Filter = (),
    select: str = "*",
    depth: int = -1,
) -> Pipeline:
    """Reads the points in discs. One radius is that of all."""
    radius = _numbers(r)
    if len(radius) == 1:
        radius *= len(xc)
    if not len(xc) == len(yc) == len(radius):
        raise ValueError("xc, yc and r differ in length")
    return _stage(
        "reader", filter=_depth(filter, depth), xcenter=list(xc), ycenter=list(yc), radius=radius
    )


def reader_rectangles(
    xmin: Sequence[float],
    ymin: Sequence[float],
    xmax: Sequence[float],
    ymax: Sequence[float],
    filter: Filter = (),
    select: str = "*",
    depth: int = -1,
) -> Pipeline:
    """Reads the points in rectangles."""
    if not len(xmin) == len(ymin) == len(xmax) == len(ymax):
        raise ValueError("xmin, ymin, xmax and ymax differ in length")
    return _stage(
        "reader",
        filter=_depth(filter, depth),
        xmin=list(xmin),
        ymin=list(ymin),
        xmax=list(xmax),
        ymax=list(ymax),
    )


def reader_polygons(aoi: Any, filter: Filter = (), select: str = "*", depth: int = -1) -> Pipeline:
    """Reads the points in polygons, one chunk for each. `aoi` is WKT, an object with a `wkt`
    such as a geometry of shapely, or lists of coordinates: the rings of a polygon, or the
    polygons of a multipolygon."""
    return _stage("reader", filter=_depth(filter, depth), aoi=_wkt(aoi))


def _wkt(aoi: Any) -> str:
    if hasattr(aoi, "wkt"):
        aoi = aoi.wkt
    if not isinstance(aoi, str):
        levels, inner = 0, aoi
        while not isinstance(inner, str) and hasattr(inner, "__len__"):
            if len(inner) == 0:
                break
            levels, inner = levels + 1, inner[0]
        if levels == 3:
            aoi = "POLYGON " + _rings(aoi)
        elif levels == 4:
            aoi = f"MULTIPOLYGON ({', '.join(map(_rings, aoi))})"
        else:
            raise ValueError(
                "aoi is WKT, a geometry, the rings of a polygon (lists 3 levels deep) or the "
                f"polygons of a multipolygon (4), and not lists {levels} levels deep"
            )
    if not aoi:
        raise ValueError("aoi is empty")
    return str(aoi)


def _rings(rings: Any) -> str:
    texts = (", ".join(f"{float(p[0])!r} {float(p[1])!r}" for p in ring) for ring in rings)
    return f"({', '.join(f'({text})' for text in texts)})"


# The points in Python


def callback(
    fun: Callable[..., Any],
    expose: str | Sequence[str] = "xyz",
    args: Sequence[Any] | None = None,
    drop_buffer: bool = False,
    no_las_update: bool = False,
) -> Pipeline:
    """Calls `fun` with the points of each chunk: a dict with a NumPy array for each attribute,
    by its name, such as "X", "Intensity" or "gpstime". All are of the type float64, flags as 0
    and 1. An attribute that the points do not have is not in it.

    Args:
        fun: The function. It is called on the thread that runs the pipeline, for one chunk
            at a time and in any order of the chunks, also for a chunk without points. An
            exception from it stops the run.
        expose: The attributes, by letters: x, y, z, i intensity, t gpstime, r return number,
            n number of returns, c class, a scan angle, u user data, p point source ID, R, G,
            B, N near infrared, C scanner channel, 1 to 9 for the first extra attributes, E
            for all of these, * for all there are. Or a list of names.
        args: More arguments for `fun`, behind the points.
        drop_buffer: Without the points of the buffer.
        no_las_update: Take a dict that `fun` returns as a value like any other. In pylasr
            a dict without this changes the points, which cannot be done here: it is an error.

    What `fun` returns is in the `data` of the result, as `{"callback": [...]}` with a value
    for each chunk, in the order of the chunks. There is no such element when it returned None
    for all. NumPy has to be installed."""
    if not callable(fun):
        raise TypeError("fun is not a function")
    if not isinstance(args, (tuple, list, type(None))):
        raise TypeError("args is a tuple or a list")
    if find_spec("numpy") is None:
        raise ImportError("callback gives the points as arrays of NumPy: pip install numpy")

    more = tuple(args or ())

    def checked(data: dict[str, Any]) -> Any:
        value = fun(data, *more)
        if not no_las_update and hasattr(value, "keys"):
            raise TypeError(
                "the function of a callback returned a dict, and lasrust cannot change the "
                "points by it: pass no_las_update=True to have it as a value"
            )
        return value

    given = expose if isinstance(expose, str) else list(expose)
    return _stage("callback", fun=checked, expose=given, drop_buffer=drop_buffer)


# Attributes


def add_attribute(
    data_type: str, name: str, description: str, scale: float = 1.0, offset: float = 0.0
) -> Pipeline:
    """Adds an attribute, 0 for all points. `data_type` is "uchar", "char", "ushort", "short",
    "uint", "int", "uint64", "int64", "float" or "double"."""
    return _stage(
        "add_attribute",
        data_type=data_type,
        name=name,
        description=description,
        scale=scale,
        offset=offset,
    )


def add_rgb() -> Pipeline:
    """Adds the attributes R, G and B."""
    return _stage("add_rgb")


def edit_attribute(filter: Filter = (), attribute: str = "", value: float = 0.0) -> Pipeline:
    """Sets an attribute of the points that match."""
    return _stage("edit_attribute", filter=filter, attribute=attribute, value=value)


def remove_attribute(name: str) -> Pipeline:
    """Removes an attribute."""
    return _stage("remove_attribute", name=name)


def remove_attributes(names: Sequence[str]) -> Pipeline:
    """Removes several attributes."""
    return _stage("remove_attributes", names=_texts(names))


def keep_attributes(names: Sequence[str]) -> Pipeline:
    """Removes all attributes but these and the coordinates."""
    return _stage("remove_attributes", keep=_texts(names))


def remove_rgb() -> Pipeline:
    """Removes the attributes R, G and B."""
    return _stage("remove_rgb")


# Classes


def classify_with_sor(
    k: int = 8, m: float = 6, classification: int = 18, filter: Filter = ()
) -> Pipeline:
    """Finds noise: points further from their `k` neighbours than is usual, by `m` standard
    deviations."""
    return _stage("classify_with_sor", filter=filter, k=k, m=m, class_=classification)


def classify_with_ipf(
    r: float = 1.0, n: int = 0, classification: int = 18, filter: Filter = ()
) -> Pipeline:
    """Finds noise: points with at most `n` others within `r`."""
    return _stage("classify_with_ipf", filter=filter, radius=r, n=n, class_=classification)


def classify_with_ivf(
    res: float | Sequence[float] = 5.0,
    n: int = 6,
    classification: int = 18,
    filter: Filter = (),
) -> Pipeline:
    """Finds noise: voxels with fewer than `n` points in and around them. `res` is their side,
    or that along X, Y and Z."""
    sides = _numbers(res)
    if len(sides) == 1:
        sides *= 3
    if len(sides) != 3:
        raise ValueError("res is one side, or three")
    return _stage(
        "classify_with_ivf",
        filter=filter,
        res_x=sides[0],
        res_y=sides[1],
        res_z=sides[2],
        n=n,
        class_=classification,
    )


def classify_with_csf(
    slope_smooth: bool = False,
    class_threshold: float = 0.5,
    cloth_resolution: float = 0.5,
    rigidness: int = 1,
    iterations: int = 500,
    time_step: float = 0.65,
    classification: int = 2,
    filter: Filter = (),
) -> Pipeline:
    """Finds the ground, by a cloth that falls on it from below. Unlike in pylasr, `rigidness`
    counts: there it is always 1."""
    return _stage(
        "classify_with_csf",
        filter=filter,
        slope_smooth=slope_smooth,
        class_threshold=class_threshold,
        cloth_resolution=cloth_resolution,
        rigidness=rigidness,
        iterations=iterations,
        time_step=time_step,
        class_=classification,
    )


def classify_with_ptd(
    res: float = 10,
    angle: float = 20,
    distance: float = 3,
    spacing: float = 0.25,
    classification: int = 2,
    filter: Filter = (),
    *,
    max_iter: int = 50,
    buffer_size: float | None = None,
) -> Pipeline:
    """Finds the ground, by triangles that get denser. `res` has to be larger than the largest
    building. The defaults are those of pylasr and not of the engine, which has 50 for `res`,
    30 for `angle` and 1 for `distance`."""
    return _stage(
        "classify_with_ptd",
        filter=filter,
        distance=distance,
        angle=angle,
        res=res,
        spacing=spacing,
        max_iter=max_iter,
        buffer_size=buffer_size,
        class_=classification,
    )


def geometry_features(
    k: int, r: float, features: str = "", always_up: bool = False, filter: Filter = ()
) -> Pipeline:
    """Records how the `k` nearest points within `r` lie, 0 for any number or any distance.
    `features` are letters, "*" for all."""
    return _stage("svd", filter=filter, k=k, r=r, features=features, always_up=always_up)


# Fewer points


def delete_points(filter: Filter = ()) -> Pipeline:
    """Deletes the points that match."""
    if not _texts(filter):
        raise ValueError("delete_points needs a filter: without one it would delete all points")
    return _stage("filter", filter=filter)


def filter_with_grid(
    res: float, operation: Literal["min", "max"] = "min", filter: Filter = ()
) -> Pipeline:
    """Keeps the lowest or the highest point of each cell."""
    return _stage("filter_grid", filter=filter, res=res, operator=operation)


def keep_latest(
    res: float = 5.0, window: float = 3600.0, use_attribute: str = "gpstime", filter: Filter = ()
) -> Pipeline:
    """Keeps the last acquisition where several overlap."""
    return _stage("keep_latest", filter=filter, res=res, window=window, use_attribute=use_attribute)


def sampling_voxel(
    res: float = 2.0,
    filter: Filter = (),
    method: Literal["random"] = "random",
    shuffle_size: int = _SHUFFLE,
) -> Pipeline:
    """Keeps one point of each voxel."""
    return _stage(
        "sampling_voxel", filter=filter, res=res, method=method, shuffle_size=shuffle_size
    )


def sampling_pixel(
    res: float = 2.0,
    filter: Filter = (),
    method: Literal["random", "min", "max"] = "random",
    use_attribute: str = "Z",
    shuffle_size: int = _SHUFFLE,
) -> Pipeline:
    """Keeps one point of each cell: any, or that with the lowest or the highest value."""
    return _stage(
        "sampling_pixel",
        filter=filter,
        res=res,
        method=method,
        use_attribute=use_attribute,
        shuffle_size=shuffle_size,
    )


def sampling_poisson(
    distance: float = 2.0, filter: Filter = (), shuffle_size: int = _SHUFFLE
) -> Pipeline:
    """Keeps points that are no nearer to each other than this."""
    return _stage("sampling_poisson", filter=filter, distance=distance, shuffle_size=shuffle_size)


def sort_points(spatial: bool = True) -> Pipeline:
    """Puts points that are near each other one after the other."""
    return _stage("sort", spatial=spatial)


# Triangles and rasters


def triangulate(
    max_edge: float = 0.0, filter: Filter = (), ofile: StrPath = "", use_attribute: str = "Z"
) -> Pipeline:
    """Joins the points to triangles, with no edge longer than `max_edge`, 0 for any."""
    return _stage(
        "triangulate", filter=filter, ofile=ofile, max_edge=max_edge, use_attribute=use_attribute
    )


def hull(ofile: StrPath = "") -> Pipeline:
    """The outline of each chunk."""
    return _stage("hulls", ofile=ofile)


def hull_triangulation(connect_uid: Connect, ofile: StrPath = "") -> Pipeline:
    """The outline of the triangles of a `triangulate`."""
    return _stage("hulls", ofile=ofile, connect=_uid(connect_uid))


def rasterize(
    res: float,
    window: float,
    operators: str | Sequence[str] = ("max",),
    filter: Filter = (),
    ofile: StrPath = "",
    default_value: float = -99999.0,
) -> Pipeline:
    """A raster of metrics, a band for each, of the points in a square of the side `window`
    around the centre of each cell."""
    return _stage(
        "rasterize",
        filter=filter,
        ofile=ofile,
        res=res,
        window=window,
        method=_texts(operators),
        default_value=None if default_value == -99999 else default_value,
    )


def rasterize_triangulation(connect_uid: Connect, res: float, ofile: StrPath = "") -> Pipeline:
    """A raster of the triangles of a `triangulate`."""
    return _stage("rasterize", ofile=ofile, res=res, connect=_uid(connect_uid))


def dtm(resolution: float, ofile: StrPath) -> Pipeline:
    """A terrain model of the ground and water points, of the classes 2 and 9: two stages."""
    tin = triangulate(0.0, "Classification %in% 2 9")
    return tin + rasterize_triangulation(tin, resolution, ofile)


def dsm(resolution: float, ofile: StrPath) -> Pipeline:
    """A surface model: the highest point of each cell."""
    return rasterize(resolution, resolution, "max", ofile=ofile)


def spikefree(
    res: float = 0.5,
    freeze_distance: float = 1.0,
    height_buffer: float = 0.5,
    filter: Filter = (),
    ofile: StrPath = "",
) -> Pipeline:
    """A canopy model without pits. The defaults are those of pylasr and not of the engine,
    which has 1 for `res` and 0.5 for `freeze_distance`."""
    return _stage(
        "spikefree",
        filter=filter,
        ofile=ofile,
        res=res,
        freeze_distance=freeze_distance,
        height_buffer=height_buffer,
    )


def focal(
    connect_uid: Connect,
    size: float,
    fun: Literal["mean", "median", "min", "max", "sum"] = "mean",
    ofile: StrPath = "",
) -> Pipeline:
    """Smooths a raster by a circle with the diameter `size`."""
    return _stage("focal", ofile=ofile, connect=_uid(connect_uid), size=size, fun=fun)


def pit_fill(
    connect_uid: Connect,
    lap_size: int = 3,
    thr_lap: float = 0.1,
    thr_spk: float = -0.1,
    med_size: int = 3,
    dil_radius: int = 0,
    ofile: StrPath = "",
) -> Pipeline:
    """Fills the pits of a canopy model."""
    return _stage(
        "pit_fill",
        ofile=ofile,
        connect=_uid(connect_uid),
        lap_size=lap_size,
        thr_lap=thr_lap,
        thr_spk=thr_spk,
        med_size=med_size,
        dil_radius=dil_radius,
    )


def load_raster(file: StrPath, band: int = 1) -> Pipeline:
    """Reads a GeoTIFF, here or on a server, for later stages."""
    return _stage("load_raster", file=os.fspath(file), band=band)


# Trees


def local_maximum(
    ws: float,
    min_height: float = 2.0,
    filter: Filter = (),
    ofile: StrPath = "",
    use_attribute: str = "Z",
    record_attributes: bool = False,
    store_in_attributes: str = "",
    ws_lut: Sequence[float] = (),
    ws_lut_min: float = 0.0,
    ws_lut_step: float = 0.5,
) -> Pipeline:
    """Finds the tops of trees: points with no higher one in a window of the diameter `ws`, or
    of one from the table `ws_lut` by the height."""
    return _stage(
        "local_maximum",
        filter=filter,
        ofile=ofile,
        ws=ws,
        min_height=min_height,
        use_attribute=use_attribute,
        record_attributes=record_attributes,
        store_in_attribute=store_in_attributes,
        **_table(ws_lut, ws_lut_min, ws_lut_step),
    )


def local_maximum_raster(
    connect_uid: Connect,
    ws: float,
    min_height: float = 2.0,
    filter: Filter = (),
    ofile: StrPath = "",
    ws_lut: Sequence[float] = (),
    ws_lut_min: float = 0.0,
    ws_lut_step: float = 0.5,
) -> Pipeline:
    """Finds the tops of trees in a raster. The engine refuses a `filter`, which cannot choose
    cells; pylasr has it."""
    return _stage(
        "local_maximum",
        filter=filter,
        ofile=ofile,
        connect=_uid(connect_uid),
        ws=ws,
        min_height=min_height,
        **_table(ws_lut, ws_lut_min, ws_lut_step),
    )


def multichm(
    res: float = 1.0,
    ws: float = 3.0,
    min_height: float = 2.0,
    layer_thickness: float = 0.5,
    dist_2d: float = 3.0,
    dist_3d: float = 5.0,
    use_max: bool = False,
    filter: Filter = (),
    ofile: StrPath = "",
    ws_lut: Sequence[float] = (),
    ws_lut_min: float = 0.0,
    ws_lut_step: float = 0.5,
    depth_max: float = 0.0,
    near_2d: float = 0.0,
    zmin: float = 0.0,
    zmin_surface: float = 0.0,
    lit_union: bool = False,
    cover_min: float = -1.0,
    report: Literal["z", "zrep"] = "z",
) -> Pipeline:
    """Finds the tops of trees in the layers of a canopy, those under higher crowns too."""
    return _stage(
        "multichm",
        filter=filter,
        ofile=ofile,
        res=res,
        ws=ws,
        min_height=min_height,
        layer_thickness=layer_thickness,
        dist_2d=dist_2d,
        dist_3d=dist_3d,
        use_max=use_max,
        depth_max=depth_max,
        near_2d=near_2d,
        zmin=zmin,
        zmin_surface=zmin_surface,
        lit_union=lit_union,
        cover_min=cover_min,
        report=report,
        **_table(ws_lut, ws_lut_min, ws_lut_step),
    )


def region_growing(
    connect_uid_raster: Connect,
    connect_uid_seeds: Connect,
    th_tree: float = 2.0,
    th_seed: float = 0.45,
    th_cr: float = 0.55,
    max_cr: float = 20.0,
    ofile: StrPath = "",
) -> Pipeline:
    """Finds the crowns of trees in a raster, from their tops."""
    return _stage(
        "region_growing",
        ofile=ofile,
        connect1=_uid(connect_uid_raster),
        connect2=_uid(connect_uid_seeds),
        th_tree=th_tree,
        th_seed=th_seed,
        th_cr=th_cr,
        max_cr=max_cr,
    )


def random_walker(
    connect_uid_raster: Connect,
    connect_uid_seeds: Connect,
    th_tree: float = 2.0,
    th_cr: float = 0.55,
    max_cr: float = 20.0,
    beta: float = 1.0,
    ofile: StrPath = "",
) -> Pipeline:
    """Finds the crowns of trees in another way."""
    return _stage(
        "random_walker",
        ofile=ofile,
        connect1=_uid(connect_uid_raster),
        connect2=_uid(connect_uid_seeds),
        th_tree=th_tree,
        th_cr=th_cr,
        max_cr=max_cr,
        beta=beta,
    )


def neighborhood_metrics(
    connect_uid: Connect,
    metrics: str | Sequence[str],
    k: int = 0,
    r: float = 0.0,
    ofile: StrPath = "",
    filter: Filter = (),
) -> Pipeline:
    """Metrics of the points around each tree."""
    return _stage(
        "neighborhood_metrics",
        filter=filter,
        ofile=ofile,
        connect=_uid(connect_uid),
        metrics=_texts(metrics),
        k=k,
        r=r,
    )


# Coordinates


def load_matrix(matrix: Sequence[float], check: bool = True) -> Pipeline:
    """A matrix for `transform_with`: its 16 numbers, row after row."""
    if len(matrix) != 16:
        raise ValueError("matrix is 16 numbers, row after row")
    return _stage("load_matrix", matrix=list(matrix), check=check)


def transform_with(
    connect_uid: Connect,
    operation: Literal["-", "+", "="] = "-",
    store_in_attribute: str = "",
    bilinear: bool = True,
) -> Pipeline:
    """Takes triangles or a raster from Z, adds them, or stores them as they are; or moves the
    points by a matrix."""
    return _stage(
        "transform_with",
        connect=_uid(connect_uid),
        operator=operation,
        store_in_attribute=store_in_attribute,
        bilinear=bilinear,
    )


def set_crs(crs: int | str) -> Pipeline:
    """Says in which CRS the points are: an EPSG code, WKT, or codes as text, such as
    "EPSG:26917+5703". It moves no point."""
    return _stage("set_crs", **_crs(crs))


def transform_crs(crs: int | str) -> Pipeline:
    """Takes the points to another CRS, given as for `set_crs`."""
    return _stage("transform_crs", **_crs(crs))


# The rest


@overload
def info() -> Pipeline: ...
@overload
def info(sources: StrPath | Iterable[StrPath]) -> dict[str, Any]: ...
def info(sources: StrPath | Iterable[StrPath] | None = None) -> Pipeline | dict[str, Any]:
    """Without sources a stage, which prints what the header of each file says.

    With sources what the headers of these files, directories, virtual point clouds and EPT
    datasets say, here or on a server, as a dict. When one cannot be read it raises a RunError
    whose `result` has the others."""
    return _stage("info") if sources is None else headers(sources)


def summarise(
    zwbin: float = 2.0,
    iwbin: float = 50.0,
    metrics: str | Sequence[str] = (),
    filter: Filter = (),
) -> Pipeline:
    """Counts the points, by class, by return and by height."""
    return _stage(
        "summarise", filter=filter, zwbin=zwbin, iwbin=iwbin, metrics=_texts(metrics) or None
    )


def stop_if_outside(xmin: float, ymin: float, xmax: float, ymax: float) -> Pipeline:
    """Leaves out the stages that follow for chunks outside of a box."""
    return _stage("stop_if", condition="outside_bbox", xmin=xmin, ymin=ymin, xmax=xmax, ymax=ymax)


def stop_if_chunk_id_below(index: int) -> Pipeline:
    """Leaves out the stages that follow for the first chunks."""
    return _stage("stop_if", condition="chunk_id_below", index=index)


def nothing(read: bool = False, stream: bool = False, loop: bool = False) -> Pipeline:
    """Does nothing, but for asking for points: for tests."""
    return _stage("nothing", read=read, stream=stream, loop=loop)


# Files


def write_las(
    ofile: StrPath,
    filter: Filter = (),
    keep_buffer: bool = False,
    version: int | None = None,
    pdrf: int | None = None,
    *,
    gps_time_type: Literal["week", "adjusted"] | None = None,
) -> Pipeline:
    """Writes the points to a LAS or a LAZ file, or with a `*` in its name to one for each
    chunk."""
    return _stage(
        "write_las",
        filter=filter,
        ofile=ofile,
        keep_buffer=keep_buffer,
        version=version,
        pdrf=pdrf,
        gps_time_type=gps_time_type,
    )


def write_copc(
    ofile: StrPath,
    filter: Filter = (),
    keep_buffer: bool = False,
    max_depth: int = -1,
    density: Literal["sparse", "normal", "dense", "denser"] = "dense",
    *,
    max_extra_depth: int | None = None,
    max_points_per_chunk: int | None = None,
    bbox: Sequence[float] | None = None,
    gps_time_type: Literal["week", "adjusted"] | None = None,
) -> Pipeline:
    """Writes the points to a COPC file, whose name ends in ".copc.laz"."""
    if not os.fspath(ofile).endswith(".copc.laz"):
        raise ValueError("the name of a COPC file ends in .copc.laz")
    if density not in _DENSITY:
        raise ValueError(f"density is one of {', '.join(_DENSITY)}")
    return _stage(
        "write_las",
        filter=filter,
        ofile=ofile,
        keep_buffer=keep_buffer,
        density=_DENSITY[density],
        max_depth=max_depth if max_depth >= 0 else None,
        max_extra_depth=max_extra_depth,
        max_points_per_chunk=max_points_per_chunk,
        bbox=None if bbox is None else list(bbox),
        gps_time_type=gps_time_type,
    )


def write_cog(connect_uid: Connect, ofile: StrPath, resampling: str = "bilinear") -> Pipeline:
    """Writes a raster to a cloud optimized GeoTIFF."""
    return _stage("write_cog", ofile=ofile, connect=_uid(connect_uid), resampling=resampling)


def write_vpc(ofile: StrPath, absolute_path: bool = False, use_gpstime: bool = False) -> Pipeline:
    """Lists the files that the run writes in a virtual point cloud."""
    return _stage("write_vpc", ofile=ofile, absolute_path=absolute_path, use_gpstime=use_gpstime)


def write_lax(embedded: bool = False, overwrite: bool = False) -> Pipeline:
    """Writes a spatial index of each source, beside it or into it."""
    return _stage("write_lax", embedded=embedded, overwrite=overwrite)
