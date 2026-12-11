# Golden files

What lasR produced for the cases of [tests/corpus](../corpus/README.md) marked
`Golden: yes`, in forms that a tier 1 test reads without GDAL, PDAL or lasR
(spec VF-1). [golden.py](../../tools/reference/golden.py) writes them from a
run of the corpus in the reference image; see
[tools/reference/README.md](../../tools/reference/README.md) for the commands.
They are a faithful record of lasR, never adjusted to the specification. Do
not edit them by hand.

They take about 3.5 MB: 150 cases, of which 1.6 MB of raster cells, most of
it the 1 m raster of the `bcts` tiles.

## Layout

```text
tests/golden/
  manifest.json            lasR commit, image, tool versions, inputs, cases
  <case>/result.json       the result JSON lasR returned
  <case>/stdout.txt        what lasR printed, for cases that keep it (info)
  <case>/<name>.tif.json   header of a raster output
  <case>/<name>.tif.f32    its cells
  <case>/<name>.vrt        a VRT output, as written
  <case>/<name>.las.json   summary of a point cloud output (also .laz.json)
  <case>/<name>.las        the file itself, when under 100 KB (also .laz)
  <case>/<name>.txt        a small text output (log, progress, profile)
```

In every file the output directory of the run is written `@OUT@`, the
placeholder of the corpus.

## What lasr-rs is expected to produce differently

`manifest.json` holds, per case, `deviations`: the list of differences
between lasR and the specification that touch the golden result, from the
`Deviations:` line of the case. Each entry has:

- `id`: a deviation of section 12 of the specification (`V21`), an open
  question of section 14 (`OQ-16`) whose answer decides the field, or a
  requirement that makes lasr-rs refuse what lasR accepts (`FX-5`);
- `touches`: the fields, cells or points concerned, in words;
- `file`, when the entry is about one output file;
- `cells`, when the entry lists raster cells: `[row, column]` pairs, from 0,
  rows from the north.

A test compares everything else exactly (or within the tolerances below) and,
for the fields an entry names, checks the behaviour of the specification
instead. An empty list means that lasr-rs must reproduce the golden result.

The manifest also lists, per case, its description, whether it is
hand-written, its golden files and the other files it wrote; per input, with
its placeholder (`@TESTDATA@/...`, `@DATA@/...`), its size and SHA-256; and
`run.cpus`, the CPUs of the machine that made the files.

## Fields that are not comparable

Whatever the case, these fields come from GDAL or LASlib, or from the
machine, and a test does not compare them:

- `crs.wkt` of raster headers and of summaries: GDAL's text, which lasr-rs
  cannot produce without a CRS database (decision D4). Compare `crs.epsg`
  only. Where lasR makes the WKT of a summary from a code, the case names V30.
- `compression` of raster headers: lasR writes ZSTD, lasr-rs Deflate (V5).
- `size` and `sha256` of a point cloud file, and the `sha256` and `length`
  of its LASzip record (`laszip encoded`): the bytes of a LAZ file depend on
  the encoder.
- `description` of variable-length records: LASlib writes its own.

## Result JSON

`result.json` is the array that lasR's `Engine::to_json` returned (spec
EN-9), as pylasr gave it, indented by two spaces. Numbers are compared with a
relative tolerance of 1e-12 (`result_tolerance` in the manifest), because
lasR merges the areas of chunks in the order threads finish or files are
listed: `area`, `density` and `pulse_density` of `summary` may differ in
their last bits between runs (V19, V40). Every other number is exact.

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
| `bands` | Per band: `name` (the metric, as lasR wrote it), `data_type`, `nodata`, and `valid_cells`, `min`, `max`, `sum` over the cells that are not no-data |
| `crs` | `epsg` when GDAL finds one; `wkt` as GDAL reads it, not comparable |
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
  - `sha256_sorted`: the same over the values sorted in ascending numeric
    order.

  The per-attribute digests compare one attribute when others differ for a
  reason the deviations name (V15, V17, V29).

The file itself is kept beside its summary when it is under 100 KB.
