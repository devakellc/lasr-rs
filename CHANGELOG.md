# Changelog

What each version of lasrust has for its users. Versions are numbered by
[semantic versioning](https://semver.org): before 1.0 the second number goes up
when something that worked changes, or when a version brings new features.

## 0.4.0 (2026-12-30)

Python functions can look at the points, and trees can be written as GeoPackage.

- The points come to Python: `callback` calls a function with those of each chunk, as
  arrays of NumPy. [The guide](docs/python.md#the-points-in-python) says how. The
  function cannot change the points, as it can in pylasr.
- For programs that use the C interface a stage `callback` gives an event of the kind
  `points`, and the new function `lasrust_run_column` its values.
- Vector files can be GeoPackage: name the output `.gpkg`. The number of a tree is the
  identifier of its feature, as in lasR's files, and no attribute. The files have no
  spatial index: those of `.fgb` do.

## 0.3.0 (2026-12-29)

lasrust can be used from Python: `pip install lasrust`.
[lasrust from Python](docs/python.md) is the guide.

- The package has a function for each stage and a `Pipeline`, by the names and with
  the defaults of pylasr, lasR's Python module, so that most scripts of pylasr run
  with `import lasrust as pylasr`. The guide lists what is not the same.
- `run`, `plan` and `info` take pipelines as JSON, as the program does.
- It needs Python 3.10 or later, on the platforms of the program; on Linux glibc 2.28
  is enough. The points themselves do not come to Python yet.

The program, the JSON of pipelines and the C interface are those of 0.2.0.

## 0.2.0 (2026-12-27)

lasr-rs is now called lasrust. The JSON of pipelines and the options stay as they
were. What has another name:

- The program is `lasrust`, no longer `lasr`: `lasrust run pipeline.json`. The
  archives of a release are named `lasrust-VERSION-SYSTEM`.
- The version in the file of `--report` is under the key `lasrust`, no longer
  `lasr_rs`.
- The library of the C interface is `lasrust_capi`, its header `lasrust.h`, and its
  names begin with `lasrust_` and `LASRUST_`.
- LAS and LAZ files name `lasrust` as the software that made them.

What the fork [devakellc/lasR](https://github.com/devakellc/lasR) can do beyond
lasR, with the same JSON.

- Three stages of that fork: `keep_latest`, which keeps the last acquisition
  where several overlap; `multichm`, which finds the tops of trees in the layers
  of a canopy, those under higher crowns too; and `random_walker`, another way to find crowns.
- The `reader` takes polygons with holes, `aoi`, as the `reader_polygons` of that
  fork, and a `chunk` with them.
- A run reads several EPT datasets, and EPT datasets together with LAS and LAZ
  files.
- A run that was stopped goes on where it was: `--checkpoint FILE` notes which
  chunks are done, and `--resume` leaves them out. It is for pipelines that write
  files for each chunk.
- `transform_crs`, a stage of the same fork, takes points to another CRS, for the
  codes of the EPSG table and for WKT. It needs no other library, uses no grids
  and leaves heights as they are. NAD83, ETRS89 and WGS 84 count as the same,
  with a warning, though they lie up to a metre or two apart; NAD27 to NAD83 is
  refused. Rasters after it need a run of one chunk.
- `write_vpc` lists the files of a run in a virtual point cloud (`.vpc`), the
  format of QGIS and PDAL, which `lasrust` reads too.
- `set_crs` and `transform_crs` take codes as text, `EPSG:26917` or, with that of
  the heights, `EPSG:26917+5703`.

## 0.1.0 (2026-12-26)

The first version of lasr-rs, a rewrite of lasR in Rust: pipelines of lasR, run
by one program that needs nothing else installed, on Linux (x86-64 and arm64),
macOS (arm64) and Windows (x86-64).

### What it has

- `lasr run` runs a pipeline, a JSON file as lasR writes it, on as many threads
  as asked for, and plans its chunks by a memory budget, which the process can
  exceed, with a warning at the end. The result does not depend on the number of
  threads.
- `lasr plan` says what a run would read, and how, with estimates of points,
  bytes and memory, before anything is read. The memory for the raster of a run
  is named apart, and long, narrow rasters are counted in the whole tiles that
  hold them.
- `lasr info` prints the headers of the sources, as text or as JSON.
- For other programs a C interface, `lasr-capi`: a shared library with a header,
  which is built from the source (`docs/c-interface.md`).
- Sources: LAS 1.0 to 1.4 and LAZ with `.lax` indexes, COPC, EPT datasets, and
  virtual point clouds (`.vpc`), on this machine, over HTTP and HTTPS, and on
  S3. Of a remote source only what is needed is fetched, many requests at once;
  what fails for a moment is tried again.
- Chunks by file, by squares, or by discs and rectangles, with a buffer. A file
  that is marked `noprocess` gives its points to the buffers of the others and to
  the surfaces that later stages take, and has no output of its own.
- Filters with lasR's conditions and with a subset of the flags of LAStools, and
  `-depth` for COPC and EPT.
- The stages `reader`, `summarise`, `info`, `filter`, `edit_attribute`,
  `add_attribute`, `remove_attribute`, `keep_attributes`, `add_rgb`,
  `remove_rgb`, `set_crs`, `stop_if` and `nothing`; `write_las`, which writes
  LAS, LAZ and COPC files; `rasterize` with metrics, or with the values of
  `triangulate`, to GeoTIFF files and virtual rasters; `triangulate` and `hulls`,
  which write triangles and outlines to GeoJSON or FlatGeobuf files;
  `filter_grid`, `sampling_pixel`, `sampling_poisson` and `sampling_voxel`, which
  thin points, and `sort`; `classify_with_csf` and `classify_with_ptd` for the
  ground;
  `classify_with_ipf`, `classify_with_ivf` and `classify_with_sor` for noise;
  `spikefree`, which makes a raster of the canopy without pits, and `focal` and
  `pit_fill`, which work on the cells of a raster; `write_cog`, which writes a
  raster as a Cloud Optimized GeoTIFF; `svd` for the shape of the
  neighbours of a point; `load_matrix`, and `load_raster`, which reads GeoTIFF
  files; `transform_with`, which moves points by a matrix or gives them heights
  above a raster or a triangulation; `local_maximum`, which finds the tops of
  trees among points or in a raster and writes them to GeoJSON or FlatGeobuf
  files; `region_growing`, which finds the crowns of trees;
  `neighborhood_metrics` for the metrics of the points around each tree; and
  `write_lax`, which makes the spatial indexes of LAS and LAZ files. The
  [reference](docs/pipelines.md) describes each, with examples.
- `--keep-going` for chunks that fail, `--allow-missing` for datasets with
  holes, a run report, a progress file, a log and timings.
- The result and the report as an interface for programs, [described key by
  key](docs/results.md), with a JSON Schema of each; the report has a `format`.

### How fast it is

Beside lasR 0.23 on one PC with 16 cores, on tiles of airborne lidar on its disk,
with as many threads for both:

- It loads a tile about 1.3 times as fast, on 1 to 16 threads.
- A raster of the highest points of four tiles takes less than half the time, on 1
  and on 16 threads, and at most half the memory; so does a terrain model of a
  tile on one thread, with a third of the memory.
- The tops of trees among the points of a tile are found about 6 times as fast,
  with 0.4 of the memory.

The [benchmarks](docs/benchmarks.md) have the figures, the machine, the data and the
commands. Other data and machines give others.

### What differs from lasR

lasr-rs follows lasR 0.23 and is compared with it in continuous integration.
Where it differs, it does so on purpose; section 12 of the
[specification](docs/spec.md) has the whole list with the reasons. What a user
notices first:

- `write_pcd` and `write_vpc` are not there yet, and stages that run R or Python
  code are not planned. A pipeline with one of them is refused, by its name,
  before anything is read.
- A point on an edge between two chunks or tiles belongs to one of them, where
  lasR counts it in both.
- What is wrong in a pipeline or missing among the sources is an error before
  the run starts, where lasR may go on: a wrong condition or flag, a source that
  is not there or is given twice, a tile of an EPT dataset that cannot be read.
- Outputs get their names when they are complete, so that a run that fails
  leaves no half-written file.
- One number of threads takes the place of the four parallel strategies. The
  strategies of a pipeline are read and give that number.
- With `independent_files` a large COPC file or EPT dataset gives what it gives
  whole, though it is run in pieces: these see the points of their own file
  around them. And a raster from `load_raster` goes on beside each file, where
  lasR cuts it at the edge.
- No `.lax` file is written beside the sources, unless the pipeline has a
  `write_lax`.
- `classify_with_ipf` looks as far as its `radius`, and `svd` and
  `neighborhood_metrics` as far as their `r`,
  lasR only as far as the square root of it.
- `classify_with_csf` and `classify_with_ptd` give the same classes for every
  number of threads, and refuse points in degrees. `classify_with_ptd` converts
  its fixed lengths of 30 m and 0.75 m where the units are feet.
- One raster for a run does not depend on how the run is cut into chunks, but
  for that of `spikefree`, of which some cells near the edges of chunks do, and
  for the cells between files that do not touch of a `focal` or a `pit_fill` of
  a file.
- A name of no attribute in `remove_attribute` or `keep_attributes` is told in a
  warning.
- `edit_attribute` keeps the fraction of a value; removing one flag leaves the
  others; `add_rgb` keeps the colours that are set after it.
- A run in which a triangulation has no triangle, or a raster no value, for the
  stages that take it says so in a warning, as when no point has the class that
  a `filter` asks for.
- `local_maximum` on a raster warns when its `ws` is too small for the cells, so
  that two that touch can both be tops.
- The trees in a GeoJSON file of `local_maximum` or `neighborhood_metrics` have
  their number as the attribute `id` too, which GIS programs show as a column.
- LAS 1.5 is refused.
