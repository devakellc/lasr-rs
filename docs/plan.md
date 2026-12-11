# lasr-rs implementation plan

| | |
|---|---|
| Status | Draft 1 |
| Date | 2026-12-11 |
| Companion document | [spec.md](spec.md) |

This plan says in which order the specification is built and how each step is
checked. Identifiers such as IO-4 or QR-3 point to requirements of the
specification.

## 1. How the plan is organised

The work is cut into seven phases, 0 to 6. A phase has a goal, an entry
condition, work packages and exit criteria. A work package is sized for one
pull request or a few. It names the requirements it covers and states when it
is done, as tests that can be run.

Phases 0 to 2 are planned in detail, because they lead to the first usable
release. Phases 3 to 6 are outlined. Each of them starts with a work package
that turns its outline into detailed work packages, using what the earlier
phases taught.

There are no calendar dates. Phase 0 measures how fast the work goes; dates
can be added after it. The size column of the overview is a rough count of
Rust lines, without tests. These counts are estimates made from the size of
the matching lasR code. They serve to compare phases, not to schedule them.

## 2. Ground rules

### 2.1 Definition of done

A work package is done when all of this holds:

- its acceptance tests exist and pass in continuous integration on Linux,
  macOS and Windows;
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

Known licenses of the origins: lasR itself and `chm_prep` are GPL-3; CSF is
Apache; the incremental Delaunay code (`hporro`) and `delaunator` are MIT;
LASlib is LGPL. The licenses of the vendored `ptd` and `spikefree` folders
must be checked before those two are ported.

### 2.3 Test data

- Small fixtures are copied from lasR's `inst/extdata` (`Example.las`,
  `Example.laz`, `example.copc.laz`, `las14_pdrf6.laz`, `extra_byte.las`,
  `malformed_extrabytes.las`, `nocrs.las`, `Megaplot.las`, `MixedConifer.las`,
  `Topography.las`, the four `bcts` tiles with their `.lax` and `.vpc`, and
  `ept-test-multi`). Their origin is listed in `tests/data/README.md`.
- Large files are fetched by a script into a directory that git ignores.
- Tests that need the network are in a separate, optional job. They report
  requests and bytes, not wall time. The public dataset is the one lasR's own
  benchmarks use: the USGS 3DEP EPT `CA_NorthCoastRanges_1_B23`.

### 2.4 Reference outputs

Reference outputs come from lasR at the reference commit of the specification,
installed into a private R library with `R CMD INSTALL -l <dir>`, never into
the user library. A script under `tools/reference/` builds each pipeline with
lasR's R functions, saves the JSON lasR generates, runs it, and stores the
outputs with a manifest. Small outputs are committed as golden files. The
default test suite reads golden files and does not need R (VF-2).

## 3. Overview

| Phase | Delivers | Size | Needs |
|---|---|---|---|
| 0 | Workspace, continuous integration, reference harness, measurements that confirm the proposed decisions | 1,500, mostly throwaway | Nothing |
| 1 | I/O core: LAS, LAZ, COPC, EPT, local and remote, catalog, `lasr info` | 9,000 | Phase 0 |
| 2 | Engine and rasters: JSON pipelines, planner, scheduler, point stages, `rasterize`, GeoTIFF, `write_las`. First release | 7,000 | Phase 1 |
| 3 | Terrain: triangulation, DTM, normalisation, pit filling, ground and noise classification | 8,000 | Phase 2 |
| 4 | Trees and vectors: local maxima, region growing, hulls, GeoJSON | 3,500 | Phase 3 |
| 5 | Cloud outputs: COPC writer, COG, FlatGeobuf | 5,000 | Phase 2; in parallel with 3 and 4 if there is capacity |
| 6 | Ready for bindings: stable API, C entry point, packaged binaries | 1,000 | Phase 4 |

Total: about 35,000 lines, against about 24,000 lines of C++ in lasR plus the
parts of LASlib and GDAL that are replaced.

## 4. Phase 0: foundations and measurements

**Goal.** A workspace that builds and tests on three platforms, a way to
produce reference outputs, and numbers that confirm or replace the proposed
decisions D8 to D11 and the performance targets.

**Entry.** None. Rust is not installed on the development machine yet;
installing it with `rustup` is the first step.

| ID | Work | Done when |
|---|---|---|
| P0-1 | Workspace: `rust-toolchain.toml`, the five crates, lint settings, `unsafe` forbidden outside one module (QR-15), continuous integration on Linux, macOS, Windows, `cargo deny` with the license allow-list (QR-14) | Continuous integration is green with one trivial test per crate; `cargo deny check` passes |
| P0-2 | Reference harness (2.4) and fixtures (2.3) | Reference outputs and manifests exist for five pipelines: `summarise` on `Example.las`; `summarise` on the `bcts` tiles; `rasterize` max at 1 m on `bcts`, merged; a circle query with `write_las` on `Megaplot.las`; `summarise` on `example.copc.laz` and on `ept-test-multi` |
| P0-3 | Measure LAZ decoding: a throwaway program decodes a 45-million-point tile with `laz`, sequentially, in parallel, and with attribute selection; lasR runs `summarise` on the same file with 1, 4 and 16 threads | Points per second recorded for both. Rule: at 80 % of LASzip's single-thread speed or more, go on. Below, profile first and decide whether to improve `laz` upstream or to revise QR-1 |
| P0-4 | Measure the column layout: unpacking LAS records into columns for point formats 6 and 7; a max-per-cell kernel on scaled `i32` and on `f64` coordinates; a condition on a `u8` column; bytes per point | Numbers recorded. Rule for D9: keep `i32` when its kernel is within 10 % of the `f64` one |
| P0-5 | Measure the remote stack: fetch `ept.json`, one hierarchy file and 20 tiles of the public dataset with `ureq` and `rustls` at 1, 4, 8, 16 and 32 connections; fetch a COPC header and one node by range; sign a request for a private bucket or a local MinIO | Requests, bytes and time recorded per concurrency. Crate count, clean build time and binary size recorded with the `remote` feature on and off. The TLS crypto provider is chosen: the one that builds on the three platforms with no tool beyond a C compiler |
| P0-6 | Close the phase | Specification Draft 2: section 1.3 has no "Proposed" left; section 10.1 holds measured baselines beside each target; OQ-2 and OQ-5 are answered |

**Exit.** Draft 2 of the specification is committed. If P0-3 or P0-5 fails its
rule, the phase ends with a written decision, not with a silent change of
course.

## 5. Phase 1: I/O core

**Goal.** Read every supported format, local or remote, in parallel, with
counts that match lasR and PDAL. `lasr info` works.

**Entry.** Phase 0 exit.

| ID | Work | Covers | Done when |
|---|---|---|---|
| P1-1 | Core types: schema, attributes and aliases, columns, point cloud, bounds, grid alignment, CRS metadata, errors | DM-1 to DM-12, DM-17, DM-18, DM-22, DM-23 | Unit tests pass, including: every alias of appendix A; grid alignment on hand-computed cases with halves and negative coordinates; EPSG codes and unit extracted from the CRS of every fixture and from 20 real WKT strings, WKT 1 and WKT 2, simple and compound |
| P1-2 | LAS reader: headers 1.0 to 1.4, records, extra bytes, point formats 0 to 10 into columns, tolerance cases | IO-14, IO-16, IO-18 | Each `.las` fixture gives the counts, bounds and per-attribute sums of the reference and of PDAL. `malformed_extrabytes.las` reads with a warning. A fuzz target for headers and records ran one hour with no finding |
| P1-3 | LAZ reader: chunk table, parallel decoding, attribute selection, scale and offset conversion | IO-19 to IO-21, DM-11 | `Example.laz` equals `Example.las` point for point. The `bcts` tiles match the reference. Selected decoding equals full decoding on the selected attributes. QR-1 and QR-2 are measured |
| P1-4 | LAS and LAZ writer | IO-15, IO-17, IO-22, DM-12 | Read, write, read gives the same points and records for every fixture. lasR and PDAL read the written files with the same counts. Output bytes are the same with 1 and 8 threads |
| P1-5 | Byte sources and I/O scheduler: local, HTTP, limits, retries, timeouts, merging, caches, counters, back-pressure | IO-1 to IO-11 | Against the fault-injecting local server (VF-5): throttling lowers the limit and the read completes; a stalled connection times out; ranges merge as specified; counters are exact |
| P1-6 | S3: request signing and credential chain | IO-12, IO-13 | The signature examples of the AWS documentation pass. The chain is tested with a fake metadata server. One manual read of a private bucket is recorded |
| P1-7 | COPC reader | IO-23 to IO-27 | `example.copc.laz` and a COPC made by PDAL from the `bcts` tiles equal their LAZ twins as multisets. A bounded query fetches only intersecting nodes, checked with the counters. The depth limit works |
| P1-8 | EPT reader | IO-28 to IO-32 | `ept-test-multi` matches the reference. A bounded query replayed on the local server meets QR-4. The optional remote job records requests and bytes on the public dataset |
| P1-9 | Catalog: files, directories, EPT, VPC reading, parallel headers, checks | IO-33 to IO-36 | The `bcts` folder and `bcts.vpc` give the same catalog. A thousand simulated remote files are catalogued within the concurrency limit, in about one request each |
| P1-10 | `lasr info` | Section 9 | `lasr info --json` equals the golden file of each fixture |

**Exit.**

- The partition, equivalence and round-trip invariants of VF-3 pass for LAS,
  LAZ, COPC and EPT.
- QR-1 and QR-2 pass, or the gap and the decision about it are written down.
- QR-4 passes on the replayed query.
- OQ-6 is answered: the defaults of the I/O scheduler are the tuned ones.

## 6. Phase 2: engine and rasters

**Goal.** Run lasR's JSON pipelines made of the phase 2 stages of the
catalogue (specification, section 8). Produce a CHM or DSM from a folder of
tiles and from a bounded area of a remote EPT or COPC source. Results do not
depend on the thread count and memory stays within the budget. This is the
first release.

**Entry.** Phase 1 exit.

| ID | Work | Covers | Done when |
|---|---|---|---|
| P2-1 | Pipeline model, JSON reader, result JSON | EN-1 to EN-7, appendix B | A corpus of at least 30 pipelines written by lasR's API for the phase 2 stages parses. Each unsupported stage gives its message. The result JSON has lasR's structure for `summarise` and for writers |
| P2-2 | Conditions, reader flags, metrics | FX-1 to FX-10 | Table tests cover every operator, alias, absolute value and swapped bounds. Metrics match the reference within tolerance. Both parsers have a fuzz target |
| P2-3 | Planner: chunks by file, grid and query; buffers; read plans; estimates; attribute pruning; automatic chunks for octree sources; `lasr plan` | EN-8 to EN-13, DM-13 to DM-16 | The partition invariant holds for every mode and source kind. Chunk names equal lasR's on the corpus. For octree sources the estimated points are within 10 % of the points read |
| P2-4 | Scheduler: pool, admission, loaded and streaming modes, read-ahead, cancellation, progress, report | EN-14 to EN-19, EN-27 to EN-31 | Five pipelines give the same bytes with 1, 2 and 8 threads. With a budget of two chunk estimates the peak memory meets QR-7. A cancelled run leaves no final file. An injected error in one chunk is reported with its context |
| P2-5 | Point stages: reader variants, `filter`, `edit_attribute`, attribute add and remove, RGB add and remove, `set_crs`, `info`, `summarise`, `stop_if`, `nothing` | Section 8 | Each passes conformance (VF-1) on the corpus |
| P2-6 | `rasterize` with metrics, GeoTIFF writer, VRT | IO-44 to IO-47, DM-17 to DM-20 | Rasters equal lasR's cell for cell for `max`, `min` and `count`, and within 1e-4 for the other metrics, on `bcts`: merged, per chunk, VRT, and with a circular query. `gdalinfo` reads the CRS, the no-data value and the band names. Files are the same bytes for every thread count. The `.aux.xml` fallback of IO-45 is checked with GDAL, or replaced |
| P2-7 | `write_las` for LAS and LAZ, merged and per chunk; `write_vpc` | IO-41, IO-42, IO-35 | Conformance on the corpus. A bounded query on COPC and on EPT with buffer 0 writes only the points inside the query (deviation V2). The VPC equals lasR's up to ordering |
| P2-8 | Benchmarks, user documentation, release | QR-3 to QR-7 | The tile benchmark and the remote-area benchmark are recorded against lasR. The README covers installation, running a pipeline and the supported stages. Version 0.1.0 is tagged |

**Exit.** Every phase 2 stage passes conformance. QR-3 to QR-7 pass, or each
miss has a recorded decision. Version 0.1.0 exists.

## 7. Phase 3: terrain

**Goal.** Digital terrain models, height normalisation, pit-free canopy
models, ground and noise classification.

**First work package, P3-0.** Turn this outline into detailed work packages.
Settle by measurement: OQ-8, the incremental triangulation (the `spade` crate
or a port of `hporro`); OQ-9, the edge-strip cache. Fix the tolerances of the
exit criteria below.

Work, in dependency order:

1. Spatial indexes in `lasr-algo`: a 2D grid partition and a 3D k-d tree,
   replacing `GridPartition` and nanoflann. Built in parallel, queried from
   many threads.
2. LAX reader for buffered reads of plain LAZ tiles (IO-38).
3. `triangulate`, then `rasterize` from a triangulation.
4. `transform_with` for a raster, a triangulation and a matrix; `load_raster`
   (IO-48); `load_matrix`.
5. `focal`, `pit_fill` (port of `chm_prep`), `spikefree`.
6. `filter_grid`, the three `sampling_*` stages, `sort`.
7. `classify_with_sor`, `classify_with_ipf`, `classify_with_ivf`.
8. `classify_with_csf`, then `classify_with_ptd`.
9. Applying the leading per-point stages of a loaded pipeline while batches
   are decoded, so that deleted points never reach the chunk.

**Exit.** The DTM, the normalised heights and the pit-free CHM of lasR's
tutorial pipelines pass conformance within the tolerances fixed in P3-0.
Ground classification agrees with lasR on the fixtures within the tolerance
fixed in P3-0. The DTM pipeline takes no more wall time than lasR.

## 8. Phase 4: trees and vectors

**Goal.** Individual tree detection and segmentation, and vector outputs.

**First work package, P4-0.** Detail the phase.

Work: `local_maximum` on points and on a raster, with the variable window
table; `region_growing`; `hulls`, with a ring assembly of our own in place of
GDAL's polygonisation; `svd` with a 3 × 3 symmetric eigen solver of our own;
`neighborhood_metrics`; the GeoJSON writer (IO-50, IO-51); vector output of
`triangulate`.

**Exit.** Tree tops equal lasR's on `MixedConifer.las` and `Megaplot.las`. The
crown raster equals lasR's. A full pipeline from a bounded area of the remote
EPT dataset to tree tops is recorded as a benchmark.

## 9. Phase 5: cloud outputs

**Goal.** Write the cloud-optimised formats.

This phase needs only phase 2. It can run beside phases 3 and 4 when a second
stream of work and review is available.

**First work package, P5-0.** Detail the phase. Answer OQ-3 (EPSG table),
OQ-4 (FlatGeobuf) and OQ-10 (writing to S3).

Work: the COPC writer, ported from the `copc-stack` branch of lasR (IO-52 to
IO-55); `write_cog` (IO-49); FlatGeobuf; optionally `write_lax` and the
`binary` and `zstandard` EPT types.

The COPC writer is tested as the lasR experiments taught: besides the
benchmark tile, whose points are sorted from north to south, on a shuffled
copy and on a copy sorted by GPS time, each with a tight memory budget.

**Exit.** Written COPC files pass PDAL's and `copc-reader`'s checks and meet
IO-54. Written COG files pass GDAL's validation script.

## 10. Phase 6: ready for bindings

**Goal.** Make it cheap to put R and Python front ends on the engine.

Work: a stable library interface; the C function of BN-1; documented schemas
of the result and report JSON; binaries built for the supported platforms. A
trial in the lasR repository runs its R and Python test suites through this
engine for the supported stages.

**Exit.** The trial runs, and the list of failing tests is the list of
unsupported stages and listed deviations, nothing else.

## 11. Risks

| Risk | Sign that it is happening | Response |
|---|---|---|
| `laz` decodes slower than LASzip | P0-3 below 80 % single-thread | Profile; improve upstream; rely on parallel and selective decoding; revise QR-1 in writing |
| lasR behaviour is ambiguous or looks wrong | A conformance test fails and lasR's result is questionable | Reproduce by default; list the case as a deviation or an open question; never change silently |
| Scope grows towards every lasR feature | Work starts on a stage outside the current phase | The catalogue of the specification is the gate; changes go through it |
| Remote tests are flaky | Optional job fails without a code change | Assert on requests and bytes; replay recorded traffic on the local server; keep live tests optional |
| Young dependencies change or stall | A needed fix is not released | Few dependencies; pinned versions; format code is our own, so only `laz` is critical |
| Platform differences | A test passes on Linux only | Three platforms in continuous integration from P0-1 |
| A chunk does not fit in memory | QR-7 fails; out-of-memory on large tiles | Admission control; automatic chunks for octree sources; the `chunk` option; a clear warning |
| Incremental triangulation is hard to port | P3-0 finds `spade` unsuitable and the port large | Decide in P3-0 with a prototype of PTD on both |
| Little review capacity | Pull requests wait | Small work packages with tests as the acceptance; phase 5 in parallel only when a second reviewer exists |

## 12. Tracking

The status of each work package is kept in this file. When a work package is
finished, the pull request that finishes it adds the date and the pull request
number after its "Done when" text. Changes to the plan itself are made by
editing this file, with the reason in the commit message.
