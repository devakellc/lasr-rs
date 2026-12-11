# Golden files

What lasR produced for the cases of [tests/corpus](../corpus/README.md) marked
`Golden: yes`, in forms that a tier 1 test reads without GDAL, PDAL or lasR
(spec VF-1). [golden.py](../../tools/reference/golden.py) writes them from a
run of the corpus in the reference image; see
[tools/reference/README.md](../../tools/reference/README.md) for the commands.
Do not edit them by hand.

They take about 2.0 MB: 75 cases, of which 1.3 MB of raster cells, most of
it the 1 m raster of the `bcts` tiles.

## Layout

```text
tests/golden/
  manifest.json            lasR commit, image, tool versions, inputs, cases
  <case>/result.json       the result JSON lasR returned
  <case>/<name>.tif.json   header of a raster output
  <case>/<name>.tif.f32    its cells
  <case>/<name>.vrt        a VRT output, as written
  <case>/<name>.las.json   summary of a point cloud output (also .laz.json)
  <case>/<name>.las        the file itself, when under 100 KB (also .laz)
```

In every file the output directory of the run is written `@OUT@`, the
placeholder of the corpus. `manifest.json` lists, per case, its description,
its golden files and the other files the case wrote (logs, profiles), which
are not kept; and, per input, with its placeholder (`@TESTDATA@/...`,
`@DATA@/...`), its size and SHA-256.

## Result JSON

`result.json` is the array that lasR's `Engine::to_json` returned (spec
EN-9), as pylasr gave it, indented by two spaces.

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
| `crs` | `wkt` as GDAL reads it from the file, and `epsg` when GDAL finds one |
| `driver`, `compression`, `source` | `GTiff` or `VRT`, the compression lasR used, the file name |

`<name>.f32` holds `width × height × bands` little-endian 32-bit floats: band
after band, each band row after row from the north, each row column after
column from the west. A cell of band `b`, row `r`, column `c` (all from 0) is
at byte `4 × ((b × height + r) × width + c)`. Its centre is at
`x = origin[0] + (c + 0.5) × resolution[0]` and
`y = origin[1] − (r + 0.5) × resolution[1]`.

A VRT output is also kept as lasR wrote it, and each GeoTIFF it lists has its
own header and cells.

## Point clouds

Each LAS or LAZ output becomes a summary, `<name>.json`:

- `size`, `sha256`: of the file as lasR wrote it;
- `header`: the fields of the public header block that a writer decides
  (version, point format, record length, counts, scale, offset, bounds,
  global encoding, dates, software), `compressed` for LAZ;
- `records`: every variable-length and extended record in file order, with
  its user identifier, record identifier, description, length and the
  SHA-256 of its payload;
- `points`: digests of the point records. For LAZ they are those of the
  records decompressed by LAStools' `laszip`.
  - `count` and `bounds` (`[xmin, ymin, zmin, xmax, ymax, zmax]`, computed
    from the points as `offset + scale × stored`);
  - `attributes`: per attribute, the `sum`, `min` and `max` of its stored
    values, bit fields split out (`ReturnNumber`, `Withheld`, and so on).
    `X`, `Y`, `Z` are the stored integers, `ScanAngle` the stored value (a
    degree for formats 0 to 5, 0.006 degree for 6 to 10), and the sum of
    `gpstime` is the correctly rounded sum of the values;
  - `records_sha256_sorted`: the SHA-256 of the raw point records, each
    `point_record_length` bytes as in the file, sorted in bytewise order and
    concatenated. It compares the multiset of points, whatever their order;
  - `extra_bytes_sha256_sorted`, when the records have extra bytes: the same
    over the extra bytes alone.

The file itself is kept beside its summary when it is under 100 KB.
