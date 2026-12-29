# Reference tooling

The tooling of plan 2.4 (work package P0-2): an image that holds lasR at the
reference commit with PDAL and GDAL, a corpus of lasR pipelines, a runner, and
a converter that turns lasR's outputs into golden files that tier 1 tests read
without any tool (spec VF-1, VF-2).

| File | Role |
|---|---|
| [Dockerfile](Dockerfile) | The image |
| [build.sh](build.sh) | Builds the image, prints its build time and size |
| [run.sh](run.sh) | Runs a step below inside the image |
| [lasr_run.py](lasr_run.py) | The driver: runs one JSON pipeline, writes the result JSON |
| [corpus.R](corpus.R), [corpus.py](corpus.py) | Write the JSON of the corpus with lasR's own functions |
| [run_corpus.py](run_corpus.py) | Runs the corpus through lasR, with a manifest |
| [deviation_cells.py](deviation_cells.py) | Lists the raster cells in which lasrust is expected to differ from lasR, into `tests/corpus/cells` |
| [golden.py](golden.py) | Converts the outputs of a run into `tests/golden`, with the deviations of each case |
| [check_keys.py](check_keys.py) | Compares the keys of the corpus with the spec (decision D8) |
| [raster_filter_cases.cpp](raster_filter_cases.cpp), [raster_filter_cases.py](raster_filter_cases.py) | Filter rasters with lasR's own `focal` and `pit_fill`, into `tests/golden/raster_filters` |
| [grid_cases.cpp](grid_cases.cpp), [grid_cases.py](grid_cases.py) | Compute grid alignment and cells of points with lasR's own `Grid`, into `tests/golden/grid` |
| [crown_cases.cpp](crown_cases.cpp), [crown_cases.py](crown_cases.py) | Grow the crowns of trees with lasR's own `region_growing`, into `tests/golden/crowns`, and time it |
| [csf_cases.cpp](csf_cases.cpp), [csf_cases.py](csf_cases.py) | Run lasR's own cloth simulation on one thread, into `tests/golden/csf` |
| [delaunay_cases.cpp](delaunay_cases.cpp), [delaunay_cases.py](delaunay_cases.py) | Triangulate points with lasR's own delaunator, into `tests/golden/delaunay` |
| [ptd_cases.cpp](ptd_cases.cpp) | Classifies points with lasR's `PTD`, for `delaunay_cases.py`, and times it |
| [index_cases.cpp](index_cases.cpp), [index_cases.py](index_cases.py) | Find neighbours and the points of shapes with lasR's own indexes, into `tests/golden/index` |
| [frozen_cases.cpp](frozen_cases.cpp) | Triangulates points with lasR's incremental code and frozen triangles, for `delaunay_cases.py` |
| [spikefree_cases.cpp](spikefree_cases.cpp) | Computes surfaces with lasR's own `spikefree`, for `delaunay_cases.py` |
| [transform_with.py](transform_with.py) | Makes rasters with holes and records what lasR's `transform_with` stores with them, into `tests/golden/transform_with` |
| [noise.py](noise.py) | Records the points that lasR's `classify_with_sor` and `classify_with_ipf` classify, into `tests/golden/noise` |
| [shape.py](shape.py) | Records what lasR's `svd` gives points, into `tests/golden/shape` |
| [tops.py](tops.py) | Records the tops that lasR's `local_maximum` finds, into `tests/golden/tops` |
| [inputs.py](inputs.py) | Records what PDAL reads from every LAS fixture, into `tests/golden/inputs` |
| [lax_intervals.cpp](lax_intervals.cpp), [lax.py](lax.py) | Record the intervals of points LASlib selects with `.lax` files, and what lasR does with damaged ones, into `tests/golden/lax` |
| [laz.py](laz.py) | Makes LAZ files with LAStools' `laszip` and PDAL from the synthetic LAS fixtures, and records what `laszip` decompresses from them and from every LAZ fixture, into `tests/golden/laz` |
| [info.py](info.py) | Compares the golden files of `lasrust info --json`, `tests/golden/info`, with `pdal info` |
| [laz_items.cpp](laz_items.cpp) | Compresses a LAS file with LASzip's own encoder and given item versions, for `laz.py` |
| [copc.py](copc.py) | Makes COPC files with PDAL, with lasR and by hand, damages one, and records what lasR and PDAL read from them under queries, into `tests/golden/copc` |
| [cog.py](cog.py) | Validates Cloud Optimized GeoTIFF files that lasrust wrote, and compares their overviews with those that GDAL makes, into `tests/golden/cog` |
| [geotiff.py](geotiff.py) | Records what GDAL reads from GeoTIFF and VRT files that lasrust wrote, into `tests/golden/geotiff` |
| [outline.py](outline.py) | Records what GDAL finds of outlines of triangles that lasrust made, into `tests/golden/outline` |
| [geotiff_read.py](geotiff_read.py) | Has GDAL write GeoTIFF files of every layout that lasrust reads, and some that it refuses, into `tests/golden/geotiff_read`, with what GDAL reads from them |
| [geojson.py](geojson.py) | Records what GDAL reads from GeoJSON files that lasrust wrote, what it takes for their CRS and how large a feature it reads, into `tests/golden/geojson` |
| [flatgeobuf.py](flatgeobuf.py) | Records what GDAL reads from FlatGeobuf files that lasrust wrote, and what it finds in them through their index, into `tests/golden/flatgeobuf` |
| [geopackage.py](geopackage.py) | Records what GDAL reads from GeoPackage files that lasrust wrote, and what SQLite finds wrong with them, into `tests/golden/geopackage` |
| [written.py](written.py) | Records what lasR, PDAL and LAStools read from LAS and LAZ files that lasrust wrote, into `tests/golden/written` |
| [voxels.py](voxels.py) | Records what lasR's stages on voxels and cells keep, classify and sort of four small clouds, into `tests/golden/voxels` |
| [versions.py](versions.py) | Records the versions of the tools when the image is built |

The corpus is described in [tests/corpus/README.md](../../tests/corpus/README.md)
and the golden files in [tests/golden/README.md](../../tests/golden/README.md).

## The image

`lasr-rs-reference:c16f7aa9`, for `linux/amd64` only (so that lasR's
floating-point results do not depend on the machine that builds it), built
from `ubuntu:24.04` pinned by digest, with every Ubuntu package taken from
the archive snapshot `20261201T000000Z`. The snapshot is served over HTTPS
and the base image has no CA certificates: a first stage installs
`ca-certificates` at version `20240203`, from the release pocket of Ubuntu
24.04, which never changes, and only its certificate bundle is copied. It
holds:

| Tool | Version | From |
|---|---|---|
| lasR, R package | 0.23.0, commit `c16f7aa913fd`, the tag `v0.23` (2026-12-19) | `github.com/r-lidar/lasR`, fetched by commit; installed in the private library `/opt/lasr/rlib` |
| pylasr, lasR's Python module | same commit (the module calls itself 0.17.4) | Built with lasR's own `python/CMakeLists.txt`, in `/opt/lasr/python` |
| R, Rcpp | 4.3.3, 1.0.12 | Ubuntu |
| GDAL, PROJ | 3.8.4, 9.4.0 | Ubuntu |
| PDAL | 2.9.0 | Release tarball, checked by SHA-256, built from source (Ubuntu 24.04 has no PDAL package) |
| LAStools `laszip`, `lasinfo`, `las2las` | commit `c46290ec393c` (version 260326) | `github.com/LAStools/LAStools`, fetched by commit |
| Python, numpy, GDAL bindings, pybind11, GCC | 3.12.3, Ubuntu's, 3.8.4, 2.11.1, 13.3.0 | Ubuntu |

R, GCC and GDAL are those of the native lasR builds measured in
[docs/benchmarks.md](../../docs/benchmarks.md). `/opt/lasr/versions.json`
records them, with the platform and the SHA-256 of the three files of this
directory the image is built from (`Dockerfile`, `lasr_run.py`,
`versions.py`); every run copies it into its manifest. `run_corpus.py`
refuses to run when one of these files differs from the repository: the
image is stale and must be rebuilt. lasR's source stays in the image, in
`/opt/lasr/src`.

The image is 1,458,881,566 bytes (1.46 GB). A build without cache took 281 s
(4 min 41 s) on the development machine (30 logical CPUs, 8 compile jobs, the
base image already pulled), while other compilations ran on it: 76 s for the
Ubuntu packages, 93 s for PDAL, 33 s for the R package, 49 s for pylasr,
15 s for LAStools. Adding `las2las` (P1-2) rebuilt every layer from LAStools
on in 184 s, the Ubuntu packages taken from the cache; it gave the same
corpus results, golden files, cells, grid and inputs. BuildKit warns that
`FROM --platform` uses a constant: that is the intent.

The reference moved from `devel` at `d106d8a4` to `v0.23` on 2026-12-21
(plan 2.2, work package P1-0). The image of the old commit,
`lasr-rs-reference:d106d8a4` (1,453,797,078 bytes), is kept on the
development machine, with its run in `$LASRUST_DATA/reference/runs`; the run
of the new image is in `$LASRUST_DATA/reference/runs-v0.23`. To move the
reference again: change `LASR_COMMIT` in the `Dockerfile` and the default
tag of `build.sh`, `run.sh` and the nightly workflow, build, run the corpus
into a new `LASRUST_RUNS`, compare the two manifests case by case, and
explain every case whose outcome, result, outputs or cells changed.

### The driver

`lasr-run pipeline.json -o result.json` runs a pipeline with pylasr's
`execute()`, which returns `Engine::to_json`, and writes that result as lasR
returned it. R's `exec()` returns R objects instead (VF-2). pylasr was chosen
over lasR's standalone executable because it builds with lasR's own files
unchanged, while the executable does not build at the reference commit: the
`Makefile` does not compile `src/LASRapi`, compiles `RcppExports.cpp`, which
needs Rcpp, and `src/main.cpp` declares a global
`execute(file, async_file)` that exists nowhere (the function is
`api::execute(file)`). These files are the same at `d106d8a4` and at
`v0.23`; `make` in the image stops earlier, at `FileCollection.cpp`, because
the `Makefile` does not define `USING_GDAL`, without which `Header` has no
`crs`. The executable would also print the result on standard output, mixed
with what stages such as `info` print there.

The R package is still needed: its functions build the pipelines.

## Commands

From the root of the repository, with the data directory of
[tests/data/README.md](../../tests/data/README.md) filled
(`python3 tools/data/fetch.py --group lasr`). `LASRUST_DATA` points to it
(default `data/`); the runs go to `LASRUST_RUNS` (default
`$LASRUST_DATA/reference/runs`).

```sh
tools/reference/build.sh                 # build the image (5 minutes)
tools/reference/run.sh corpus            # tests/corpus/*.json from the .R
tools/reference/run.sh corpus --check    # fail if a JSON would change
tools/reference/run.sh run               # run every case through lasR
tools/reference/run.sh run summarise_bcts reader_flags   # some cases
tools/reference/run.sh run --ranges      # also the further runs of cases that
                                         # lasR does not repeat (Runs), of
                                         # which `golden` writes the ranges
                                         # anew and `golden --check` holds
                                         # each against those committed
tools/reference/run.sh cells             # tests/corpus/cells from the run
tools/reference/run.sh cells --check     # fail if a cell list would change
tools/reference/run.sh golden            # tests/golden from the last run
tools/reference/run.sh golden --check    # fail if a golden file would change
tools/reference/run.sh grid              # tests/golden/grid from lasR's Grid
tools/reference/run.sh grid --check      # fail if it would change
tools/reference/run.sh csf               # tests/golden/csf from lasR
tools/reference/run.sh csf --check       # fail if it would change
tools/reference/run.sh delaunay          # tests/golden/delaunay, delaunator
tools/reference/run.sh delaunay --check  # fail if it would change
tools/reference/run.sh filters           # tests/golden/raster_filters from lasR
tools/reference/run.sh filters --check   # fail if it would change
tools/reference/run.sh index             # tests/golden/index from lasR's indexes
tools/reference/run.sh index --check     # fail if it would change
tools/reference/run.sh noise             # tests/golden/noise from lasR's stages
tools/reference/run.sh noise --check     # fail if a file would change
tools/reference/run.sh transform_with    # tests/golden/transform_with
tools/reference/run.sh transform_with --check  # fail if one would change
tools/reference/run.sh shape             # tests/golden/shape from lasR's svd
tools/reference/run.sh shape --check     # fail if a file would change
tools/reference/run.sh tops              # tests/golden/tops from lasR's stage
tools/reference/run.sh tops --check      # fail if a file would change
tools/reference/run.sh inputs            # tests/golden/inputs from PDAL
tools/reference/run.sh inputs --check    # fail if it would change
tools/reference/run.sh lax               # tests/golden/lax from LASlib
tools/reference/run.sh lax --check       # fail if it would change
tools/reference/run.sh laz               # tests/golden/laz from laszip and PDAL
tools/reference/run.sh laz --check       # fail if it would change
tools/reference/run.sh copc              # tests/golden/copc from lasR and PDAL
tools/reference/run.sh copc --check      # fail if it would change
tools/reference/run.sh info              # compare lasrust info with pdal info
tools/reference/run.sh info --check      # the same, fail if its record changes
tools/reference/run.sh written           # what other programs read of our files
tools/reference/run.sh written --check   # fail if it would change
tools/reference/run.sh heights           # tests/data/heights from Topography.las
tools/reference/run.sh heights --check   # fail if it would change
tools/reference/run.sh terrain           # tests/data/terrain from Topography.las
tools/reference/run.sh terrain --check   # fail if it would change
tools/reference/run.sh indexes           # tests/data/indexes, lasR's indexes
tools/reference/run.sh indexes --check   # fail if they would change
tools/reference/run.sh voxels            # tests/golden/voxels from lasR
tools/reference/run.sh voxels --check    # fail if it would change
tools/reference/run.sh cog               # GDAL's validation of our COGs
tools/reference/run.sh cog --check       # fail if it would change
tools/reference/run.sh geotiff           # what GDAL reads of our rasters
tools/reference/run.sh geotiff --check   # fail if it would change
tools/reference/run.sh heights           # tests/data/heights from Topography.las
tools/reference/run.sh heights --check   # fail if it would change
tools/reference/run.sh geotiff_read      # GDAL's rasters for our reader
tools/reference/run.sh geotiff_read --check   # fail if they would change
tools/reference/run.sh geojson           # what GDAL reads of our vectors
tools/reference/run.sh geojson --check   # fail if it would change
tools/reference/run.sh outline           # what GDAL finds of our outlines
tools/reference/run.sh outline --check   # fail if it would change
tools/reference/run.sh flatgeobuf        # the same of FlatGeobuf files
tools/reference/run.sh geopackage        # the same of GeoPackage files, and SQLite's check
tools/reference/run.sh fixtures          # tests/data/synthetic, PDAL, LAStools
python3 tools/reference/check_keys.py --strict   # decision D8, no image
tools/reference/run.sh shell             # a shell in the image
LASRUST_CPUS=0 tools/reference/run.sh run   # the run pinned to one CPU
```

`build.sh` takes `JOBS` (parallel compile jobs, default 8) and
`LASRUST_REFERENCE_IMAGE` (the tag); `run.sh` takes the same tag, and
`LASRUST_CPUS`, passed to `docker run --cpuset-cpus`. Nothing is pushed to a
registry. Each step runs in a container that is removed when it exits, as
the calling user, with the repository read-only at `/work` except the
directory the step writes (`tests/corpus` for `corpus`, `tests/corpus/cells`
for `cells`, `tests/golden` for `golden`, `tests/golden/grid` for `grid`,
`tests/golden/csf` for `csf`, `tests/golden/delaunay` for `delaunay`,
`tests/golden/raster_filters` for `filters`,
`tests/golden/index` for `index`, `tests/golden/noise` for `noise`,
`tests/golden/transform_with` for `transform_with`,
`tests/golden/shape` for `shape`, `tests/golden/tops` for `tops`,
`tests/golden/inputs` for `inputs`,
`tests/golden/lax` for `lax`,
`tests/golden/laz` for `laz`, `tests/golden/copc` for `copc`,
`tests/golden/info` for `info`, `tests/golden/written` for `written`,
`tests/golden/voxels` for `voxels`,
`tests/golden/cog` for `cog`, `tests/golden/geotiff` for `geotiff`,
`tests/golden/geotiff_read` for `geotiff_read`, `tests/golden/geojson` for
`geojson`, `tests/golden/flatgeobuf` for `flatgeobuf`,
`tests/golden/geopackage` for `geopackage`,
`tests/golden/outline` for `outline`, `tests/data` for `fixtures`,
`heights`, `terrain` and `indexes`),
the data directory read-only at `/data` and the runs at `/runs`.

To add a case: write `tests/corpus/<id>.R`, then run `corpus`, `run <id>`,
`cells` and `golden`, and commit the results. A full run of the cases
takes about a minute.

`golden --check` regenerates the golden files into
`$LASRUST_RUNS/golden-check/golden` and lists the files that differ in
`$LASRUST_RUNS/golden-check/differences.txt`. It compares the numbers of
`result.json` exactly but for `area`, `density` and `pulse_density`, within a
relative 1e-12, because lasR merges the areas of chunks in the order threads
finish or files are listed; every other file is compared byte for byte,
but for the cases with a `Runs` line, whose runs must lie within the committed
ranges and whose files must be those of the manifest
([tests/golden](../../tests/golden/README.md)). A
run on one CPU and a run on 30 CPUs both pass it.

`grid` compiles `grid_cases.cpp` against lasR's `src/LASRcore/Grid.cpp` in
the image, with the compiler and flags R built lasR with (`R CMD config CXX`
and `CXXFLAGS`), and writes the alignment of 26 grids and the cells of 3,196
points that lasR computes (spec DM-28, DM-29); `golden.py` leaves that
directory alone. It needs no run of the corpus and takes a few seconds.

`delaunay` compiles `delaunay_cases.cpp` against lasR's vendored delaunator in
the same way, and writes the triangles that it makes of ground points of
`Topography.las` and of generated points, 1,480 in six sets (spec AL-1); and
`frozen_cases.cpp` against its vendored hporro, for triangulations with frozen
triangles (AL-6), `spikefree_cases.cpp` against its vendored Spikefree, for the
surfaces of `spikefree` (AL-9), and `ptd_cases.cpp` against its vendored PTD, for
the classes of `classify_with_ptd` (AL-10). It needs no run of the corpus either.

`filters` compiles `raster_filter_cases.cpp` with the same compiler and flags,
links it with the `lasR.so` of the R package of the image, and calls
`Raster::focal`, the functions of `LASRfocal` and `geophoton::chm_prep` on two
rasters of `tests/golden` and three that the script makes (spec ST-21, ST-22).
It needs no run of the corpus and takes some 20 seconds.

`index` compiles `index_cases.cpp` against lasR's nanoflann, `GridPartition` and
`Shape` in the same way, and writes what they find around points of three
fixtures: the nearest, those within a radius, those of circles, rectangles and
triangles (spec SX-1 to SX-5). It needs no run of the corpus and takes some
seconds.

`crowns` compiles `crown_cases.cpp` in the same way, runs lasR's two large
fixtures through `rasterize`, `local_maximum` and `region_growing` on one
thread, and has the class `LASRregiongrowing` grow the crowns again from these
heights and seeds, and from ones that the script makes (spec FX-33). It needs no
run of the corpus and takes some 20 seconds. With `time` as its argument the
program prints how long lasR takes for a raster that
`crates/lasrust-algo/examples/crowns.rs` writes.

`csf` compiles `csf_cases.cpp` with the same compiler and flags, links it with
the `lasR.so` of the R package of the image, and has the class `CSF` of
`src/vendor/csf` classify clouds that the script makes and lasR's two large
fixtures, with one thread and the parameters of the stage (spec ST-18). It needs
no run of the corpus and takes less than a minute. Compiled for a processor with
fused multiply-add, as the compiler of a newer Ubuntu does unasked, lasR's code
gives other last bits (V325).

`noise` runs lasR's `classify_with_sor` and `classify_with_ipf` on one thread on
five clouds and writes which points they classify (spec FX-23, FX-24). Two of
the clouds are lasR's large fixtures, of the data directory. It needs no run of
the corpus.

`transform_with` has GDAL write two rasters with cells without data, and runs
lasR's `load_raster` and `transform_with` over them and the points of
`tests/data/heights/topography.laz` (spec ST-13). It writes the digests of what
lasR stores and of what numpy finds by looking at every cell, and the points
where they differ. It needs neither the data directory nor a run of the corpus.
`shape` runs lasR's `svd` on one thread on a small cloud and on
`MixedConifer.las` of the data directory, and writes the attributes of points
(spec FX-35). It needs no run of the corpus.

`tops` runs lasR's `local_maximum` on one thread, on the points of five clouds and
on rasters of their highest points (spec FX-30 to FX-32). Two of the clouds are
lasR's large fixtures, of the data directory. It needs no run of the corpus.

`inputs` has PDAL read every uncompressed LAS fixture of `tests/data`,
synthetic and lasR's, and writes for each its point count, its bounds and
the sums and digests of each attribute (spec IO-22 to IO-24, DM-2 to DM-4;
the format is in [tests/golden/README.md](../../tests/golden/README.md)).
PDAL refuses point formats 4, 5, 9 and 10, and reads two defect files
otherwise than IO-24: it then reads a copy made the way the specification
reads the file, which the entry names. It needs no run of the corpus and
takes a few seconds.

`lax` compiles `lax_intervals.cpp` with the LASlib and the LASzip that lasR
vendors, in the container, and asks them for the intervals of 71 regions of
each file that has an index (spec IO-48; the format is in
[tests/golden/README.md](../../tests/golden/README.md)). lasR writes the
indexes of the benchmark tiles, which have none, in `$LASRUST_RUNS/lax`,
beside links to the tiles. The step then runs lasR on 16 indexes that are
damaged or do not fit their file; one of them hangs lasR and is stopped after
10 s. It needs no run of the corpus and takes about a minute, 20 s of it for
the benchmark tiles. What the data directory does not hold is left out, and
its golden files are neither compared nor removed: the nightly job checks
everything but the benchmark tiles.

`laz` compresses the synthetic LAS fixtures with LAStools' `laszip` (one
chunk, chunks of 30 and of 25 points, variable-size chunks) and with PDAL's
own encoder, makes files of no point and of two chunks, compiles
`laz_items.cpp` against the LASzip that lasR vendors to make files of the item
versions and the compressor that `laszip` does not write, and writes for each,
and for every LAZ fixture of `tests/data` and the `bcts` tiles of the data
directory, the summary `golden.py` writes of a point cloud: the points as
`laszip` decompresses them (spec IO-28 to IO-30; of a relabelled copy
for `tests/data/laz-crate`, whose label laszip refuses; the layout is in
[tests/golden/README.md](../../tests/golden/README.md)). It fails when
`laszip` does not give back the records of a file it compressed. `laszip`
exits with status 1 after a warning, which the step accepts when every line
it printed is a warning. It needs no run of the corpus and takes a few
seconds; without the data directory, `--check` leaves the summaries of the
`bcts` tiles out.

`copc` makes COPC files with PDAL's `writers.copc`, with lasR's `write_las`,
and by hand from nodes that `laszip` compresses (five depths, pages below
pages), changes one thing in copies of a small one, and records what lasR and
PDAL read from each under rectangles, circles and depth limits (spec IO-32 to
IO-36). lasR shuffles the points it writes from the entropy of the system, so
its file is kept from one run to the next, unless `--remake` is given. A
damaged file on which PDAL does not end is given 20 seconds. It needs no run
of the corpus and takes half a minute.

`info` changes no golden file of `lasrust info --json`: `tests/golden/info` holds
what lasrust prints, written by a test of `lasrust-cli`. The step reads with `pdal
info --metadata` every source those files list, and fails when the kind,
version, point format, count, a scale, an offset, a record, an EPSG code or the
name of the linear unit is another, or an edge of the bounds beyond the 10
significant digits PDAL prints; the bounds are also compared to the bit with
the header, and the index with the files beside, which the script reads itself.
The script lists the two files whose CRS PDAL reads otherwise, and why. What
rests on review alone: the factor of the unit, the text of the WKT, and the
headers of the records of the user `copc`, which PDAL does not list. The files
that PDAL refuses or reads otherwise are read from the copies of `inputs`. What
a VPC declares is compared with the VPC. Without `--check` it records PDAL's
values in `tests/golden/info/pdal.json`, for which it needs the data directory;
`--check` leaves the files of `large/` out without it. It needs no run of the
corpus and takes some seconds.

`written` has lasR, PDAL, `laszip` and `lasinfo` read the files of
`tests/golden/written`, which the writer of lasrust wrote (spec IO-31), and
records what they find. It neither makes those files nor checks that the
writer still makes them, since the image has no Rust: with `--check` it reads
the committed files again, and the guard on the writer is the test
`other_programs_read_what_the_writer_wrote` of `lasrust-io`, which compares its
bytes with theirs. `cargo test -p lasrust-io --test las -- --ignored write_the_written_files`
writes them again. The COPC files among them (`copc_*.copc.laz`, IO-65) are
those of the test of that name in `--test copc`, which writes them again with
the same command. It needs no run of the corpus and takes about 20 seconds.

`geotiff` has GDAL read the files of `tests/golden/geotiff`, which tests of
`lasrust-io` wrote (spec IO-55, IO-56, IO-58), with `GTIFF_REPORT_COMPD_CS=YES`,
and records the cells, the names, the CRS and every message of GDAL in
`gdal.json`. As with `written`, the image cannot check that the writer still
makes those files: tests of `lasrust-io` compare its bytes with them, and what
GDAL read with what was written. `cargo test -p lasrust-io --lib --test geotiff --
--ignored write_the_geotiff_files` writes them again. It needs no run of the
corpus and takes about 20 seconds.

It records as well which codes of EPSG are vertical CRS for GDAL, and which
codes of GeoTIFF 1.0 it reads as others: a test of `lasrust-io` holds the tables of
the writer against them.

`cog` needs files that are not kept: `cargo test -p lasrust-io --test geotiff --
--ignored write_the_cog_files` writes them into `target/cog`, and `cargo test -p
lasrust-engine --test rasters -- --ignored write_the_cog_files_of_runs` those that
the stage `write_cog` writes in runs. It needs both. It runs the script
of GDAL that validates Cloud Optimized GeoTIFF files on each, has the COG driver
of GDAL make one of the same raster with the options of lasR and the same
resampling method, and counts the cells of the overviews that differ, bit for
bit (spec IO-60). The digests of the files are in `gdal.json`, against which a
test of `lasrust-io` holds what the writer writes.

`outline` has GDAL check the polygons of `tests/golden/outline/outlines.txt`,
which a test of `lasrust-algo` wrote (spec FX-34), and records whether each is valid,
its parts, holes and area. `cargo test -p lasrust-algo --test outline_golden --
--ignored` writes them again. It takes a second.

`geotiff_read` has GDAL write small rasters with each layout, compression,
predictor, byte order and sample type of IO-59, and some that are refused, and
records the size, the place, the EPSG code and the SHA-256 of the cells of each
band as `f32`, with -9999 where GDAL's mask says no data. Tests of `lasrust-io` read
the files and compare; the files are seeds of the fuzz target `geotiff_read`.

`geojson` has GDAL read the files of `tests/golden/geojson`, which a test of
`lasrust-io` wrote (spec IO-62): the geometries with their numbers, whether GEOS
finds them valid, the attributes, the CRS and every message. It records as well
what GDAL takes for the CRS with each member `crs` and without one, and the
largest feature with which it opens a file. As with `geotiff`, tests of
`lasrust-io` compare the writer with the files, and what GDAL read with what was
written. `cargo test -p lasrust-io --test geojson -- --ignored
write_the_geojson_files` writes them again. It needs no run of the corpus and
takes about 10 seconds.

`flatgeobuf` does the same with the files of `tests/golden/flatgeobuf` (spec
IO-70), most of them of the same layers, and compares some windows through the
index with a search in memory. The test `write_the_flatgeobuf_files` of
`--test flatgeobuf` writes them again. So does `geopackage` with those of
`tests/golden/geopackage` (spec IO-72), which it has SQLite check as well; the test
is `write_the_geopackage_files` of `--test geopackage`.

`fixtures` runs [generate.py](../fixtures/generate.py) of the synthetic
fixtures with the PDAL and the LAStools of the image, which make the LAZ,
COPC and LAS 1.5 files and the LAZ files in small chunks; the other files
the generator writes itself, and `generate.py --check` needs neither tool
([tests/data/README.md](../../tests/data/README.md)).

`check_keys.py` compares the keys of the corpus written by lasR with
appendix B and EN-4 to EN-7 of the specification, and every value with the
table of value shapes of appendix B. With `--strict` it fails when a key or a
shape is not in the specification; the nightly job runs it so.

## What a run leaves

`$LASRUST_RUNS/manifest.json` records the lasR commit, the image tag and
identifier, the versions of the tools, the CPUs the run could use, the
SHA-256 and size of every input (with its placeholder), and per case: the
exit status, its outcome (`ok`, `error` or `crash`), the outcome its header
expects (`Expect:`, with a part of the error message or the signal) and
whether they match, the time, lasR's error message, the files written and
the files lasR wrote beside its inputs. `$LASRUST_RUNS/<id>/` holds the
pipeline as run, `result.json`, `error.txt`, `stdout.txt`, `stderr.txt` and
`out/`.

lasR writes `.lax` files beside its inputs when a buffer or several queries
need an index that is missing (spec V4). So that it never writes into
`tests/data` or the data directory, each case reads its inputs through a tree
of symbolic links of its own, `<id>/in/`; what lasR adds there is listed in
the manifest as `written_beside_inputs`. A case of `write_lax`, which with
`embedded` writes through such a link, gets copies in `<id>/copy/` (`@COPY@`),
and `changed_copies` lists those that lasR changed or added.

A run fails when a case does not give the outcome its header expects: ten
cases document an error of lasR, two a crash.
