# Golden files

What lasR produced for the cases of [tests/corpus](../corpus/README.md) marked
`Golden: yes`, in forms that a tier 1 test reads without GDAL, PDAL or lasR
(spec VF-1). [golden.py](../../tools/reference/golden.py) writes them from a
run of the corpus in the reference image; see
[tools/reference/README.md](../../tools/reference/README.md) for the commands.
They are a faithful record of lasR, never adjusted to the specification. Do
not edit them by hand.

They take about 12 MB: 339 cases, of which 4.8 MB of raster cells, the largest
rasters those of the `bcts` tiles at 1 m and of `spikefree_megaplot`; `inputs/`
takes 0.3 MB more and `written/` 1.8 MB, `geotiff/` 0.4 MB, `geotiff_read/`
1.0 MB, `cog/` 40 KB, `crowns/` 0.7 MB, `geojson/` 30 kB, `flatgeobuf/` 0.3 MB, `geopackage/` 1.1 MB.

## Layout

```text
tests/golden/
  manifest.json            lasR commit, image, tool versions, inputs, cases
  <case>/result.json       the result JSON lasR returned
  <case>/stdout.txt        what lasR printed, for cases that keep it (info)
  <case>/<name>.tif.json   header of a raster output
  <case>/<name>.tif.f32    its cells, unless they take more than 100 KB
  <case>/<name>.tif.ranges.json  the cells that lasR does not repeat, with the
                           lowest and highest value over several runs
  <case>/<name>.vrt        a VRT output, as written
  <case>/<name>.geojson.json  a vector output: the head of the layer and its features
  <case>/<name>.las.json   summary of a point cloud output (also .laz.json)
  <case>/<name>.las        the file itself, when under 100 KB (also .laz)
  <case>/<name>.las.classes.u8  the class of each point, a byte each, where a
                           test compares classes with a tolerance
  <case>/<name>.txt        a small text output (log, progress, profile)
  grid/cells.txt           grid alignment and cells of points, from lasR's Grid
  csf/                     what lasR's cloth simulation makes of clouds
  delaunay/triangles.txt   triangulations, from lasR's delaunator
  delaunay/frozen.txt      the same with frozen triangles, from lasR's hporro
  delaunay/spikefree.txt   surfaces of lasR's spikefree
  crowns/                  the crowns of trees that lasR grows from its seeds
  delaunay/ptd.txt         ground and outliers, from lasR's PTD
  delaunay/ptd_large.txt   the same of three whole clouds
  delaunay/ptd_jittered.txt  the same of 20,000 points, 315 of them outliers
  raster_filters/          what lasR's focal and pit_fill make of rasters
  index/queries.txt        neighbours and points of shapes, from lasR's indexes
  noise/<cloud>.txt        the points that lasR classifies as noise (noise.py)
  shape/<cloud>.txt        what lasR's svd gives points (shape.py)
  tops/<cloud>.txt         the tops that lasR's local_maximum finds (tops.py)
  transform_with/          rasters with holes, and what lasR's transform_with
                           stores with them (transform_with.py)
  inputs/<path>.json       what PDAL reads from the LAS fixture tests/data/<path>
  info/<path>.json         what lasrust info --json prints for tests/data/<path>
  info/large/<path>.json   the same for a source of the data directory
  info/pdal.json           what pdal info gives for the sources of info/
  plan/<case>.json         what lasrust plan --json prints for a case of the corpus
  plan/<case>.txt          what lasrust plan prints for it, of some cases
  plan/large/<case>.json   the same for a case over the data directory
  plan/made/<name>.*       both for pipelines that plan.rs makes
  laz/made/<writer>/<name>.laz       a LAZ file laszip or PDAL made (laz.py)
  laz/made/<writer>/<name>.laz.json  its summary, as for <case>/<name>.laz.json
  laz/data/<path>.json     the summary of the LAZ fixture tests/data/<path>
  laz/large/<path>.json    that of a LAZ file of the data directory (bcts)
  copc/made/<name>.copc.laz          a COPC file of PDAL, lasR or copc.py
  copc/made/damaged/<what>.copc.laz  one with one thing wrong
  copc/<name>.json         what lasR and PDAL read from it under queries
  written/<name>.las, .laz a file that the writer of lasrust wrote
  written/<name>.json      what lasR, PDAL and LAStools read from it (written.py)
  cog/gdal.json            what GDAL finds in the COGs of lasrust (cog.py)
  geotiff/<name>.tif, .vrt a raster that the writer of lasrust wrote
  geotiff/gdal.json        what GDAL reads from them (geotiff.py)
  outline/outlines.txt     outlines of triangles that lasrust made, as WKT
  outline/gdal.txt         what GDAL finds of them (outline.py)
  geotiff_read/<name>.tif  a raster that GDAL wrote (geotiff_read.py)
  geotiff_read/gdal.json   how, and what GDAL reads from it
  geojson/<name>.geojson   vectors that the writer of lasrust wrote
  geojson/gdal.json        what GDAL reads from them (geojson.py)
  flatgeobuf/<name>.fgb    the same layers and a few more, in FlatGeobuf
  flatgeobuf/gdal.json     what GDAL reads from them (flatgeobuf.py)
  geopackage/<name>.gpkg   the layers of flatgeobuf/, in GeoPackage
  geopackage/gdal.json     what GDAL and SQLite read from them (geopackage.py)
```

A vector file is read as JSON, not by GDAL, which changes a number that two
features share (V381). Its `features` are sorted by their coordinates and
numbers; `ids_in_file_order` says how they came, and where numbers are missing or
come twice, `places_in_file` gives the place in the file of each feature, from 0.
A ring starts at its smallest position, in the direction that it had, and the
parts of a multipolygon and the rings of a polygon but the first are sorted, since
lasR starts a triangle at any corner. Coordinates and attributes are as written.

The files of `info/` are not lasR's: they record what lasrust prints (CL-4),
run in `tests/data`, or in the data directory for `large/`, with `/` between
the parts of a path. They were reviewed when they were committed, and
`run.sh info` compares them with PDAL. The head of
[info.rs](../../crates/lasrust-cli/tests/info.rs) says how they are written
again.

Those of `plan/` record what lasrust prints too (EN-17), run in the same places
with one thread and 4 GiB of memory. The head of
[plan.rs](../../crates/lasrust-cli/tests/plan.rs) says how they are written again.

The summaries of `laz/` are those of the point clouds of a case: the points
are what LAStools' `laszip` decompresses from the file. Those of `made/`
also name the source and the writer (`laszip-items` and
`laszip-items-refused`: LASzip's own encoder, called by
`tools/reference/laz_items.cpp` with the item versions of the file name,
the second for files that lasrust refuses, V74), give the fields and items of the
LASzip record and the number of chunks of the chunk table (`laszip`), and
say whether `laszip` gives back the records of the source byte for byte
(`records_equal_source`). `laszip` decompresses a COPC file in another
order than the order of its chunks in the file, which PDAL's `readers.las`
and lasrust follow: a test compares the points of a COPC file as a
multiset.

Those of `copc/` give the hierarchy of a file and, for each query, the count
and the sums and sorted digests of some attributes of the points that lasR
and PDAL read, or their error (`tools/reference/copc.py`). lasR holds the
point source as `i16` and clamps it (V15), and both lose points of
`coarse.copc.laz` (V114).

The files of `written/` are not lasR's: a test of `lasrust-io` (`writer_files.rs`,
and `copc/written.rs` for the COPC files) writes them, and checks that the
writer still writes the same bytes and that what the programs read is what it
was given. Their JSON holds `laszip` (header, records and points, as in a
summary), `lasinfo` (its warnings), `pdal` (as in `inputs/`, with the codes of
the CRS and `extra_dimensions`, the extra bytes PDAL shows by itself) and
`lasr` (the points of a file lasR wrote from it, and the `epsg` of
`summarise`). `alias.las` has an extra-bytes attribute named `z`, which PDAL
takes for its dimension Z: its `pdal` holds the values of that attribute there.

Nor are those of `geotiff/`: tests of `lasrust-io`
([files.rs](../../crates/lasrust-io/tests/geotiff/files.rs)) write them, and check
that the writer still writes the same bytes and that GDAL read what it was given.
`vrt.vrt` names its files `vrt_<i>.tif`, in their order, by names that not every
system has, which the script gives them. `past_4_gib.head` and
`past_4_gib.<byte>` are the start and the last tile, at that byte, of a file of
4.3 GB.

Nor are those of `geojson/`, `flatgeobuf/` and `geopackage/`: tests of `lasrust-io`
([one](../../crates/lasrust-io/tests/geojson/files.rs),
[another](../../crates/lasrust-io/tests/flatgeobuf/files.rs),
[the third](../../crates/lasrust-io/tests/geopackage/files.rs)) write them, as above.

Nor is `outline/outlines.txt`: a test of `lasrust-algo`
([outline_golden.rs](../../crates/lasrust-algo/tests/outline_golden.rs)) writes it,
and checks that GDAL found each polygon valid, with the parts, the holes and the
area of its triangles.

`cog/` has the digests of files that are not kept: a test of `lasrust-io`
([cog.rs](../../crates/lasrust-io/tests/geotiff/cog.rs)) makes them again and
compares the digests, what GDAL read with what was written, and that no cell of
an overview is `unequal` to that of GDAL. A test of `lasrust-engine`
([cog.rs](../../crates/lasrust-engine/tests/rasters/cog.rs)) does so with the files
`run_*`, which the stage `write_cog` writes in runs: the exit of phase 5.

In every file the output directory of the run is written `@OUT@`, the
placeholder of the corpus.

## What lasrust is expected to produce differently

`manifest.json` holds, per case, `deviations`: the differences between lasR
and the specification that touch the golden result. They come from the
`Deviations:` line of the case, from the cell lists of `tests/corpus/cells`,
and, for the CRS of summaries and rasters, from `golden.py` itself, which
works out from the CRS records of the sources what ST-3 and IO-56 give
(entries marked `"derived": true`). For a CRS known by a code it needs to
know whether the EPSG table of DM-40 holds the code: `EPSG_TABLE` in
`golden.py` lists the codes of the corpus, checked against
`crs-definitions` 0.6.0, and the script stops on any other code. Each entry
has:

- `ids`: the deviations of section 12 of the specification (`V21`), the open
  questions of section 14 (`OQ-15`) whose answer decides the fields, or a
  requirement that makes lasrust refuse what lasR accepts (`V9` with FX-5);
- `touches`: what differs, in words;
- `fields`: what a test must not compare with the golden file, in these
  forms:
  - a JSON pointer into `result.json`, such as `/0/summary/npoints`, or
    `result.json` for all of it;
  - `<file>#header:<key>` for a key of the summary of a point cloud or of
    the header of a raster (`crs.vertical_epsg` names a nested key), and
    `<file>#header` for the whole header;
  - `<file>#records` for the list of records, `<file>#attribute:<name>` for
    one attribute of `points`, `<file>#points` for the count, the bounds and
    the record digests, `<file>#extra_bytes` for the extra-bytes digests;
  - `<file>#order` for the order of the points: the sorted digests are
    compared, those in file order are not;
  - `<file>#band:<name>` for cells of a band, with `cells`;
  - `<file>#features` for which features a vector file has, `<file>#ids` for
    their numbers, `<file>#attribute:<name>` for one attribute of them, and
    `<file>#z` for heights that lasR cut to 1/1000 (V386), which lasrust has at
    most that much higher;
  - `<file>` for the whole output, `stdout.txt` for the printed text;
- `cells`, for each `#band:` field: the `[row, column]` pairs, from 0, rows
  from the north, of the cells that differ, or `"all"` when the raster
  lasrust writes has another grid (a VRT that lists other files).

A test compares everything else exactly, or within the tolerances below, and
checks the fields an entry names against the specification instead. An
empty list means that lasrust must reproduce the golden result. A generic
helper that applies the entries must handle:

- a file present on one side only: a field `<file>` names a file that one
  side writes and the other does not (a file of 0 points, V35; a crash or
  an error of lasR, V18, V31);
- arrays of different lengths under a named pointer (the metrics of
  `summary`, the list of files of `write_las` or `rasterize`): compare
  nothing below that pointer;
- `cells` given as `"all"`: the band differs everywhere, and its grid may
  differ too (the header fields named with it).

The manifest also lists, per case, its description, whether it is
hand-written, its golden files, the text files kept for reference only
(`reference_only`, below) and the other files it wrote; per input, with its
placeholder (`@TESTDATA@/...`, `@DATA@/...`), its size and SHA-256; and
`run.cpus`, the CPUs of the machine that made the files.

## Fields that are not comparable

Whatever the case, these fields come from GDAL or LASlib, or from the
machine, and a test does not compare them:

- `crs.wkt` and `crs.epsg` of raster headers: GDAL's reading of the file.
  For a GeoTIFF a test compares `crs.horizontal_epsg` and
  `crs.vertical_epsg`, which are the codes of the GeoTIFF keys of the file
  as DM-36 reads them: key 3072 when it holds a code; none when key 3072
  holds another value than 0 (32767, user-defined, or a private value) or
  key 1024 is 1, for a projection made of user-defined keys whatever key
  2048 holds; else key 2048 when it holds a code; key 4096 as the vertical
  code; for a compound code of the EPSG table, the codes of its parts. A
  code is a value from 1 to 32766. A test
  reads them from the key directory (TIFF tag 34735) without GDAL; GDAL 3.8
  reports keys 3072 and 4096 as a projected CRS alone unless
  `GTIFF_REPORT_COMPD_CS=YES` is set. For a VRT the two codes are those of
  the horizontal and vertical parts of the CRS it carries.
- `crs.wkt` of summaries: GDAL's text or the source's. A test compares
  `crs.epsg` and whether `wkt` is empty.
- `compression` of raster headers: lasR writes ZSTD, lasrust Deflate (V5).
- `size` and `sha256` of a point cloud file, and the `sha256` and `length`
  of its LASzip record (`laszip encoded`): the bytes of a LAZ file depend on
  the encoder.
- `description` of variable-length records: LASlib writes its own.
- `generating_software` and `system_identifier` of a point cloud header:
  lasR writes `lasr with LASlib` and an empty identifier; lasrust writes
  `lasrust <version>` and an empty identifier (spec IO-23).

## Text kept for reference only

`stdout.txt` of `info_example`, and `log.txt` and `profile.json` of
`processing_log_files`, are listed in `reference_only`: a test reads them to
see what lasR prints, not to compare. The specification requires less:

- `info` (ST-2) prints the lines `Source`, `Size`, `Extent`, `Points`,
  `Area`, `Density` and `Coord. ref.`, then one line per attribute of DM-2
  with its name, type and description. The values of `Extent`, `Points`,
  `Area` and `Density` must equal lasR's; the CRS name, lasR's internal
  attribute `flags` and the layout of the lines need not.
- `log.txt` (EN-48) holds the processing options and one line per chunk; its
  text is not specified. `profile.json` holds timings.
- `progress.txt` (EN-48) holds the percentage done, `100` at the end: it is
  compared.

## Result JSON

`result.json` is the array that lasR's `Engine::to_json` returned (spec
EN-9), as pylasr gave it, indented by two spaces. `area`, `density` and
`pulse_density` of `summary` are compared with a relative tolerance of 1e-12
(`result_tolerance` in the manifest), because lasR merges the areas of
chunks in the order threads finish or files are listed, so that their last
bits change between runs (V19, V40). Every other value is compared exactly,
its type included: an integer never equals a floating-point number of the
same value.

## Rasters

lasR writes GeoTIFF with ZSTD compression, which the tests do not read. Each
GeoTIFF or VRT output becomes a header, `<name>.json`, and its cells,
`<name>.f32`:

| Header key | Value |
|---|---|
| `width`, `height` | Columns and rows |
| `origin` | `[x, y]` of the north-west corner of the grid |
| `resolution` | `[x, y]`, both positive |
| `geotransform` | GDAL's six numbers |
| `extent` | `[xmin, ymin, xmax, ymax]` |
| `bands` | Per band: `name` (the metric, as lasR wrote it), `data_type`, `nodata`, `valid_cells`, `min`, `max`, `sum` over the cells that are not no-data, and `sha256`, of the cells of the band as in `<name>.f32` |
| `crs` | `epsg` when GDAL finds one; `wkt` as GDAL reads it, not comparable |
| `cells` | The name of the file of cells, or null when there is none: `golden.py` keeps cells of up to 100 KB, and of the four larger rasters in its `CELLS_KEPT` |
| `driver`, `compression`, `source` | `GTiff` or `VRT`, the compression lasR used, the file name |

`<name>.f32` holds `width × height × bands` little-endian 32-bit floats: band
after band, each band row after row from the north, each row column after
column from the west. A cell of band `b`, row `r`, column `c` (all from 0) is
at byte `4 × ((b × height + r) × width + c)`. Its centre is at
`x = origin[0] + (c + 0.5) × resolution[0]` and
`y = origin[1] − (r + 0.5) × resolution[1]`. Cells compare exactly for
`max`, `min` and `count`, and within a relative 1e-5 for the other metrics
(VF-2). The band `sum` is the correctly rounded sum of the valid cells, as
`gpstime` below.

A raster without a file of cells is compared through `sha256`, so only where
lasrust gives lasR's cells bit for bit.

### Cells that lasR does not repeat

`triangulate` adds random numbers to the coordinates, from `std::random_device`
and so without a seed that could be set (V296). A case with a `Runs` line (`runs`,
`two_values` and `runs_why` in the manifest) was run that many times, and
`<name>.tif.ranges.json` lists per band the cells that were not the same in every
run: `[row, column, lowest, highest, runs without data]`, the two values null when
no run gave one. `<name>.f32` holds the first run. A raster agrees when at least
999 of 1,000 of its cells lie within the range, widened by 1 mm to either side,
or are empty where a run left them empty; for a cell that is not listed the range
is its one value. With `two_values` a cell must lie within 1 mm of the lowest or
of the highest value: in `dtm_lattice` each diagonal of a square gives one, and
none gives what lies between. `dtm_half_metre` has one such cell, in a rectangle
of four points; for the rest of it the table below holds too.

Another run gives other files, so the manifest keeps the SHA-256 of each file of
such a case. `golden.py --check` compares the files with it and the cells with
their header, and every run that it finds with the ranges; it names the case, the
run and the number of cells that lie outside.
[mod.rs](../../crates/lasrust-io/tests/golden/mod.rs) has the digests and the rule
for tests (`Case::ranges`).

### Tolerances of phase 3

They are those of the exit of phase 3 ([plan](../../docs/plan.md), section 8),
since triangulations depend on lasR's noise and some stages on the order of equal
heights. "Or one" is for cases too small for the share. For the cases here:

| Cases | May differ | None by more than |
|---|---|---|
| `dtm_*` but `dtm_lattice`, and the DTM of `normalize_raster` but for the 33 cells that its header names | 1 cell in 5,000, or one, by more than 1 mm or in having data | 0.1 m |
| `dtm_lattice`, `chm_tin_first` | 1 cell in 1,000 outside the ranges above | |
| `normalize_*` | 1 point in 10,000, or one, by more than a step | 0.1 m |
| `load_raster_*` | no value, by more than 10⁻⁵ relative | |
| `spikefree_distinct`, `spikefree_filter`, `spikefree_height_buffer` | 1 cell in 10,000, or one, by more than 10⁻⁵ relative or in having data | |
| `spikefree_mixed`, `spikefree_adaptive`, `spikefree_megaplot`, whose clouds have equal heights | 1 cell in 200, likewise; of the second where cells lie more than 7 cells inside its query, of the third by more than 10⁻⁵ relative alone: in having data the 8 cells of V341 differ and no other | |
| `focal_*`, `pit_fill_*` | none | |
| `classify_sor`, `classify_ipf`, `hw_classify_sor_filter`, `hw_classify_ipf_filter` | the class of 1 point in 10,000, or one | |
| `classify_ptd*` | 1 point in 1,000 that is ground or in class 7 in one only, the first seed not counted (V335). Which of the two such a point is, is not compared (D320): on points of which none lies on a side of a triangle `delaunay/ptd.txt` does so | |
| `classify_csf*`, `classify_ivf*`, `filter_grid_*`, `sampling_*`, `*sort_*`, `transform_matrix_*` | none | |
| `sampling_voxel_random`, `sampling_poisson_random` | the points; their number not in the first, and by 1 in 100 in the second | |

`spikefree_adaptive` is compared twice, since lasrust reads the points of 20 m
around a query and lasR those of 2 m (D307, D330): the raster of the stage, of
whose cells at the edge of the query at most 150 may differ, and that of the
kernel over lasR's points, by the tolerance of the table everywhere.

The deviations of a case come on top. The classes that have a tolerance are kept
point by point: `<cloud>.classes.u8` has a byte for each point, in the order of
the file, for each cloud of a case with `classify_with_sor`, `_ipf` or `_ptd`
(`Case::classes`).

No case catches a wrong rule for ties, four points on one circle or several at
one place, since lasR decides them by its noise: with the lowest return of each
place instead of the highest (D249) no cell of `chm_tin_first` lies outside its
range, and in `dtm_lattice` either diagonal passes. P3b-1 and P3b-4 test ties by
values worked out by hand.

A VRT output is also kept as lasR wrote it, and each GeoTIFF it lists has its
own header and cells.

## Point clouds

Each LAS or LAZ output becomes a summary, `<name>.json`:

- `size`, `sha256`: of the file as lasR wrote it;
- `header`: the fields of the public header block that a writer decides
  (version, point format, record length, counts, scale, offset, bounds,
  global encoding, GUID, file source ID, dates, software), and
  `compressed` for LAZ;
- `records`: every variable-length and extended record in file order, with
  its user identifier, record identifier, description, length and the
  SHA-256 of its payload;
- `points`: digests of the point records. For LAZ they are those of the
  records decompressed by LAStools' `laszip`.

The digests of `points`:

- `count`; `bounds`, `[xmin, ymin, zmin, xmax, ymax, zmax]` computed from the
  points as `offset + scale × stored`;
- `extra_bytes_per_record`: the bytes of each record after the standard
  fields of its point format (`point_record_length` minus 20, 28, 26, 34,
  57, 63, 30, 36, 38, 59 or 67 for formats 0 to 10): the extra-bytes
  attributes and any byte that no descriptor covers;
- `records_sha256`: the SHA-256 of the raw point records, each
  `point_record_length` bytes as in the file, concatenated in file order.
  It checks the order (EN-38, VF-2);
- `records_sha256_sorted`: the same, with the records sorted in bytewise
  (`memcmp`) order first. It compares the multiset of points;
- `extra_bytes_sha256` and `extra_bytes_sha256_sorted`, when
  `extra_bytes_per_record` is not 0: the same over the extra bytes alone;
- `attributes`: per attribute, bit fields split out (`ReturnNumber`,
  `Withheld`, `ScannerChannel`, and so on, with the meaning of the point
  format), five values:
  - `sum`, `min`, `max` of the stored values. `X`, `Y`, `Z` are the stored
    integers, `ScanAngle` the stored value (a degree for formats 0 to 5,
    0.006 degree for 6 to 10). For `gpstime`, `sum` is the correctly rounded
    sum of the values (Python's `math.fsum`, Shewchuk's algorithm): a test
    reproduces it with an exact summation, or compares the digests;
  - `sha256`: the SHA-256 of the values in file order, each encoded as a
    little-endian 64-bit integer (`i64`), or for `gpstime` as a
    little-endian 64-bit float (`f64`), concatenated;
  - `sha256_sorted`: the same over the values sorted in ascending order:
    numeric for integers; for `gpstime`, the total order of IEEE 754
    (Rust's `f64::total_cmp`: −NaN, −∞, negative values, −0.0, +0.0,
    positive values, +∞, NaN).

  The per-attribute digests compare one attribute when others differ for a
  reason the deviations name (V15, V17, V29).

The attributes of `attributes`, per point format: every format has `X`, `Y`,
`Z`, `Intensity`, `ReturnNumber`, `NumberOfReturns`, `ScanDirectionFlag`,
`EdgeOfFlightline`, `Classification`, `Synthetic`, `Keypoint`, `Withheld`,
`ScanAngle`, `UserData` and `PointSourceID`. Formats 6 to 10 add `Overlap`
and `ScannerChannel`. `gpstime` is in formats 1 and 3 to 10; `R`, `G`, `B`
in formats 2, 3, 5, 7, 8 and 10; `NIR` in formats 8 and 10. Wave packets
(formats 4, 5, 9, 10) and extra bytes are not attributes here: they are in
the record digests, and extra bytes in the `extra_bytes_*` digests.

The file itself is kept beside its summary when it is under 100 KB.

## Grid alignment and cells

`grid/cells.txt` is not made from a corpus run:
[grid_cases.py](../../tools/reference/grid_cases.py) compiles
[grid_cases.cpp](../../tools/reference/grid_cases.cpp) in the reference image
against lasR's own `src/LASRcore/Grid.cpp`, with the compiler and the flags R
built lasR with, and runs it (`tools/reference/run.sh grid`). `golden.py`
neither compares nor removes the directory.

The file holds 26 grids and 3,196 points: for each grid, a line
`G <grid> <xmin> <ymin> <xmax> <ymax> <res> <xmin'> <ymin'> <xmax'> <ymax'>
<ncols> <nrows>` with the box and resolution given to lasR's
`Grid(xmin, ymin, xmax, ymax, res)` and the edges and size it aligned (spec
DM-28); then lines `P <grid> <x> <y> <cell>` with the cell
`Grid::cell_from_xy` returns, `row × ncols + col`, or -1 outside the grid
(DM-29). Numbers have 17 significant digits and read back exactly. The cases
cover halves, negative coordinates, points on cell lines and within a few
millionths of a cell of them, on and beyond each outer edge, resolutions that
do and do not divide the box, and coordinates of UTM northings up to
9,991,000. The file names no lasR commit: it changes only when lasR's results
change. It is checked in the image of the reference commit `c16f7aa9`
(`v0.23`). It was first made at `d106d8a4`, whose `Grid.h` and `macros.h`
are the same and whose `Grid.cpp` differs only in the constructor's check of
the number of cells, which no case reaches: both give the same file.

The tier 1 test is `crates/lasrust-core/tests/grid_golden.rs`: every aligned
edge must equal lasR's to the bit, and every cell lasR's.

## Triangulations

`delaunay/triangles.txt` is made by
[delaunay_cases.py](../../tools/reference/delaunay_cases.py) in the reference
image with lasR's own delaunator (`tools/reference/run.sh delaunay`), of the
stored X and Y of 500 ground points of lasR's `Topography.las` and of five
generated sets: 1,480 points and 2,674 triangles. The format is at the head of
[delaunay_cases.cpp](../../tools/reference/delaunay_cases.cpp). Between points
on one circle the sides are those that the order of the points gives; the stage
of lasR moves the points at random first.

The tier 1 test is `crates/lasrust-algo/tests/delaunay_golden.rs`: every triangle
with no fourth point on its circle must be in both triangulations, and the
circle of every other triangle of lasR's must be empty too.

`delaunay/frozen.txt` is made by the same step with lasR's incremental code, by
the rule with which `spikefree` freezes triangles: 800 points of
`Topography.las`, 500 generated ones, and 8 that show what lasR does with a
point on the side of a frozen triangle (V321), with 1,918 triangles. The format
and the rule are at the head of
[frozen_cases.cpp](../../tools/reference/frozen_cases.cpp). The tier 1 test is
`crates/lasrust-algo/tests/frozen_golden.rs`: every triangle and which are frozen
must be the same, but for the 8 points.

`delaunay/spikefree.txt` is made by the same step with lasR's own `spikefree`:
six generated clouds of a canopy, 3,768 points, with a fixed `freeze_distance`
and with 0, some of whose points a filter leaves out. The last has points on the
four sides of its box, which is one of whole cells. No two points have one height,
so that lasR leaves nothing open. The format is at the head of
[spikefree_cases.cpp](../../tools/reference/spikefree_cases.cpp). The tier 1 test
is `crates/lasrust-algo/tests/spikefree_golden.rs`: every cell must be within 10⁻⁵
relative, and the same cells without data.

`delaunay/ptd.txt` is made by the same step with lasR's `PTD`: the classes of
5,561 generated points in eight sets, and before them random numbers and orders
of equal keys from the C++ library. The format is at the head of
[ptd_cases.cpp](../../tools/reference/ptd_cases.cpp). The tier 1 tests are
`crates/lasrust-algo/tests/ptd_golden.rs`, where every class must be the same but
that of the first seed (V335), and those of
`crates/lasrust-algo/src/ptd/like_cpp.rs`. `delaunay/ptd_large.txt` has the classes
of `Topography.las`, `MixedConifer.las` and `Megaplot.las`, in the format that
[delaunay_cases.py](../../tools/reference/delaunay_cases.py) gives, for the test
of the large fixtures beside it, by D320. `delaunay/ptd_jittered.txt` has those
of 20,000 generated points in the same format: every class, that of each outlier
too, must be lasR's. The points were chosen by lasR alone: those on which it
finds the same when it leaves no cell out (V322).

## Filters of rasters

`raster_filters/` is not made from a corpus run:
[raster_filter_cases.py](../../tools/reference/raster_filter_cases.py) calls the
functions of lasR's own library in the reference image
(`tools/reference/run.sh filters`). `golden.py` neither compares nor removes the
directory.

`cases.txt` has a line `I <name> <ncols> <nrows> <raster>` for each input, whose
cells are the first band of `<raster>` of this directory, or are in `cells.f32`
when that is `-`, and after it a line for each case: `focal <fun> <size> <res>`
or `pit_fill <lap_size> <thr_lap> <thr_spk> <med_size> <dil_radius>`.
`cells.f32` holds, in the order of the lines, the cells of each input marked `-`
and those that lasR makes in each case, little-endian `f32`, no data −9999.

The tier 1 test is `golden_files_of_lasr` of
`crates/lasrust-algo/tests/raster_filters.rs`: every cell equals lasR's to the
bit, but for the windows that lasR shrinks (V295), a `size` of 0 (V309) and the
141 cells of V310.

## Crowns

`crowns/` is not made from a corpus run either:
[crown_cases.py](../../tools/reference/crown_cases.py) grows the crowns with the
class of lasR's own library in the reference image
(`tools/reference/run.sh crowns`), and fails when they are not those of the stage
in a pipeline. `golden.py` neither compares nor removes the directory.

`cases.txt` has a line `I <name> <ncols> <nrows> <west> <north> <res>` for each
raster of heights, and after it a line
`C <th_tree> <th_seed> <th_cr> <max_cr> <seeds>` for each case. `cells.bin` holds,
in the order of the lines, little-endian, the heights of a raster (`f32`, no data
−9999), and for a case x, y and z of each seed (`f64`) and the label of each cell
(`u16`): the place of its seed in the list, from 0, or 65535.

The heights are the highest Z of `MixedConifer.las` and `Megaplot.las` in cells
of 1 m, the seeds lasR's tops of these cells or of the points, and there are
eight rasters that the script makes. The tier 1 test is `golden_files_of_lasr` of
`crates/lasrust-algo/tests/crowns.rs`: every cell is in the crown that it has in
lasR.

## The cloth simulation

`csf/` is not made from a corpus run either:
[csf_cases.py](../../tools/reference/csf_cases.py) calls the class of lasR's own
library in the reference image (`tools/reference/run.sh csf`), with one thread.
`golden.py` neither compares nor removes the directory.

A line of `cases.txt` and `large.txt` is a case: the cloud, the six parameters in
the order of the first line, the number of particles, a digest of the bits of
their heights, the number of ground points, and a digest of the class of each
point, 1 or 0 (FNV-1a over words of 64 bits). The cloud is a file of `data/lasr`
in `large.txt`, and in `cases.txt` the place, from 0, of a cloud in `clouds.bin`:
its number of points (`i32`), a scale and three offsets (`f64`), and x, y, z of
each point (`i32`), little-endian.

The tests are `golden_files_of_lasr` and `golden_files_of_lasr_large_fixtures` of
`crates/lasrust-algo/src/csf/tests.rs`: every height and every class equals lasR's.

## The fixtures as PDAL reads them

`inputs/` is not made from a corpus run either:
[inputs.py](../../tools/reference/inputs.py) has PDAL 2.9.0 of the reference
image read every uncompressed LAS file of `tests/data`, the synthetic
fixtures of `MANIFEST.json` and lasR's (`tools/reference/run.sh inputs`).
`golden.py` neither compares nor removes the directory. `inputs/<path>.json`
holds, for the file `tests/data/<path>`:

- `source`, the path; `count` and `bounds` of the points PDAL read, the
  bounds computed from the stored integers as above;
- `attributes`: per attribute of DM-2, under its name there, and per typed
  extra-bytes attribute (types 1 to 10) of DM-3, the five values of
  "Point clouds" above and `kind`: `stored` for integers, the stored values
  as `i64`, X, Y and Z and the scan angle of formats 6 to 10 recovered from
  PDAL's values and checked to give them back; `value` for the values
  `offset + scale × stored` as `f64` (GPS time, float extra bytes, and
  64-bit integers too large for an `f64` to hold exactly). The six flags
  are attributes, 0 or 1;
- `header`: the fields of the public header block as `pdal info
  --metadata` reports them (file source ID, global encoding, GUID as PDAL
  prints it, its 16 bytes in file order grouped 4, 2, 2, 2 and 6, version,
  point format, record length, header size, offset to the point data,
  creation date, scales, offsets, the bounds the header declares with 15
  significant digits, system identifier and generating software); PDAL
  gives no global encoding for LAS 1.0 and 1.1, and the point format of a
  copy is left out;
- `copy`, when PDAL read a copy of the file made the way the specification
  reads it: formats 4, 5, 9 and 10 relabelled 1, 3, 6 and 8 (DM-4), which
  PDAL refuses; `defects/vlr_count_too_large.las` with the 1 record it holds
  counted, which PDAL refuses; `defects/counts_legacy_larger.las` with the
  64-bit count of the records it holds, where PDAL reads the 64-bit count
  of 60 and IO-24 the legacy count of 100;
- `error`, PDAL's message, for the files that it refuses and that IO-24
  refuses too: a header that counts more records than the file holds.

What PDAL reads differs from DM-2 in one way, which a test applies to the
reader's values: in formats 0 to 5 it reads class 12 (overlap) as class 0
with its `Overlap` flag set, so these formats have an `Overlap` attribute
here. Extra bytes of files older than LAS 1.4, which PDAL does not read from
their descriptors, are read through its option `extra_dims`, as stored
numbers; type 0, the deprecated arrays and the bytes no descriptor covers,
which the specification carries as opaque bytes, are not attributes here.
`manifest.json` lists the files and the PDAL version. The tier 1 test is
`crates/lasrust-io/tests/las/fixtures.rs`.

## Points kept by voxels and cells

`voxels/` is not made from a corpus run:
[voxels.py](../../tools/reference/voxels.py) runs the stages `sampling_voxel`,
`sampling_pixel`, `sampling_poisson`, `filter_grid`, `classify_with_ivf` and
`sort` of lasR on four clouds of 300 to 1,990 points, one of them a piece of
`Topography.las` (`tools/reference/run.sh voxels`). `golden.py` neither compares
nor removes the directory. Each file holds the points of a cloud, then for each
stage what lasR ran and what it kept, classified or sorted; the lines are
described at the top of the script. Where lasR draws random numbers only the
count is kept. The tier 1 test is `crates/lasrust-algo/tests/voxels.rs`.

## Intervals selected with `.lax` files

`lax/` is not made from a corpus run either:
[lax.py](../../tools/reference/lax.py) opens files in the reference image with
the LASlib that lasR vendors, as lasR opens them, and records the intervals of
point records that lasR takes from their index (`tools/reference/run.sh
lax`). `golden.py` neither compares nor removes the directory.

`lax/<name>.txt` holds, after two comments, a line
`F <points> <xmin> <ymin> <xmax> <ymax>` with the point count and the box of
the header, then 71 lines, one per region:

- `lasr` or `edge`: a region grown by 1e-9 on each side, as lasR grows it
  before it asks LASlib, or a rectangle whose edges are exactly on cell
  lines, which lasR never asks for;
- `R <xmin> <ymin> <xmax> <ymax>` or `C <x> <y> <radius>`;
- `outside`, when the region does not meet the box of the header and lasR
  reads nothing; else the number of points LASlib reads in the region (-1
  where it was not counted, for the benchmark tiles), the number of
  intervals, and the intervals as `<first>-<last>`, both ends included, in
  LASlib's order.

Numbers read back exactly. The regions are the box of the header, its 4 by 4
parts, some with a buffer, the buffer strips that the tiles around would
read, rectangles and circles of many sizes at places drawn from a fixed
sequence, boxes on cell lines, and circles on the edges. The files
are those of lasR's fixtures that have an index, `header_bounds_stale`, whose
points lie partly outside the box of its header, and the four benchmark
tiles. For the last five, `lax/<name>.lax` is the index, written by lasR's
`write_lax` (352 KB in all); the others are in `tests/data/lasr`.

`lax/defects.txt` says what lasR does with indexes that are damaged or are
those of other files: a line `<index>: <outcome>` for a `summarise` of a
rectangle of `Topography.las` that holds 1,522 points; what lasR reads of two
files of different scales, with and without an index (V87); and the intervals
LASlib gives for four odd indexes of `Example.las`. It is kept for
reference: the tests make the same indexes and name it.

The tier 1 tests are in `crates/lasrust-io/tests/lax`. The intervals of a region
marked `lasr` must be LASlib's; those of a region marked `edge`, all of which
have a width and a height, hold LASlib's and more (V85).
