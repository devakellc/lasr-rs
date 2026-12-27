# Test data

The fixtures of lasrust (plan 2.3, work package P0-3). Eight groups, each
with its own origin and license:

| Where | What | Origin | License |
|---|---|---|---|
| `tests/data/synthetic/` | Synthetic LAS, LAZ, COPC and EPT files | Made by [generate.py](../../tools/fixtures/generate.py) | GPL-3, as this repository |
| `tests/data/lasr/` | lasR's fixtures of at most 256 KB | lasR, `inst/extdata` at commit `c16f7aa9` (`v0.23`) | GPL-3 |
| `tests/data/laz-crate/` | Two LAZ files of formats 4 and 5 | The encoder of the Rust crate `laz` 0.14.0, from `synthetic/formats` | GPL-3, as this repository |
| `tests/data/raster/` | Three GeoTIFF files with cells of 10 m over `Topography.las`, two of 32 by 32, for `load_raster`: `topo_10m.tif` on multiples of 10 m with a hole without data, `topo_10m_beside.tif` 4 m beside them with two bands (V298), and `topo_10m_wide.tif` of 58 by 58, which goes on for 14 cells beside the points (V481) | Made by [rasters.py](../../tools/fixtures/rasters.py) | GPL-3, as this repository |
| `tests/data/heights/` | `topography.laz`, the first point of each height of `Topography.las`, 46,779 points of which no two are equally high, for `spikefree` (ST-16) | Made by [heights.py](../../tools/fixtures/heights.py) from lasR's file | GPL-3 |
| `tests/data/terrain/` | `west.laz` and `east.laz`, two tiles of 80 by 80 m side by side, points of ground, water and trees, for whole pipelines of the terrain stages | Cut from lasR's `Topography.las` by [terrain.py](../../tools/fixtures/terrain.py) | GPL-3 |
| `tests/data/indexes/` | A LAZ file of 102,400 points and a LAS file of 400 beside it, without a spatial index, with that of lasR, with a wrong one and with that of lasrust, for `write_lax` (ST-37) | Made by [indexes.py](../../tools/fixtures/indexes.py), which describes them, with lasR; `own_*` by a test of `lasrust-cli` | GPL-3, as this repository |
| `tests/data/wkt/` | 38 WKT strings for CRS extraction (P1-1) | GDAL 3.8.4 of the reference image; lasR's fixtures and results; a USGS 3DEP tile | See [WKT strings](#wkt-strings) |
| Data directory, not committed | lasR's larger fixtures and four benchmark tiles | lasR at `c16f7aa9` (`v0.23`); USGS 3D Elevation Program | GPL-3; public domain |

Everything committed under `tests/data` takes about 1.8 MB.

## Synthetic fixtures

[generate.py](../../tools/fixtures/generate.py) writes them with the Python
standard library, byte by byte: a fixed seed, a fixed creation date (day 345
of 2026) and no timestamp, so that two runs give the same bytes. PDAL
compresses the LAZ files and writes the COPC file; LAStools, at the commit
of the reference image, writes the LAS 1.5 files (`las2las -set_version 1.5`)
and compresses the LAZ defect files in chunks of 10 points (`laszip
-chunk_size 10`), whose header counts the generator then sets; the generator
makes the EPT octree, its tiles before compression, `ept.json` and the
hierarchy.

[MANIFEST.json](synthetic/MANIFEST.json) lists every file with its purpose,
the requirements of the specification it serves, its LAS version, point
format, point count, bounds, scale, offset, CRS codes and SHA-256, and what
PDAL read from it (`pdal`). For some files it also records what lasR did
with them (`lasr_observed`): observed at `d106d8a4` when the fixtures were
made, and again at `v0.23`, which gave the same points, messages and errors.

| Directory | Files | What for |
|---|---|---|
| `formats/` | 25 | Every valid pair of LAS version and point format: 1.0 and 1.1 with formats 0 and 1, 1.2 with 0 to 3, 1.3 with 0 to 5, 1.4 with 0 to 10. 100 points, every field varied, the extremes included (IO-22, DM-2, DM-4) |
| `defects/` | 12 | Header defects a tolerant reader must survive (IO-24), and stale header bounds (DM-24); two of them also as LAZ |
| `crs/` | 17 | The same 50 points with each kind of CRS record (DM-35, DM-36), a WKT too long to be parsed among them (D75) |
| `extrabytes/` | 1 | Extra-bytes descriptors of types 1 to 10 with and without scale and offset, type 0, a deprecated array type, trailing bytes (DM-3) |
| `edges/` | 19 | Two tiles sharing an edge and their VPC, points on 1 m and 7 m cell lines, negative coordinates (DM-20, DM-21, DM-28, DM-29); pairs of files of other scales whose points round over edges between chunks, along X and along Y, one file also as COPC (DM-14, D136), a lattice for a raster window (FX-15, D138), and three tiles around an empty corner, at positive and at negative coordinates (DM-30), and two files far apart, one with points outside its header box (DM-24) |
| `gps/` | 2 | Two tiles side by side, one with GPS week time and one with adjusted standard GPS time, which one file cannot hold together (IO-27, V97) |
| `pdrf6/` | 16 | One format 6 dataset as LAS, LAZ, COPC and EPT with the same scale and offset (VF-4) |
| `las15/` | 2 | That dataset as LAS 1.5, LAS and LAZ, made by LAStools: refused (IO-22, D14) |

The EPT dataset `pdrf6/ept` has a root tile `0-0-0-0` that holds points,
three depths, and a hierarchy in two files: `0-0-0-0.json` gives node
`1-1-0-0` the count −1, and `1-1-0-0.json` holds that node and its subtree.
PDAL reads the EPT, the COPC and the LAZ copies and returns exactly the
points of `dataset.las`.

What PDAL and lasR do with the defect files, as recorded in the manifest:

| File | PDAL 2.9.0 | lasR `v0.23` |
|---|---|---|
| `counts_legacy_smaller.las` (legacy 60, 64-bit 100, 100 held) | 100 points | 60 points |
| `counts_legacy_larger.las` (legacy 100, 64-bit 60, 100 held) | 60 points | 100 points |
| `counts_legacy_smaller.laz` (the same in 10 chunks of 10 points) | 100 points | 60 points |
| `counts_legacy_larger.laz` (the same in 10 chunks of 10 points) | 60 points | 100 points |
| `count_larger_than_file.las` (150 said, 100 held) | Fails: invalid point count | Fails: end-of-file after 100 of 150 points |
| `count_smaller_than_file.las` (60 said, 100 held) | 60 points | 60 points |
| `truncated_last_record.las` (100 said, 99 and a part held) | Fails: invalid point count | Fails: end-of-file after 99 of 100 points |
| `extrabytes_unbacked.las` | 100 points | 100 points, a warning |
| `extrabytes_bad_record_length.las` | 100 points | 100 points |
| `vlr_count_too_large.las` | Fails: VLR flows into point data | 100 points, a warning |
| `geokeys_count_too_large.las` | 100 points, GeoTIFF errors, no CRS | 100 points, a warning |
| `header_bounds_stale.las` | 100 points | 64 points: drops those outside the header bounds |

IO-24 reads 100 points from each of the four count files: the count that
matches the 100 records of a LAS file, and the count that the chunk table of
a LAZ file allows, more than 90 and at most 100 for 10 chunks of 10 points
(in one chunk of 50,000 points, as PDAL and LAStools write by default, both
counts would be allowed). The LAZ files are read by the LAZ reader (P1-3).

PDAL does not read point formats 4, 5, 9 and 10 at all ("Unsupported LAS
input point format"); lasR reads them.

The LAS 1.5 files (`las15/`) have a header of 393 bytes, which adds the
largest and smallest GPS times and a time offset, and the LAZ file holds the
item `POINT14` of version 4, as `lasinfo` of the image reports. PDAL reads
both, the points of `pdrf6/dataset.las`, and so does lasR, without a warning
(V20); lasrust refuses them (IO-22, D14). No sample file of LAS 1.5 from
ASPRS was found: the ASPRS LAS repository holds the specification only, LAS
1.5 R00 of 2025-08-26 as a PDF, without data or a license for data.

Regenerate, or check that the committed files are what the generator makes:

```sh
tools/reference/run.sh fixtures              # in the reference image
python3 tools/fixtures/generate.py           # needs PDAL, las2las, laszip
python3 tools/fixtures/generate.py --check   # needs neither, run by CI
python3 tools/fixtures/generate.py --no-pdal # keep the files tools made
```

`--check` regenerates the files the generator writes itself in a temporary
directory and compares them byte for byte, with the manifest. It does not
remake the files PDAL and LAStools made, whose bytes depend on their
versions; it checks their SHA-256 against the manifest, which records the
SHA-256 of the file each was made from and the command (`lastools`). A full
run validates every file with `pdal info` and fails when a well-formed file
does not give the count, bounds and CRS of the manifest.

## lasR's fixtures

Copied from lasR's repository, directory `inst/extdata`, at the reference
commit `c16f7aa913fdcdad23e0966850693570d5aaff7d`, the tag `v0.23` (plan
2.2), with `git show <commit>:inst/extdata/<path>`. lasR is GPL-3. The files
of at most 256 KB are committed in `tests/data/lasr/` with the layout of
`inst/extdata`; [SHA256SUMS](lasr/SHA256SUMS) lists them. They were first
copied at the earlier reference commit `d106d8a4`; every file of that copy
has the same bytes at `v0.23`, which adds the two files of lasR issue 320.

- Committed: `Example.las`, `Example.laz`, `Example.lax`, `example.copc.laz`,
  `las14_pdrf6.laz`, `extra_byte.las`, `malformed_extrabytes.las`,
  `extra_byte_datatype0.las` and `extra_byte_deprecated.las` (10 points of
  format 0 each, an extra-bytes attribute of type 0 or of the deprecated
  type 13 before a float `Amplitude` of 42.5; added in `v0.23` for lasR issue
  320), `nocrs.las`, the `.lax` files of `Megaplot`, `MixedConifer` and
  `Topography`, `bcts/bcts.vpc`, the four `bcts/bcts_N.lax`,
  `bcts/bcts_dsm_5m.tif` (lasR's `load_raster` test), and `ept-test-multi`.
- Not committed, fetched into the data directory: `Megaplot.las`,
  `MixedConifer.las`, `Topography.las` and the four `bcts/bcts_N.laz`. Their
  companions (`.lax`, `bcts.vpc`) are fetched beside them as well, so that
  `<data>/lasr/bcts` is a complete catalog.
- Not copied: the PCD files and their `.bbox`, `bcts/bcts.gpkg`,
  `Example.rds`, `benchmarks/` and `ui/`. PCD and GeoPackage are out of scope
  for version 1 (spec 1.2); the others are R objects, benchmark records and
  web assets.

Known limits (plan 2.3): lasR's fixtures cover LAS 1.0, 1.2 and 1.4 and point
formats 0, 1, 6 and 7 only. `ept-test-multi` has no root tile, which PDAL
does not read, and is a requantised copy of `Topography.las`: it is compared
with lasR's counts only.

## Files of the `laz` crate

`formats_las1.3_pdrf4.laz` and `formats_las1.3_pdrf5.laz` are the synthetic
fixtures of these names, compressed in chunks of 30 points by the encoder of
the Rust crate `laz` 0.14.0 with its default items. It labels the wave
packets version 2, which LASzip and lasR refuse, though they are LASzip's
version 1 (V76): `run.sh laz` checks that `laszip` gives back the records of
the fixtures from copies with the label 1. A test checks that they are what
`laz` writes, and another writes them again
(`crates/lasrust-io/tests/las/laz_limits.rs`).

## WKT strings

`tests/data/wkt/` holds CRS as WKT strings, one per file, without a trailing
NUL or newline, for the tests of DM-36 in `crates/lasrust-core/tests/crs.rs`.
All but the last are real: written by a tool or found in a file.

| File | Origin |
|---|---|
| `gdal_<srs>_<format>.wkt` | `gdalsrsinfo --single-line -o <format> EPSG:<srs>` with GDAL 3.8.4 and PROJ 9.4.0 in the reference image, the trailing newline removed: WKT 1 (`wkt1`), WKT 2 of 2015 and 2019 (`wkt2_2015`, `wkt2_2019`) and ESRI's (`esri`, `-o wkt_esri`), of projected CRS in metres (26917), US survey feet (2263) and feet (2222), geographic (4326), geocentric (4978), vertical (5703, 6360) and compound (`26917+5703`, 7415, 5498) CRS. In WKT 2 GDAL gives a compound EPSG code its code on the root only (7415, 5498), as it does for all 277 compound codes of the EPSG table. ESRI's form of a compound CRS is two roots separated by a comma (`7415`, `5498`, `26917+5703`, `2263+6360`, `3005+5713`, `6339+5703`) |
| `gdal_esri<code>_<format>.wkt` | The same for `ESRI:<code>` (102100, 102003): CRS whose authority is ESRI, not EPSG |
| `gdal_2949_boundcrs_wkt2_2019.wkt` | `gdalsrsinfo --single-line -o wkt2_2019` of the WKT 1 that `crs-definitions` 0.6.0 holds for EPSG:2949, whose `TOWGS84` clause GDAL writes as a `BOUNDCRS` |
| `gdal_quoted_wkt1.wkt`, `gdal_quoted_wkt2_2019.wkt` | `gdalsrsinfo --single-line` (`-o wkt1`, `-o wkt2_2019`) of GDAL's WKT 2 of EPSG:26917 with its name changed by hand to `NAD83 / UTM zone 17N "survey" [site (A)]`, which WKT writes with doubled quotes |
| `lasr_bcts_liblas.wkt` | The `liblas` copy of the WKT record of lasR's `bcts/bcts_1.laz` (the four tiles hold the same) |
| `lasr_gdal_2949_wkt2.wkt`, `lasr_gdal_3005_wkt2.wkt` | `crs.wkt` of lasR's `summarise` in `tests/golden/edit_attribute` and `tests/golden/nothing_stream`: the WKT 2 GDAL made for lasR from an EPSG code |
| `usgs_ca_northcoastranges_b23_502378.wkt` | The WKT record, an extended record, of the first benchmark tile |
| `derived_26917_wkt1_parentheses.wkt` | Not real: `gdal_26917_wkt1.wkt` with parentheses for brackets, which WKT 1 allows and no tool at hand writes |

The strings of GDAL describe CRS of the EPSG Geodetic Parameter Dataset,
held by PROJ's database and distributed under the EPSG terms of use; those of
lasR come with lasR (GPL-3); the USGS tile is public domain.

## Large files and benchmark tiles

[fetch.py](../../tools/data/fetch.py) puts the files listed in
[manifest.json](../../tools/data/manifest.json) into the data directory:
`$LASRUST_DATA` when it is set, else `data/` at the root of the repository,
which git ignores. It checks the size and SHA-256 of every file and skips
those already present and correct.

```sh
python3 tools/data/fetch.py                  # everything, from the URLs
python3 tools/data/fetch.py --group lasr     # lasR's files only
python3 tools/data/fetch.py --group replay   # the recording of the remote query
python3 tools/data/fetch.py --group benchmark --from-dir /path/to/tiles
python3 tools/data/fetch.py --list           # what is present
```

The `lasr` group (18 MB) comes from the raw files of the public repository
`r-lidar/lasR` at the reference commit. The `benchmark` group is four USGS
3DEP tiles of the project `CA_NorthCoastRanges_B23` (196 million points,
940 MB, LAS 1.4, point format 6), public domain data of the USGS 3D Elevation
Program. The first, `USGS_LPC_CA_NorthCoastRanges_B23_502378.laz`, is the
45,243,335-point tile of lasR's COPC benchmarks. The USGS server answers
HTTP 429 to bursts of requests; the script retries with pauses.

The `replay` group is what the remote benchmark query of the plan (2.3) asks
for: the `ept.json`, 9 hierarchy files and 1,592 tiles of the USGS 3DEP dataset
`AZ_BrawleyRillito_TL_2018` (391 MB, public domain), from the public bucket
`usgs-lidar-public`, four files at a time. The local test server serves it to
the tests of the requirement QR-4, which run on request:

```sh
LASRUST_DATA=$PWD/data cargo test -p lasrust-io --test ept -- --ignored replay
```
