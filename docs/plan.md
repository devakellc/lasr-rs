# lasrust implementation plan

| | |
|---|---|
| Status | Draft 5: phase 1 ended on 2026-12-24, phase 2b on 2026-12-26 with version 0.1.0. Phase 7 ended on 2026-12-28 with version 0.2.0, phase 8 on 2026-12-29 with version 0.3.0, phase 9 on 2026-12-30 with version 0.4.0. What the exits of the phases 2a to 5 still wait for stands under each |
| Date | 2026-12-30 |
| Companion document | [spec.md](spec.md) |

This plan says in which order the specification is built and how each step is
checked. Identifiers such as IO-6 or QR-3 point to requirements of the
specification.

## 1. How the plan is organised

The work is cut into phases 0 to 6; phases 2, 3 and 5 have parts. A phase has
a goal, an entry condition, work packages and exit criteria. A work package is
a unit of review: one pull request when it is small, a short series when it is
not. It names the requirements it covers and states when it is done, as tests
that can be run.

Phases 0 to 2 were planned in detail from the start, because they lead to the
first release. Phases 3 to 6 were outlined. Each of them starts with a work
package that turns its outline into detailed work packages, using what the
earlier phases taught, as P3-0 and P4-0 did.

There are no calendar dates. Phase 0 measures how fast the work goes; dates
can be added after it. The size column of the overview is a rough count of
Rust lines, without tests. These counts are estimates made from the size of
the matching lasR code. They serve to compare phases, not to schedule them.

Section 12 maps every requirement of the specification to the work package
that delivers it.

## 2. Ground rules

### 2.1 Definition of done

A work package is done when all of this holds:

- its tier 1 tests (VF-1) exist and pass in continuous integration on Linux,
  macOS and Windows;
- when its "Done when" names lasR, PDAL or GDAL, the interoperability job
  passed on the commit and its golden files are committed;
- `cargo fmt --check` and `cargo clippy -- -D warnings` pass;
- public items have documentation comments;
- no dependency was added outside the list of the specification (QR-12);
- when it has a performance criterion, the measurement is recorded in
  `docs/benchmarks.md` with the machine, the data and the command;
- any difference with lasR found on the way is added to section 12 or 14 of
  the specification in the same pull request.

### 2.2 Porting from lasR

Translating lasR code is allowed (decision D2). Each ported algorithm records
its origin, as file and commit, and the license of that origin, in a comment
at the top of the module and in `THIRD_PARTY.md`.

Licenses of the origins: lasR itself and `chm_prep` are GPL-3; CSF and the
vendored LASzip, which holds the LAX index code, are Apache-2.0; the
incremental Delaunay code (`hporro`), `delaunator`, `ptd` and `spikefree` are
MIT; LASlib is LGPL.

The origins are pinned: lasR at the tag `v0.23`, commit `c16f7aa9`
(2026-12-19), and for the COPC writer `copc-stack` at `4c33c16a`. Each phase
starts by checking whether the pins should move, and a move is a recorded
decision.

At the start of phase 1 the owner moved the lasR pin from `devel` at
`d106d8a4` to `v0.23`, 20 commits later, before any Rust code depends on the
golden files (2026-12-21, decision D22 of the specification, P1-0). The
`copc-stack` pin is unchanged, but upstream closed its pull request 341
without merging it on 2026-12-11 and deleted the branch: the commit is
reachable as `refs/pull/341/head` of `r-lidar/lasR`.

### 2.3 Test data

- **lasR fixtures.** Copied from `inst/extdata` at the reference commit, with
  their origin and license listed in `tests/data/README.md`: `Example.las`,
  `Example.laz`, `example.copc.laz`, `las14_pdrf6.laz`, `extra_byte.las`,
  `extra_byte_datatype0.las` and `extra_byte_deprecated.las` (new in
  `v0.23`), `malformed_extrabytes.las`, `nocrs.las`, `Megaplot.las`,
  `MixedConifer.las`,
  `Topography.las`, the four `bcts` tiles with their `.lax` and `.vpc`, and
  `ept-test-multi`. They cover LAS 1.0, 1.2 and 1.4 and point formats 0, 1, 6
  and 7 only. `ept-test-multi` has no root tile, which PDAL does not read,
  and is a requantised copy of `Topography.las`: it is compared with lasR's
  counts only.
- **Synthetic fixtures.** Made by a generator kept in the repository (P0-3),
  for what the lasR fixtures do not cover (VF-7).
- **Benchmark tiles.** Four USGS 3DEP tiles of `CA_NorthCoastRanges_B23`
  (196 million points, 940 MB), the first of which is the
  45,243,335-point tile, format 6, of lasR's COPC benchmarks. They are pinned
  by URL and SHA-256 in `tools/data/manifest.json` and fetched into the data
  directory, `LASRUST_DATA`, on an internal disk.
- **Remote benchmark.** The query of lasR's EPT benchmark: a 10,000-acre
  rectangle of the USGS 3DEP EPT `AZ_BrawleyRillito_TL_2018`, which returns
  58,636,837 points. A recording of what it asks for, `ept.json`, the 9
  hierarchy files and the bodies of the 1,592 tiles, 391 MB, is fetched into
  `LASRUST_DATA` by `tools/data/fetch.py --group replay`, with the checksums in
  `tools/data/manifest.json`, and the local test server serves it. Grown by up
  to 30 m the query needs the same files, so that chunks may have buffers up to
  that width.
- Tests that need the network are optional. They report requests and bytes,
  not wall time.

### 2.4 Reference outputs

The interoperability image (VF-1) holds lasR built from the reference commit:
the R package in a private library, and pylasr, lasR's Python module, as the
driver that runs a JSON pipeline and returns `Engine::to_json`, because R
returns other structures. lasR's standalone executable does not build at the
reference commit (its `Makefile` omits `src/LASRapi`, compiles
`RcppExports.cpp`, and `main.cpp` declares an `execute` that does not exist;
these files are the same at `d106d8a4` and `v0.23`, where `make` stops even
earlier because the `Makefile` does not define `USING_GDAL`).
The image also holds PDAL, GDAL and LAStools' `laszip`, for `linux/amd64`.

Reference tooling under `tools/reference/` (its README gives the commands):

- builds each pipeline of the corpus (`tests/corpus`) with lasR's R functions
  and saves the JSON lasR generates, with placeholders in place of absolute
  paths; a few hand-written pipelines pin the defaults of omitted keys;
- runs it with the driver, checks the outcome each case expects, and stores
  outputs and result JSON with a manifest;
- converts outputs to neutral golden files (`tests/golden`) that tier 1 tests
  read without any tool: rasters as a JSON header and raw little-endian
  `f32` cells; point clouds as summaries with digests of the records and of
  each attribute, in file order and sorted, and the file itself when small;
  result JSON as lasR returned it. The manifest lists, per case, the
  deviations of section 12 and the open questions that touch its golden
  result, so that a test knows what lasrust produces differently.

### 2.5 Continuous integration

GitHub Actions on `devakellc/lasrust`.

- On every push to a pull request, drafts included, and to `main`: format, lints,
  the documentation of the code (`cargo doc`, private items included, a warning
  such as a broken link being an error); tier 1 tests on Linux x86-64, macOS
  arm64 and Windows x86-64, with and without the default features; a compile
  check for Linux arm64 without the `remote` feature; `cargo deny`. The build
  for Linux arm64 with `remote`, whose TLS crypto provider is native code, is
  checked at each release (P2b-4a, QR-9).
- The repository is public since 2026-12-24, and the standard runners of GitHub
  cost a public one nothing, so that only the time counts: the tests of each
  system run in parts side by side, which `tools/ci/tests.py` cuts by how long
  the test programs take. Larger runners are billed all the same: none is used.
  A change of documents alone runs nothing, but one of the specification does,
  whose tables two tests compare with the code. A branch takes in `main` before
  the run on which it is merged, so that the merge gives the tree that was
  tested, documents apart; it is not merged otherwise.
- Every night on `main`, and by hand for a branch, by the workflow
  `nightly.yml`, which this plan and the specification mean where they say
  nightly. The interoperability job in its image and, beside it, the tests of
  lasR's large fixtures, the two also alone for a branch before its merge
  (`reference_only`); the reads from an S3 server; the read of 64 bytes from a
  public server, by the one test that asks for a host outside; Miri on the
  `cast` module of `lasrust-core`; short runs of every fuzz target, with the
  nightly toolchain: each target of `fuzz/Cargo.toml` in a job of its own, for
  300 s or as long as asked, on a pinned nightly and `cargo-fuzz`, from the
  seeds and what the last run on `main` found, the input that failed and the
  inputs found kept as artifacts (QR-8). The tests of the fuzz package, on
  stable at every pull request (Linux), run the same bodies over the seeds with
  the allocator that counts their memory; those of `lasrust-io`, on the three
  platforms, check the size of the columns only.

## 3. Overview

| Phase | Delivers | Size | Needs |
|---|---|---|---|
| 0 | Workspace, continuous integration, reference tooling, fixtures, measurements that confirm the proposed decisions | 2,000, tools and throwaway | Nothing |
| 1 | I/O core: LAS, LAZ, LAX, COPC, EPT, local and remote, catalog, `lasrust info` | 10,000 | Phase 0 |
| 2a | Engine: JSON pipelines, planner, scheduler, output files, point stages, `summarise`, `write_las`, `lasrust run` | 8,000 | Phase 1 |
| 2b | Rasters: `rasterize`, raster store, GeoTIFF, VRT. First release | 4,000 | Phase 2a |
| 3a | Spatial indexes, products, raster inputs | 3,000 | Phase 2b |
| 3b | Terrain: triangulation, DTM, normalisation, pit filling | 4,000 | Phase 3a |
| 3c | Classification and sampling | 4,000 | Phase 3a |
| 4 | Trees and vectors: local maxima, region growing, hulls, GeoJSON | 4,000 | Phase 3b |
| 5a | COPC writer, COG | 5,000 | Phase 2b; beside phases 3 and 4 if there is capacity |
| 5b | FlatGeobuf, optional formats | 1,500 | Phase 4 |
| 6 | Ready for bindings: stable API, C entry point | 1,000 | Phase 4 |
| 7 | The features of the fork `devakellc/lasR` (D475) | 8,000 | The first release |

Total: about 46,000 lines, against about 24,000 lines of C++ in lasR plus the
parts of LASlib, LASzip and GDAL that are replaced.

## 4. Phase 0: foundations and measurements

**Goal.** A workspace that builds and tests on three platforms, the tooling
that produces reference outputs, fixtures that cover the requirements, and
numbers that confirm or replace the proposed decisions D8, D9 and D11 and the
performance targets.

**Entry.** None. Rust 1.100 and `cargo-deny` are installed on the development
machine.

| ID | Work | Covers | Done when |
|---|---|---|---|
| P0-1 | Workspace: `rust-toolchain.toml`, the five crates and their dependency rule, lint settings, `unsafe` forbidden outside the two allowed modules, the continuous integration of 2.5, `cargo deny` with the license list | AR-1 to AR-4, QR-9 to QR-12, QR-14, QR-15 | Continuous integration is green with one trivial test per crate; `cargo deny check` passes; a tier 1 test fails when a crate breaks AR-1, and `unsafe` outside the two allowed modules does not compile. Done 2026-12-11, pull request 2 |
| P0-2 | Reference tooling of 2.4: the image, the driver, the corpus, the converter | VF-1, VF-2 | The image builds lasR at the reference commit and runs a pipeline. A corpus of at least 30 pipelines for the phase 2 stages exists as JSON with placeholders. Golden files exist for six cases: `summarise` on `Example.las`, on the `bcts` tiles, on `example.copc.laz` and on `ept-test-multi`; `rasterize` max at 1 m on `bcts`, merged; a circle query with `write_las` on `Megaplot.las`. A script shows that every key of the corpus is in appendix B, which confirms D8 or corrects the appendix. Done 2026-12-11, pull request 5: 166 corpus cases, golden files for 157 |
| P0-3 | Fixtures of 2.3: the generator, the copies, the benchmark data | VF-7 | The generator writes: every LAS version and point format; the defects of IO-24; a CRS in an extended record; extra bytes with and without scale; two tiles that share an edge with points on it; points on cell lines; one dataset of format 6 stored as LAS, LAZ, COPC and EPT with the same scale; an EPT with a root tile and a hierarchy file reached through −1. Every fixture is listed with origin and license. The benchmark tiles are pinned and on an internal disk. Done 2026-12-11, pull request 3 |
| P0-4 | Measure LAZ decoding: a throwaway program decodes the 45-million-point tile with `laz`, sequentially, in parallel, and with attribute selection; lasR runs `nothing(read = TRUE)` on it with 1, 4 and 16 threads | Baseline of QR-1, QR-2 | Points per second recorded for both. Rule: at 80 % of LASzip's single-thread speed or more, go on. Below, profile first and decide whether to improve `laz` upstream or to revise QR-1. Done 2026-12-11, pull request 4: 1.05 times LASzip in paired rounds on a shared machine |
| P0-5 | Measure the column layout: unpacking LAS records into columns for point formats 6 and 7; a max-per-cell kernel on scaled `i32` and on `f64` coordinates; a condition on a `u8` column; bytes per point | D9 | Numbers recorded. Rule: keep `i32` when its kernel is within 10 % of the `f64` one. Done 2026-12-11, pull request 4: `i32` is kept, with raster cells computed from the stored integers |
| P0-6 | Measure the remote stack on the remote benchmark of 2.3: a throwaway fetcher reads all the tiles of the query at 1, 2, 4, 8, 16, 32 and 64 connections, with and without decoding; lasR and PDAL run the same query on the same host. Sign requests against MinIO in a container | D11, baseline of IO-6, QR-4, QR-5 | Requests, bytes, connections and time recorded per setting, with the 58,636,837 points as the check. Crate count, clean build time and binary size recorded with the `remote` feature on and off, and the crypto provider that `ureq` bundles, with what it needs to build on the three platforms. Done 2026-12-11, pull request 6: 41.8 MB/s at 64 connections with no throttling; the query with decoding takes 33.3 s at 16 connections against 154.7 s for lasR's best |
| P0-7 | Close the phase | | Specification draft 3: D8, D9 and D11 are confirmed or replaced; section 10.1 holds measured baselines beside each target; OQ-5 and OQ-13 are answered; the P0-4 ratio is confirmed once on a quiet machine (done 2026-12-12: 1.064, section P0-7 of `docs/benchmarks.md`). Done 2026-12-12, pull request 7: OQ-5 and OQ-13 answered as D14 and D15 |

**Exit.** Draft 3 of the specification is committed. If P0-4 or P0-6 fails its
rule, the phase ends with a written decision, not with a silent change of
course.

## 5. Phase 1: I/O core

**Goal.** Read every supported format, local or remote, in parallel, with
counts that match lasR and PDAL. `lasrust info` works.

**Entry.** Phase 0 exit.

| ID | Work | Covers | Done when |
|---|---|---|---|
| P1-0 | Move the lasR reference to `v0.23`, as the owner decided on 2026-12-21 (2.2): the image, the corpus, the golden files, the fixtures, specification draft 5, and a native build for the benchmarks | VF-1, VF-2 | The image builds lasR at `v0.23` under its own tag, beside the image of `d106d8a4`, and the nightly job uses it. The corpus JSON, the run, the cell lists and the golden files are regenerated, and every case whose outcome, result, outputs or cells changed is explained by an upstream commit: 7 of 167, by lasR issues 147, 249, 320 and 332. New cases cover what v0.23 changed or added: `head n` (`reader_head*`), the two rules of issue 147 for circles (`reader_circles_covering`, `rasterize_circle_covering`), lasR's two fixtures of issue 320 read and written, a chunk that a stage empties (`summarise_metrics_emptied_chunk`), `add_attribute` on an attribute of a source, `edit_attribute` of a missing attribute, and two cases that show what lasR's code says (`reader_head_buffer`, `summarise_metrics_one_point`): 185 cases, 175 with golden files. `golden --check` passes on 30 CPUs and on one. Specification draft 5 records the changes, D21 (OQ-20), D22 and V60, and asked OQ-25 to OQ-28, which the owner answered on 2026-12-21 (D23 to D26, with V61). lasR `v0.23` is built natively beside the build of `d106d8a4`, and its series of P0-4 are measured again on a quiet machine and recorded in `docs/benchmarks.md`. Done 2026-12-21, pull request 9: 7 of 167 cases changed, each explained by an upstream commit, and 18 cases were added; on a quiet machine, measured in one session with `d106d8a4`, lasR `v0.23` reads the benchmark tile 3 % faster on one thread and 21 % faster at 16, so `laz` loads it 1.45 times as fast as lasR on one thread (paired) and 1.69 times at 16 threads, against 1.51 and 2.09 in P0-7 |
| P1-1 | Core types: schema, attributes, columns, point cloud, coordinates, grid alignment and cell rule, CRS metadata with the EPSG table, errors | DM-1, DM-2, DM-7, DM-8, DM-11, DM-13, DM-16, DM-26, DM-28, DM-29, DM-35, DM-36, DM-40, BN-2 | P1-1 adds `crs-definitions` as QR-12 pins it, and CC0-1.0 to the licenses of `deny.toml` with it. The EPSG table gives the WKT and the kind that `crs-definitions` 0.6.0 holds for every code of the corpus and for a list of codes of each kind (projected, geographic, `BOUNDCRS`, compound, geocentric, empty, absent, vertical), and a code whose WKT carries another root code keeps its own (ST-3). Unit tests pass, including: grid alignment and the cell of a point on a table of cases computed by lasR's `Grid` in the image, with halves, negative coordinates and points on cell lines; EPSG codes and unit extracted from the CRS of every fixture that has them and from 20 real WKT strings, WKT 1 and WKT 2, simple and compound; no code for `extra_byte.las` and `nocrs.las`; the integer cell path with the conditions of `docs/benchmarks.md`, tested on the resolutions and offsets listed there and on offsets far from the data, which the phase 0 program still refuses. Done 2026-12-21, pull request 8: the golden table of grids and cells, 26 grids and 3,196 points computed by lasR's own `Grid` (`tools/reference/run.sh grid`), equal to the bit; 38 WKT strings; the EPSG table checked over its 6,184 codes against DM-40; the integer cell path with the conditions of DM-16, which no longer refuse grids far from their offset; D27 to D32 and six CRS fixtures with their corpus cases (`crs_geotiff_custom_projection`, `crs_wkt_bytes_after_nul`, `crs_wkt_empty_and_geotiff` (V64), `crs_wkt_esri_authority` (V62), `crs_wkt2_compound_root_code` (V65), `crs_wkt_evlr_and_geotiff` (V66)). Left to later packages: P1-2 and P1-4, that `Record` holds its payload while IO-23 reads that of an extended record only when a writer needs it, and that `Header::records` holds every record of the source in file order, the CRS records included; P2a-3, the limit of DM-12, which `PointCloud::new` does not check; P2b-1, the grid of a raster window (DM-30), which is not `Grid::aligned` of an aligned box, since aligning an aligned box again grows it by a cell, but lasR's `Raster::set_chunk` arithmetic |
| P1-2 | LAS reader: headers 1.0 to 1.4, records, extra bytes, point formats 0 to 10 into columns, tolerance cases | IO-22 to IO-24, DM-3, DM-4 | Every synthetic fixture gives the counts, bounds and per-attribute sums PDAL gives, or those lasR gives for formats 4, 5, 9 and 10, which PDAL does not read; the lasR fixtures give those of the reference. `malformed_extrabytes.las` reads with a warning. `extra_byte_datatype0.las` and `extra_byte_deprecated.las` give an `Amplitude` of 42.5 and keep their 4 opaque bytes per record (DM-3). LAS 1.5 files, LAS and LAZ, made from the synthetic format 6 dataset by the pinned LAStools (`las2las64 -set_version 1.5`), and optionally the ASPRS sample file, are refused with the message of IO-22; P1-2 adds them to the outputs of the fixture generator, with their checksums, and adds `las2las` to the LAStools targets that the reference image builds (it builds `laszip` and `lasinfo` only), so that the image can remake them. A LAZ file whose legacy and 64-bit point counts disagree, which P1-2 adds to the generator, reads with the count its chunk table allows (IO-24). A fuzz target for headers and records ran one hour with no finding Corpus cases: `summarise_formats`, `formats_write_las`, `extrabytes_all_types`, `extrabytes_datatype0`, `extrabytes_deprecated`, the `defect_*` and `crs_*` cases, with the deviations they name (V22, V27, V28, V29, V41, V62, V64, V66): the WKT record is the first that holds something before its first NUL, ordinary before extended, before the key records (DM-35, D30, D32), as `Crs::from_las_records` of P1-1 reads it. `Record` holds its payload: P1-2 decides how IO-23 reads the payload of an extended record only when a writer needs it (P1-1). `Header::records` holds every record of the source in file order, the CRS records included. Delivered in two pull requests. Part 1, the reader of uncompressed LAS files (`lasrust_io::las`), meets: every synthetic fixture and every LAS fixture of lasR gives the count, the bounds and the per-attribute sums and digests that PDAL gives (`tests/golden/inputs`, a new step of the reference tooling, `run.sh inputs`, in the nightly job), PDAL reading formats 4, 5, 9 and 10 through a copy relabelled 1, 3, 6 and 8 as DM-4 reads them, and those lasR gives for every format (`formats_write_las`, under V15 and V29); the defect files that IO-24 counts otherwise than PDAL or that PDAL refuses are compared with what PDAL reads from a copy holding the counts IO-24 chooses; `malformed_extrabytes.las` reads with a warning; `extra_byte_datatype0.las` and `extra_byte_deprecated.las` give an `Amplitude` of 42.5 and keep their 4 opaque bytes per record; LAS 1.5 is refused with the message of IO-22, on a header made in the test; the corpus cases, at the level of the reader, with the deviations they name, which now include V15 for the `crs_*` cases and V28 and V29 where they were missing; `Record` holds a payload that is read or left in the source (`Payload::Unread`), and the header fields a writer needs hold every record in file order. A deterministic loop of 16,000 mutations, truncations at every offset and extreme header fields stand in for the fuzz target. The first review round (2026-12-22) built the owner's D34 to D38 (V67 to V71), bounded what a file can make a read allocate (16 attributes read as 0 at most, IO-24) and the warnings of a file, cut each extra-bytes record into its own descriptors, read extended records from a source whose length is not known, and compares every header field with what PDAL reports. Part 2 meets the rest: the LAS 1.5 files that LAStools writes and `las2las` in the image, the LAZ file whose counts disagree (with the chunk table that P1-3 reads, through `PointCounts::resolve`), and the fuzz target with its nightly job. Part 2 (2026-12-22) meets: the image builds `las2las` and remakes the synthetic fixtures (`run.sh fixtures`), and every reference step gives on it the golden files it gave, but for the SHA-256 of the `Dockerfile` that `tests/golden/manifest.json` records; `las15/pdrf6.las` and `las15/pdrf6.laz`, the format 6 dataset through `las2las -set_version 1.5`, with a header of 393 bytes and in the LAZ file the item `POINT14` of version 4, which PDAL and lasR read whole (V20, `summarise_las15`), are refused with the message of IO-22, which names the file, also in their corpus case at the level of the reader; `defects/counts_legacy_smaller.laz` and `counts_legacy_larger.laz`, the two LAS count files compressed by `laszip` in 10 chunks of 10 points so that only 100 fits the chunk table (in one chunk of 50,000 both counts would), with what PDAL (100, 60) and lasR (60, 100) read from them (`defect_counts_legacy_*_laz`), open with a warning, and reading them with the count of their chunk table is P1-3's; the fuzz targets `las_open` and `las_read` (`fuzz/`, cargo-fuzz and libFuzzer), whose bodies the tests of `lasrust-io` run on stable over the mutations of `hostile.rs` and every LAS and LAZ fixture, and the nightly job that runs each for 300 s, or as long as asked (`fuzz_seconds`). No ASPRS sample file of LAS 1.5 was found. An hour of each target on GitHub (2026-12-22, run 51000494115) had no finding, but its review showed that the job could see neither memory out of proportion to a small input nor anything past the first 64 KiB of a file. The fix round (2026-12-22) gives each call of the reader a budget of memory that an allocator counts (QR-8, D45), inputs up to 256 KiB, and seeds past 64 KiB and at the edge of the budgets (`fuzz/seeds.py`); the defects the review planted now fail both targets, or the one that makes the call. The hour was run again on it (2026-12-22, run 51035320523): 61 minutes of each target, no finding. Done 2026-12-22, pull requests 11 and 13 |
| P1-2c | A bound on the WKT that is parsed, and the fuzz target of the CRS | DM-36, IO-24, QR-8 | A WKT of more than 100,000 bytes, GDAL's limit, wherever it is read, is kept as text and not parsed, with a warning (D75): the limit is in the CRS module (`crs::MAX_PARSED_WKT`), which every WKT passes, and `Crs::unparsed_wkt` tells a reader when to give the warning `WktNotParsed`, as the LAS reader and the catalog of P1-9 do. The fixture `crs/wkt_evlr_long.las` and the case `crs_wkt_evlr_long` show what lasR does with one (V53, V110). The target `crs` reads arbitrary bytes as a WKT, as GeoTIFF keys and as codes, within budgets of its own; its body runs in the tests of `lasrust-core` on stable, over the WKT strings of `tests/data/wkt` and mutations of them. The budget of the CRS in the targets of the LAS reader falls from 100 times the input to 72 times its first 100,000 bytes and 8 times the rest, and without the limit the targets `crs` and `las_open` fail on their seeds. A fuzz run starts from what the last run on `main` found, as well as from the seeds (OQ-55). Done 2026-12-22, pull request 18 |
| P1-3 | LAZ reader: chunk table, parallel decoding, attribute selection, scale and offset conversion, files without chunk table | IO-28 to IO-30, DM-14 | `Example.laz` equals `Example.las` point for point. The `bcts` tiles match the reference. Selected decoding equals full decoding on the selected attributes. A file without chunk table reads, with a warning. A fuzz target for chunk tables exists. Built on the branch `p1-3-laz-reader`, `laz` 0.14.0 without its feature `parallel`: the read units of a LAZ file are the chunks of its table (`LasFile::units`), decoded from their own bytes (`LasFile::read`, or `LasFile::decode` from bytes the caller holds) into the columns of the LAS reader's unpacking, coordinates into the scale and offset of a chunk (`LasFile::select_scaled`, DM-14). A new step of the reference tooling, `run.sh laz`, in the nightly job, makes LAZ files with `laszip` and PDAL from the synthetic LAS fixtures and records what `laszip` decompresses from them and from every LAZ fixture (`tests/golden/laz`): the reader gives that for all 111 and for the 29 LAZ files lasR wrote, every point format in every LAS version, fixed and variable chunks, a last chunk full and one not, fewer points than a chunk, none, extra bytes, wave packets, both encoders; files whose records `laszip` gives back equal their LAS twins; `Example.laz` equals `Example.las` point for point; the `bcts` tiles give what `laszip` decompresses and what lasR's `summarise` counts (`summarise_bcts`), in a test that needs the data directory; a selection gives the values of the LAS twin on its attributes, for formats 6 to 10 and every attribute alone; files without a usable chunk table read with a warning, as LASzip reads them. A deterministic loop of 1,800 mutations, truncations at every offset and tables, records and chunks that lie go through the body of the fuzz target on stable. The first review round (2026-12-22) built the owner's D41 to D44 (V73, V74): the item versions that are read are those that files of LASzip's own encoder show (`laszip-items` of `run.sh laz`, written by `tools/reference/laz_items.cpp`), extra bytes of version 1 are refused; what a read holds follows its range and not a count, a record length or the place of the range in its unit (`tests/laz_memory.rs`, by the peak resident memory of the process); a unit that counts more than 4,096 points a byte is refused; a file that counts no point and holds some gives a warning; the tolerance of DM-14 grows with the offsets; each rule at the edge of what is accepted has a test that fails without it (`laz_limits.rs`). After the second pass of the review, D47 and D48 (V75 to V77): the wave packets that the encoder of `laz` labels version 2 are read, shown by files it wrote (`tests/data/laz-crate`), and points with more than 4,096 extra bytes are refused. With part 2 of P1-2 merged (2026-12-22): the fuzz target `laz_read` (`fuzz/src/laz.rs`) lists the units of a file and reads and decodes points of them, each call within the budget of memory that QR-8 gives, made of the points asked for, the input and the models of the decoder, from seeds that reach past the 64 KiB of the first read of a chunk table and past 65,536 points in a chunk; the block sized from a count, the records kept before a range and the limit of D48, put back one at a time, each fail it, and it found an allocation sized from the count of items of the LASzip record. The two LAZ files whose counts disagree read the 100 points of their LAS twins, against what PDAL counts, and their corpus cases compare lasR's `summarise` (V27). Done 2026-12-22, pull request 14 |
| P1-4 | LAS and LAZ writer | IO-25 to IO-27, IO-31, DM-15 | Read, write, read gives the same points, and the same records except those IO-23 rebuilds or drops, for every fixture. The writer is tested at its own level: for each corpus case below it is given the schema, the CRS and the options that the case's stages produce, and the format, version, header and records it writes are compared with the golden file under the case's deviations, D16 to D19 deciding the fields that were open. The boundary cases of IO-25 pass: version 1 with RGB (format 1, a warning), version 2 with NIR (format 3, a warning), an explicit version below 4 with a record that must be extended (an error), `pdrf` 4 (an error), scan angles of ±90 and ±91 degrees in format 1 and of ±30,000 and ±30,001 steps in format 6 (the first written, the second an error), a WKT CRS in format 1 (LAS 1.4 with the WKT bit), and the same with version 2 (GeoTIFF keys for a WKT whose code the EPSG table knows, a refusal for one without code). lasR and PDAL read our LAZ with variable-size chunks for formats 1, 3, 6 and 7, or the fallback of IO-31 is adopted and recorded. Output bytes are the same with 1 and 8 threads Corpus cases, at the level of the writer: `formats_write_las`, `formats_write_laz`, `remove_rgb`, `add_rgb`, `keep_attributes`, `write_las_version_pdrf` (V31), `remove_attribute_flag` (V47), `write_las_version_only` (V48), `add_attribute_types`, `set_crs_epsg` (V30), `crs_wkt_and_geotiff` and `crs_wkt_and_geotiff_pdrf6` (V52), `crs_wkt_empty_and_geotiff` (V64: the empty WKT record is not written), `crs_wkt_evlr_and_geotiff` (V66: the WKT of the extended record is written, not the keys), `extrabytes_all_types_write`, `extrabytes_datatype0_write` and `extrabytes_deprecated_write` (V43, D26: the opaque bytes lasR drops). The pipeline runs of these cases, the refusals of DM-38 and the merged files of IO-27 belong to P2a-7. Done 2026-12-22, pull request 20, uncompressed and LAZ, at the level of the writer: all of the above holds. lasR, PDAL and `laszip` read variable-size chunks in every format that is written, so that the fallback of IO-31 is not needed (`tests/golden/written`, step `written` of the reference tooling). V90 to V96, D60 to D68 and OQ-85 to OQ-88 came of it. Left to later packages: see the notes after the table. P1-4b (2026-12-23, pull request 32): a file of sources whose GPS times are of two encodings is refused (D137, V97) |
| P1-5 | Byte sources and I/O scheduler: local, HTTP, limits, connections, timeouts, retries, merging, caches, counters, proxies, trusted roots, missing units | IO-1 to IO-11, IO-13, IO-15 to IO-17, VF-6 | Against the fault-injecting server: when it throttles, the limit follows IO-6 (halved once in an interval, then held for 5 s; raised by half while requests wait and nothing speaks against it, D80, D81) and the read completes; a stalled connection times out; retries wait as IO-9 says; ranges merge as specified; counters are exact, connections opened included; no message contains a query string; a missing unit fails or is skipped as asked. Proxies follow IO-16 for each variable, case and scheme, and never serve the credential endpoints. A server whose certificate comes from a private CA is reached with `SSL_CERT_FILE` and with `AWS_CA_BUNDLE`, and refused without either; a public server is reached without either. IO-6 and IO-10 are built with the values of the specification as settings (OQ-6). Delivered in two pull requests. Part 1, pull request 10: locations, byte sources, the HTTP client with its settings, proxies and trusted roots, and the test server (IO-1 to IO-5, IO-7, IO-8 with D33, IO-15, IO-16, the connections opened of IO-13, VF-6). It meets: a stalled connection times out, and so do headers and a body that come too slowly (D33); counters are exact for the connections opened; no message contains a query string; proxies follow IO-16 for each variable, case and scheme; a server whose certificate comes from a private CA is reached with `SSL_CERT_FILE` and with `AWS_CA_BUNDLE`, and refused without either; a public server is reached without either, in a test that needs the network, which is ignored by default and which the job `public-server` of `nightly.yml` runs (P1-12). "Never serve the credential endpoints" is met by P1-6, with the requests without proxy that part 1 offers and tests. Part 2, the I/O scheduler (branch `p1-5b-io-scheduler`; IO-6, IO-7 with the pool at the ceiling, IO-9 to IO-11, IO-13, IO-17), meets the rest, against the test server, which now limits its rate as a test grants bytes, on a clock that only the test moves and with the jitter it gives: when the server throttles, the limit halves (18 to 9), stays there while the bytes grow by 20 % a second, grows by half 5 s after the halving (14) and the read completes (`throttling_halves_the_limit_and_holds_it_for_five_seconds`); it is raised by half on each proof that the last raise did no harm (`the_limit_grows_by_half_on_each_proof`; at 1: `the_limit_at_one`); after a wave of eight throttling answers it falls to 4, once, and is at the ceiling 12 s later, where 64 requests and no more reach the server (`a_wave_of_throttling_answers_is_recovered_from`); twelve bursts of 40 reads take it to 41 and no further (`bursts_raise_the_limit_to_what_they_need`); on a slow link it falls to what the link serves at twice the minimum rate, also at the ceiling with every place taken (`a_slow_link_takes_the_limit_down`, `a_stalled_link_takes_the_limit_down_from_the_ceiling`); retries wait 0.2 s × 2^k × u, a read succeeding on its sixth attempt and one failing after it with the URL, range, attempts and cause in its error (`retries_wait_as_io9_says`), and every transient and final kind of failure goes through them (`every_kind_of_failure_through_the_retries`); ranges merge at the gap and size limits and not one byte past them, out of order, overlapping, repeated and across the end of the object (`ranges_merge_at_the_limits_of_io10` and the tests of `merge`); counters are exact against what two servers saw, connections opened included, for 192 reads of 24 callers with faults mixed in (`many_callers_with_faults_end_with_exact_counters`), and time waiting to the virtual second; a missing unit fails or is skipped as asked (`a_missing_unit_fails_or_is_skipped_as_asked`); IO-6 and IO-10 are built with the values of the specification as settings (`SchedulerSettings`). Also tested: the cache of metadata (IO-11), cancelling with reads waiting and in flight (EN-43), a panic in an attempt (EN-43), requests held back while the bytes not taken by readers pass a setting (the mechanism of IO-14), and, in a simulation of the link and on the scheduler, the rule first specified for IO-6 against four others (OQ-37), of which the owner chose E (D40), the rule of the scheduler until P1-5c replaced it (D81). On Windows the tests of the scheduler first waited 120 s each for a test server that could not stop while a client kept a connection open (a fault of the tests, fixed in review round one); then one test took more than a minute, idle workers waking each other without end and keeping the lock from those at work (a fault of the scheduler, fixed in round two, `idle_workers_sleep_while_nothing_happens`). Part 2 adds no parser of external data, so it owes no fuzz target (QR-8). Done 2026-12-22, pull requests 10 and 12 |
| P1-5c | The rule of the limit of requests in flight, settled (OQ-38, D49): directly after P1-5, in a pull request of its own | IO-6 | Rule E, the rule built, and the rule first specified (A) are compared with F (a cap only from intervals through which a body flowed), G (a cap only when those bodies received less than their share) and a simpler rule without probing, F and G also with a raise judged only once requests started after it could have answered, and with fixed limits as the reference. Each is run on the real scheduler, at the product's defaults, against the test server, and in the simulation: the 15 cases of OQ-37; many reads of 375 bytes; headers at 0.28 s, 1.5 s and 3 s; batches handed over at 20 phases of an interval, and bursts; one slow and one stalled body among small reads; slow links whose rate varies at random; throttling. The table says of each figure whether it was measured or simulated, how often it was run, and what fails or is cut. The owner decides with it; the rule chosen is then built, IO-6 rewritten, the decision recorded and OQ-38 answered. Until then nothing reads remote catalogs or remote data in earnest. First stage, the comparison: done (branch `p1-5c-limit-rule`), as test code in `crates/lasrust-io/src/scheduler/compare.rs`, its table in `docs/benchmarks.md`; the product's rule is unchanged. The owner chose on 2026-12-22 the variant \* of the halving (D80) and rule H-4w (D81), which answers OQ-38. The second stage, in the same pull request, built both and rewrote IO-6: the client tells when the headers of the object came, the rule looks at each request in flight, and rule E is out of the product. `what_the_rule_was_chosen_for`, `the_rule_overruns_no_slow_server`, `where_the_rule_is_weak` and `which_failures_the_rule_answers` pin what the choice rests on in the simulation, among it the headers of a remote catalog, whose measurement in the second half of P1-9 is now fast; the tests of `limit` pin each condition, and `scheduler/tests/panics.rs` that a panic in the rule cancels the run (D130). Building it raised OQ-100, answered by D148. Done 2026-12-23, pull request 19 |
| P1-5d | Why a test of the scheduler hung about once in sixty runs under load | VF-6 | The cause is shown by a trace and by forcing its order, and a test fails every time without the fix. It was the test server, not the scheduler: a body stayed among those that wait for a grant until the server's thread ran again after the last write, so that a test took it for the body of the next request, whose grant was lost; `Rig::settle` could let the clock move too early for the same reason, which made the waiting time of IO-13 look wrong in another test. A body now stops waiting when its last bytes are granted. Done 2026-12-22, pull request 24 |
| P1-5e | A maximum for every object that is read whole | IO-15, EN-42 | No whole object is read without a maximum that its reader states (`ByteSource::read_all`, `read_all_metadata`, `BatchRead::whole`, `HttpClient::get_whole`). Against the test server: an object of exactly the maximum is read and one of a byte more refused, with a `Content-Length`, in chunks and unframed; a body without end and a false `Content-Length` cost no more than the maximum and one byte; one request, no retry, and exact counters (IO-13); the same for local files. Read whole are a local `.vpc` (2 GiB at most), the files of an EPT dataset since P1-8 and a `.lax` (what an index of the points of its file can take, IO-48). The numbers are the owner's (D109), those of a tile and of a remote `.vpc` settings that the EPT reader (P1-8) and the catalog (P1-9) take from `ByteSources::settings`. A whole read of metadata holds two copies and keeps one (`tests/whole_memory.rs`). Left to P2a-4: the bound of the metadata kept (D135). Done 2026-12-23, pull request 29 |
| P1-5f | What a panic in the scheduler's own bookkeeping does | EN-43 | It cancels the run, and every read that waits or comes later ends with an internal error that gives the panic's message (D130); the error is of its own kind, which readers that skip units and an engine that keeps going do not pass over (`Error::ended_run`, IO-17, EN-44). The compiler refuses a change of the state outside the guard. Tests that do not depend on timing make the rule of the limit or the clock panic at the end of an attempt (before, during and after it is counted), when a worker takes a job or looks for one, when reads are handed over, taken and dropped, the last also while the reader unwinds, at a cancel, as the client is shut down and in the `Drop` of the scheduler: nothing hangs, the process goes on, the workers end and the counters can be read. The scheduler's `Debug` shows its state when the lock is only poisoned. An empty body takes no grant at the test server. Done 2026-12-22, pull request 30 |
| P1-5g | Requests of metadata that nobody waits for any more are dropped by the I/O scheduler | IO-11, IO-45 | When the last reader of a request of metadata has gone, by dropping its batch or because another thread gave its read up (`Cutoff`), a request that is queued, waits for a retry or was not yet taken by a thread is withdrawn in the same change of the state: it is never sent, its wait ends, and the rule of the limit is told nothing. One in flight ends by itself, is not retried and leaves nothing in the cache (D169). A read that comes later has a request of its own, also while the old one is in flight (since P1-8c: before, it joined that one and was given its failure). The catalog gives up the headers of the files after the first at fault as soon as it knows it. Tests on the test's clock and the grants of the test server, each failing when its rule is broken, cover each place a request can be in, several readers of one request, ranges merged into one, a reader that joins, a cancel and a panic (D130) in between, a panic of a reader of headers (EN-43), a file before the one at fault, the pages of an EPT dataset after a damaged one, an object of S3 beside the same URL, a batch over two runs of which one is cancelled, a failure that nobody waits for, the pages queued behind the refusal of a hierarchy (D159), and that the threads which read headers end with the catalog. Measured against the test server (`docs/benchmarks.md`): after the error of a catalog of 200 files 0 to 7 more requests come instead of 51 to 62, and 0 to 4 instead of 367 to 378 where the others answer 503. With it, from the review of P1-5c: the counters read the bytes with `Acquire`, a test of D148 with as many requests in flight as the new limit, and its cost in IO-6. Done 2026-12-23, pull request 41 |
| P1-5h | A source that joins a request, or is served from what is kept, learns what the answer said | IO-1, IO-11 | A source that makes no request of its own learns the length of its object and whether it was redirected from the answer that serves it. One that knows the length asks for itself where the request on its way was made without that knowledge, and where what is kept is of another length. Tests hold a request at the test server, or keep its bytes, and compare what a catalog says of LAS, LAZ and COPC files, whole and cut short, with what it says of a file that nobody asked for before, and count the requests; one does so with signed requests of S3. Before, a LAS file cut short was accepted: a catalog said nothing of the points it lacks. Found by the reviewer of P1-5g. Done 2026-12-23, pull request 44 |
| P1-5i | Tests that do not depend on the speed of the machine | QR-8, IO-11 | A test that a machine 8 times slower than usual could fail waits for what it means instead of for time. Texts made to cost, for a pipeline and for a VPC, are read in time linear in their length by comparison, without a limit of time: a text 16 times as long may take at most 4 times as long for each byte, both sides timed over about the same number of bytes (`crates/lasrust-io/tests/cost`), and a quadratic pass that dominates, a scan of all that precedes each byte put into the reader, was caught in every text it was tried on to the end. What the ratio lets through is a quadratic pass that takes less than about 4 times as long as the linear work on the longer text. A reader of headers panics when the test tells it to, and the files before it are answered once the panic is known, so that the number of files asked for is exact. Tests on the system's clock are left where a real timeout is what they test (IO-8, IO-19), and the minute in which something must happen. IO-11 says how many places under the limit requests that nobody waits for can hold. Done 2026-12-23, pull request 50 |
| P1-6 | S3: request signing and credential chain | IO-18 to IO-21 | Signature examples kept in the repository pass, including a GET with a range; SHA-256 and HMAC pass their published vectors. The chain is tested with fake endpoints: the metadata probe gives up within 1.5 s, unsupported setups are named; the defaults of `AWS_HTTPS` and `AWS_VIRTUAL_HOSTING` are tested. The interoperability job reads from MinIO, now from its maintained fork (D97). One manual read of a private bucket is recorded, with static keys made for the test; failing that, the read of that server stands in and the gap is recorded. Delivered in two pull requests. Part 1, signing and the credential chain (`lasrust_io::s3`), meets: the four examples of the S3 documentation, a GET with a range among them, and five cases of the test suite AWS publishes with `aws-c-auth`, two with a session token, give their canonical request or its digest and their signature; what the HTTP client sends is verified by the test server as S3 verifies it; SHA-256 passes the examples of FIPS 180-2 and two vectors of NIST's validation program, HMAC the seven cases of RFC 4231. Each source of the chain is tested on fake files, endpoints and clock, and the client of the endpoints against the test server, whose proxy variables it never follows (IO-16): the probe of a service that never answers, or stops at its second request, gives up within 1.5 s; unsupported setups are named; temporary credentials are renewed before they expire; the defaults of `AWS_HTTPS` and `AWS_VIRTUAL_HOSTING` are tested; no key, token or signature is in a message, a `Debug` or `ureq`'s log at its debug level, and no message shows what a variable, a file or an endpoint holds. The fuzz targets `s3_shared_file` and `s3_credentials` run in the nightly job, with a budget of memory for every call (QR-8). The owner settled what a source that does not work, a profile with keys and other settings, an endpoint in a profile and the name of a bucket at a custom endpoint do (D50 to D53). Part 2 opens S3 locations as byte sources through the I/O scheduler and meets: each attempt is signed when it is made, for the range it asks for, merged or not; the region that a bucket reports is followed and kept; credentials that S3 refuses while requests are in flight are renewed by one request to their endpoint and every read completes; a credential endpoint that fails ends the reads without retries; refusals are named, the clock among them; no message shows more of what S3 sends back than its code, one that lasrust does not know only in the form of a code and never a part of a credential (IO-17); the fuzz target `s3_refusal` runs in the nightly job. The interoperability job `s3` of `nightly.yml`, beside the one that runs lasR, reads from Silo, the maintained fork of MinIO, which publishes no image any more (D97): the fixtures of a bucket that the AWS command line filled, with the bucket in the path and in the host name, the region given and learned, and checks that the server refuses a wrong secret, an unknown key, a session token that is none, no signature and a clock an hour off, and takes temporary credentials (`crates/lasrust-io/tests/s3_store.rs`). The read of a private bucket by hand is the owner's, with `cargo run --release -p lasrust-io --example read_source`; `docs/benchmarks.md`, section P1-6, says how and records it. That read is still to come, and phase 1 ended without it (D189): until then the read of that server stands in. Done 2026-12-22 but for it, pull requests 17 and 25 |
| P1-6c | S3 access that stops working during a run ends it, also with `--allow-missing` | IO-17, IO-20, IO-36 | `Error::concerns_run` says of every error whether it is of the run or of what was read, and COPC's hierarchy pages ask it (D145). Against the test server, a COPC file whose credentials, clock or bucket S3 refuses after the root page ends the query with the cause, for credentials of the environment and of an endpoint that fails, expired by the clock or by what S3 says, and is read whole once the access works; `AccessDenied` and a missing key still leave the pages out. Each code of S3 that lasrust-io knows, and each status without one, is tested for its kind; a refusal whose body is cut is asked for again; a 403 with a reason that is not known ends the run; no message holds a secret. The EPT reader asks it since P1-8b. Left: the engine (P2a-5). Done 2026-12-23, pull request 35 |
| P1-6d | Only data that is absent or may not be read is missing | IO-9, IO-17, EN-44 | A failure that lasts after the retries and leaves open whether the data is there ends the run, also with `--allow-missing` (D149), and so does a signed link that expires (D154). Against the test server, on the hierarchy of a COPC file after its root page (`crates/lasrust-io/tests/remote/missing.rs`): 404, 410, and 403 for a link without a query string, or with an empty one, leave the unit out; 403 for a link with one, also before or after a redirect (D158), 416 to a range within the file, whatever size it gives, 400, 401, 405, 407, 408, 429, 500 to 504, a dropped, reset, stalled or cut connection, a host or a name that cannot be reached, TLS, a proxy that refuses the tunnel, a body that does not match its length, a server that ignores `Range`, a redirect that leads nowhere, an answer that breaks HTTP, a file that changed, a request that panics, a thread that cannot be started and a cancel end the query with the cause; nothing is listed as missing afterwards, and the same file is then read whole. No message shows a query string. `OperationAborted` of S3 is retried as IO-9 says. Every code of S3, every status without one and every kind of failure is tested for its side, and the errors of the remote catalog too. An error of a local file ends the run unless the file is not there, may not be opened, is no regular file or has a name that cannot be one (D162), tested with errors made by hand, with a file that shrinks and in a process without a file descriptor left (`crates/lasrust-io/tests/local.rs`). The EPT reader asks the same rule since P1-8b was merged: a server that fails and a signed link that expires end a query and the search for the probe tile (`crates/lasrust-io/tests/ept/remote.rs`), and so does a local dataset without a file descriptor left (`crates/lasrust-io/tests/ept/descriptors.rs`). P1-8c built the rest for EPT. Left: the engine (P2a-5). Done 2026-12-23, pull request 40 |
| P1-7 | COPC reader | IO-32 to IO-36 | The format 6 dataset read as COPC equals its LAS twin as a multiset. A bounded query fetches only the nodes that touch it, checked with the counters. The depth limit works on a COPC file of at least three depths, added with this package because the one PDAL made has two. A fuzz target for the hierarchy exists Corpus cases: `summarise_copc`, `summarise_copc_chunks`, `reader_copc_depth` (lasR reads the 2,914 points of the root node at depth 0), `write_las_copc_query` (the 384 points of the disc). Built on the branch `p1-7-copc-reader` (`lasrust_io::copc`), it meets: the dataset equals its LAS twin as a multiset of whole points in the files of PDAL, of lasR's writer and of this repository, and so do files of formats 7 and 8; a new step of the reference tooling, `run.sh copc`, in the nightly job, makes COPC files, one of five depths with pages below pages and an empty node among them, and records what lasR and PDAL read of them under more than a hundred queries (`tests/golden/copc`), which the reader gives but where the tools lose points (V114), and every query gives what the whole file, decoded and tested, gives; a corner of the file of five depths takes, on the test server, one request for the first 64 KiB, three for the whole hierarchy, which the first query of a file reads and checks (4,928 bytes, D83), and four for its 7 nodes of 149 (2,296 bytes), and nothing else, by the counters and by what the server saw; the depth limit gives lasR's counts at each depth; the fuzz target `copc_read` (`fuzz/src/copc.rs`); and the four corpus cases with `summarise_copc_buffer`, at the level of the reader: counts, classes, returns and the CRS of `summarise`, the count and largest Z of each chunk, and the points of `write_las` in its order. Left: the areas, densities, histograms and written files of these cases, which are the engine's (P2a), and what a damaged hierarchy means for a local and a remote file (D84, P2a-3). After the first review (2026-12-22): nodes are selected for the scale that their points are read into (DM-23), and D83 to D86 are built. Done 2026-12-22, pull request 22, and 2026-12-23, pull requests 34 (a panic of the scheduler is no missing page) and 37 (a region of a file known to be misplaced is refused) |
| P1-7d | A misplaced COPC node ends the run | IO-34, EN-44 | A point outside the cube of its node, when a query of the file left nodes out (D86), is an error of its own kind, from `nodes` as from `decode`, and `Error::concerns_run` is true for it (D161); `Error::CopcHierarchy` is left for the damage for which a local file is read as plain LAZ (D84), and is false. No such node is left out as a missing unit. Tests: two nodes swapped, with the query of the region before and after the read that finds it. A small package after P1-6d and P1-8b, and before P2a-5, which builds `--keep-going`. Built on the branch `p1-7d-misplaced-copc-node`: `Error::CopcPlaces`, after which every query of the file and every node still to be read gives it, those with nothing wrong too; the tests run on a local file and on one of the test server (`swapped_nodes_end_the_run` in `crates/lasrust-io/tests/copc/damaged.rs`) and with two threads at once. Done 2026-12-23, pull request 42 |
| P1-8 | EPT reader | IO-37 to IO-42 | `ept-test-multi` gives its 73,403 points: lasR's `summarise` counts 73,396, leaving the 7 points outside `boundsConforming` as buffer points, and its `write_las` writes 73,403 (V28, `summarise_ept`, `write_las_ept_whole`). On the synthetic EPT, depth 1 reads the nodes of pages reached through −1: 155 points, where lasR reads 102 (V33, `reader_ept_depth`). The conforming fixture equals its LAS twin and PDAL's count. Schema, point format, scale and offset come from the probe tile, chosen as IO-38 says (D21, V60); the CRS follows DM-35 (`srs.wkt` of the synthetic EPT). On a copy of the synthetic EPT (`tests/data/synthetic/pdrf6/ept`, whose root page points to `1-1-0-0` with −1), read locally and through the local test server: a missing tile and a missing page `1-1-0-0` fail the run, and with the option to allow missing units they are skipped and listed in the report, the tile with its point count and the page with its key and a null count; a missing root page fails the run, with the option or without it (IO-17). A query string on the `ept.json` URL reaches every request. Fuzz targets for `ept.json` and hierarchy files exist. Built on the branch `p1-8-ept-reader` (`lasrust_io::ept`), it meets all of this: `ept-test-multi` equals the points of `write_las_ept_whole`, attribute by attribute, and counts as `summarise_ept` once the 7 points are set apart; the count and the highest point of each of the 16 chunks of `summarise_ept_chunks` come from the tiles of its region alone; the 102 points of `reader_ept_depth` and the 53 of `1-1-0-0`; the synthetic dataset equals `dataset.las` point for point, and PDAL's count and bounds; every LAZ file of the tests, of the 11 point formats, reads as the tile of a dataset; missing and damaged tiles and pages, locally and over HTTP, listed by `EptDataset::skipped`, which the run report prints (P2a-5); 13 requests for the 13 files of the synthetic dataset, all with the query string, which nothing printed shows. The fuzz targets are `ept_info` and `ept_hierarchy`. V120 to V127, V138 and V139 came of it; the owner's D90 to D95, D108, D109 and D131 to D133 are built: a point outside the cube of its node is an error of a query that left nodes out and a warning otherwise, and the hierarchy of a local dataset is checked whole (`tests/ept/places.rs`). For P2a-3: an `EptNode` keeps what its query left out and the scale it was selected for, so that the planner hands on the nodes it was given, asked for with the region of each chunk; and `Error::EptPlaces`, of a tile or of a query, stops the run also with `--allow-missing`. The follow-up P1-8b, on the branch `p1-8b-ept-limits`, built D147, a maximum of 8,388,608 nodes for the whole hierarchy and at most 1,000 missing pages named, and as many missing tiles of EPT (D160), the others counted (`EptDataset::skipped`, `CopcFile::missing`), and D145 for its pages, its tiles and the search for the probe tile (`tests/s3/ept.rs`). The maximum is tested against the test server with a lower one, since a hierarchy that passes the real one is 130 MB of text; at its real size it was read once over HTTP (IO-39). A dataset found too large is refused for good and ends the run (D159). The search for the probe tile reads 1,000 pages at most and leaves out 16 (D157, `the_search_for_the_probe_tile_ends_after_1000_pages`). For P2a-5: the run report prints those counts beside the list. Done 2026-12-23, pull requests 21 and 39 (P1-8b) |
| P1-8c | A remote EPT tile that is no LAS file, a remote EPT hierarchy page that is none, and a remote LAS or LAZ file that is none end the run, and the rest of the tests of EPT under D149, D154 and D162: a small package, after P1-6d and before P2a-5 | IO-17, IO-38 to IO-40 | A remote tile whose body does not begin with `LASF` (D163), and a remote page whose body does not begin as a JSON object does (D165), end the run with an error that names it and says what it is not, also with `--allow-missing`; one that begins so and is damaged is left out; a local tile or page stays with the unit in both cases. Built on the branch `p1-8c-not-a-tile` (`Error::NotTheFile`, `crates/lasrust-io/src/answer.rs`): an answer shorter than `LASF` ends the run too, and an empty one is retried like a 503 first and ends it when it stays empty (D176, `Failure::Empty`, `ByteSources::open_unit`, `crates/lasrust-io/src/scheduler/tests/empty.rs`). The tests that the notes below list are in `crates/lasrust-io/tests/ept/answers.rs`, each for a page and a tile that a query reads and for a page and a tile that the search for the probe tile reads, with `--allow-missing` and without; an error body of S3 sent with 200 in `tests/s3/ept.rs`; those of D162 in `tests/ept/missing.rs` and `tests/ept/descriptors.rs`. A page that is whole JSON and names no node ends the run too (D171), and so does a remote LAS, LAZ or COPC file that does not begin with `LASF` (D172), for which `lasrust info` still goes on (`tests/catalog/remote.rs`, `tests/copc/remote.rs`). Done 2026-12-23, pull request 45 |
| P1-9 | Catalog: files, directories, EPT, VPC reading, parallel headers, order, checks | IO-43 to IO-47, DM-39 | The `bcts` folder and `bcts.vpc` give the same bounds and counts, the same index flags where both sides have them (`bcts.vpc` has no `index:indexed`), and the same CRS codes: 3005 and the vertical 5713 (lasR reports EPSG 3005 alone for the files, V22, and the VPC's compound WKT with code 0: `summarise_bcts`, `summarise_bcts_vpc`, `summarise_bcts_directory`). Order follows IO-43. A file with zero points is left out with a warning. A thousand simulated remote files whose records fit in 64 KiB are catalogued with one request each, within the concurrency limit. A fuzz target for VPC exists. Delivered in three pull requests. The first half, sources of the local file system (`lasrust_io::catalog`), meets: `bcts.vpc` against `summarise_bcts_vpc` (count, area of the boxes, WKT, codes 3005 and 5713), in a test that opens no tile; the `bcts` files, directory and VPC against each other and the golden files (bounds equal in X and Y, counts, index LAX once the VPC's files are opened, codes 3005 and 5713), in a test ignored by default that needs the data directory; the order of IO-43; mixed inputs, zero points, unreadable sources and one file reached twice (D70 to D73); the warnings of DM-39 and of a VPC that its files contradict; the VPC parser, a function of bytes, with its fuzz target `vpc_parse`, and tests on files cut at every byte, 60,000 mutations and texts made to cost memory. The second part (branch `p1-9b-catalog-remote`) meets, against the test server: headers read in parallel through the I/O scheduler (`headers_are_read_in_parallel`), the same catalog and the same error whatever the limit and the order of the answers, cancelling, a thousand remote files with one request each on at most 64 connections (`a_thousand_files_take_one_request_each`), remote files and VPC files, what each costs in requests, and 4,000 files whose headers are not held in memory. The third part (branch `p1-9c-catalog-ept`) meets: an EPT dataset, local, over HTTP and on S3, as the one source of a catalog, against `summarise_ept`, `summarise_ept_synthetic` and `write_las_ept_whole`; three requests to open it; and the golden files of `lasrust info` for both datasets. Reading remote catalogs in earnest (IO-45) waited for P1-5c, since many small reads are what the rule of the limit before it was slowest at (OQ-38; measured in `docs/benchmarks.md`). Done 2026-12-23, pull requests 15, 26 and 36 |
| P1-9d | Tests of the memory that a hostile header takes | IO-33, DM-3, IO-23, QR-8 | The figures of IO-33 for one header fail a test when they grow by 2 to 6 %, or fall by a tenth, with the list of the records kept and not: 77,600 empty records, alone, with a long WKT, with one that costs the most to parse and with descriptors; 59,900 small key directories, 63 full ones, and values that overlap; 21,483 descriptors, and as many as are read with 57,000 other records, or beside the WKT that costs the most. They are counted by the allocator of the fuzz package, since `lasrust-io` allows no `unsafe` (`fuzz/tests/headers.rs`, on Linux in CI). 64 headers read at once over HTTP stay under 690 MB resident, and one under 14 MB, in a process of its own with a setting of glibc that `lasrust` runs without (IO-33) (`crates/lasrust-io/tests/header_memory.rs`, Linux with glibc only). Each file is made in the tests (`fuzz/src/headers.rs`). With the copy of the records that was there before put back, both tests fail in every one of 30 runs on one CPU, and without it none does, nor under load. Building it found a header that took three times what IO-33 said, of extra-bytes descriptors: the first 5,461 are now read (D166). `crates/lasrust-io/tests/las/descriptor_limit.rs` tests the last that is read and the first that is not, in records of several lengths, one that is cut, and copies: to the byte when nothing changed, with the descriptors that were not read behind the others when a stage changed the attributes; `lasrust info` gives the warning once in both forms; two files that differ only in descriptors that were not read are merged without a wrong name (D174). `crates/lasrust-io/src/las/writer/names.rs` does the same to 20,000 random files with a limit of 5 descriptors: no byte is written under the name or type of another, and no name is lost without a warning. Built on the branch `p1-9d-header-memory`. Done 2026-12-23, pull request 46 |
| P1-9e | A warning for a file that is cut short | IO-24, IO-29, CL-4 | Opening a LAZ file whose chunk table should lie at its end or beyond gives the warning `LazCutShort`, beside that of IO-29 (`LazSequential`) where the units are listed as the file is opened, for the probe tile of an EPT dataset and for a file whose two point counts disagree; and opening a file, compressed or not, that does not hold its extended records whole gives `RecordsCutShort` (D178), from the bytes and the length that opening it brought: in the catalog of a run, with and without records asked for, in `lasrust info`, and for the tiles of an EPT dataset. Tests cut LASzip's files, point by point, layered and of variable chunks, from the start of the points to the end, and compare what is read; files with three extended records are cut at every byte of them, and the warning comes exactly where listing them fails, as far as the first read shows it. The catalog tells a cut file alone, in a directory and in a VPC, on disk and over HTTP, its header asked for, joined and kept, with the requests of a sound file; of 20 cut files four are named and the others counted. A COPC file is told wherever it is cut, and its reader refuses it; `lasrust info`, which refuses it, gives the error alone. What is no sign of a cut gives none (an interrupted compressor, an offset of −1, no points, no chunks, a length that is not known), and no fixture does. Each fails when its rule is broken. Done 2026-12-23, pull request 49 |
| P1-10 | LAX reader | IO-48 | For the `bcts` and benchmark tiles the intervals selected for a set of boxes equal those LASlib selects, computed in the image; a bounded read decodes only those intervals. A fuzz target exists. Delivered in two halves. The first, the reader (`lasrust_io::las::LaxIndex`), meets: for 793 regions of 13 files, the four `bcts` tiles and the four benchmark tiles among them, boxes, buffer strips and circles grown as lasR grows them, the intervals equal those LASlib selects, in its order (`tests/golden/lax`, a new step of the reference tooling, `run.sh lax`, in the nightly job without the benchmark tiles); lasR writes the indexes of the benchmark tiles in that step, and they are committed (352 KB), so that the comparison is a tier 1 test. The read of an uncompressed file through an index (`LasFile::lax_index`, `LaxIndex::candidates`, `LasFile::read_candidates`) reads the bytes of the selected records and no other, and gives the points of the whole file filtered by position, on 6,000 regions of 150 files made at random, on `Example.las`, on a file whose header box is stale and, in the data directory, on `Megaplot.las`, `MixedConifer.las` and `Topography.las`, with the counts LASlib gives. An index that is damaged or does not fit its file is not used, with a warning (D55, V86). Truncations at every offset, fields that lie and 20,000 mutations are tests, and one bounds the address space that an index makes its reader reserve. The fuzz target `lax` parses, checks and asks an index, with budgets of memory of its own (QR-8). The second half reads LAZ files with each chunk fetched and decoded once: `LasFile::candidate_reads` groups the intervals of a query by the units of P1-3, one read for each, and `LasFile::read_candidates` gives its points. On LAZ files of every point format, of the encoders of laszip and PDAL, in fixed, variable and no chunks, a query reads the bytes of each chunk that holds a candidate once and no other, and gives the points of the whole file filtered by position; so do the `bcts` tiles, with the counts LASlib gives, in the data directory. Read into another scale (DM-14), 6,400 regions of 160 files give the points of the whole file read into that scale and filtered (DM-23, V87). Done 2026-12-22, pull requests 16 and 31 |
| P1-11 | `lasrust info`, `lasrust version` and a reader-level benchmark harness | CL-3, CL-4, QR-1, QR-2 | `lasrust info --json` gives the fields of CL-4 for every fixture; its golden files are this project's own, reviewed when committed, and their counts, bounds, scales and offsets agree with `pdal info` in the image. `lasrust version` prints what CL-3 says. QR-1 and QR-2 are measured with the harness and recorded. Delivered in four pull requests. The first half (branch `p1-11a-info`, pull request 23) meets: `lasrust version`, whose commit is that of the golden files (`version_names_the_program_and_the_reference`); `lasrust info`, with and without `--json`, for LAS, LAZ and COPC files, directories and VPC files, with the exit statuses of CL-1 and the streams of CL-2 (D101, D102), each file opened once; a golden file for each of the 86 fixtures of `tests/data` that can be opened, for two directories, and for the nine sources of the data directory (`tests/golden/info`), and a test that names the seven that are refused, each with the reason and a part of its message, and fails on a file of `tests/data` that is in no list (`every_fixture_has_a_golden_file_or_a_reason`); `run.sh info`, in the nightly job, in which the kind, version, point format, count, bounds, scales, offsets, records, EPSG codes and unit name of the files of these golden files agree with `pdal info`, bounds to the 10 digits PDAL prints and to the bit with the header, read apart; the harness, `crates/lasrust-io/examples/readers`, whose modes, threads, batches and checks a test runs on small fixtures (`tests/readers_harness.rs`), and `tools/bench/readers.sh`, which runs it beside lasR as P1-0 did, tried on small files only. A VPC whose hrefs are URLs is read already, each file with one request (`the_remote_files_of_a_vpc_are_read_once`). The second half (branch `p1-11b-info-remote`, pull request 43) meets: LAS, LAZ and COPC files, a VPC and an EPT dataset over HTTP and on S3, which give in JSON and in text what they give on disk, with one request for each file read (`every_kind_of_source_gives_what_it_gives_on_disk`); the report on the readable sources beside those that cannot be read, in the form of CL-4 (D104, D150, D164), beside a header that makes a reader panic (D173), beside a directory that is not there or cannot be listed (D167), and beside a server that does not answer, which is given up after 3 files, as is one that redirects to such a server (D168, D170; `crates/lasrust-cli/tests/info_remote.rs`, `info.rs`, and `catalog/readable.rs` of lasrust-io); and that no query string, credential or hidden name reaches either stream. P1-11c (pull request 48) prepared the measurement of QR-1 and QR-2 on the machine at AWS. The record (branch `p1-11d-record`, pull request 52; section P1-11 of `docs/benchmarks.md`): both are met at 1, 4, 8 and 16 threads, the readers loading the tile 1.27, 1.30, 1.44 and 1.82 times as fast as lasR, and a pruned load being 1.67 to 1.71 times as fast as a whole one, with every round counting. Done 2026-12-23 |
| P1-12 | Close what an audit of phase 1 found open: small gaps in the tests, and the texts | VF-4, VF-6, IO-4 | The points that the readers of COPC and EPT give are written as LAS and LAZ and read again, with the records that IO-23 keeps, which completes the round trip of VF-4 at the level of sources (`crates/lasrust-io/tests/las/writer_sources.rs`). A test holds the default of each setting of the remote stack to the number of the specification, and does not compile once a setting is added without one (`the_defaults_are_those_of_the_specification`). A job of the nightly workflow, `public-server`, runs the test of P1-5 that reads from a public server, which no job ran. The `Debug` of a location shows neither a password nor a signature. What the last reviews of P1-9e and P1-11b found untested has a test. D183, D185 and D188 are recorded, and so are the date and the pull request of each package of phase 1; notes that waited for another package say what it built. Branch `p1-12-close-phase-1`. Done 2026-12-23, pull request 51 |

The open question that phase 1 leaves to P2b-4b:

| Question | Package | What the package does until it is answered |
|---|---|---|
| OQ-6 | P1-5, for the defaults only | Builds IO-6 and IO-10 with the values of the specification as settings and tests them against the local server; P2b-4b confirms them on a second host |

What P1-5 part 1 leaves to the packages that build on it:

- Part 2 of P1-5, the I/O scheduler: done, see below. Of the note it was
  left: on a link slower than the ceiling times 1 KiB/s, the rule of IO-6
  (D81) keeps the limit at what the link serves above the minimum rate, and
  the reads complete, where the rule first specified let the retries run
  out when the rate of the link varied (OQ-37).
- P1-6, S3, built what this list asked of it. What stays: against an S3 base,
  a reference `//other/x` becomes the key `other/x` of the same bucket, and a
  key that starts with `/` cannot be written as a location (IO-41).
- P2a-4. Its tests include the test server, `crates/lasrust-io/tests/test_server`,
  with `#[path]`, and take `rustls` as a development dependency.

What P1-4 leaves to the packages that build on it:

- P2a-3, GPS times (D137). A chunk by grid or by query, or one with a buffer,
  can hold points of sources of both encodings in one cloud, whose header is
  that of one source (DM-9), so that the check of the writer does not see it.
  The planner knows the sources of each chunk: it refuses at plan time a
  pipeline that writes `gpstime` from a chunk that takes points of both to
  write, and leaves out of that check the sources that only fill the buffer
  when the buffer is not written (IO-53). Whether written or not, buffer
  points of the other encoding stand beside the others in the cloud: it warns,
  at plan time, when a stage reads `gpstime` across sources of both: a metric
  of it, a condition on it, a sort by it. The same holds for a chunk of one
  source and stages that combine chunks (`summarise`). The header of a chunk
  of several sources says the encoding of the sources whose points are written
  and that have GPS times (`Header::has_gps_times`), not that of a source that
  only fills a buffer that is not written, which would make `encode` refuse a
  right file in the middle of a run; also when its first source has no times.
  A cloud that holds points of both to write, with only the first source named
  to the plan, is written mixed, and nothing after the planner can see it: its
  tests show that such a chunk is refused, by grid, by query and with
  `keep_buffer`.
- P2a-4, memory. A thread that compresses a run of a LAZ file holds little
  more than its records (1.4 MB for format 1) in an ordinary file, but up to
  145 MiB with the 4,096 extra bytes of D48 in format 6 and four scanner
  channels, and 22 MiB in format 1 (measured; the bound is that of a run,
  16 MiB of records, their compressed bytes and the models of each extra byte
  and channel). The planner of memory counts it for each thread, from the
  extra bytes of the schema; `crates/lasrust-io/tests/writer_memory.rs` measures
  the most.
- P5, COPC. The chunks and the chunk table are those a COPC file needs; the
  plan drops the COPC records of a source.

What P1-6 leaves to the packages that build on it:

- P1-9, second half, P1-7 and P1-8. An S3 location opens with
  `ByteSources::open` as any other, and its reads are batched, merged, cached
  and counted alike; `Location::resolve` gives the files of a dataset in a
  bucket. The first S3 location of a run reads the region and the endpoint,
  and may fail for the run as a whole (`Error::S3Setup`,
  `Error::S3Unsupported`); credentials are looked up with the first read, on a
  thread of the scheduler. Nothing lists a bucket: a directory in S3 is not an
  input.
- Tests that need S3 give `ByteSources::with_outside` files, endpoints and a
  clock of their own, as `crates/lasrust-io/tests/s3` does: with
  `ByteSources::new` the shared files are those of the home directory in the
  environment that is given.

What P1-9 leaves:

- P2a-3 and P2a-4, EPT. The catalog of an `ept.json` has one source, which
  holds the open dataset (`CatalogSource::ept`): nodes and tiles are asked of
  it, and the probe tile is not fetched again. Leave to skip what cannot be read
  (`--allow-missing`) is given when the catalog is built
  (`CatalogOptions::missing`). `CatalogSource::point_count` and
  `Catalog::point_count` are `None` when `ept.json` does not count the points
  (D95): a plan then takes the counts of the nodes. The probe tile, up to
  `max_tile_bytes`, is held for the run and counts in the budget (EN-22).
- The limits of records of IO-33 (D134) are three constants of
  `las/records.rs` and two of `las/laz.rs`. What a header takes within them is
  checked since P1-9d, and `MAX_DESCRIPTORS` of `las/extra_bytes.rs` limits
  the descriptors that are read (D166). Point data has a bound of its own,
  `ByteSource::max_unit_bytes` (EN-42): the nodes of COPC since P2a-4c, and since
  P2a-4d a LAZ chunk, a file without a usable chunk table and the list of the
  units, up to 800 MB for 10,000,000 chunks (IO-33). The estimates count that
  list too (EN-23).
- P2a-3b. An attribute whose descriptor was not read (D166) cannot be named: a
  condition, a metric or a stage that names an attribute the points do not
  have, of a file that gave `ExtraBytesNotRead`, fails with an error that says
  why it may not be there, in place of the warning and the 0 of DM-6. The
  check is built (P2a-6a), and has to be called before reading.
- P2a-4, extra bytes of several sources (DM-9, D179, D184, D185): done
  (P2a-4a), with the comparison of what descriptors say of the opaque bytes of
  EPT tiles (IO-40). What it leaves is after the parts of section 6.
- Reads that nobody waits for: done (P1-5g). After the error of a catalog the
  queued headers of later files are no longer asked for (IO-11, IO-45), so that
  what reads after the error waits for the requests in flight at most. A reader
  that blocks in a read on a thread of its own, and that another thread may no
  longer need, takes a place of a `Cutoff` (`crates/lasrust-io/src/cutoff.rs`), as
  the catalog's do; one that hands over a `Batch` drops it. An error that a
  caller goes past must not end the `Cutoff`: the files after it are still
  needed, as those of `lasrust info` are (`Catalog::build_readable`). It needs no
  `Cutoff` for a server that it gives up either: the files that it names
  without asking were never handed to the scheduler, and those that were are
  waited for, since one that is read shows that the server gives files (IO-45).
  A read given up ends with `Error::Cancelled`, for which `Error::concerns_run`
  is true: a reader that skips missing units (IO-17) must drop it, or it would
  end a run that goes on. A request in flight ends by itself (D169); P2b-4b
  looks at that again.
- Remote headers that bring few bytes, or late, at which the rule of the limit
  was slow until P1-5c: `docs/benchmarks.md` has the cases, and `cargo test
  --release -p lasrust-io --test catalog_remote -- --ignored --nocapture` runs them
  again.
- P2a-4, the second step of D74: done by P2a-4d, `Catalog::open`.
- `LasFile::open` still reads with `ByteSource::read`,
  counted as point data; the catalog reads through a source that turns those
  into reads of metadata (`AsMetadata` of `catalog/header.rs`), which goes
  when `LasFile` does so itself.
- P1-10. A `.lax` file counts as an index when it starts with `LASX`; whether
  it can be read whole is known only to the LAX reader.
- P1-11 and the planner. A source of a VPC knows its kind, schema, scale and
  offset only once its file was opened: `Catalog::fill_all` opens them all,
  and a reader that opens one hands it to `Catalog::fill`.
  `Catalog::warnings` only grows at its end; `Catalog::totals`, the counts of
  what it leaves out and the warning of DM-39, is asked for once, at the end.
  The box that a VPC gives stands (D190, the answer to OQ-53).

What P1-11 leaves:

- `Catalog::build_readable` goes on past a source that cannot be read, for
  `lasrust info`, and stops only with a run that has ended (`Error::ended_run`); a
  run keeps `Catalog::build_with`, which stops at the first error. A panic of a
  reader of headers is an error of its file for the first (D173).
- A server that fails for file after file is given up by `lasrust info` alone
  (D168, D186, D187): `Turns` (`crates/lasrust-io/src/catalog/turns.rs`) says
  which file is read next, for a run too, where no file is held back. What
  counts is said by `told` (`crates/lasrust-io/src/catalog/header.rs`), which
  names every kind of `Failure`, so that a new one is decided there and in
  IO-45. The `Cutoff` that it holds ends at the first file whose error ends the
  reading (`Turns::fail`, P1-5g).
- P2a-4 and the engine. The whole engine must still hold QR-1 and QR-2, and
  section P1-11 of `docs/benchmarks.md` has what the readers alone reach. They
  take 5 to 8 % longer than the decoder of phase 0 with every attribute, 1 to
  2 % with four columns. One difference between the two is that the readers make
  new columns for each batch, which an engine that keeps them could save.
- Every package that adds a file to `tests/data`: a source needs its golden
  file of `lasrust info` (`LASRUST_BLESS=1 cargo test -p lasrust-cli --test info`,
  then `run.sh info`), another file its line in `NOT_SOURCES` of that test.

What P1-3 leaves to the packages that build on it:

- P1-7 and P1-8. A COPC node decodes with `LasFile::decode` and
  `Unit::chunk(0..count, offset..offset + size)`, the count and the bytes
  of its hierarchy entry; a layered chunk that stores another count is
  refused. Reading a COPC file through its chunk table gives its points in
  the order of the file, which PDAL's `readers.las` follows and LAStools'
  `laszip` does not. An EPT tile opens on a `MemorySource` and reads as a
  file. Coordinates of a tile read into those of the chunk with
  `LasFile::select_scaled`, whose `Selected::warning` is the warning of
  DM-14, one per source.
- P1-10. `LasFile::read` of an interval decodes the chunks that hold it
  from their first point; many intervals within one chunk decode it many
  times, so LAX intervals are grouped by unit (`LasFile::candidate_reads`).
- The engine. `LasFile::units` lists the units from the chunk table alone,
  for batches made the same on every machine (EN-40); any number of
  threads read one file at once, each read decoding on its own thread.
  Reads should be bounded by batches: a LAZ chunk encodes hundreds of
  identical points a byte, up to some 1,900, and what a read holds follows
  the range it asks for. The planner bounds the ranges; the refusal of a
  count above 4,096 points a byte (D43) is not a bound on memory.
- P2a-4, files without a usable chunk table (D44). Such a file is one unit,
  which `Unit::is_sequential` tells, and each `LasFile::read` of a range starts
  at its first point. P2a-4d built the cursor that reads it in one pass.
- P1-7 and P2a-3. Chunks of very few points are slow to decode, `laz`
  building its models for each: 100,000 chunks of one point took 13.7 s
  in the review, 2.9 s in `laszip`, and 0.07 s as two chunks. It matters
  for the small nodes of a COPC file.
  P1-7 measured about 0.19 ms a node, whatever it holds (appendix C of the
  specification): in a COPC file of a real tile, next to nothing.
- P2a-3, estimates of LAZ sources. Besides the records and columns of a
  batch, each thread that decodes a chunk holds the models of its
  decompressor, whatever the selection: the estimate should count about
  2.4 KB for each extra byte of a record and each thread, and four times
  that for formats 6 to 10, which is at most 39 MB a thread at the 4,096
  extra bytes that are read (D48).
- P1-11. One thread decoding the first benchmark tile into columns, chunk
  by chunk, in release, gave 4.59 million points a second with every
  attribute and 7.35 with Z and the classification, against 4.79 and 7.51
  for the load of phase 0 on a quiet machine (one run of five rounds on a
  shared machine, not a recorded benchmark); P1-11 measures it.

What the specification of the edges between chunks (D136, D138, 2026-12-22)
leaves to the packages that build it:

- P2a-3 and P2a-4, the coordinates of the source. The readers give converted
  points only, and need no change: the engine decodes a unit into the scale of
  its own source, which they do when they are asked for it
  (`Conversion::Same`; for EPT the dataset's, IO-38), tests the region on the
  integers it gets, keeps the points of the region, and then converts them
  (DM-14), with `Conversion` made public in `lasrust-io`. The test stays in one
  place for all kinds of source (DM-23), a unit decoded once serves chunks of
  other scales, and the half step of IO-34 and IO-48 becomes 0 by itself; that
  of IO-40 stays. For the first million points of a benchmark tile the test took
  0.6 ms and the conversion of all of them 7.7 ms, beside 250 ms of decoding
  with every attribute and 161 with Z and the classification (one thread,
  release, a shared machine, not a benchmark): 3 to 5 %, about what converting
  while decoding costs. Sources of the chunk's scale are not converted. A test
  in the reader was the other way: it gives every reader the half-open rules,
  and a unit is then decoded for one region only.
- P2a-3, outer edges (DM-23). `CopcFile::nodes` and `LasFile::candidates` take
  a rectangle or a disc: the planner gives the outer sides of a chunk
  coordinates beyond any point. Points in a square that was left out are
  counted (DM-24).
- P2a-4 and P2b-1b, the cells (DM-29). A raster needs the source's X and Y of a
  point after it was converted. Proposed: a chunk keeps them as two more `i32`
  columns, 8 bytes a point, only when a stage makes cells and only for sources
  whose numbers differ from the chunk's; the planner counts them (EN-13). A
  chunk of one scale and offset, the usual case, keeps nothing.
- The half step of the chunk's scale by which COPC and LAX widen what they
  select could go. It costs nothing when units are decoded into the scale of
  their source: a later package may remove it, with its tests. EPT keeps both of
  its halves (IO-40, D131), since its tiles are read into the scale of the
  dataset, which moves the points of a tile of another scale. What could go
  there is `nodes_scaled` and `select_scaled`.
- P2b-1 and P2b-3, D142. The need of a run is known before its chunks: it is
  `2h + res` when a merged raster has a window and the reader has no query, else
  `h + res`. On the `bcts` tiles by file the review kept 3.6 % more points than
  the files hold, where `h + res` keeps 2.4 %, at 2 m with a window of 6 m, and
  33.0 where 18.0 % at 5 m with one of 55 m; whole LAZ chunks are decoded, so
  that the records decoded were the same in the first case (62 % more than the
  files hold) and 96 where 81 % in the second, and the times could not be told
  apart.
- P3-0, stages that read cells (EN-15). Answered: needs add up along
  connections, and `transform_with` a raster asks for a cell (ST-10); a point
  whose cell is outside the window of its chunk has no value (ST-13); OQ-251 says
  which coordinates give the cell after a matrix. P3b-6 has the case of a
  `focal` on a raster with a window, `focal_window`, in chunks.

What P1-7 leaves to the packages that build on it:

- P1-9. `copc::is_copc` is the test of IO-32, which the catalog uses.
- P1-8. The keys of an octree (`copc::VoxelKey`, ordered as D21 orders them)
  and the closed test of a node against a region serve EPT as well. An EPT
  node needs a slack of its own (IO-40): half a step for the writer and half a
  step for reading into the scale of the dataset. Only something added for the
  scale of a chunk would be a margin (D136).
- P2a-3, whole files. The planner chooses files by their declared box, closed,
  and needs no margin for the scale of the chunk since D136.
- P2a-3. `CopcFile::nodes` gives, for the selection that will read them and for
  the region of a chunk grown by its buffer, the nodes with their points, bytes
  and cubes (EN-13, EN-14), in the order of the file. The first call loads the
  whole hierarchy (D83), 32 bytes a node: on a coordinator thread (EN-19); `lasrust
  plan` reports the requests and bytes that it asked of a server; later calls
  read nothing, take no lock while they search, and any thread can make them.
  `CopcFile::batch` fetches the nodes and `CopcFile::decode` decodes one, whose
  points are not tested against the region (DM-23). A node is decoded whole, so
  its count bounds what it holds. `nodes_but_missing` and `missing` are for
  `--allow-missing` (IO-36). A depth limit on a file that is not COPC has no
  nodes to limit: the planner refuses it.
- P2a-3, damaged hierarchies (D84). `Error::CopcHierarchy`, and no other error,
  says that the hierarchy of a file is damaged. `Error::CopcTooLarge` says that
  it takes more than 256 MiB and may be sound (D87): treat the file in the same
  way, with its text. From `CopcFile::new`, for a damaged info record, or the
  first call of `nodes`, before any point is read: for a local file, warn with
  its text and plan the file as a LAZ file, by the units of `CopcFile::las`,
  every point tested, a depth limit refused; for a remote file, fail with it.
- Every stage, a misplaced node (D161). `Error::CopcPlaces`, for which
  `Error::concerns_run` is true, comes from `decode`, when a node holds points
  outside its cube (D86) and any query of the file left nodes out, and from
  `nodes`, for a query that leaves some out once such a node is known; from then
  on every call gives it. The `CopcFile` remembers both, so the chunks of a run
  share one. Chunks of the file may have been made by then, and may be short:
  the run ends and says so, for a local file as for a remote one, and the file
  is not read as plain LAZ instead. The node is never a missing unit, whatever
  `--allow-missing` says. A file whose queries never left a node out, as that of
  the stage `info`, gives every point and a warning.
- Phase 5, the COPC writer. The files of `tests/golden/copc` and the queries
  on them can test what it writes; IO-65 should ask that a point lies in the
  cube of its node after it is rounded.

What P1-8 leaves to the packages that build on it:

- P1-7. `MissingUnits`, `SkippedUnit` and the warning `UnitSkipped` are IO-17
  for EPT; a COPC file has nodes for tiles and may share them.
- P2a-3. `EptDataset::nodes` takes the region of a chunk grown by its buffer
  and gives the nodes with their counts, for points in the scale and offset of
  the dataset; the bytes are `estimated_bytes`, from the tiles opened so far.
  The tiles are read with `EptTile::select`, in the same scale. Since D136 the
  owner of a point is decided on the coordinates of its source, which are these:
  the engine tests the region first, and converts the points to the scale of
  the chunk (DM-14) afterwards. Tested once converted, 9 of 2,000 queries of
  the review were short. `nodes_scaled` and `select_scaled` read straight into
  another scale, and are not for this. A region without end on a side is given
  as `±f64::MAX`.
- P2a-3, one query for each chunk. The planner asks `nodes` with the region of
  each chunk, and does not list the nodes once to pick from them by their cubes:
  70 of 2,000 queries were then short without a word. A tile may be kept open
  for several chunks, if `nodes` was asked for each of them. `Error::EptPlaces`
  comes from `nodes` as from a read, and says that chunks done before may be
  short too: it ends the run (D132). `Error::EptTooLarge` (IO-39) comes from
  `nodes` too, for a remote dataset maybe in the middle of a run: it is no
  missing unit, every later `nodes` gives it, and it ends the run (D159).
  Ownership, DM-23 and DM-24 are not applied here.
- P2a-4. `EptDataset::tiles` hands every read it is asked for to the
  scheduler. What arrives and is not decoded stays within the bounds of IO-14.
  The probe tile stays in memory for as long as the dataset; the others are kept
  by `Units` alone (IO-12, P2a-4c). `nodes` and
  `tiles` wait for the network, on a coordinator thread; `FetchedTile` goes to a
  thread that computes. A tile read by ranges can fail after some of them: the
  caller then drops their points and calls `EptTile::leave_out`, which lists the
  whole tile.
- Whoever leaves out a node of a COPC file (IO-36), which nothing does yet,
  lists it for the report, and bounds that list as those of pages and tiles are
  (D147, D160).

What P1-5 part 2 leaves to the packages that build on it:

- Readers. `ByteSource::read` and `read_all` read point data;
  `ByteSource::read_metadata` reads metadata (headers and records, COPC
  hierarchy pages, `ept.json`, EPT hierarchy files), which a remote object
  keeps for the run; a `Batch` hands many reads over at once and gives
  them back as they complete, each with its own error (IO-17). P1-2 reads
  headers with `read`, counted as point data, until it uses
  `read_metadata`. A batch reads local files on the thread that asks it,
  and waits for remote ones: coordinator threads only (EN-19).
- P2a-4. The read-ahead of IO-14 had its mechanism here; P2a-4c built the rest:
  the order by chunk, the bytes held until they are decoded, the bound of what
  arrives, the caches of IO-11 and IO-12 (what it leaves is below the table of
  the parts, section 6).
- P1-8 and P1-9. Every read of a whole object states the most bytes it takes
  (P1-5e, IO-15): the EPT reader for `ept.json`, a page and a tile, with the
  numbers of D109; the catalog does for a remote `.vpc`.
- Every package that reads remote data in earnest: P1-9 for the headers of a
  remote catalog (IO-45), the remote parts of P1-7 and P1-8, P2a-4 and its
  replay, and the remote benchmarks. They waited for the rule of D80 and D81,
  since the one before took the limit to 1 in ordinary use (OQ-38); P1-5c has
  built it, and they need not wait any more.
- A rule of the limit that panics cancels the run, with the panic's
  message as the error of every read that waits or comes later (D130, P1-5f).
  The text of such a panic therefore reaches the user, cut at 300 characters
  and otherwise as it is: it must hold no URL and nothing else that IO-4
  keeps out of messages. Whatever changes the state of the scheduler, on a
  worker or on a caller's thread, goes through `Shared::guarded` or
  `Shared::locked`: the lock gives the state to read only
  (`scheduler/guard.rs`), so that the compiler refuses any other way.
  `scheduler/tests/panics.rs` makes the rule or the clock panic wherever the
  bookkeeping calls them; the counts of a request sent and of a unit fetched
  again call neither, and share the guard.
- P1-7, P1-8 and P2a-4, the engine's `--keep-going` (P2a-5b), and the second
  half of P1-11. A reader that skips units that cannot be read and an engine
  that goes on after a failed chunk first ask `Error::concerns_run`: true for
  a run that has ended, for S3 access that does not work, for every failure
  that leaves open whether the data is there (IO-17, EN-44, D145, D149, D162),
  for `Error::NotTheFile`, what a server sends in place of a tile or a page of
  an EPT dataset or of a LAS or LAZ file (D163, D165, D171, D172), for a panic
  while a header is read (EN-43), for `Error::EptPlaces` (D132), for
  `Error::CopcPlaces` (D161) and for `Error::EptTooLarge` (D159). `read_tiles`
  in `crates/lasrust-io/tests/remote/scheduler.rs` shows it, and the hierarchy
  pages of a COPC file ask it (`CopcFile::nodes_but_missing`, P1-7).
  - P1-8: `Policy::skip` and `find_probe` in `crates/lasrust-io/src/ept/mod.rs`
    ask it (P1-8b, `crates/lasrust-io/tests/s3/ept.rs`), so that an error of the
    run leaves no page or tile out and never makes another tile the probe tile
    (D93).
  - `lasrust info`, which goes on past a source it cannot read (D104), does not ask
    it but `Error::ended_run` (CL-4): a source whose credentials or bucket S3
    refuses is named and the others are reported, with the exit status of D104
    (D150), and so is every other for which `concerns_run` is true.
    `Error::ended_run` is true for `Error::Cancelled` and
    `Error::SchedulerPanicked` (IO-17, D130); else every file not yet read would
    be listed as unreadable.
  - P1-8c, built. The tests, each for a hierarchy page, for a tile, and for the
    probe tile with `--allow-missing` and without:
    - D149: 429, 503, 500, a lost connection, a time-out, 401 and a 416 to a
      whole read end the run; nothing is listed as missing, and the same
      dataset is read whole afterwards.
    - D154 and D158: 400, 401 and 403 on a link with a query string end the run,
      404 on it leaves the unit out, and so does 403 on a link without one or
      with an empty one. No message shows the query string.
    - D162: a page or a tile that is absent, may not be opened or is a directory
      is left out.
    - D163: a page of HTML sent with 200 for a tile and for the probe tile ends
      the run, and so does an answer shorter than the four bytes of `LASF`; a
      tile that begins with `LASF` and is cut is left out.
    - D165: the same page, and JSON that is no object, sent for a hierarchy page,
      end the run; a page that begins as a JSON object and is cut or makes no
      sense is left out (D91).
    - D171: whole JSON that names no node, sent for a hierarchy page, ends the
      run; one name like that of a node makes it a damaged page.
    - D172: the page of HTML and nothing, sent for a LAS and for a COPC file,
      end the run; the same bytes in a local file do not.
    - D176: an empty answer for a page, a tile and the probe tile is retried
      after the waits of IO-9, on the test clock: once empty, the read goes on;
      empty to the end, it ends the run. So for two readers at once, and a cancel
      ends the wait. An empty page that nobody waits for any more is not retried
      (IO-11).
    - Pages of one depth for which something else came leave nothing in the
      cache: `forget_pages` in `crates/lasrust-io/src/ept/mod.rs` drops the batch
      and forgets the pages, and waits for none. That is enough after every
      error only because a read does not join a request whose last reader has
      gone (IO-11, `Job::left` in `crates/lasrust-io/src/scheduler/mod.rs`); so it
      is with the pages of a COPC file and the headers of a catalog
      (`scheduler/tests/unwanted.rs`).
    - Left as it is: a remote LAS file that came empty, or a short page in its
      place, teaches its source the length of that answer. Opened again on the
      same source it may give the same error without a request; a source opened
      anew, as the catalog opens one, asks again.
- When the system refuses a new thread while every worker is busy, nobody
  watches the clock until one of them ends its attempt: a retry or the end of
  an interval waits until then, as long as the shortest attempt lasts (from
  reading, P1-5d). No panic is involved, so the guard of D130 does not cover
  it. A worker kept from taking a job while it is the only one that could
  watch would; it is not built.
- P2b-4b. D80 and D81 rest on a simulation and a local server; one in twenty
  (`failure_percent`) and three intervals are a first setting. The comparison
  can be run again, with rule E, the runner-up G'w and fixed limits beside the
  rule: `crates/lasrust-io/src/scheduler/compare.rs` says how, and
  `tools/limit/tables.py` makes its tables. On a real host, S3 and one that is
  not S3, with OQ-6: (1) refusals and lost connections at 8, 16, 32 and 64 in
  flight, how often they come, whether they grow with load, alone or in
  spells, which decides the one in twenty; (2) what the host does to a client
  that lets 5 % pass: serves on, slows down or shuts it out; (3) a run of an
  hour or more with the limit logged each second: does it come back after each
  fall; (4) a catalog of a few thousand headers, whose time should be close to
  that at a fixed 32 or 64; (5) a slow link and one that stops for seconds,
  headers and tiles mixed: no read lost, few bodies cut; (6) a run with
  `--allow-missing` and some objects that are absent or refused, which are
  answers: the limit must not fall. An object that always gets a 500 ends such
  a run now (D149), and is no longer part of this one.
- P2b-4b, two refinements of the reviewer of P1-5c, simulated only and not
  built, to be tried with those runs. Judge the failures over the last 40
  requests or three intervals, whichever is more, and forget them after a
  halving: at 4 % refused, 267 s instead of 560 s, but 20 of 6,000 drawn
  workloads lost more reads than with the best rule instead of 11. Count a 500
  or a connection refused once a read, not once an attempt: 38 s in its model
  for small reads with broken objects among them, which it cures, but 25 drawn
  workloads instead of 11. Since D149 a run ends at the first broken object, so
  that it helps only with reads that succeed on a later attempt.
- P2b-4b, a third, from the review of the rule as built: at least two failures
  before the limit is halved or a raise taken back. In a small run a single
  refusal among fewer than 20 answers halves it: 300 tiles with 8 refusals took
  24.8 s, measured, about 4 s at a fixed 64. It helped in some small runs in the
  simulation, and is not built. On real hosts (2026-12-26, D470) a single failure
  at the start of a burst halved the limit 22 times in two hours of `long`, as a
  rule until the next burst, 10 s later.
- P2b-4b, on the same hosts: how long requests of metadata that nobody waits for
  any more stay in flight, and whether a read waits for their places (D169). A
  server that never answers holds one for 30 to 80 s with the defaults. How many
  places they hold belongs to that look: each reader that comes and goes while a
  server is silent leaves one more, up to the whole limit (IO-11). If real
  servers show that this matters, the owner is asked again, with option (c) of
  OQ-120: such a request is closed when it has not ended after some seconds, for
  which the client needs a way to end one request.
- P2b-4b too: one limit serves every host. A host at 16 KiB/s with 20 tiles
  beside a fast one with 2,000 had 15 bodies cut, with every rule tried, and
  no read failed (simulated). Whether that asks for a limit per host is for
  the owner, on what the second host shows.

What P1-10 leaves to the packages that build on it:

- P2a-3, the planner. It asks each local source for its index once
  (`LasFile::lax_index`), prepares the selection of a chunk with the scale of
  the chunk (`LasFile::select_scaled`), and asks for the candidates of the
  region grown by the buffer with that selection (`LasFile::candidates`),
  not `LaxIndex::candidates`, which knows the scale of the file only. The
  reads of `LasFile::candidate_reads` run on any thread, in any order, and
  the points that were not asked for are dropped by position (DM-23). When
  several queries select the same chunk (IO-50), it is decoded once with
  `LasFile::decode` and checked for each with `LasFile::check_candidates`.
  An index that is not used costs a warning and a whole read (D55). One found
  wrong during a read ends the run (D191): `Error::concerns_run` becomes true for
  `Error::IndexMismatch`, and its text says what to do. lasR ignores the `.lax`
  file of a COPC file, whose hierarchy it uses.
- P2a-4, the sequential cursor of D44 for a query through an index: done by
  P2a-4d, `UnitCursor::of_candidates`.
- Every reader that selects units. `las::Region` serves the LAX index and the
  COPC reader with a test for each: a cell has its west and south edges only
  and is tested half-open, as LASlib selects (IO-48, V85); a node is closed
  (IO-34). How far reading moves a point (DM-23) is bounded for each in its own
  way too: a cell grows by nothing when the coordinates do not change, so that
  LASlib's intervals are given to the record, and by what the offsets lack of
  whole steps for a shift, where a node always grows by a stored step and more;
  only the rounding of the offsets is computed in one place.
- P1-9, the catalog, says that a source has an index when a `.lax` file
  that starts as one lies beside it (IO-47). Whether it can be used is the
  answer of `LasFile::lax_index`, which reads the whole of it, 200 KB for 60
  million points: the planner asks when it needs one, and reports the
  warning.

What P1-2 leaves to the packages that build on it:

- Every package that adds a parser of QR-8 adds its fuzz target: a function
  of `fuzz/src/` that its body calls and that the tests of its crate include
  with `#[path]` and run over mutations of the fixtures, a file of
  `fuzz/fuzz_targets/` whose first lines name its seeds and dictionary, and
  its line in the `bin` list of `fuzz/Cargo.toml` (`fuzz/targets.py check`
  in continuous integration). The nightly job runs every target listed. The
  body wraps each call of its parser in a `Budget` of memory
  (`fuzz/src/budget.rs`) set from inputs made to cost the most, and its
  seeds reach past every size at which the parser changes its way of
  reading, with `MAX_LEN` of `fuzz/targets.py` well above it.
- P1-2c, the fuzz job. An hour did not exhaust `las_open`: its coverage was
  still growing, on the words of WKT. P1-2c gives the CRS a target of its
  own, and starts each run from the corpus of the last one that passed on
  `main` (`fuzz-corpus-<target>`, an artifact kept 30 days, made smaller each
  time; OQ-55). A target that a later package adds has this without more.
- P1-8, EPT. A WKT from an `ept.json` goes through `Crs::from_wkt`, which
  applies the limit of D75; the reader gives the warning `WktNotParsed` when
  `Crs::unparsed_wkt` says so, as the LAS reader and the catalog do, and
  refuses nothing for the length of a WKT.
- P1-7 and P1-8. COPC files and EPT tiles open through `LasFile::open`, a
  tile fetched whole as a `MemorySource`. The 64 KiB read when a file is opened
  are a constant (`las::HEADER_READ`) and no setting (IO-33, D183).
- P1-9 and P1-11. A file whose header and records fit in 64 KiB costs one
  request; `LasFile::crs` lists the extended records only when no ordinary
  record holds a WKT, which costs one request more, none when the first
  request brought the whole file; `LasFile::warnings` gives what was
  tolerated, once per file, each kind that occurred at least once and at
  most 4 of a kind each time it is read from, with a count of the others.
- The engine and P1-11: the size of a batch matters. The reviewer of part 1
  timed one thread reading the decompressed benchmark tile (45,243,335
  points of format 6) with the reader of part 1, in one run, not a
  recorded benchmark: 34.8 million points a
  second for every attribute in batches of a million points, 61.3 in
  batches of 65,536 and 70.1 in batches of 16,384; X, Y and Z alone 158 to
  304 million; the source alone, its bytes read without unpacking, 343
  million. One strided pass per column streams the batch from memory once
  it is larger than the cache: batches of a few tens of thousands of points
  unpack about twice as fast as batches of a million. P1-11 measured it with
  its harness (table `batches`): batches of 4,096 and 16,384 points are the
  fastest, and at 16 threads batches of 65,536 take about twice as long and
  batches of a million four times. The engine fixes the size of a batch with
  that and its own stages (EN-40), and looks again at the 0.5 to 1 million
  points that IO-29 aims at when small chunks are grouped.

**Exit.**

- The equivalence and round-trip invariants of VF-4 pass at the level of
  sources (round trip: the same points, and the same records except those
  IO-23 rebuilds or drops).
- QR-1 and QR-2 pass, or the gap and the decision about it are written down.

On 2026-12-23 every package above is built, and both criteria are met. One
dataset stored as LAS, LAZ, COPC and EPT gives the same points (P1-3, P1-7,
P1-8), a file read through a LAX index gives those of the whole file (P1-10),
which covers the "LAZ with LAX" of VF-4, and what each reader gives is written
and read again (P1-4, P1-12). QR-1 and QR-2 pass, without a gap (P1-11; section
P1-11 of `docs/benchmarks.md`). The nightly workflow ran on commit `4f507f0` of
`main`, which has all the code of the product, and its 20 jobs passed, among
them the 15 fuzz targets for 300 s each (run 51424388067).

Phase 1 ended on 2026-12-24, by the owner's word (D189), with one gap:

- The owner's read of a private S3 bucket by hand (P1-6) has not been made. The
  owner makes it later, and section P1-6 of `docs/benchmarks.md` says how and
  records it. Until then the read of the S3 server of the nightly workflow
  stands in, a fork of MinIO, which passed in the run above. No read of S3
  itself with real credentials is recorded; what that leaves unproven is in
  that section. It holds nothing of phase 2a back.

## 6. Phase 2a: engine

**Goal.** Run lasR's JSON pipelines made of the point stages of phase 2, with
`summarise` and `write_las`, on tiles, COPC and EPT, local or remote. Results
do not depend on the thread count and memory stays within the budget.

**Entry.** Phase 1 exit, but for P2a-1 and P2a-2: the owner decided on
2026-12-22 that these two start before it, because they need nothing that phase
1 still had open (D110). They are done, and so is P2a-0, which changed no code
of the engine. The rest of phase 2a waited for the exit of phase 1, which was
on 2026-12-24. The lasR pin was checked for this phase start (2.2): upstream
has three commits past `v0.23` (`8a9e03a3`, `c2440bfa` "Fix #381" and
`8ae28eb2`), which touch only `src/LASRstages/callback.cpp`, `callback.h` and
tests, so the pin stays at `c16f7aa9`.

| ID | Work | Covers | Done when |
|---|---|---|---|
| P2a-0 | Who owns a point, and how far a raster reads, at the edges of chunks: corrections of the specification, before the planner and the rasters are built on it | DM-14, DM-16, DM-21 to DM-24, DM-29 to DM-33, EN-15, FX-15, VF-4 | No code of the engine. D136, D138 and D142 to D144 are in the specification, the rows P2a-3, P2b-1 and P2b-3 name the tests that show them, and fixtures and corpus cases record what lasR does (V28, V160 to V162). Done 2026-12-23, pull request 33 |
| P2a-1 | Pipeline model, JSON reader, result JSON, typed constructors | EN-1 to EN-9, EN-50 | The corpus parses. Each unsupported stage gives its message. The result JSON equals the driver's for `summarise` and writers. A fuzz target for pipeline JSON exists. Built on the branch `p2a-1-pipeline-model`, in `lasrust_engine::pipeline` and `lasrust_engine::result`: the pipelines of the corpus are read without a warning, but `processing_independent_files_query`, refused as by lasR, and four whose filters or metrics are refused (V9, V61, V150, V151), and each stage that lasR wrote is what the constructor of its name makes of the same arguments; every row of section 8 of the specification has its outcome, and every key of appendix B is read in its shape, in tests that read the tables of the specification; the text written from the values of the golden results is that of the golden files byte for byte; the fuzz target is `pipeline_read`, with a budget of memory for each call (QR-8), and its body runs on stable over 40,000 mutations and texts made to cost. Done 2026-12-23, pull request 28 |
| P2a-2 | Conditions, reader flags, `head n`, metrics | FX-1 to FX-12, FX-16, DM-5, DM-6 | Table tests cover every operator, alias, absolute value, swapped bounds, and every flag of FX-7 to FX-9 with its outcome. Metrics match the reference. Fuzz targets for filter and metric strings exist. Corpus cases, at the level of points: the fixture's points are read with the readers that exist and the condition, flag or metric is applied to them: `filter_operators`, the `flag_*` cases, `reader_flag_on_stage` (an error here, V9), `reader_keep_every_nth_query` (V42), `summarise_all_metrics` (V26, V44), `summarise_extrabytes_conditions` (V46), `summarise_extrabytes_metrics`, `summarise_metrics_one_point` (FX-12), the `reader_head*` cases (FX-16, D24; `reader_head_ept` and `reader_head_on_stage` with V61). OQ-36, extra-bytes attributes named as an alias, is answered before the aliases are built. Done 2026-12-23, pull request 27: the cases above and seven new ones, which put every operator, function and several flags on fixtures of the repository, give lasR's counts, histograms and metrics exactly, but for the fields that V15, V26, V29, V42, V44, V46, V153 and V154 name, which are checked against the specification; the cases of V9 and V61 and those of V150 and V151 are refused with a message that names the text. `reader_head_ept` is met on the tiles read as LAZ files in key order, 100 points; P2a-6 runs it on the EPT source. The review and the owner's answers (D121 to D127) are built, but for what D122 and D125 leave to P2a-4 and P2a-3 |
| P2a-3 | Planner: chunks and their order, names and ownership; buffers; read plans; the automatic split; estimates; attribute pruning; partial reads of plain files | EN-10 to EN-16, DM-9, DM-12, DM-17 to DM-25, IO-49 to IO-51 | The limit of DM-12 is checked where a cloud is assembled: `PointCloud::new` and `PointCloud::from_columns` of P1-1 do not check it. The partition invariant holds for every mode and source kind, including tiles that share an edge and points outside declared bounds. It holds with sources of other scales (D136, VF-4): `edges/scales/fine.las` and `coarse.las`, read as LAS, LAZ, LAZ with LAX, COPC and EPT, in both arrangements, a point that rounds over an edge from a fine chunk into a coarse one and the reverse, along X and, with `fine_y.las` and `coarse_y.las`, along Y, for chunks of 10 m, for the cells of an automatic split and for rectangles that touch at x = 1010 and 1020; every point has exactly one owner, and a point put on the edge itself has one in chunks and cells and two in the rectangles. An outer chunk owns the points beyond its square, which needs their units read (DM-23), and the report names, once each, the points without an owner of both kinds of DM-24 (`edges/strays`: two owned, two not). The tolerance of EN-15 keeps a point exactly at the end of the need, at a resolution of 0.2. The pieces of a rectangle that is split know the cells of the whole (DM-30). Chunk order and names equal lasR's on the corpus. The split follows EN-12, including the cases where it is skipped. Decoded estimates are exact for octree sources; kept estimates are within 10 % for chunks above one million points. A hundred queries on one plain tile decode it once Corpus cases: `summarise_grid_chunks`, `summarise_copc_chunks`, `summarise_ept_chunks`, `summarise_edges_tiles`, `summarise_edges_vpc`, `summarise_scales_chunks` (V160: 13, 30 and 12 points), `summarise_scales_y_chunks` (11, 30 and 14), `summarise_l_shape_chunks` (V1: 64, 65, 1 and 66; the square of the empty corner is a chunk, its edge being that of a file), `summarise_stale_bounds_chunks` (V28: 33, 27, 21 and 19), `summarise_strays_chunks` (V28: 16 and 18, chunks counted from the north-west; the golden file holds lasR's 16 and 16, so the test takes its numbers from here), `summarise_overlapping_files`, `reader_circles` and `reader_circles_covering` (DM-19, D23), `query_circle_two_tiles`, `query_rectangle_two_tiles`, `hw_reader_circles_and_rectangles` (V45), `processing_noprocess`, `summarise_ept_buffer`, `summarise_copc_buffer` |
| P2a-4 | Scheduler and memory: the pool, coordinators, admission, loaded and streaming modes, read-ahead, the shared cache of read units, the `platform` module. Tested with a test stage and a test sink | EN-18 to EN-28, IO-12, IO-14, the bound of IO-11 (D135), AR-5, DM-9, DM-10, QR-4, the replay of VF-6 | Before its tests, the package records the replay of the remote benchmark query of 2.3 (`ept.json`, the 9 hierarchy files and the tile bodies of the query, about 391 MB, in `LASRUST_DATA` with checksums in `tools/data/manifest.json`). Served by the local test server, the query split into 4, 16 and 64 chunks fetches every tile once at the default limit of IO-12 and meets QR-4; with a small limit (16 MiB) tiles are dropped and fetched again, and the counter of IO-13 equals the number of fetches beyond the first. A run with remote reads and an ordered output completes on a pool of one thread. A LAZ file without a usable chunk table is streamed through a sequential cursor (D44): in batches, it gives the points of the file with its table, in one pass, its bytes fetched once and the memory of one batch, asserted on the requests and the peak. A panic in a job is reported as an error. Float reductions are equal with 1 and 8 threads. On the benchmark tiles with a budget of 4 GiB the peak meets QR-7. The limit of a control group is honoured on Linux |
| P2a-5 | Stage contract, sinks and reducers, output files, errors, skipped chunks, progress and report | EN-29 to EN-31, EN-34 to EN-49 | Name collisions and outputs equal to inputs fail before reading. Files appear under their final name only when complete, on the three platforms. A cancelled run leaves the committed per-chunk files and nothing else. `--keep-going` records the failed chunk and exits with 1. `stop_if` gives the same result in both modes. The report holds the fields of EN-49 and no query string Corpus cases: `stop_if_*` (V18) but `stop_if_streaming_rasterize`, which P2b-2 runs, `write_las_per_chunk_empty` (no file for an empty chunk), `write_las_buffer_only_chunk` (V35), `summarise_metrics_buffer_only` and `summarise_metrics_emptied_chunk` (ST-3, EN-46, D25), `processing_log_files` (EN-48) |
| P2a-6 | Point stages: reader variants, `info`, `summarise`, `filter`, `edit_attribute`, attribute add and remove, RGB add and remove, `set_crs`, `stop_if`, `nothing` | ST-1 to ST-7, DM-37, VF-3 | Each passes conformance on the corpus; every case that touches a deviation names it. `set_crs` refuses a code outside the EPSG table at plan time (V58), and warns when the root of its WKT carries another code than the one given with it (DM-37) Corpus cases: every case of the corpus whose stages are all point stages, with `summarise_example_las`, `summarise_bcts`, `summarise_copc` and `summarise_ept` first. In parts: P2a-6a, P2a-5b (`filter`, `summarise`, `stop_if`) and P2a-6b |
| P2a-7 | `write_las` for LAS and LAZ, merged and per chunk | IO-52, IO-53, ST-9, DM-38 | Conformance on the corpus, the cases of P1-4 run as pipelines included, with the refusals of DM-38 before reading and the merged files of IO-27. A bounded query on COPC and on EPT with buffer 0 writes only the points inside the query (V2). Tiles that share an edge are written without duplicates (V13). A merged LAZ is the same bytes with 1, 2 and 8 threads Corpus cases: the `write_las_*` cases; `write_las_merged_laz`, `write_las_merged_buffer` and `write_las_merged_chunks` check the order of the records by their digest in file order |
| P2a-8 | `lasrust run` and `lasrust plan` | CL-1, CL-2, EN-17 | Exit statuses, the options of section 9 and the split of standard output and standard error are tested; the output of `lasrust plan` equals golden files |

The packages P2a-3 to P2a-8 are built in parts, so that those that need nothing
of each other go side by side. Each part has its own review; a row above is done
when all its parts are, and its "Done when" holds for them together. The first
seven parts need only what phase 1 left.

| Part | Work | Waits for |
|---|---|---|
| P2a-3a | Chunks from the boxes of a catalog: by file, by grid and by query, their order, names and regions (DM-17 to DM-19, D190), the owner of a point and what is kept for the buffer, on the coordinates of the source (DM-20 to DM-23, DM-25, D136), whether any chunk owns a point (DM-24), the buffer of the run from the needs of the stages (EN-15), and the cells of an automatic split from an estimate that is given to it (EN-12). A function of boxes and numbers, which reads nothing. Done 2026-12-24, pull request 58 | |
| P2a-4a | The schema of a chunk of several sources: what is converted, what is refused before anything is written, and the conversion of a batch into it (DM-9, D174, D179, D184, D185, IO-40), with `Conversion` made public. Done 2026-12-24, pull request 55 | |
| P2a-4b | The pool, the coordinators, admission, the ordered sink with its spill, sums in the order of the chunks, the seed of a chunk, cancelling, panics, and the `platform` module: memory available and used, what a control group leaves, the signals that stop a run (EN-18 to EN-25, EN-28, EN-30, EN-41, EN-43, EN-45, AR-5), with a test stage and a test sink. Done 2026-12-24, pull request 59 | |
| P2a-4c | What the I/O layer keeps: the bound of the cache of metadata (IO-11, D135), the cache of read units (IO-12), read-ahead in the order of the chunks and a bound on what arrives (IO-14), and the setting that bounds a unit asked for whole on the word of a table, applied to the nodes of COPC (EN-42). Done 2026-12-24, pull request 59 | |
| P2a-4d | A LAZ file without a usable chunk table read through a cursor, one pass with the memory of one batch (D44), the length of such a file, of a LAZ chunk and of a chunk table bounded (EN-42), and a file opened from the header that the catalog has read (the second step of D74). Done 2026-12-24, pull request 59 | |
| P2a-5a | Output files: names and tags, collisions, temporary names, commit and removal (EN-34 to EN-39), and the types of the run report, the progress and the log files (EN-48, EN-49). Done 2026-12-24, pull request 58 | |
| P2a-6a | The description that a stage gives of itself (6.5), from the pipeline model: attributes read, written, added and removed, buffer need, whether it streams, whether it prevents a split. What the point stages do to one point cloud, as functions of its columns: `filter`, `edit_attribute`, adding and removing attributes and RGB, `set_crs`, the counts and histograms of `summarise` and how those of the chunks are combined, and the removal of marked points (ST-3 to ST-7, DM-10, DM-37, EN-21 within a cloud, EN-29 for each stage). Done 2026-12-24, pull request 58 | |
| P2a-3b | Read plans: the units of a chunk for each kind of source, which chunks share one, estimates, attribute pruning, the checks before reading (EN-10, EN-11, EN-13, EN-14, EN-16, IO-48 to IO-51, DM-12, D137), and an index found wrong as an error of the run (D191). Done 2026-12-24, pull request 59 | P2a-3a, P2a-4a to P2a-4d |
| P2a-4e | The replay of the remote benchmark query, QR-4 on the reads alone, and a remote file replaced since the catalog read its header, told by `ETag` and `Last-Modified` (D219). Done 2026-12-24, pull request 59 | P2a-4c |
| P2a-4g | A bound on the local files that are open at once, whatever the number that a chunk or a window reads, and the check that a file opened again is the one that was read (IO-1, IO-5). Done 2026-12-24, pull request 59 | |
| P2a-4f | Loaded and streaming runs: units decoded once, tested, converted and handed to stages, the filter and the flags of the reader in reading order (EN-26, EN-27, EN-40, ST-1, FX-16, D122, IO-49, IO-50, QR-7), the points outside their box counted (DM-24), QR-4 through the engine, remote reads with an ordered output on a pool of one thread, and QR-1 and QR-2 held by the whole engine | Done 2026-12-24, pull request 63 |
| P2a-4h | The measurements of the whole engine against lasR, by one command (`tools/bench/engine.py`), QR-1, QR-2, QR-4 and QR-7 through the engine, and its numbers tuned: units shared by file (IO-50), a look at X and Y before a piece is decoded in vain (IO-49), several units at once of a chunk beyond the budget (EN-26). Built 2026-12-24; measured on 2026-12-25 on the 9950X3D (`tools/bench/engine.sh`) | P2a-4f |
| P2a-4i | Chunks that keep points wait until the first units of their source are decoded and compared with its declared box, so that a wrong box does not take a run beyond its budget (D240, EN-13). Merged 2026-12-24, pull request 68 | P2a-4h |
| P2a-5b | The stage contract with `summarise`, `filter` and `stop_if` as its first stages, `--keep-going`, chunks that are stopped or empty, the warnings of attributes that are not there, the report filled (EN-29 in the engine, EN-31, EN-44, EN-46, EN-47, DM-6, ST-3). Done 2026-12-24, pull request 64 | P2a-4f, P2a-5a, P2a-6a |
| P2a-6b | The other point stages in the engine, with `nothing` and `info`, whose lines for the depths of a COPC file ST-2 names (VF-3). Done 2026-12-24, pull request 66 | P2a-5b |
| P2a-7a | What `write_las` writes, before it is a stage: from the description of the stages, the catalog and the names of the outputs to one plan for each kind of file, with every refusal that needs no point (DM-38, D61, D137, D140, D174); the points of chunks gathered into runs, encoded on the pool, and written into a file for each chunk or, through the ordered sink, into one for the run (IO-25 to IO-27, IO-31, IO-52, IO-53, ST-9, EN-37 to EN-39, D212, V35). Done 2026-12-24, pull request 62 | P2a-3b, P2a-4b, P2a-5a, P2a-6a |
| P2a-7b | `write_las` as a stage of the engine: its cases on COPC and EPT (V2), and all others of the corpus through the engine, with their results; sources too far for a scale refused in the plan of every run (DM-14). Done 2026-12-24, pull request 67 | P2a-5b, P2a-7a |
| P2a-8a | `lasrust plan`, the options of `lasrust run` with their settings and every check before the first point, and the exit status and last messages of a run from plain data (CL-1, CL-2, EN-17). Done 2026-12-24, pull request 61 | P2a-3b, P2a-4b, P2a-5a |
| P2a-8b | `lasrust run` runs the pipeline: result, report, progress and logs, and what follows an error or a signal (CL-1, CL-2, EN-9, EN-44, EN-45, EN-48, EN-49). Done 2026-12-24, pull request 66, for the stages of P2a-5b; those of P2a-6b and P2a-7b join by themselves | P2a-5b, P2a-8a |

What P2a-8b leaves to the parts after it. `run` in `crates/lasrust-cli/src/run.rs`
gives the order of a run and why:

- P2b-1. `crates/lasrust-cli/tests/run.rs` runs the corpus through the program, and
  leaves out a case that is refused with `is planned for phase 3`; since phase 4
  no case is. A new stage brings its cases in: raise `LEAST` and `LEAST_LARGE`
  there, and name the stage in the README. It compares the result, and the point
  records of the files, but for those whose points a deviation names, which are
  for the tests of the engine: `lasrust-cli` may not use `lasrust-io` (AR-1).
- Later, small and rare. A log, a timings or a progress file that is a pipe holds
  the run once the pipe is full and its reader, still there, reads no more, also
  against `SIGTERM`: the engine waits in the write, and only the second Ctrl-C
  ends the program. A reader that leaves costs a warning alone.

What P2a-6a leaves to the parts that build on it:

- P2a-3b. `lasrust_engine::describe` gives plain data for each stage: what it
  reads, writes, adds and removes, the buffer it needs, what keeps a chunk from
  being cut. The attributes to select follow from a pass from the last stage to
  the first (EN-11), which `lasrust_engine::reads::Decoded` makes. An attribute
  that a stage edits must be selected even if nothing reads it afterwards, or
  the edit finds it missing. Before reading, the `plan_*` functions of
  `lasrust_algo::attributes` go over the schema of each source in the order of the
  stages, with `Descriptors::SomeLeft` for a source that gave
  `ExtraBytesNotRead` (D166), `reads_as_0` over what filters and metrics do not
  find, and `Crs::given` over each `set_crs` (DM-37), whose `CodeDisagreement`
  is a warning to print. `Description::keeps_chunks` says what prevents the
  split; `info` does not, and the plan has to tell which pieces come from one
  chunk, so that its text is printed once (EN-12, ST-2). The memory of a stage
  is `Memory::for_schema` of the schema at its place, not `per_point` alone: a
  stage that removes points, the reader included, takes a second copy of the
  widest column and two of the flags while it compacts. A reader that compacts
  each batch before it is assembled needs that for the batches in flight alone.

What P2a-6b leaves to the parts that build on it:

- P2b-1. The tests of `crates/lasrust-engine/tests/points` run each pipeline on the
  engine, with a stage of theirs that keeps the points in the place of
  `write_las`, whose files are for `tests/write_las`. The small engine of these
  tests stays while `pruning.rs` and the comparison with the engine use it.

What P2a-4c leaves to the parts that build on it:

- P2a-4d, the longest unit. `ByteSource::max_unit_bytes` gives the bound of the
  run for a source, local or remote, and `Error::UnitTooLarge` the error, which
  names the unit: `CopcFile::nodes` shows how. It is asked before the unit is.
- P2a-4b, the budget. The engine makes the settings of its `ByteSources` with
  `SchedulerSettings::with_budget(budget)` and takes `reserved_bytes()` off the
  budget first (EN-23). What a hostile server can make arrive beyond that is in
  IO-14.
- P2a-5a. The report gets `Counts::stopped` too.

What P2a-4a leaves to the parts that build on it (`lasrust_io::chunk_schema`):

- P2a-3b makes the `ChunkSchema` of every chunk before anything is written: its
  errors are those of the plan, and `ChunkWarnings` takes all of them in the
  order of the chunks. It needs the schema of every source, which a VPC gives
  only once its headers are read (`Catalog::fill_all`). It says which sources
  only fill the buffer, and gives two selections: the attributes that the run
  reads, and those whose values of buffer points something uses: the filter and
  the flags of the reader (`ReaderFilter::attributes`), the conditions of the
  stages, and what the stages read, without what only `write_las` reads; it is
  `Selection::all` with `keep_buffer`. An attribute missing in the second reads
  as 0 where it does not fit, and a filter would decide on that 0. For a run
  that writes points the first is `Selection::all` and not a list of names,
  which could not name what only a later source has under a generated name. When
  a stage removes attributes before they are used, neither says it: `all` would
  stop the run for one that is removed, a list would lose another without a word.
  P2a-3b adds a selection of all but the named ones (EN-11, D194).
  `ChunkSchema::first` is the source that decides, also for the header fields
  and the scale; P2a-3a and P2a-3b must not take another.

What P2a-7a and P2a-7b leave to the parts that build on them. The code is
`crates/lasrust-engine/src/write_las/`, and its stage
`crates/lasrust-engine/src/engine/stages/write_las.rs`:

- Memory. P2a-4j lets a stage say what it takes for each point and the most of
  it (`Needs::point` and `at_most`), beside what goes by no size
  (`Needs::chunk`): the engine counts the points that the chunk decodes. What
  the threads take to encode a run each still goes by whole runs and is taken
  off for the run (`Needs::run`): with 32 threads that is all of a budget of
  256 MiB for a LAZ file. A plain file without an index
  gains nothing, since each of its chunks lists all of it. The warning of a chunk
  that is too large names fewer threads, not smaller chunks, where the most that
  the stages take is more than there is.
- P2b-1 and P2b-2. `on_engine` in
  `crates/lasrust-engine/tests/write_las/engine.rs` runs a pipeline on the engine in
  either mode, with a stage of the test in the place of `nothing`, which can
  fail, wait or end the process.

What P2a-3a leaves to the parts that build on it. Its code is
`crates/lasrust-engine/src/plan/`; `Chunks` holds the chunks and describes one,
`Chunk`, when asked, since the lists of sources can be long.

- P2a-3b. `Chunks::new` takes `Source::of` of each source of the catalog, the
  needs of the stages as numbers (`Buffer::new`; `Buffer::NONE` with
  `independent_files`), and gives the queries that meet no source as warnings
  (`Chunks::missed`). `Chunk::region` is what to choose the units of a source
  by, `None` for all of them; an outer side is the largest `f64`. An EPT dataset
  takes a box and no disc: `box_to_read` gives the one that holds all its points,
  and x ± radius does not. `Chunks::split` asks for the square of the root node
  of a source and for its points in a rectangle, and is to be called only when
  EN-12 allows a split: it knows neither the mode nor the stages. It asks for the
  whole core region of a chunk first. With an estimate for a closed rectangle a
  node on a line counts on both sides, which only makes smaller cells.
- P2a-4b. The key of the ordered sink, and the order in which chunks start, is
  `Chunk::place`, not `Chunk::index`, which can have gaps and be that of several
  pieces (EN-24, EN-30). The seed is made of the seed of the run,
  `Chunk::index`, the `number` of `Chunk::piece`, 0 when there is none, and the
  index of the batch, not of the place, which moves when an earlier chunk is
  split (EN-41, OQ-144).
- P2b-1. `Chunk::core` can be empty, for a query that meets a source only
  through its buffer outside the catalog box (DM-19): no raster file is written
  for such a chunk (EN-46). It can still own points, those that lie in the query
  and outside the box of their source (DM-24): the stages run, and an empty core
  region is not a chunk without core points.
- P2b-1. `Chunk::piece` gives the core region of the whole chunk (DM-30), and
  `Buffer::width` is without the tolerance of EN-15.

What P2a-5a leaves to the parts that build on it (`lasrust_engine::output`,
`progress` and `report`):

- P2b-1. One `OutputFiles` for a run, which its threads
  share: `create`, `OutputFile::commit` and `scratch` wait for the disk, so
  coordinators call them, not the pool. `scratch` is called for the spill file
  of each ordered output before anything is read, and later for other files.
  `end` is called when the run is cancelled and at its end, before the report is
  written, and gives what was kept and what could not be removed, to be told;
  its drop does the same. An `OutputFile` has no buffer, and its write errors do
  not name the file, which `LasWriter` does.
- P2b-1 and P2b-2. The tiles of a VRT, `*_<stem>.tif` beside it (IO-58), are an
  `OutputName` of their own, claimed beside the VRT.

What P2a-4d leaves:

- IO-49 is P2a-3b's: a cursor gives the records of each batch, from which the
  box of a chunk of such a file can be taken, but a later read of the file still
  decodes from its first point, since only a table says where a chunk starts.

What P2a-4g leaves:

- P2a-4h. Any number of `LocalFile`s may be held, and a source stays
  open for as long as it is of use: nothing has to be closed or counted. A
  thread that reads may wait for reads of others that are in progress, once more
  than 96 files are read at the same moment. The probe `cost_of_many_files` of
  the review of P2a-3b is to be run again with both.
- Later. The program raises its limit of open files as far as the system lets
  it, and no more is done: the outputs are not bounded, one file for each running
  chunk, of which there are two for each thread at most (EN-24), and each
  writer, and one spill file for each merged output. No idle local file is
  closed for an output or a connection that finds no descriptor: only the reads
  of local files know of the bound. With 2,000 sources held, a limit of 256
  leaves 157 for everything else, and one of 64 nothing: what is opened before
  the sources gets its descriptors. With `MAX_OPEN_FILES` and the 64
  connections, 96 outputs reach 256, and 864 reach 1,024.

What P2a-3b leaves to the parts that build on it (`lasrust_engine::reads`):

- A chunk opens every source that it reads at the same time: one that reads more
  files than the process may have open needs what P2a-4g builds in `LocalFile`,
  a bound on the descriptors, with files opened again when they are read. The
  limit on sources of a window does not cut a chunk.
- GPS times of a tile of an EPT dataset whose encoding differs from that of the
  probe tile show only when the tile is opened.

What P2a-4f leaves to the parts that build on it. `lasrust_engine::run::run` runs a
`ReadPlan` on a `Runner`; the text of the module gives the order of the steps:

- P2b-1b, done. The X and Y of the points before the conversion to the scale of
  their chunk go with them (`PointCloud::source_places`) where a raster needs
  them (DM-29), and with nothing else.
- P2a-4h measured what was left: see below. Units are decoded in reading order,
  not as they arrive, which was not measured (OQ-193 asks for the numbers).

What P2a-4h leaves to the parts that build on it:

- P2a-5b. `runner::Outcome::peak_estimate` gives the most that the chunks which
  run at once were estimated to take, beside the peak of the process, and
  `run::Decoded::looked` the pieces of which X and Y were decoded first (IO-49).
- P2b-4. `tools/bench/engine.py` runs cases beside lasR in paired rounds,
  checks that both give the same points, and prints the tables. A pipeline with
  other stages is a case more: `STAGES`, and its counterpart in `engine.R`.
- Who works on the memory of loaded chunks. The peak of a loaded chunk of 45
  million points was 2,800 MiB, a third more than its estimate of 2,100: glibc
  kept the pieces of columns that were freed as the chunk was joined (OQ-159,
  D436). Since the join of P3c-4 the pieces are joined as they come, and the
  peak is some 60 MiB above the estimate.
- Who starts the measurement of record. `engine.py` gives lasR a heap of 12 GB
  for its check of the points of the four tiles, since a smaller one ended with
  an error of R. It was tried on tiles of a million points alone: try the check
  on the full ones before the night of the measurement.

What P2b-4b, the scripts of the measurements, leaves to the rest of P2b-4:

- `tools/bench/night.sh` makes every measurement of record that is left, QR-1 to
  QR-7, those of the exit of phase 3 and the runs of OQ-6 but the first two, in
  pieces of two hours at most that can each run alone; `docs/benchmarks.md`, "The
  night of the measurements", says what must be there. Nothing was measured for
  the record.
- P3-2 and P4-2. The comparison of the times with lasR runs once, by
  `tools/bench/terrain_time.py`; that the results are lasR's is what
  `tools/bench/terrain.py` shows. `normalize`, `heights-tiles`, `tops` and
  `canopy-tops` have not run beside lasR yet, so try each once before the night.
- P5a-1. The time of COPC files beside lasR that D370 asks for is taken by
  `tools/bench/copc.sh`.
- The runs 1 and 2 of the note on P2b-4 below the table of phase 1 are left out
  of the night. A host that is not S3 is still to be found: D337 names one that
  is.

What P2a-5b leaves to the parts that build on it (`lasrust_engine::engine`; the
text of `Execute` is for the author of a stage):

- P2b-1b and P2b-2. A raster window of a chunk is a product (`StageChunk::give`
  and `product`, EN-32). In a streaming run it is there in `end` alone. A merged
  raster is filled from `take` or `end`, in any order (`Store::merge`), so that
  no chunk waits for another. An output of more than 1 KiB says what it holds
  (`Execute::held`).

What P2a-4i leaves to the parts that build on it:

- P2a-5b. `runner::Runner::at_most` is set by `run::run`, as `revise` is, and
  overwrites what a caller sets. `Outcome::peak_estimate` counts the estimates,
  not what a chunk may come to keep, which makes others wait.

What P2a-1 leaves to the packages that build on it:

- Filters and metrics. `crates/lasrust-engine/src/pipeline/texts.rs` is the one
  place where a pipeline meets the parsers of P2a-2: every filter and every
  list of metrics, read from JSON or given to a constructor, is parsed there,
  and an error of the parser is the error of the stage, with its key, before
  anything is read. `Stage::filter()` gives the texts as written,
  `attributes()`, and what was parsed: `of_reader()` a `ReaderFilter`, with
  `depth()`, `head()`, `needs_record_numbers()` and `needs_reading_order()`,
  `of_stage()` a `StageFilter`. `Metrics` gives the names as written and the
  `MetricSet`, in one order, a metric given twice being there twice (D115).
  Four cases of the corpus are refused by it: `reader_flag_on_stage` (V9),
  `reader_head_on_stage` (V61), `filter_text_after_number` (V151) and
  `summarise_metrics_name_tail` (V150). `summarise_extrabytes_metrics`, whose
  attributes have underscores in their names, is read (D123), where lasR
  refuses it.
- P2a-3. `Pipeline` has passed the checks that need no file. Left to the
  planner: `chunk` with queries (DM-19), the length of `noprocess` against
  the sources of the catalog, the files of a directory included (EN-7),
  output names (EN-34, EN-35), a code that the EPSG table lacks (DM-37), the
  refusals of the writers (IO-25, DM-38) and of GeoTIFF and VRT names.
  `Options::ncores` is the number of threads asked for, `None` for every
  thread available (an `ncores` of 0), and `Options::threads` gives that of
  the run. `Pipeline::stage_name` gives the place of a stage in messages, as
  EN-8 counts it. An empty `noprocess` is there, and of the wrong length.
- Phase 3a. No stage of phase 2 connects to another, so the half of EN-1 on
  connections, an earlier stage whose product has the kind expected, is
  built with the first stage that has one, in `Pipeline::numbered`. Several
  stages may have one `uid` (EN-2): a connection to such a `uid` is an error
  (D111).

**Exit.** The partition and determinism invariants of VF-4 pass. `summarise`
and `write_las` pass conformance from every source kind.

State on 2026-12-25. The files are those of the tests of `lasrust-engine`, unless
another crate is named.

| Line | Held by |
|---|---|
| Partition | `chunks/partition.rs` and `chunks/random.rs`, on LAS, LAZ, LAZ with LAX, COPC and EPT |
| Determinism | Points: `runs_at_random_give_the_points_of_the_whole_files` in `runs/random.rs`, on the same five kinds, with 1, 2 and 8 threads, in both modes and with an automatic split. Bytes of files: `the_files_of_a_run_have_the_same_bytes_from_every_kind_of_source` in `write_las/exit.rs`, on the same five kinds, of made points, with 1, 2 and 8 threads, each with another memory budget: clouds, rasters and the result in both modes, vectors (tops and hulls) in loaded runs alone; `every_kind_of_source_and_region` in `write_las/stage.rs`, on LAS, LAZ, COPC and EPT, with 1 thread streaming and 8 loaded; `every_point_once_and_the_same_bytes` in `write_las/random.rs` and `results_and_reports_do_not_depend_on_the_threads` in `engine/ending.rs`, on LAS files |
| Conformance of `summarise` | `points/cases.rs`, and `run.rs` of `lasrust-cli`, which runs the corpus through the program: `summarise_copc`, `summarise_ept`, `summarise_bcts_vpc` and the others |
| Conformance of `write_las` | `write_las/corpus.rs`, with `write_las_copc_query`, `write_las_ept_query` and `write_las_ept_whole`; `every_kind_of_source_and_region`, against the points of the source. LAZ with LAX, against the file without its index and against its points: `a_laz_file_with_an_index_gives_what_it_gives_without` in `write_las/exit.rs`, on a made file, which also shows that the index is used; and nightly `large_fixtures_a_laz_file_with_an_index_of_laslib_gives_what_it_gives_without`, on `MixedConifer` with an index of LASlib, which shows it too |

Each line of the exit has its tests. Of the packages the measurement of record of
P2a-4h was made on 2026-12-25 (`docs/benchmarks.md`, "The long comparison on the
9950X3D"): QR-1 and QR-7 hold through the engine. QR-2 holds too, loaded and
streaming, since its case for loading reads what QR-2 names (2026-12-26, D474). What `docs/benchmarks.md` still calls "to be measured" no exit
asks for.

What P2a-2 leaves to the packages that build on it. Its code is in `lasrust-algo`,
since filters and metrics are functions of text, a schema and columns (AR-2)
that the stages of phase 2a and the rasters of phase 2b share; the table of
aliases is in `lasrust-core`, since the reader of extra bytes in `lasrust-io` needs
it too (D120).

- P2a-1, the pipeline model. It carries the `filter` and the `metrics` of a
  stage as text. Parsing a pipeline calls `ReaderFilter::parse(&texts)` for the
  reader, `StageFilter::parse(&texts)` for every other stage, which refuses
  flags and `head n` (V9, V61), and `MetricSet::parse(&names)` for the metrics
  of `summarise`, and later of `rasterize`. Each takes the strings of the JSON
  as they are, a lone string as a list of one, and gives an error of one line
  that names the text, to which the caller adds the stage. The results of a
  stage are under the names that the pipeline gives, not under
  `Metric::to_string`. A metric that is not a number is written `null`, as lasR
  writes it (FX-12).
- P2a-3, the planner. `attributes()` of the three gives the names to select in
  a read, X, Y and Z among them when they are used; `ReaderFilter::depth()` is
  the limit of IO-35, which lasR refuses for a file that is not COPC. A filter
  is tested on the values of the chunk's schema, so an attribute that DM-9
  converts is converted first, as in lasR for conditions; for flags LASlib
  tests the value of the file, which differs only for scan angles converted
  to whole degrees. Attributes with generated names in several sources are
  matched by the name in the file (D125, DM-9), which
  `Attribute::name_in_file()` gives for typed and for opaque attributes alike.
  Two of one file can have the same, since the second of a name and the second
  of an alias are both kept (D34, D127): the first is matched with the first.
  It is empty for a descriptor without name, and the generated name itself for
  bytes that no descriptor covers, which are opaque and have no
  `descriptor()`: these two are matched by their place, the number after
  `extrabytes_` in the generated name. The numbers are compared, not the
  names: a name ends in underscores in a file where another attribute has
  it. `ReaderFilter::needs_record_numbers()` says that each batch must
  hold consecutive records, not points picked from them, and come with the
  number of its first, also in a partial read (IO-49 to IO-51), and
  `needs_reading_order()` that the units of a chunk go through `head n` in the
  order of FX-16.
- P2a-4, reading. `ReaderFilter::evaluate(&batch, first)` takes consecutive
  records and the number of the first, counted from 0: in the file for LAS and
  LAZ, in the unit for a COPC node or an EPT tile, each of which starts at 0
  again (D122), so that a unit of fewer than N points keeps none and the result
  does not depend on the other units. lasR counts along the stream of a COPC
  file, 30 points for `-keep_every_nth 100` on `pdrf6/dataset.copc.laz` where
  the nodes give 29, and ignores the flag on an EPT source. P2a-4 tests it on
  the format 6 dataset as COPC and as EPT, whole and through a query.
  `ReaderFilter::start_head()` gives each chunk its count, and `Head::take` is
  called on its batches in the reading order of FX-16, on the points that also
  lie in the chunk or its buffer, by one thread at a time; `Head::is_done` says
  that reading can stop. The order of the sources and of the read units, and
  the buffer points of other files, are tested there: `reader_head_tiles`
  passes here because each of its files has 100 points of its own. A
  `MetricSet` holds the values of one attribute at a time, 8 bytes a point, 16
  with `median`, `pNN` or `mode`, beside the columns: an estimate of a chunk
  with metrics counts them.
- Every stage that makes attributes. The writer gives an extra-bytes attribute
  the name of `Attribute::name_in_file()`, which differs from its name for one
  named as an alias (DM-3, D120), and refuses a second attribute of that name
  that no reader found so. A stage that copies an attribute must not copy that
  name with it.
- P2b-3, `rasterize`. A `Sample` keeps its memory from one cell to the next and
  takes values one by one or from a mask; `max`, `min` and `count` that stream
  (FX-13) are not built here.

## 7. Phase 2b: rasters and first release

**Goal.** A raster of the highest points, or of any metric, from a folder of
tiles and from a bounded area of a remote EPT or COPC source. This is the
first release. The raster is a surface model; it is a canopy height model
only when the input heights are already normalised, which needs phase 3.

**Entry.** Phase 2a exit.

| ID | Work | Covers | Done when |
|---|---|---|---|
| P2b-1a | Raster model and store, before `rasterize` is a stage: grid of a run, windows, masks, merging of shared cells, the grids of the files of a VRT, and the coordinates of the sources that decide on a cell | DM-27, DM-30 to DM-33, IO-57 | The grid of a raster window (DM-30) follows lasR's `Raster::set_chunk`: it is not `Grid::aligned` (P1-1) of an aligned box, which aligning again grows by a cell. At a resolution of 7 m, which does not divide the tile edges, the raster of the `bcts` tiles and of the benchmark tiles equals the raster of the same points in one chunk, for `max`, `min`, `count` and `mean`. The circular cases give lasR's cells at buffer 0 and at buffer 10. A chunk writes the cells of DM-30: with a window of 3 cells the rasters of the L-shape by file and by grid are that of one chunk (D142), a rectangle query that is split gives the raster of the same query unsplit and nothing outside its region, a point exactly at the end of the need counts at a resolution of 0.2 (EN-15), a circle is masked for `count` as for `z_mean`, and `independent_files` writes no cell that only a window reaches and keeps the value of an aligned core region over one of a closed box, whatever the order (DM-32). The store works from a scratch file within its memory limit. Done 2026-12-24, in `lasrust_engine::raster`, with an engine of the tests (`crates/lasrust-engine/tests/rasters`). Corpus cases: `rasterize_circles_buffer` and `rasterize_circles_buffer0`, `rasterize_circle_edge` and `rasterize_circle_covering` (DM-27, DM-31, D23: the grid of the whole circle; no mask for a circle that holds its clipped box), `rasterize_l_shape` and `rasterize_l_shape_negative` (V21: the cell of a point on the edge of a box, beside no other tile, DM-30), `rasterize_l_shape_query_edge` (DM-29: a buffer point on the outer line of a query's raster is not in its last row: 36.5, not 48.4), `rasterize_scales_chunks` (V8, V160, D136: the cell of the source's coordinate; the raster in chunks equals the one in one chunk), `rasterize_grid_chunks_streaming` (V1, V8, V21), `rasterize_cell_lines_*`, `rasterize_negative`, `rasterize_bcts_max_1m` (V21: 16 cells) |
| P2b-1b | Rasters in the engine, with P2b-3 or before it: `Chunks`, `Needs` and the scratch file of a store in `prepare`; the places of the sources (`SourcePlaces`) in the reading of a chunk, and their bytes in the estimates; merging from the thread of a chunk; the tiles of a raster to the writer of P2b-2 | IO-57, EN-13, EN-23, DM-29 | Needs P2a-4f and P2a-5b. The corpus cases of P2b-1a give the same rasters through `lasrust run`, for every number of threads and with a budget that makes the store use its scratch file; `rasterize_scales_chunks` does so for sources of two scales; a full disk ends the run with status 1 and leaves no file. Done 2026-12-24 for GeoTIFF files, of the run and of each chunk, with every metric, windows, filters and `default_value` (ST-8, FX-13 to FX-15), so that P2b-3 is left with the VRT |
| P2b-2 | GeoTIFF writer and VRT | IO-55, IO-56, IO-58 | GDAL, with `GTIFF_REPORT_COMPD_CS=YES` (without it GDAL 3.8 reports keys 3072 and 4096 of revision 1.0 as a projected CRS alone), reads back the same values, the CRS in each of the three forms of IO-56, the band names and the no-data value. A file with omitted tiles and a BigTIFF file read correctly. Files are the same bytes for every thread count Corpus cases: `rasterize_vrt`, `rasterize_vrt_empty` and `rasterize_per_chunk_empty` (V34), `rasterize_per_chunk`, `rasterize_tags`, `stop_if_streaming_rasterize` (V18, EN-47), the `crs_*` cases for the CRS of rasters, among them `crs_wkt2_compound_root_code`, whose keys are those of the part codes of D29, 28992 and 5709 (D31, V65). Done 2026-12-24 at the level of the writer: see the note below the table |
| P2b-3 | `rasterize` with metrics | FX-13 to FX-15, ST-8 | Rasters equal lasR's cell for cell for `max`, `min` and `count`, and within 1e-5 relative for the other metrics, on the cases where lasR's result does not depend on V8 or V21; the other cases are compared with the single-chunk run. The buffer of a window is that of D138 and D142: with cells of 1 m, a window of 3 m and an edge between chunks at 1.25, a `z_mean` whose cell from 1 to 2 is 30 in one chunk is 30 in two, not the 10 that a buffer counted from the core region gives when a point at 2.5 is missed; the same with the edge on each of the four sides, on a cell line, at negative coordinates, and in the files written per chunk Corpus cases: `rasterize_metrics`, `rasterize_all_metrics`, `rasterize_metrics_sparse`, `rasterize_window`, `rasterize_window_whole`, `rasterize_window_chunks` (V161: the three chunks agree with `rasterize_window_whole`), `rasterize_l_shape_window`, `rasterize_l_shape_negative_window` and `rasterize_l_shape_window_whole` (V21, V161, V162: by file, `rasterize_l_shape_window` equals `rasterize_l_shape_window_whole` in every cell, the five that only a window reaches and lasR leaves empty included, which a planner without D142 leaves empty too), `rasterize_l_shape_window_chunks` (the same by grid, two such cells), `rasterize_l_shape_negative_window_whole` (what `rasterize_l_shape_negative_window` must equal), `rasterize_l_shape_window_queries` (lasR's cells, none outside the rectangles), `rasterize_default_value`, `rasterize_streaming_metrics`, `rasterize_dsm`, `rasterize_extrabytes_filter`, `rasterize_streaming_filter`; `rasterize_circle_rim`, `rasterize_circle_rim_streaming`, `rasterize_rectangles_rim` and `rasterize_rectangles_rim_streaming` (D394: with a buffer all metrics of a query are of the same points, lasR's cell for cell). Done 2026-12-24: all but the VRT with P2b-1b, then the `.vrt` output (IO-58), with `rasterize_vrt` and `rasterize_vrt_empty` through `lasrust run` |
| P2b-4a | What a release needs besides the measurements: the reference of the JSON of a pipeline, installation, licenses, the workflow of the releases | QR-9, D13 | `docs/pipelines.md` describes the JSON for pipelines written by hand and each stage that runs, and the README installation and a first pipeline; a test runs every example of both and fails when a stage has no section. `lasrust version --licenses` prints the third-party notices of the binary, the text of CDLA-Permissive-2.0 for the bundled root certificates included (D13), and continuous integration fails when they are stale. A workflow builds, starts and packs the binaries of the four platforms with the `remote` feature, Linux arm64 among them (QR-9), with licenses, a changelog and checksums, and ends in a draft release. Done 2026-12-24 |
| P2b-4b | Benchmarks and the release itself | QR-3, QR-5 to QR-7, VF-5 | The tile benchmark and the remote benchmark are recorded against lasR. The remote benchmark also runs at default settings on a second host that the owner names, which confirms or changes the defaults of the I/O scheduler (OQ-6) and settles what D80 and D81 left open on the limit of IO-6, by the six runs and the two refinements of the note on P2b-4b below the table of phase 1, before version 0.1.0. The version is set to 0.1.0, the changelog names `rasterize` and the date, and version 0.1.0 is tagged; the owner publishes the draft that the workflow makes. Measured 2026-12-26; the owner published version 0.1.0 the same day |

What P2b-2 leaves to the parts that build on it:

- Every writer of rasters, done for `rasterize`. `lasrust_io::geotiff` writes a
  raster from a `ReadTiles` to anything that writes and seeks.
  `GeoTiffPlan::new` and `VrtPlan::new` belong in the planning
  of the run, for their errors and warnings (EN-10); `GeoTiffPlan::write` reads
  cells and writes the file on the thread that calls it, a coordinator and no
  thread of the pool (EN-19), and `GeoTiffPlan::memory` says what it holds for
  the tiles at once that it is given (EN-23).
- The same. When `aux_xml` gives a text, the file `aux_xml_path` is an output too,
  claimed (EN-35) and committed beside the raster. When a raster or a VRT is
  committed, `remove_beside` removes what the old one left (IO-56); it asks its
  caller which files are inputs of the run, to be compared as EN-35 compares.
- The same. A cancelled run ends a write by an error of the source of the cells
  or of the output: the writer asks nobody.
- The same. `GeoTiffPlan::write` and `VrtPlan::write` take the output by value,
  so that an `OutputFile` is dropped after an error and its temporary file goes.
  A `&mut` would leave that to the caller.
- Later. Keys of a CRS that contradict each other (3072 twice, or 1024 = 2 beside
  3072) are settled without a word, and `EPSG:26917+10500` loses its CRS in the
  `.tif`, 10500 being compound: both deserve a warning.
- P2b-4. The level of Deflate is 6 (D279), measured on single tiles alone: the
  tile benchmark shows what it takes of a whole run.

What P2b-1a leaves to P2b-1b, P2b-2 and P2b-3 (`lasrust_engine::raster`):

- The cell of a point is that of `ChunkCells::cell`, which knows the query, the
  outer edges and V287. An integer path (`IntegerGrid`, P1-1) may give it for a
  point inside the raster, and must leave the others to this function.
- A stage gives its values as a `Patch`, whose `Patch::bytes` is what it holds:
  4 bytes for each cell and band of its block, and 8 more for each cell of a
  patch of single cells. `ChunkCells::block` gives the block before a point is
  read, and `Patch::bytes_of_block` its size, which can be beyond any memory. The
  block has the cell of every point in the closed box of the core region. A core
  point outside the box that its source declares (DM-24) can fall in a cell of
  the raster beside the block: a metric that streams needs a patch of cells for
  it.
- `Store::merge` takes patches in any order and from any thread, so nothing has
  to wait for its turn in the order of the chunks. `Max`, `Min` and `Count` need
  no order. `First`, for the metrics that do not stream, needs the place of the
  chunk (`Chunk::place`), which the store keeps for each cell, and not its turn;
  a chunk gives each of its cells in one patch.
- `Store::merge` and `Store::read_tile` can wait for the disk: they are for the
  thread of a chunk (EN-19). An error of theirs concerns the run.
- P2b-2 writes the grid that `ReadTiles::grid` gives. The files of a VRT are the
  grids of `FileCells::grid` in the order of the chunks, one for each chunk
  whose core region is not empty, also without a point (V34).
- P2b-3: the buffer of a merged raster with a window is `2h + res`, that of
  files or queries `h + res`; the tests of P2b-1a compute it in
  `Raster::need`. With `--keep-going` a streaming chunk gathers its patches and
  merges them at its end (D269).

What P2b-1b leaves to the parts that build on it:

- Whoever writes files of chunks that wait for the end of the run, as those of a
  VRT do. `OutputFile::close` sends one to the disk and closes it, so that a run
  can have more of them than a process may have open. `Outputs::at_the_end` names
  them, and `Outputs::of_chunk` does not: a chunk may end without a name for them.
- Phase 3, done by P3a-5. A `rasterize` that a later stage takes gives it a
  `raster::RasterWindow` for each chunk. Any stage that makes a raster from
  points or from cells can: `MergedCells::around` has the cells, `complete` those
  that are sure, and `RasterWindow::new` takes patches of them.
- Every stage that makes other points of those it gets, and does not only take
  some out or change attributes, gives them their places again
  (`PointCloud::set_source_places`), or says that a `rasterize` after it uses its
  own X and Y: the raster refuses points that have lost them. A stage that takes
  points out with `lasrust_algo::compact` keeps them.
- Every stage. What a chunk adds to a product of the run without a way back goes
  into `Execute::merge`. Long work in `finish` asks `StageRun::check`. Warnings
  that are known before the run are given when the stage is made (`Making`).
- P2b-4. Not measured: the time of the metrics that do not stream, which sort the
  points of a chunk by row and then those of a row by column.

**Exit.** Every phase 2 stage passes conformance. QR-3 to QR-7 pass, or each
miss has a recorded decision. Version 0.1.0 exists.

Met on 2026-12-26, when version 0.1.0 was published.

| Line | State |
|---|---|
| Conformance | Held by the corpus: `run.rs` and `rasters.rs` of `lasrust-cli`, and `rasters/corpus.rs`, `rasters/runs.rs`, `points/cases.rs` and `write_las/corpus.rs` of `lasrust-engine`, with their large fixtures |
| QR-4 | Met: `replay_of_the_remote_benchmark_query` in `runs/remote.rs` of `lasrust-engine`, which needs the recording and is run by hand, in no nightly job; `docs/benchmarks.md`, "QR-4 through the engine" |
| QR-3, QR-5, QR-6, QR-7 | Met on 2026-12-25 on the raster and the remote query: `docs/benchmarks.md`, "The long comparison on the 9950X3D". Two rows of cells beside an edge between tiles differ from lasR's as V21 says |
| Version 0.1.0 | Published by the owner on 2026-12-26, from the tag `v0.1.0`. The memory of tree tops and QR-2 when loading are settled (D473, D474). The defaults of the I/O scheduler are confirmed (OQ-6, D470). The name and the relationship with lasR are settled (D450, D451). P2b-4a is done; the version is 0.1.0 and the changelog has its date |

## 8. Phase 3: terrain

**Goal.** Digital terrain models, height normalisation, pit-free canopy
models, ground and noise classification.

**Start.** The kernels, functions of `lasrust-algo` without engine, files or
rasters, started on 2026-12-24 beside phase 2. A stage waits for the contract of
stages (P2a-5b) and the raster store (P2b-1). The lasR pin is checked when the
first stage starts (2.2).

| ID | Work | Covers | Done when |
|---|---|---|---|
| P3-0 | This section: the packages, what decides OQ-8 and OQ-9, the tolerances of the exit | OQ-8, OQ-9, ST-10 to ST-20 | The packages below exist, and lasR's behaviour behind V295 to V304 was run in the reference image. Done 2026-12-24 |
| P3-1 | The corpus of phase 3, made with the reference image | VF-2 | The cases of the list below exist with golden files that two runs of lasR give alike, on one thread; those that lasR does not repeat (V296) keep the lowest and highest value of each cell or point over ten runs. Tests that list the cases of the corpus say what each new one waits for. 63 cases exist; two keep ranges, `chm_tin_first` over ten runs and `dtm_lattice` over 20, each of whose cells has two answers and takes no other (`Runs`, `tests/corpus/README.md`). Three are written by hand, since lasR's builders have no argument for them: `hw_classify_ipf_filter`, `hw_classify_sor_filter`, `hw_sort_not_spatial`. V329, V330 and OQ-289 came of it. Done 2026-12-24 |
| P3a-1 | Spatial indexes: a 2D partition and a k-d tree in 2D and 3D | EN-18 to EN-21, EN-40 | The answers are those of a search through all points, ties by the number of the point, for every thread count. Merged 2026-12-24, pull request 72 |
| P3a-2 | Products and connections in the engine; `load_matrix` and `transform_with` a matrix | EN-1, EN-32, ST-10, ST-14 | `connect` to a missing, later or wrong stage is refused at plan time. A product lives as long as its chunk and counts in its memory (EN-23). Needs add up along connections (EN-15). The identity matrix changes no point (V297); a rotation and its inverse give the points back within a step. Corpus cases: `transform_matrix_translate`, `transform_matrix_rotate`, `load_matrix_check`, `transform_matrix_unchecked` (the matrix that `load_matrix_check` refuses, with `check` false). Merged 2026-12-24, pull request 72 |
| P3a-3 | GeoTIFF reader in `lasrust-io` | IO-59, QR-8, QR-12 | Files that GDAL writes with each layout and compression of IO-59 read as GDAL reads them, by window too; what is refused says why. A fuzz target runs. No native code comes in with `ruzstd` and `weezl`. Merged 2026-12-24, pull request 72 |
| P3a-4 | The stage `load_raster`, by window | EN-33, ST-15 | A raster beside the grid gives each point its own cell (V298). A raster much larger than the memory limit is read by windows within it. Corpus cases: `load_raster_dtm`, `load_raster_band`, `load_raster_outside`. Merged 2026-12-24, pull request 72 |
| P3b-1 | Batch triangulation, with location, interpolation, hull and `max_edge` | QR-13 | One triangulation for every order of the points, and the same inside a cut set; every circle empty by an exact test; what lasR gives where the triangulation is unique; a test with a time limit over the sets that OQ-8 was measured on (V303). Ties, four points on one circle and several at one place, are tested by values worked out by hand: lasR's noise decides them anew in each run, so no case of the corpus catches a wrong rule. Merged 2026-12-24, pull request 72 |
| P3b-2 | Incremental triangulation, for P3b-3b and P3c-3b | QR-13 | Without frozen triangles, that of P3b-1 for every order; frozen triangles stay; the cells that changed are told. Merged 2026-12-24, pull request 72 |
| P3b-3a | `focal` and `pit_fill` over a slice of cells | EN-15, EN-32 | lasR's rasters bit for bit, but for the deviations it names. Merged 2026-12-24, pull request 72 |
| P3b-3b | The kernel of `spikefree` | ST-16 | The tolerance of the exit for `spikefree`, on the cloud with distinct heights and on the three of P3-0; the points that go in first are those of ST-16; the same for every thread count. Merged 2026-12-24, pull request 72 |
| P3b-4 | The stages `triangulate` and `rasterize` with `connect` | ST-11, ST-12 | The DTM meets the exit tolerance on the three clouds of P3-0, whole. In chunks with a buffer of 160 `Topography.las` gives the raster of one chunk, and with 20 the warning of ST-11: every cell that differs from the raster of one chunk, or has data in one only (V302), is among those counted. In one chunk there is no warning. The rules for ties are tested on the raster of a chunk by values worked out by hand, both the diagonal of four points on one circle (QR-13) and the point that counts of several at one place (D249): the corpus does not catch a wrong one. In `dtm_lattice` either diagonal passes, and in `chm_tin_first` the lowest return of each place as well as the highest. Corpus cases: `dtm_topography`, `dtm_chunks`, `dtm_collinear`, `dtm_max_edge`, `dtm_no_ground`, `dtm_attribute`, `dtm_lattice` (four points on one circle everywhere), `chm_tin_first`. Merged 2026-12-25, pull request 74 |
| P3b-5 | `transform_with` a raster or a triangulation | ST-13 | Normalised heights meet the exit tolerance. `HAG` has the scale of Z (ST-13). Chunks with no ground point, with one, and with some on a line give what V336 says. Corpus cases: `normalize_topography`, `normalize_attribute`, `normalize_no_ground`, `normalize_max_edge`, `normalize_raster`, `normalize_raster_nearest`, `normalize_raster_chunks` (V330), `normalize_bcts_chunks`, `normalize_add`, and `normalize_one_point`, `normalize_two_points`, `normalize_collinear` (V336). The case `normalize_raster_chunks` sets a buffer of 5, with which lasR is right: the same run without it must give the same heights here, since the stage asks for its own (V330). Merged 2026-12-25, pull request 74 |
| P3b-6 | The stages `focal`, `pit_fill` and `spikefree` | ST-10, ST-16 | A raster in chunks is that of one chunk. Corpus cases: `focal_functions`, `focal_small_cells` (V295), `focal_window`, `pit_fill_chm`, `pit_fill_topography`, `pit_fill_chunks` (V311), `pit_fill_parameters` (no default, `dil_radius` 1), `spikefree_mixed`, `spikefree_adaptive`, `spikefree_filter`, `spikefree_height_buffer`, `spikefree_distinct`, the cloud with distinct heights of the exit, and `spikefree_megaplot`, centres of cells on the outline. Merged 2026-12-25, pull request 73 |
| P3c-1a | The kernels on voxels and cells: `filter_grid`, the three `sampling_*`, `classify_with_ivf`, `sort` | EN-29, EN-41 | Counts of voxels and cells are lasR's; the properties of each sample hold on random and nasty points. Merged 2026-12-24, pull request 72 |
| P3c-1b | Their stages | ST-17, ST-20, EN-29, EN-41 | The seed is that of EN-41, and the points kept are the same for every thread count. Corpus cases: `filter_grid_min`, `filter_grid_max`, `filter_grid_filter` (V304), `sampling_voxel`, `sampling_voxel_filter`, `sampling_voxel_random` (their number alone), `sampling_pixel_max`, `sampling_pixel_min`, `sampling_poisson`, `sampling_poisson_random` (their number within 1 in 100), `classify_ivf`, `classify_ivf_filter`, `sort_spatial`, `hw_sort_not_spatial`. Merged 2026-12-24, pull request 72 |
| P3c-2 | `classify_with_sor` and `classify_with_ipf`, kernels and stages | ST-17 | The classes are lasR's but for points at the threshold, 1 in 10,000 at most. Corpus cases: `classify_sor`, `classify_ipf`, and `hw_classify_sor_filter` and `hw_classify_ipf_filter` (V301). Merged 2026-12-24, pull request 72 |
| P3c-3a | The kernel of `classify_with_csf` | ST-18 | The classes of lasR on one thread, without exception, for every thread count, on the three clouds of P3-0. The gain of the wavefront is measured against one thread. Merged 2026-12-24, pull request 72 |
| P3c-3b | The kernel of `classify_with_ptd` | ST-19 | The tolerance of the exit for `classify_with_ptd`; the same for every thread count. Points at one height are taken in lasR's order: with the points of the square in another order lasR itself changes 1 ground point in 27. Merged 2026-12-24, pull request 72 |
| P3c-3c | The stages of both | ST-18, ST-19 | Points that the filter leaves out keep their class (V300). Corpus cases: `classify_csf`, `classify_csf_smooth`, `classify_ptd`, `classify_ptd_filter`, `classify_ptd_parameters`, `classify_csf_chunks`. The stage `classify_with_ptd` meets its part (2026-12-24): in its three cases 1, 1 and 0 of some 13,700 points are ground or outliers in one only (D320), and on three whole clouds 2, 2 and 11 (`ptd_large.txt`). Merged 2026-12-24, pull request 72 |
| P3c-4 | The leading stages of a loaded pipeline that need one point at a time run while batches are decoded | EN-26, EN-28 | Points that they delete never reach the chunk and cost no memory of it (EN-13); results and ordinals (EN-21) are those of the pipeline without it. Merged 2026-12-25, pull request 74 |
| P3-2 | Exit: conformance, benchmarks, documentation | QR-3, VF-4 | The exit below is met and recorded |

What each waits for, and where it works. Two packages meet only in the files that
the last column names, and add lines of their own there.

| ID | Waits for | Files | Shared files |
|---|---|---|---|
| P3-1 | nothing | `tests/corpus`, `tests/golden`, the lists of cases in tests | the index and the count of the corpus |
| P3a-1 | nothing | `lasrust-algo/src/index` | `lasrust-algo/src/lib.rs` |
| P3b-1 | nothing | `lasrust-algo/src/delaunay` | `lib.rs`, `Cargo.toml` |
| P3b-2 | the predicates of P3b-1 | `lasrust-algo/src/delaunay/incremental` | the head of `lasrust-algo/src/delaunay`, a line for its module |
| P3b-3a | nothing | `lasrust-algo/src/focal`, `pit_fill` | `lib.rs` |
| P3c-1a | nothing | one module for each kernel in `lasrust-algo/src` | `lib.rs` |
| P3c-3a | nothing | `lasrust-algo/src/csf` | `lib.rs` |
| P3a-3 | P2b-2, whose tags and keys it shares | `lasrust-io/src/geotiff`, its reading half | `lasrust-io/Cargo.toml`, `fuzz` |
| P3b-3b | P3b-2 | `lasrust-algo/src/spikefree` | `lib.rs` |
| P3c-3b | P3a-1, P3b-2 | `lasrust-algo/src/ptd` | `lib.rs` |
| P3c-2 | P3a-1; for the stages P2a-5b and P2a-6 | `lasrust-algo/src/sor`, `ipf`, their stages | `lib.rs`, the list of stages |
| P3a-2 | P2a-5b, P2b-1 | the connections and products of `lasrust-engine`, the stage of the matrix | the planner's needs, the list of stages |
| P3c-1b | P2a-5b, P2a-6, P3c-1a | a stage each | the list of stages |
| P3c-3c | P2a-5b, P2a-6, P3c-3a, P3c-3b | a stage each | the list of stages |
| P3c-4 | P2a-8, P2a-6 | the runner | none |
| P3a-4 | P3a-2, P3a-3 | its stage | the list of stages |
| P3b-4 | P3a-2, P3b-1, P2b-3 | `triangulate`, a branch of `rasterize` | the list of stages |
| P3b-5 | P3a-1, P3b-4; for rasters P2b-3 | `transform_with` | the list of stages |
| P3b-6 | P3a-2, P3b-3a, P3b-3b | a stage each | the list of stages |
| P3-2 | all | | |

What P3a-2 leaves to the packages that build on it, beside what the documentation
of `lasrust_engine::engine::Execute` says under "Products":

- P3b-5, P3b-6. A raster is taken by `StageChunk::connected_raster`, as a
  `lasrust_core::RasterView`, whichever stage made it, and never by its type. The
  type of each maker (P2b-3, P3a-4, P3b-6) gives one from `Connectable::raster`.
  A triangulation has one type for all makers.
- P3c-1b, P3c-3c. The need of a stage of cells or voxels says how large they
  are, in `BufferNeed::cell`, and then grows behind a turn (D323). One that is a
  radius leaves it at 0.
- P3b-4, P3b-5. `Setup::moved` gives the matrix from the coordinates of the
  chunks to those of the stage, and `Matrix::inverse` the way back, for the
  places that are sure behind it (ST-11).

So seven can run at once with nothing of phase 2: P3-1, P3a-1, P3b-1, P3b-3a,
P3c-1a, P3c-3a and, once P3b-1 has its predicates, P3b-2. P3b-3b and P3c-3b follow
them, and P3a-3 follows P2b-2. When the contract of stages is merged, P3a-2,
P3c-1b, P3c-2 and P3c-4 can go side by side; the DTM waits for P3a-2 and is the
longest way: P3b-1, P3a-2, P3b-4, P3b-5.

What P3a-4 leaves to P3b-5, P3b-6 and P3a-3:

- P3b-5 and P3b-6. The raster of a file is a product of the chunk,
  `lasrust_engine::raster_file::RasterWindow`. A stage reads it as a
  `lasrust_core::RasterView`, as it reads that of `rasterize`, and counts no memory
  for it. D321 is in `RasterView::value`. A stage that makes a raster out of one
  whose cells are beside the grid is refused by the plan, from the kind of its
  product (D258).
- P3b-5. The tests of `lasrust-engine` have a stand-in for `transform_with` a raster,
  without `bilinear`, which gives lasR's values in `load_raster_dtm`: the stage
  replaces it.

The corpus cases named above were made by P3-1. The tests of the engine list the
cases that they expect, and name for each of these the package that it waits for.

**Exit.** Each number is compared with lasR on one thread, since it differs from
itself on more (V296, V299, V300). The clouds are `Topography.las`,
`MixedConifer.las` and 200 by 200 m of the first benchmark tile. Between two runs
of lasR differ, at most, of a DTM of 1 m 4 of 40,000 cells, by 18 mm; of normalised
heights 9 of 1,601,917 points, by 2 steps; of PTD with 8 threads 25 of 73,403
points; `rasterize` with `max` and `pit_fill` nothing (`docs/benchmarks.md`, P3-0).
On strips cut from a dense tile the shares of `spikefree` and of the DTM can be
higher than the lines below: there each cell is judged by its cause (D418).

- DTM of 0.5 and 1 m: at most 1 cell in 5,000 differs by more than 1 mm or has
  data in one only, and none by more than 0.1 m. With the highest point of each
  place (D249) and the triangulation of QR-13 it holds: at most 8 of 159,995
  cells, by 5 mm, and 5 of 40,000, by 18 mm (P3-1).
- Normalised heights: at most 1 point in 10,000 differs by more than a step of
  the file, and none by more than 0.1 m but those whose cause is shown: outside
  the hull of the ground points by no more than lasR takes for inside, at most
  10 in 1,000,000 (D429).
- Pit-free CHM from `rasterize` with `max` and `pit_fill`, of 0.5 m on
  `MixedConifer.las` and the square and of 2 m on `Topography.las`, where
  `pit_fill` leaves 15,717 of 20,736 cells with data and at 0.5 m 89 of 327,184:
  equal within 10⁻⁵ relative, and the same cells without data, but for V310 to
  V312.
- `spikefree` of 0.5 m: on the first point of each height of `Topography.las`,
  46,779 points, at most 1 cell in 10,000 differs by more than 10⁻⁵ relative or
  has data in one only. On the three clouds whole at most 1 in 200: 37,421 of
  the 37,657 points of `MixedConifer.las` share their height with another, and
  lasR itself, given the points in another order, changes up to 15 of 32,375
  cells there and 458 of 160,000 on the square, by up to 27 m.
- CHM from a triangulation of first returns, with `pit_fill` and without: 999
  cells in 1,000 lie within the range of ten runs of lasR, widened by 1 mm. Two
  of its own runs differ in up to 515 of 160,000 cells, by up to 26 m, and after
  `pit_fill` in 3,419. Its noise has no seed that could be set, so the number of
  runs is fixed and the range is kept as a golden file, that of `chm_tin_first`,
  which decides (D413). It can be met (P3-1,
  `docs/benchmarks.md`): of lasR's own further runs at most 0.37 cells in 1,000
  lie outside, and of the triangulation of QR-13 with the highest point of each
  place (D249) 0.10, after `pit_fill` 0.50. The DTM's tolerance does not hold
  here, even against lasR on the same points, one at each place: 37 of 160,000
  cells differ, by up to 13.5 m, where four points lie on one circle.
- Ground classification: `classify_with_csf` equal to lasR on one thread in
  every point; of `classify_with_ptd` at most 1 point in 1,000 is ground or an
  outlier (class 7) in one only (D320). The first seed (V335) is named and does
  not count. Which of these points are outliers is compared one by one only on
  points of which none lies on a side of a triangle
  (`tests/golden/delaunay/ptd.txt`), and there every one must be lasR's: 315 of
  the 20,000 points of `ptd_jittered.txt`, where a `distance` of 1.9, a
  `spacing` of 0.3, an `angle` or a `res` that is off, or another limit for
  outliers shows. This is weaker than what P3-0 had set, that of the points that
  either makes outliers at most 1 in 100 are so in one only: lasR's choice
  follows the order of its lists (V344), and lasR built with another compiler is
  as far from itself, so that no program but its own can meet it. Of 1,269
  outliers on `Topography.las` 540 are so in one only.
- The DTM pipeline takes no more wall time than lasR on a benchmark tile, with 1
  and 8 threads (QR-3, QR-6), on a quiet machine: the times of P3-0 are not
  that measurement.

State on 2026-12-25: every line is met, by the tests of the table below and by the
numbers in `docs/benchmarks.md`, P3-2 and, for the time of the DTM, "The long
comparison on the 9950X3D": 2.06 times as fast as lasR on one thread, 2.17 on 8.

What holds each line, prepared on 2026-12-24 and gone through again that day
with every stage of the phase in. `tools/bench/terrain.sh` measures every line
but the time beside lasR, on the three clouds, and says which hold; its numbers
are in `docs/benchmarks.md`, P3-2. Every line but the time holds, that of
normalised heights with one point explained: 1 of 1,601,917 on the square, 0.07
mm outside the hull of the ground points, is 0.16 m from lasR's (D429). The time
waits for a quiet machine. "Square" is the 200 by 200 m of the tile, "the
script" is that one, and "the corpus"
`the_rasters_of_the_corpus_are_those_of_lasr` in `rasters.rs` of `lasrust-cli`,
with its large fixtures.

| Line | Tests | Not held by a test |
|---|---|---|
| DTM | `the_cells_are_those_of_lasr` and its large fixtures in `rasters/dtm.rs` of `lasrust-engine`: 2 m on `Topography.las`, whole and in chunks, 0.5 m on `MixedConifer.las`. `rasters/users.rs`: 1 m on two small tiles | `Topography.las` at 0.5 and 1 m and the square: the script |
| Normalised heights | `normalised_heights_meet_the_exit` and its large fixtures: the line itself. `points_as_lasr_wrote_them` and its large fixtures, all beside it in `write_las/transform.rs`, the cases `normalize_*`. `rasters/users.rs` and `run.rs` of `lasrust-cli`: `user_normalize_chm`, `user_normalize_write`, `user_csf_normalize`, `user_plots` and `user_products` | The square: the script |
| Pit-free CHM | `golden_files_of_lasr` in `raster_filters.rs` of `lasrust-algo`, the kernels on rasters of lasR. The corpus: `pit_fill_topography`, of 2 m, and `pit_fill_chm`, of 1 m on `MixedConifer.las` | 0.5 m, on `MixedConifer.las` and on the square: the script |
| `spikefree` | `every_cell_is_that_of_lasr` in `spikefree_golden.rs`, the kernel. The corpus: `spikefree_distinct` and `spikefree_mixed` | `Topography.las` and the square whole: the script |
| CHM of first returns | `chm_tin_first` in `rasters/dtm.rs`, 0.5 m on 60 by 60 m of `MixedConifer.las` against the range of ten runs, before and after `pit_fill`: it decides (D413) | The three clouds whole, as evidence: the script |
| `classify_with_csf` | `golden_files_of_lasr` and its large fixtures in `csf/tests.rs` of `lasrust-algo`, the kernel; `large_fixtures_the_classes_are_those_of_lasr` in `points/cloth.rs`, the stage | The square: the script |
| `classify_with_ptd` | `the_classes_are_those_of_lasr_where_no_point_lies_on_a_side` in `ptd_golden.rs`, the kernel; `points/densify.rs`, the stage | The square: the script |
| Time of the DTM (QR-3, QR-6) | None, being a time | The piece `dtm` of `night.sh`: "The long comparison on the 9950X3D" in `docs/benchmarks.md` |

Of VF-4, for the stages of this phase that run:

- Equivalence: `every_kind_of_source_gives_the_same_terrain` in `rasters/users.rs`
  makes the ground and the surface of one dataset as LAS, LAZ, COPC and EPT, which
  are the same cells. A LAZ file with LAX is not among them.
- Chunking: a terrain model in chunks is that of one chunk but for the cells that
  a warning counts (`chunks_say_which_cells_they_do_not_know`, on a large fixture
  too), and but for those behind a stage with a rule for each chunk, which another
  warning names (`stages_that_decide_by_chunk_are_named`; D254, D256).
- Determinism: those rasters are the same bytes with 1, 2, 3 and 8 threads.

Whole pipelines as users of lasR write them, after its README, tutorials and
command line, are the ten cases `user_*` of the corpus. All run, and every cell
of their rasters and every point of their files is that of lasR, but for
`dtm.tif` of `user_products`: lasR makes it of heights that are already
normalised, 0 everywhere, and lasrust of the ground (D422, V403). Four cases
give a buffer: without one lasR reads the largest that a stage needs and lasrust
the sum (D339, V370), so that the threshold of noise is another, or the first
points of the ground are. `user_ground_dtm` needs 51 m and had 50 at first:
1,586 of 12,714 cells differed, by up to 1.87 m, and none with 60.

The gaps:

- `night.sh` measures `dtm` over one tile in one chunk. No piece has a terrain
  pipeline over the four tiles, whose chunks read a buffer of their neighbours,
  nor one that writes normalised points. The peak memory of `dtm` is 0.33 and 0.53
  of lasR's.
- QR-1 and QR-2 have nothing of their own in this phase; the piece `engine`
  measures them.

`docs/pipelines.md` has tested pipelines from points to a terrain, a surface model
and heights above the ground.

## 9. Phase 4: trees and vectors

**Goal.** Individual tree detection and segmentation, and vector outputs.

**Start.** The kernels and the vector file, P4a, need neither the engine nor a
stage of phase 3. The stages wait for P4b, and that for the products of P3a-2.
The lasR pin is checked when the first stage starts (2.2). OQ-350 to OQ-360 are
answered by D360 to D368, D374 and D375.

| ID | Work | Covers | Done when |
|---|---|---|---|
| P4-0 | This section, 7.7 and 8.6 of the specification, the tolerances of the exit | FX-30 to FX-35, ST-30 to ST-36 | lasR's behaviour behind V380 to V396 was run in the reference image or is marked as read. Done 2026-12-24 |
| P4-1 | The corpus of phase 4, made with the reference image | VF-2 | The cases of the list below exist with golden files that two runs of lasR on one thread give alike. `golden.py` has a form for vectors, `<name>.geojson.json`: the head of the layer, and the features sorted by their coordinates (`tests/golden/README.md`). Tests that list the cases of the corpus say what each new one waits for (`WAITING` in `fuzz/src/pipeline.rs`); a package that adds a stage takes its cases out. 37 cases. `svd_*` read a rectangle with a buffer of 10 m, so that lasR has the right neighbours and the file is small enough to be kept point by point; their directions compare up to their sign. Done 2026-12-24 |
| P4a-1 | The vector model and the GeoJSON writer | DM-34, IO-61, IO-62 | GDAL reads every file as it was meant, geometry, attributes, numbers and CRS, with each kind of geometry, with Z and without, without a feature, with text that JSON escapes, and finds each polygon valid. Every coordinate reads back as the same `f64`. Features are written in pieces with a memory that does not grow with their number. A name with another extension is refused with the list of the known ones; `.fgb` is one since P5b-1. A fuzz target gives the writer any layer, and a JSON parser reads the file. Merged 2026-12-25, pull request 77 |
| P4a-2 | The kernel of tops, on points and cells | FX-30 to FX-32 | The answers are those of a search through all points, for every thread count, and the same in a cut with a buffer of half the window. On the clouds of the exit they are lasR's but for the counts named there. A row of equal heights, copies of a point, heights that are not numbers, and points at exactly half the window are tested by hand. The time on a benchmark tile with 1 and 8 threads is recorded beside lasR's. Merged 2026-12-25, pull request 77 |
| P4a-3 | The kernel of crowns | FX-33 | From lasR's seeds, lasR's crowns in every cell, on `MixedConifer.las` and `Megaplot.las` at 1 m; `spikes/trees/i.py` does it in 30 lines. A cell on either limit, two seeds in a cell and a seed without data are tested by hand. Merged 2026-12-25, pull request 77 |
| P4a-4 | The outline of triangles | FX-34 | The area is the sum of the triangles, exactly, on whole numbers; every polygon is valid for a check of our own and for GDAL, on random sets of kept triangles too; parts, islands, and parts and holes that touch in a point are tested by hand (V392). Merged 2026-12-25, pull request 77 |
| P4a-5 | The shape of neighbours, with the solver | FX-35 | λ and what is made of them within 10⁻⁵ relative of lasR's on `MixedConifer.las`, `k` 10, and directions up to their sign where two λ are not equally large; exact values on lines, planes and lattices; no loop without an end, whatever the numbers. Merged 2026-12-25, pull request 77 |
| P4b-1 | The contract of stages: trees as a product, two connections, the numbers of a run | EN-1, EN-15, EN-32, ST-30 | See below. Test stages make and take trees; `connect1` and `connect2` to a missing, later or wrong stage are refused by name; needs add up over both; numbers are the same for 1, 2 and 8 threads and any order in which chunks end. Merged 2026-12-25, pull request 77 |
| P4b-2 | Vector files in the engine | EN-30, EN-34 to EN-39, EN-46, IO-61 | One file for the run, in the order of the chunks, through the ordered sink with its spill file, or one for each chunk; committed, replaced and removed like others. A run without a feature, one that fails and one with `--keep-going` leave what the specification says. The bytes are the same for every thread count. Merged 2026-12-25, pull request 77 |
| P4c-1 | The stage `local_maximum` | ST-30, ST-31 | Tops in chunks of 37, 50 and 100 m are those of one chunk with the same buffer or more, each once. Corpus cases: `tops_*`. Merged 2026-12-25, pull request 77 |
| P4c-2 | The stage `region_growing` | ST-32 | Crowns in chunks of 50 and 100 m are those of one chunk on the two clouds of the exit. A merged file, one for each chunk and a VRT show the same numbers as the features. Points take the numbers by `transform_with` in one chunk, and what D387 refuses is refused by name. Corpus cases: `crowns_*`. Merged 2026-12-25, pull request 77 |
| P4c-3 | `hulls`, and `triangulate` with `output` | ST-33, ST-34 | Where the triangles are sure, those of all chunks are those of one, each once, and the hulls of chunks have the area of the hull of one. A chunk of 50,001 triangles writes two features, and GDAL opens the file of a chunk of 200,000 (D375). Corpus cases: `hulls_*`, `mesh_*`. Built: GDAL 3.8.4 read 5 features of a chunk of 200,968 triangles, tried by hand. Of `hulls_parts` the sides are lasR's, in `hulls_chunks` the area is that of one chunk, and `hulls_topography` and `mesh_topography` are lasR's. Merged 2026-12-25, pull request 77 |
| P4c-4 | The stage `svd` | ST-35 | With 10 m, `k` 10 and chunks of 50 m every attribute of `MixedConifer.las` is that of one chunk (V394: lasR differs in one point, by a tie). Corpus cases: `svd_*`. Merged 2026-12-25, pull request 77 |
| P4c-5 | The stage `neighborhood_metrics` | ST-36 | The features carry the numbers of the tops. Corpus cases: `neighborhood_*`. Merged 2026-12-25, pull request 77 |
| P4-2 | Exit: conformance, benchmarks, documentation | QR-3, VF-4 | The exit below is met and recorded |

What each waits for, and where it works. Every stage also brings its section of
`docs/pipelines.md`.

| ID | Waits for | Files | Shared files |
|---|---|---|---|
| P4-1 | nothing | `tests/corpus`, `tests/golden`, `tools/reference/golden.py`, the lists of cases in tests and `fuzz` | the index and the count of the corpus |
| P4a-1 | nothing | `lasrust-core/src/vector`, `lasrust-io/src/geojson` | the two `lib.rs`, `fuzz` |
| P4a-2 | nothing | `lasrust-algo/src/tops` | `lasrust-algo/src/lib.rs` |
| P4a-3 | nothing | `lasrust-algo/src/crowns` | `lib.rs` |
| P4a-4 | nothing | `lasrust-algo/src/delaunay/outline` | a line in the head of `delaunay` |
| P4a-5 | nothing | `lasrust-algo/src/shape` | `lib.rs` |
| P4b-1 | P3a-2 and P3b-4, merged | `lasrust-engine`: `pipeline/connect`, `plan/buffer`, `engine/contract`, a new `trees` | the readers of `connect` in every stage that takes a product |
| P4b-2 | P4a-1 | `lasrust-engine/src/vectors` | the names of outputs |
| P4c-1 | P4a-2, P4b-1, P4b-2; D345 (P3c-1b) | its stage | the list of stages |
| P4c-2 | P4a-3, P4b-1; to test it P4c-1 | its stage, the last step of the raster store | the list of stages, `raster/store` |
| P4c-3 | P4a-4, P4b-2, P3b-4 | its stage, a branch of `triangulate` | the list of stages |
| P4c-4 | P3a-1, P4a-5 | its stage | the list of stages |
| P4c-5 | P4c-1, P4c-4 for the choice of neighbours | its stage | the list of stages |
| P4-2 | all | | |

Six can start at once with nothing of phase 3 that is not merged: P4-1 and P4a-1
to P4a-5. P4b-2 follows P4a-1, and P4c-4 needs no part of P4b. P4b-1 is the
change that all trees wait for, and the longest way is P4b-1, P4c-1, P4c-2.

What P4b-1 changes. The contract has one product for each stage and one
connection to each, and products are rasters, triangulations or matrices:

- `ProductKind` gets `Trees`, with one type for all makers as a triangulation
  has one: the list of ST-30, a `Connectable` that counts what it holds.
- `Links::takes` becomes a list of keys, each with the kinds that it may name:
  `connect` for all stages that there are, `connect1` and `connect2` for
  `region_growing`. `Setup::connection`, `StageChunk::connected` and
  `connected_raster` take the key; `Pipeline::connections` gives all of a stage.
- `add_up` takes the largest of the needs of all sources of a stage, and not
  that of one.
- The numbers of a run: a table from the key of a tree to a provisional number,
  given under a lock at first sight by the stages that write numbers into cells;
  and from `join` of `local_maximum`, in the order of the chunks, the number of
  its first tree in each chunk. `finish` of `region_growing` has both, and
  translates the cells as they are written. A piece of features gets its numbers
  when its turn comes.
- A table of 24 bytes a tree is held for the run and counts in the reservations
  (EN-23), as it grows.
- A stage can make a product and have an output, as `rasterize` does already.

Corpus cases for P4-1, on one thread, `MixedConifer.las` at 1 m and `ws` 5 if
nothing else is said; vectors to `.geojson`:

- `tops_points`, `tops_megaplot`, `tops_raster` (V386), `tops_windows` (a
  table), `tops_attribute` (`Intensity`), `tops_record` (V385), `tops_store`,
  `tops_filter`, `tops_none` (`min_height` 1000), `tops_chunks` (V380 to V383),
  `tops_copies` (V384).
- `crowns_raster`, `crowns_points`, `crowns_megaplot`, `crowns_parameters`,
  `crowns_two_in_a_cell` (V389), `crowns_chunks` and `crowns_raster_chunks`
  (V381, V388), `crowns_files` (a file for each chunk), `crowns_label` (D387),
  `crowns_pit_fill` (`pit_fill` before).
- `hulls_files`, `hulls_topography`, `hulls_parts` (V392), `hulls_chunks`
  (V393), `mesh_topography`, `mesh_chunks`, `mesh_none` (V391, a crash).
- `svd_nearest`, `svd_sphere` (`r` 1, V305), `svd_letters`, `svd_few` (V445),
  `svd_both` (`k` and `r`), `svd_chunks` (V394), `neighborhood_nearest`,
  `neighborhood_sphere`, `neighborhood_none` (V395). lasR does not export the
  builder of the last three.

**Exit.** Each number is compared with lasR on one thread and in one chunk,
since it differs from itself on more: with 8 threads by up to 4 of the 3,743
tops of `Megaplot.las` with `ws` 3, and by up to 87 of 35,951 cells of crowns
with `ws` 5 (`docs/benchmarks.md`, P4-0).

- Tops, `min_height` 2. Each is one of lasR's, with its coordinates and height,
  and the missing ones all have an equal height in their window (V380). Points,
  `ws` 3 and 5: 294 of 297 and 175 of 177 on `MixedConifer.las`, 3,708 of 3,743
  and 1,002 of 1,007 on `Megaplot.las`. Raster of the highest Z at 1 m, `ws` 5:
  169 of 169, and 947 of 954, of which lasR writes 946 (V383).
- Crowns at 1 m, `ws` 5, seeds of the raster, trees matched by their places:
  equal in every cell on `MixedConifer.las`; on `Megaplot.las` all but 205 of
  35,886, which the 7 missing tops explain: from lasR's tops the kernel gives
  lasR's crowns.
- In chunks of 50 and 100 m, with any thread count, the same trees with the same
  number of features, and the same crowns by place, as in one chunk.
- `svd` with `k` 10 on `MixedConifer.las`: within 10⁻⁵ relative, directions up
  to their sign, but for points whose tenth and eleventh neighbour are equally
  far (16 of 37,657). Where a λ is 0 but for rounding, as for neighbours in a
  plane, it compares within 10⁻⁵ of λ1.
- Full pipeline from the remote benchmark (2.3) to tree tops, recorded with
  requests, bytes, memory and time: `triangulate` of the ground,
  `transform_with`, `rasterize` with `max` at 1 m, `local_maximum` with `ws` 5.
  Its needs add up to about 24.5 m, within the 30 m by which the recording can
  be grown. With `region_growing`, 20 m more, or `pit_fill`, 23 cells, it is
  not: those run from the network, or need a wider recording. Recorded on
  2026-12-25 on a busy machine: 1,602 requests, 390,949,569 bytes, a peak of
  2,111 MiB of a budget of 8 GiB, 217 s ([benchmarks.md](benchmarks.md)). The
  recording is of an EPT dataset. The tests are in
  `lasrust-cli/tests/tops_remote.rs`: a circle in a small COPC file in every
  round, and the recording by hand, with `--ignored`, and in no nightly job.
  From the recording it took 8.0 s on the 9950X3D; lasR was not run beside it.
- That pipeline and `local_maximum` alone take no more wall time than lasR on a
  benchmark tile, with 1 and 8 threads (QR-3, QR-6), on a quiet machine.

State on 2026-12-25: every line is met. The memory of the tops of points was above
lasR's, which no target names, and is 0.39 of it since 2026-12-26 (D473). The files
are those of the tests of `lasrust-engine`, unless another crate is named; the tests
whose names begin with `large_fixtures` run nightly.

| Line | State |
|---|---|
| Tops | Held by `large_fixtures_have_the_tops_of_lasr` in `tops.rs` of `lasrust-algo`: the counts, that each is one of lasR's, and that each missing one has an equal height in its window |
| Crowns | Held by `golden_files_of_lasr` in `crowns.rs` of `lasrust-algo`, from lasR's tops, and by `large_fixtures_crowns_of_found_tops_are_those_of_lasr` in `rasters/crowns.rs`, with the 205 cells |
| Chunks | On both clouds, in chunks of 50 and 100 m against one chunk. Tops, with their coordinates and recorded attributes: `large_fixtures_tops_of_chunks_are_those_of_one` in `engine/tops.rs`, of points with `ws` 3 and 5 and of the raster, with 1, 3 and 8 threads; and there `a_higher_tree_just_within_the_window_is_seen_across_the_line`, on a made raster, on each side of the lines between chunks. Tops and crowns both found in chunks, by place: `large_fixtures_trees_and_crowns_of_chunks_are_those_of_one` in `rasters/crowns.rs`, with 1, 2, 3 and 8 threads. Crowns from lasR's tops: `large_fixtures_crowns_of_chunks_are_those_of_one`, there too. On made woods: `engine/tops.rs`, also in chunks of 37 m, and `rasters/woods.rs` |
| `svd` | `large_fixtures_have_the_shapes_of_lasr` in `shape_golden.rs` of `lasrust-algo`, on a part of the points; `large_fixtures_the_shapes_are_those_of_lasr` in `points/shape.rs`, on the rectangles of the corpus. The 16 points of 37,657 are a count of P4-0, which no test repeats |
| From the remote benchmark to tree tops | Recorded in `docs/benchmarks.md`, one run on a busy machine, from the recording on the local test server: `replay_of_the_remote_benchmark_query_up_to_the_tops_of_trees` in `tops_remote.rs` of `lasrust-cli`, which is run by hand and in no nightly job. What always runs is `the_tops_of_a_circle_in_a_remote_file` there, on a small COPC file |
| Time | `docs/benchmarks.md`, "The long comparison on the 9950X3D": the pipeline 1.79 and 2.14 times as fast as lasR on 1 and 8 threads, `local_maximum` alone 5.70 and 4.93, and 6.37 and 6.24 since D473. For the pipeline the script says "not judged", since 6 of 11,970 tops are not lasR's; they were judged by hand |

## 10. Phase 5: cloud outputs

**Goal.** Write the cloud-optimised formats.

**First work package, P5-0.** Detail the phase. Answer OQ-4 (FlatGeobuf); OQ-10
(writing to S3) was answered by D417; OQ-3, the EPSG table, was answered by D19
and is built in P1-1. The list of structural assertions of IO-65 is in section
10a.

Part 5a needs only phase 2b and can run beside phases 3 and 4 when a second
stream of work and review is available: the COPC writer (IO-54, IO-63 to
IO-69) and `write_cog` (IO-60; P5a-2, built).

Part 5b needed the vector model of phase 4 for FlatGeobuf (P5b-1, built: IO-70),
and nothing for `write_lax` (P5b-2, built: ST-37). The EPT forms of OQ-14 wait
for a dataset that needs them (D416).

What D414, D415 and D417 ask for:

| ID | Work package | Requirements | Done when |
|---|---|---|---|
| P5c-0, before 0.1.0, built | The words that OQ-11 and OQ-31 lacked | IO-16, IO-20 | The refusal of a role, of single sign-on and of a web identity token names `aws configure export-credentials`; the refusal of a tunnel for an `http` URL names the port, the `https` URL and `NO_PROXY`. Each text has a test, and none shows a value of a variable or a file |
| P5c-1, after version 1 | Outputs on S3 (OQ-10), first those of one file for each chunk, then merged ones | EN-34 to EN-37, EN-39, IO-19 to IO-21 | A file is made in the directory for scratch files, uploaded and removed. The parts of all files of a chunk, or of the run, are there before the first upload is completed. Against the S3 server of the tests: every output is the same bytes as on the disk; a run that fails or is cancelled at any request leaves no upload open and no object that is not whole; a killed one leaves what the documents say. Begins after a read of S3 itself with real credentials (D189) |
| P5c-2, not started | `credential_process` (OQ-11 (b)), only after the owner's answer, since it changes D51 for a profile that also holds keys; web identity tokens (OQ-11 (c)), when a deployment asks | IO-19, IO-20 | Against a program and an STS server of the tests: keys are taken and renewed before they end; a program that fails, hangs or prints something else ends in a message without its output |

Left for later, when it is asked for:

| Work | Needs | Specification |
|---|---|---|
| `write_cog` of the crowns of `region_growing` (D435): the final numbers of the trees in the raster that it takes when the run ends, and overviews by `nearest` or `mode` alone | P4c-2, P5a-2 | IO-60, ST-32 |
| A `stop_if` that stops a query between two stages that write triangles, where another query reads points of it (D437): an owner of each point for each such stage | P4a-1 | ST-33, V472 |
| `pit_fill` in the cells far from any data: for each the search goes over up to 20 cells in four directions. With windows of 21 cells of 0.25 m, 1,000,000 points on a strip of 10 km by 1 m took 16 s, on a square 3 s. It grows with the cells, not faster | P3b-6 | ST-22 |
| Rasters by the points and not by the box around them: two spots of 500,000 points each, 7 km apart in x and in y, cost all 50,000,000 cells of 1 m of their box, and runs of the raster of a `triangulate`, of `spikefree` and of `classify_with_csf` (its cloth) were ended after some 230 s of processor time each | P3b-4, P3b-3b, P3c-3a | DM-30 |

The COPC writer is tested as the lasR experiments taught (IO-67): on the
benchmark tile, whose points are sorted from north to south, on a shuffled
copy and on a copy sorted by GPS time, each with a tight memory budget.
lasR's baselines for the target: 47.9 s and 595 MB for the 45-million-point
tile; about 250 s and 740 MB for the four tiles merged.

**Exit.** Written COPC files meet IO-65 and IO-67. Written COG files pass
GDAL's validation script.

State on 2026-12-25: all three lines are met. What the COPC writer gave on the
benchmark tile is in `docs/benchmarks.md`, "P5a-1: a COPC file of a whole tile,
checked". The series beside lasR (D370) ran that day, and its condition
holds: "The long comparison on the 9950X3D".

| Line | State |
|---|---|
| IO-65 | The assertions of 10a, by `crates/lasrust-io/tests/copc_check`, on files of its own (`copc/written.rs` of `lasrust-io`, where `copc-reader` reads them too) and of the stage (`engine/copc.rs` and `write_las/copc.rs` of `lasrust-engine`); PDAL reads those of `tests/golden/written`. The test on a whole tile, `large_fixtures_benchmark_a_copc_file_is_whole`, is not run by the nightly job, which has no tile; it passed by hand on 2026-12-25. `copcverify` (VF-5) finds no fault on that tile, by hand and not in a job (D445) |
| IO-67 | On small made clouds, where the bytes are the same: `one_file_for_the_same_points` in `octree/tests.rs` of `lasrust-algo`, shuffled and sorted, with little memory and with enough, on 1 and 3 threads; `the_order_of_the_points_does_not_count` in `engine/copc.rs` of `lasrust-engine`, 3,002 points as they are, by GPS time and shuffled, with the least memory and with enough. On the benchmark tile, by hand: `large_fixtures_benchmark_the_order_of_the_points_does_not_count` in `write_las/order.rs` of `lasrust-engine`, five runs with 300 MiB to 16 GiB, the same bytes and each peak in its budget |
| COG | GDAL's script has no message on any file of `tests/golden/cog/gdal.json`, and the tests hold what is written to the digests there. Files of the writer: `the_files_are_those_that_gdal_validated` and its large fixtures in `geotiff/cog.rs` of `lasrust-io`. Files of the stage `write_cog`, six runs over one chunk and several: `gdal_validated_the_cog_files_of_runs` in `rasters/cog.rs` of `lasrust-engine`. The nightly job writes both again and has the script look at them (`run.sh cog --check`) |

The time and the memory of a COPC file beside lasR are no line of the exit; one
run of each on a busy machine is in `docs/benchmarks.md`, P5a-1.

### 10a. The COPC writer (P5a-1)

Two halves are built at the same time against the types of
`lasrust-io`'s `copc::write` (`CopcPlan`, `NodeEncoder`, `EncodedNode`,
`CopcWriter`, `Octree`): P5a-1b writes the file of given nodes, P5a-1 makes the
nodes and the stage.

| Part | What | Tested by |
|---|---|---|
| Kernel (`lasrust-algo`, `octree`) | From point records in memory to nodes: the octree from the bounds and the number of the points (IO-68), the depth, the sampling of each octant above the deepest on its plane grid by the largest hash of the record (IO-67), small nodes into their parent and the order in a node (IO-69). The same nodes when an octant is sampled in one pass over points that come in batches, for more points than memory holds. No I/O (AR-2) | Every point once, in the octant that holds it; each rule against a slow and plain one; one pass and in memory give the same nodes; the nodes do not depend on the number of threads; IO-67 on tiles as they are, sorted by GPS time and shuffled |
| Spill (`lasrust-engine`) | The records that wait for the end of the input, in blocks: in memory up to a share of the budget, then in a scratch file beside the output whose blocks are used again (IO-66). A subtree that memory does not hold is cut into its octants three depths below, through the same file | The same bytes with room for all points and with the least; the most memory and disk held; a full disk; no file left after an error or a stop |
| File (P5a-1b, `lasrust-io`) | Header, records, info record, one chunk per node, chunk table, hierarchy pages, 32-bit limits (IO-65, IO-69) | The assertions below, on files of its own and of the stage; PDAL, `copc-reader` and our reader give back every point |
| Stage (`write_las` to `.copc.laz`) | The keys of IO-64 and their checks with the pipeline, names, one file for the run or one for each chunk, memory in the needs of the stage (EN-22), warnings, `lasrust plan`, the documents | Runs of pipelines: merged and per chunk, empty, changed points, `bbox`, a stop and an error at each step; the same bytes for 1 and more threads |

**P5a-1c, the input of the octree on more than one thread** (done 2026-12-24). One
thread took all points of a file through the first pass and into the scratch
file: with 8 threads 24 to 45 % of the wall time (`docs/benchmarks.md`, "P5a-1:
where the time of a COPC file goes"). Now:

- The jobs that encode the records of a chunk take them through the first pass,
  with a lock for each octant, held only while the points of one job meet those
  that the octant keeps. A point stays by its hash, so their order does not show
  (D370, D373). With `--keep-going` the points of a chunk wait apart, and go
  through the pass when the chunk has ended well (EN-44).
- A thread writes the scratch file beside. No thread of the pool waits for the
  disk (EN-18). An error comes out where the chunk hands over its next points, or
  where the block is read.
- The pass of a file of the run begins once 16 MiB of points wait, since only then
  do the threads share the work. Nodes are encoded in one stream, without a pause
  between groups of them.
- The plan no longer counts compressors for the time in which points come, nor
  room in the ordered output. With 16 threads and 600 MiB that had left nothing
  for the chunks, whose batches became so small that 16 threads were slower than
  8.

What it reached is in `docs/benchmarks.md`, "P5a-1c: the input of the octree".

The structural assertions of IO-65, which the checker of P5a-1b makes of any
file, from its bytes and not through our reader:

1. The file is LAS 1.4 with a header of 375 bytes, point format 6, 7 or 8 with
   the compression bit and legacy counts of 0. The global encoding has the bit of
   WKT and beside it at most those of the GPS time, which the checker reports, and
   of synthetic return numbers; there is no place of waveforms.
2. The first variable-length record begins at byte 375, is `copc` 1 and holds
   160 bytes, the last 88 of them 0; there is no second one, and one extended
   record `copc` 1000, the hierarchy, and no ordinary one. The reserved field of
   each is 0.
3. The LASzip record has the layered compressor, no options, chunks of variable
   size, no special records, and the items of the point format with its extra
   bytes and nothing after them.
4. The cube has a finite centre and a finite half side above 0, and holds the
   bounds of the header; the spacing is finite and above 0.
5. The root page, as every page that a pointer names, lies in the hierarchy
   record and is a whole number of entries, 1 to 4,096.
6. A key is valid for its depth and has one entry that is no pointer; every node
   but the root has the entry of its parent, in its own page or in one above it.
7. A pointer leads to a page of the record that holds the entry of its own key
   and nothing outside its subtree; pages do not overlap, and with the record
   header they fill the record.
8. An entry with points names one chunk of the chunk table, by place, size and
   number of points, and each chunk is named once; an entry without points has
   place and size 0. The chunk table has the version 0. Only a chunk that its
   entry and the table give alike is decoded.
9. The variable-length records end where the point data begins; the chunks
   follow one another from there to the chunk table, which ends where the
   extended records begin, and these end with the file.
10. The points of the entries add up to the count of the header, and so do its
    counts by return.
11. Each chunk decodes to its number of points; each point lies in the cube of
    its node, sides included, but for the rounding of `f64`.
12. The bounds of the header are those of the points, to the bit, and the
    smallest and largest GPS time of the info record those of all points, a time
    of 0 too (D392), or 0 when there is no point.
13. The points of a node are in increasing order of GPS time, channel and return
    number (IO-69).
14. The entries of a page are in increasing order of depth, X, Y and Z.
15. The side of the cube is 64, 128, 256 or 512 times the spacing (IO-64).

The last three are of our files; COPC does not ask for them. The checker is
`crates/lasrust-io/tests/copc_check`, which tests of other crates take in with
`#[path]`. It is held itself against files of others: those of PDAL in formats 7
and 8 and with extra bytes meet every assertion but 15, its largest all but 13
to 15, one that it wrote in another scale breaks 11, 12, 14 and 15, that of lasR
breaks 3 (V424) and 14, and each of the damaged files of `tests/golden/copc`
breaks what was damaged. Of a file of our own every byte outside the points is
changed, and the file is cut at every length: each is a fault but where nothing
in the file says otherwise, and none ends the checker.

The nodes have the density of those of lasR's writer when it has memory for all
points; IO-63 says what differs. The time and the memory of the whole tile
against lasR's baselines are left to the comparison with lasR.

## 11. Phase 6: ready for bindings

**Goal.** Make it cheap to put R and Python front ends on the engine. No front
end is written, and nothing is published or proposed to lasR (OQ-409).

**Start.** P6a-3 and P6c-1 need only the program and can start at once. The
others work on what `lasrust run` does around the engine, and start when no other
package changes `lasrust-cli/src/run.rs`. The questions are answered (D395 to
D402), and OQ-401, on the C interface, by the owner (D453); P6c-2 waits for
P6b-1. What a stop leaves behind on Windows (OQ-121) stays as D177 has it, so
that P6a-4 is a page. Phase 6 may go into `main` as phases 1 to 5 did (User,
2026-12-25): after an independent review, a full check, and continuous
integration on the three systems.

| ID | Work | Covers | Done when |
|---|---|---|---|
| P6-0 | This section, section 13 of the specification, a first trial | BN-1 to BN-9 | lasR's own tests were run through lasR and through `lasrust run`, and each that fails is explained (`docs/benchmarks.md`, P6-0) |
| P6a-1 | The library interface: `lasrust_engine::api` | BN-1, BN-3, BN-4 | `lasrust-cli` names nothing of `lasrust-engine` but this module and `process` (D406), which a test of the workspace checks, and all of its tests pass unchanged. A pipeline comes from text too. What a run needs and what a stage makes can be asked without a run. A list of the public items is in the repository, and a test fails when it changes. *Built*, with the trees and outlines of phase 4: a stage that makes something else gets a line in `Makes` (`api/pipeline.rs`), where a new `Product` does not compile without one, in `api.txt` and in the schema of the pipeline |
| P6a-2 | A run inside another program | BN-4, BN-5 | In one process: two runs at once, with other numbers of threads and other budgets, give the results of each alone; runs at once with the default budget have 60 % of what the others were not given, and what one had is free when it ends (D432); ten one after the other leave no thread, no open file and no scratch file; the same after a stop, but on Windows while a server hangs (P6a-4); a run is stopped while a server does not answer the first request of the catalog, and at every later moment that the tests of EN-45 know; a run works after one was dropped, after a panic in a stage, and in a process made by `fork` after a run; the limit of open files, the handlers of signals and the hook of panics of the program are what they were, a write that fails ends no process, whatever it does with `SIGPIPE` and `SIGXFSZ` (D441); and nothing is printed. *Built*: all of it but for `fork`, which a test in Rust cannot call without `unsafe`: tried by hand, 50 times, and a test of P6b-1. [c-interface.md](c-interface.md) has the C interface on paper, with its tests |
| P6a-3 | The JSON as an interface | BN-8, BN-9 | `docs/results.md` and four schemas: result, report, the options as JSON (BN-1) and the events (BN-4), of which P6a-1 and P6b-1 take the last two. Every `result.json` of the golden files that lasrust gives, and a report of each way that a run can end, are valid; a key that is taken away, renamed or of another type fails a test. The report has `format` |
| P6a-4 | A stop on Windows while a server hangs (D177, OQ-121) | BN-5, EN-43 | `docs/results.md` says what stays behind, and for how long. *Done*: option (a) of OQ-121 stands, and nothing is built |
| P6b-1 | The C interface: `lasrust-capi` | BN-7, QR-15 | A program in C, built by the compiler of each platform, runs a pipeline, shows its events, which are valid by their schema, stops one, and gets every kind of outcome. Null, text that is not UTF-8, calls in the wrong order and a panic give errors. Its tests run under Miri where no file is read, and under the address sanitizer of the C compiler. The header is checked against the functions. The rules and the tests are in [c-interface.md](c-interface.md). A run itself is not for Miri, since it masks signals and starts threads that read files: that it is started, stopped and freed without a fault of memory is seen under the sanitizer. *Done*: `crates/lasrust-capi`, with the program in C on Linux, macOS and Windows |
| P6c-1 | lasR's own tests, for good | VF-2, VF-5 | A script runs them in a second image, with `testthat`, `terra` and `sf`, through lasR and through `lasrust run`. A list in the repository names each test that fails and why: a stage that is not there, a deviation by its number, another text. The nightly run fails when a test does not give what the list says; one that passes now is named and is no failure. Built: `tools/bindings`, `docs/benchmarks.md`, P6c-1 |
| P6c-2 | The same through the C interface | BN-4, BN-7 | The shims call `lasrust-capi`, from Python by `ctypes` and from R by a small file in C, and the list is that of P6c-1. An interrupt in R and in Python stops a run, and progress shows in both. *Done*: `shim.c`, `shim.R`, `shim.py` and `stop.py` in `tools/bindings`; `run.sh check` takes the shared library in place of the program |
| P6-1 | Exit: documentation, traceability | | The exit below is met and recorded |

What each waits for, and where it works:

| ID | Waits for | Files | Shared files |
|---|---|---|---|
| P6a-1 | The stages of phase 4, whose results the interface names | `lasrust-engine/src/api`, `lasrust-cli/src` | `lib.rs`, the words of `pub` in `lasrust-engine` |
| P6a-2 | P6a-1 | `api`, `runner/pool`, a new test program | `runner/error`, `prepare` |
| P6a-3 | Nothing | `docs/results.md`, `docs/schemas`, tests | `report.rs`, a line |
| P6a-4 | Nothing | `docs/results.md` | |
| P6b-1 | P6a-2 | `crates/lasrust-capi` | the workspace, `workspace_rules.rs`, continuous integration |
| P6c-1 | Nothing | `tools/bindings` | the nightly workflow |
| P6c-2 | P6b-1, P6c-1 | `tools/bindings` | |
| P6-1 | all | | |

The longest way is P6a-1, P6a-2, P6b-1, P6c-2. A stage that comes later
adds its kind of result to `StageResult`, to the schema (P6a-3) and to the list
of P6c-1.

What P6a-1 finds in place, and what is missing:

- `Prepared`, `Planned`, `Engine`, `Settings` and `Ended` are the parts, and
  `lasrust-cli/src/run.rs` puts them together in ten steps: signals, limits,
  checks, pool, probes, run, and the files of result and report. A second caller
  would write the same 150 lines.
- `Prepared::read` takes the path of a file alone.
- While a run is planned, `lasrust` answers a signal by ending the process. A
  library has to cancel the sources instead (`ByteSources::cancel`), and to come
  back.
- `tell` is called from the threads of the chunks, one at a time.
- The hook of panics is set by the engine and calls the one before it; nothing
  takes it away again.

**Exit.** The nightly run of lasR's tests through the C interface passes with
its list, and the list holds nothing but stages that are not supported,
deviations of section 12 of the specification, other texts of errors, and gaps
of the front end itself: what lasR's R code makes of a result, which the shim
does not, such as the bin 0 of a histogram without points.

## 11a. Phase 7: the features of the fork

**Goal.** What the fork `devakellc/lasR` can do beyond lasR, lasrust can do with
the same JSON (D475; User, 2026-12-27). The reference is commit `8c038488`. It
builds as a Python module, and what a package gives is compared with it on the
sample files of lasR.

| ID | Work | Covers | Done when |
|---|---|---|---|
| P7-1 | `keep_latest`, `random_walker`, `multichm` | FX-36 to FX-38, ST-38 to ST-40 | Points, crowns and trees are those of the fork on three clouds, but for V480 and V483 to V485. The kernels are those of plain models, on any number of threads. *Built* |
| P7-2 | `reader_polygons` | ST-41 | Points and buffers are those of the fork, for polygons with holes and of several parts; of COPC and EPT only the nodes that a polygon touches are fetched. *Built* |
| P7-3 | Several EPT datasets in one run, and EPT with files | IO-37, IO-43 | A run over two datasets that share a border has each point once, and is that over the same points in files. *Built* |
| P7-4 | Runs that go on after a stop | EN-51 | A run that is killed at any moment and started again gives the files of one that was not, and reads no chunk again that had ended. *Built* |
| P7-5 | `transform_crs`, in Rust alone (D5) | FX-39, ST-42 | Places are those of PROJ within 1 mm for the projections that are supported, and any other is refused by name. Files, rasters and triangulations are those of the fork on its sample files, but for V491 to V494. *Built* |
| P7-6 | `write_vpc` | ST-43 | Answers OQ-12. GDAL opens the file, and the fork counts the points of the files in it. Boxes and places are those of the fork on its sample files, but for V491 and V495 to V497. *Built*; QGIS was not tried |
| P7-7 | The smaller changes of the fork, one by one | DM-37 | Each is here, or has a reason not to be. New is a `wkt` of codes, such as `EPSG:26917+5703`. Runs of 2026-12-27 showed that the others were here before: a triangulation used after its points changed (#270), queries beside the data, metrics of no points and metrics named twice, extra bytes with an undeclared scale, missing attributes of `edit_attribute` (#243), ground points on a line or at one place (#267), a fractional `buffer` without `build_catalog`, names that `independent_files` would write twice. What concerns R, Python and `read_cloud` has no place in lasrust. *Built* |

**Exit.** Every package is built, the nightly run passes, and version 0.2.0 has
them.

Met on 2026-12-28, when the owner published version 0.2.0 from the tag `v0.2.0`. The
nightly run passed on commit `1956f9ea`, whose files are those of the tag.

## 11b. Phase 8: the Python package

**Goal.** `pip install lasrust` gives Python the engine, with the names of pylasr
(D485; User, 2026-12-29).

| ID | Work | Covers | Done when |
|---|---|---|---|
| P8-1 | The package, with `run`, `plan` and `info` | BN-10 | A wheel is built and installed on Linux, macOS and Windows in continuous integration, on the oldest and the newest Python, and its tests pass: results, errors, events, a real Ctrl-C. That for Linux needs glibc 2.28 at most. *Built* |
| P8-2 | `Pipeline` and a function for each stage, with types | BN-10 | The JSON that a function writes is that of pylasr of the reference commit, where that has it, with its defaults; every stage and key of the reference in `docs/pipelines.md` can be given. *Built*: `python/tests/cases.py` has the calls, and `tools/bindings/pylasr.sh` asks pylasr |
| P8-3 | lasR's own Python tests | VF-2, BN-10 | The nightly run puts them through this package, with no pylasr, and a list names each that differs and why, as that of P6c-1. *Built*: `tools/bindings/package.py`, with 17 of 103 tests in its list |
| P8-4 | A guide, the wheels of a release, PyPI | BN-10 | The workflow of the releases makes and tries the wheels of the four platforms, and sends them to PyPI when the owner publishes a release. *Built*: `tools/release/wheel.sh`, `release.yml` and `publish.yml` |

**Exit.** Every package is built, the nightly run passes, and version 0.3.0 is on PyPI.

Met on 2026-12-29, when the owner published version 0.3.0 from the tag `v0.3.0`. The
wheels on PyPI are those of the release, and pass their tests from there on Linux x86-64
with Python 3.10, 3.13 and 3.14. The nightly run passed on commit `b13fc03c`, whose files
are those of the tag.

## 11c. Phase 9: what scripts of pylasr still lack

**Goal.** Scripts that look at the points in Python, and those that read GeoPackage
files, run with lasrust (User, 2026-12-29).

| ID | Work | Covers | Done when |
|---|---|---|---|
| P9-1 | `callback`: the points of each chunk for the caller, in the library, the C interface and Python | ST-44, BN-6, BN-7, BN-10 | The values are those of the file, for every attribute, chunk and number of threads; a run is stopped, waited for and freed while the caller has points; the function of a script that asks for the GPS time works as it stands. *Built* |
| P9-2 | Vector files as GeoPackage | IO-61, IO-72 | The numbers of the trees are the identifiers of the features; GDAL and SQLite read the files, and find no fault. *Built* |

**Exit.** Both are built, the nightly run passes, and version 0.4.0 is published.

Met on 2026-12-30, when the owner published version 0.4.0 from the tag `v0.4.0`. The
wheels on PyPI are those of the release, and pass their tests from there on Linux x86-64
with Python 3.11 and 3.13. The nightly run passed on commit `7f38a4e6`, whose files are
those of the tag.

## 12. Traceability

Each requirement of the specification is delivered by one work package or
phase. Fuzz targets (QR-8) and the invariants (VF-4) are spread over the work
packages that own each parser and each mode; they are checked at the phase
exits.

| Requirements | Delivered by |
|---|---|
| AR-1 to AR-4 | P0-1 |
| AR-5 | P2a-4 |
| DM-1, DM-2, DM-7, DM-8, DM-11, DM-13, DM-16 | P1-1 |
| DM-3, DM-4 | P1-2 |
| DM-5, DM-6 | P2a-2 |
| DM-9 | P2a-3, P2a-4 |
| DM-12 | P2a-3 |
| DM-10 | P2a-4 |
| DM-14 | P1-3 |
| DM-15 | P1-4 |
| DM-17 to DM-25 | P2a-3 |
| DM-26, DM-28, DM-29 | P1-1 |
| DM-27, DM-30 to DM-33 | P2b-1a |
| DM-34 | P4a-1 |
| DM-35, DM-36, DM-40 | P1-1 |
| DM-37 | P2a-6 |
| DM-38 | P2a-7 |
| DM-39 | P1-9 |
| IO-1 to IO-11, IO-13, IO-15 to IO-17 | P1-5; the bound of the open files of IO-5: P2a-4g; the maximum of IO-15: P1-5e; the bound of what IO-11 keeps (D135): P2a-4 |
| IO-12, IO-14 | P2a-4 |
| QR-4 | P2a-4 |
| IO-18 to IO-21 | P1-6 |
| IO-22 to IO-24 | P1-2; the files cut short of IO-24: P1-9e |
| IO-25 to IO-27, IO-31 | P1-4 |
| IO-28 to IO-30 | P1-3 |
| IO-32 to IO-36 | P1-7; the end of the run in IO-34: P1-7d |
| IO-37 to IO-42 | P1-8 |
| IO-43 to IO-47 | P1-9 |
| IO-48 | P1-10 |
| IO-49 to IO-51 | P2a-3 |
| IO-52, IO-53 | P2a-7 |
| IO-54, IO-63, IO-64, IO-66 to IO-68 | P5a-1 |
| IO-60 | P5a-2 |
| IO-65, IO-69 | P5a-1b; in the stage P5a-1 |
| IO-55, IO-56, IO-58 | P2b-2 |
| IO-57 | P2b-1a, P2b-1b |
| IO-59 | P3a-3 |
| IO-61, IO-62 | P4a-1; in the engine P4b-2; `.fgb`: P5b-1; `.gpkg`: P9-2 |
| IO-70 | P5b-1 |
| IO-72 | P9-2 |
| IO-71 | P5b-2: `an_index_is_that_of_lasr` and the others of `lax/writer.rs` in `lasrust-io`. Against lasR's index it compares one small file, and two benchmark tiles in a release build where they are, so not in the nightly job |
| EN-1 to EN-9, EN-50 | P2a-1; the connections of EN-1 with the first stage that has one, P3a-2 |
| EN-10 to EN-16 | P2a-3 |
| EN-17 | P2a-8 |
| EN-18 to EN-28 | P2a-4 |
| EN-29 to EN-31, EN-34 to EN-49 | P2a-5; what EN-44 says of a misplaced COPC node: P1-7d |
| EN-32 | P3a-2 |
| EN-51 | P7-4 |
| EN-33 | P3a-4 |
| FX-1 to FX-12, FX-16 | P2a-2 |
| FX-13 to FX-15 | P2b-3 |
| FX-17 | P3c-1a: `one_point_of_each_voxel_and_cell` and `sizes_that_are_none_are_errors` in `voxels.rs` of `lasrust-algo`; in chunks P3c-1b: `a_chunk_has_the_whole_cells_of_its_points` in `points/cells.rs` of `lasrust-engine` |
| FX-18 | P3c-1a: `one_point_of_each_voxel_and_cell`, `the_random_order_is_one_order` and `what_lasr_keeps` in `voxels.rs` |
| FX-19 | P3c-1a: `one_point_of_each_voxel_and_cell` in `voxels.rs`; P3c-1b: `of_points_with_one_value_the_first_in_the_catalog_stays_in_chunks_by_file` and `a_filter_that_no_point_matches` in `points/cells.rs` |
| FX-20 | P3c-1a: `points_that_keep_a_distance`, `threads_that_race_keep_the_same_points` and `what_lasr_keeps` in `voxels.rs` |
| FX-21 | P3c-1a: `the_points_with_few_others_around` and `what_lasr_keeps` in `voxels.rs` |
| FX-22 | P3c-1a: `the_order_by_cells` in `voxels.rs`; P3c-1b: `a_sort_has_cells_in_the_unit_of_the_crs` in `points/cells.rs` |
| FX-18 to FX-22, against the files of lasR's stages | P3c-1b: `large_fixtures_the_points_are_those_of_lasr` in `points/cells.rs` |
| FX-23, FX-24 | P3c-2 |
| SX-1 to SX-6 | P3a-1 |
| ST-1 to ST-7 | P2a-6 |
| ST-8 | P2b-3 |
| ST-9 | P2a-7 |
| FX-30 to FX-32 | P4a-2 |
| FX-33 | P4a-3 |
| FX-34 | P4a-4 |
| FX-35 | P4a-5 |
| ST-30 | P4b-1 |
| ST-31 | P4c-1 |
| ST-32 | P4c-2 |
| ST-33, ST-34 | P4c-3 |
| ST-35 | P4c-4 |
| ST-36 | P4c-5 |
| ST-37 | P5b-2: `every_file_gets_an_index`, `an_index_goes_into_a_laz_file`, `what_is_refused` and the others of `engine/indexes.rs` in `lasrust-engine` |
| FX-36 to FX-38, ST-38 to ST-40 | P7-1: `voxels.rs`, `walker.rs` and `layers.rs` of `lasrust-algo`; `points/cells.rs`, `rasters/crowns.rs` and `engine/tops.rs` of `lasrust-engine` |
| AL-1 to AL-5 | P3b-1 |
| ST-10, ST-14 | P3a-2 |
| ST-11, ST-12 | P3b-4 |
| ST-13 | P3b-5 |
| ST-15 | P3a-4 |
| ST-16 | P3b-3b, P3b-6 |
| ST-17 | P3c-1b, P3c-2 |
| ST-18, ST-19 | P3c-3a to P3c-3c |
| ST-20 | P3c-1b |
| ST-21, ST-22 | P3b-3a: `focal_is_the_plain_one`, `pit_fill_is_the_plain_one` and `golden_files_of_lasr` in `raster_filters.rs` of `lasrust-algo`; the stages P3b-6: `chunks_give_what_the_kernel_makes_of_the_whole` in `rasters/filtered.rs` of `lasrust-engine` |
| ST-23 | P3c-1b: `the_random_order_is_that_of_the_run_and_the_stage`, `a_choice_that_depends_on_the_chunks_is_a_warning` and, for an attribute that is not there, `what_a_stage_on_cells_cannot_do_is_told` in `points/cells.rs` |
| FX-39, ST-42 | P7-5: `transform.rs` of `lasrust-core`, against tables made by PROJ 9.4.0; `motion.rs` of `lasrust-algo`; `transform_crs.rs` of `lasrust-cli` |
| ST-43 | P7-6: `write_vpc.rs` of `lasrust-cli` and of the stage |
| ST-41 | P7-2: `pipeline/area.rs` and `random_areas_follow_the_rules_written_out` of `lasrust-engine`, and its `engine/area.rs` |
| AL-6 to AL-8 | P3b-2 |
| AL-9 | P3b-3b |
| AL-10 | P3c-3b |
| CL-1, CL-2 | P2a-8 |
| CL-3, CL-4 | P1-11 |
| QR-1, QR-2 | P1-11; through the engine P2a-4h |
| QR-3, QR-5 to QR-7 | P2b-4b |
| QR-8 | Each parser's work package |
| QR-9 to QR-12, QR-14, QR-15 | P0-1 |
| QR-13 | P3b-1, P3b-2 |
| VF-1, VF-2 | P0-2 |
| VF-3 | P2a-6 |
| VF-4 | Exits of phases 1 to 4 |
| VF-5 | P2b-4b |
| VF-6 | P1-5; the replay of recorded traffic: P2a-4 |
| VF-7 | P0-3 |
| BN-1, BN-3 | P6a-1 |
| BN-2 | P1-1 |
| BN-4, BN-5 | P6a-2; a stop on Windows: P6a-4 |
| BN-6 | P9-1; the rest is not planned (D398) |
| BN-7 | P6b-1 |
| BN-8, BN-9 | P6a-3 |
| BN-10 | P8-1 to P8-4, P9-1: `python/tests` |

## 13. Risks

| Risk | Sign that it is happening | Response |
|---|---|---|
| `laz` decodes slower than LASzip | P0-4 below 80 % single-thread | Profile; improve upstream; rely on parallel and selective decoding; revise QR-1 in writing |
| lasR behaviour is ambiguous or looks wrong | A conformance test fails and lasR's result is questionable | Reproduce by default; list the case as a deviation or an open question; never change silently |
| Scope grows towards every lasR feature | Work starts on a stage outside the current phase | The catalogue of the specification is the gate; changes go through it |
| The reference moves | A pinned lasR branch gets new commits, or is deleted (`copc-stack`, 2026-12-11) | Pins are checked at each phase start (2.2); moving one is a decision, followed by a regeneration of the golden files in which every change is explained (P1-0) |
| Remote tests are flaky | Optional job fails without a code change | Assert on requests and bytes; replay recorded traffic on the local server; keep live tests optional |
| Young dependencies change or stall | A needed fix is not released; `laz` 0.14, the minimum, dates from November 2026 | Few dependencies; pinned versions; format code is our own, so only `laz` is critical |
| Platform differences | A test passes on Linux only; rasters of `sd`, `skew`, `kurt` differ in their last bits between systems | Three platforms in continuous integration from P0-1; EN-40 limits byte equality to one platform |
| A chunk does not fit in memory | QR-7 fails; out-of-memory on large tiles | Admission control; the automatic split; the `chunk` option; a clear warning |
| A pool thread blocks | A run hangs with few threads | EN-19; the one-thread test of P2a-4 |
| macOS loses the end of a named pipe | A reader of the progress, the log or the timings through a named pipe stands still on macOS though the run has closed it; `one_pipe_read_after_the_other` in `crates/lasrust-cli/tests/run.rs` prints that the reader still waits | Not a fault of lasrust: a shell that writes and closes the pipe has it too (2026-12-25; stacks and open files of 14 cases). The reader had all bytes and waited in `read`; the writer had closed the pipe. It came with and without `F_SETNOSIGPIPE`, and with the pipe opened once and twice. Opening it to write and closing it once more woke the reader in 6 of 6 cases, which the test does on macOS; any other stop fails it. Said to users in `docs/pipelines.md` |
| Benchmarks are not comparable | Numbers move between runs | The machine has performance and efficiency cores: fix the thread set (QR-6); keep the data on an internal disk |
| Private buckets cannot be tested | The only credentials at hand use single sign-on | Static keys or a fork of MinIO (D97) for tests; keys that the AWS command line gives (D415) for the rest |
| The triangulation is hard to get right | The triangles of P3b-1 depend on the order of the points, or those of P3b-2 differ from them | P3-0 chose the port after comparing it with `spade` on whole sets (OQ-8). It made no prototype of PTD, and the loop of QR-13 was not found again (V303): P3b-1 shows that the triangulation ends, and P3b-2 is tested against P3b-1 |
| Little review capacity | Pull requests wait | Small work packages with tests as the acceptance; part 5a beside phase 3 only when a second reviewer exists |

## 14. Tracking

The status of each work package is kept in this file. When a work package is
finished, the pull request that finishes it adds the date and the pull request
number after its "Done when" text. Changes to the plan itself are made by
editing this file, with the reason in the commit message.
