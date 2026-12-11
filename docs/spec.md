# lasr-rs specification

| | |
|---|---|
| Status | Draft 1 |
| Date | 2026-12-11 |
| Working name | `lasr-rs` (binary `lasr`) |
| Reference implementation | lasR, branch `devel`, commit `d106d8a4` (2026-12-08) |
| Companion document | [plan.md](plan.md) |

"lasR" in this document always means the reference commit above. Paths such as
`src/LASRcore/Engine.cpp` refer to that commit.

The words MUST, SHOULD and MAY are used as in RFC 2119. Requirements carry an
identifier (for example **IO-4**) so that the plan and the tests can refer to
them.

## 1. Purpose and scope

lasr-rs is a rewrite of lasR's processing engine in Rust. It runs pipelines of
stages over collections of airborne lidar point clouds, in parallel, and writes
point clouds, rasters and vectors. It keeps lasR's pipeline model and JSON
format and replaces the implementation: LASlib, LASzip, GDAL, PROJ and OpenMP
are not used.

### 1.1 Goals

- **G1.** Run lasR-style pipelines over large collections in parallel with a
  memory use that the user can bound.
- **G2.** Treat COPC, EPT and remote LAS/LAZ (HTTPS and S3) as first-class
  inputs from the first release.
- **G3.** Build with `cargo build` on Linux, macOS and Windows with no system
  libraries. The only native code allowed is the TLS crypto provider.
- **G4.** Accept lasR's JSON pipeline format for the supported stages, so the
  existing R and Python front ends can target this engine later.
- **G5.** Produce the same results whatever the number of threads.
- **G6.** Report what a run did: time per stage, requests, bytes transferred,
  peak memory.

### 1.2 Out of scope for version 1

- R and Python bindings (section 13 keeps the door open).
- GeoPackage and any other SQLite-based format.
- Reprojection and datum transformations.
- Stages that run user code (`callback`, `aggregate`), the in-memory readers
  (R data frame, external pointer) and the Drawflow JSON dialect.
- PCD files, Google Cloud Storage and Azure Blob Storage (deferred, not
  rejected).
- Interpreting waveform data. Waveform fields are carried through unchanged.

### 1.3 Decisions taken

"User" marks a decision the project owner made on 2026-12-11. "Proposed" marks
a default that phase 0 of the plan must confirm with measurements.

| ID | Topic | Choice | Source |
|---|---|---|---|
| D1 | Scope | Rust engine and command line; no bindings in version 1 | User |
| D2 | License | GPL-3, as a port of lasR. Code may be translated directly from lasR and its vendored sources | User |
| D3 | First usable result | Rasters first: a CHM or DSM from tiles or a remote area; then terrain, trees, COPC writing | User |
| D4 | CRS | Metadata only in version 1 | User |
| D5 | Native code | Allowed only for the TLS crypto provider | User |
| D6 | GeoPackage | Not supported | User |
| D7 | Documents | Markdown in this repository | User |
| D8 | Pipeline format | lasR's JSON is accepted as is for supported stages | Proposed |
| D9 | Coordinates in memory | Scaled 32-bit integers with a scale and offset per chunk | Proposed |
| D10 | Vector output | GeoJSON first, FlatGeobuf second | Proposed |
| D11 | Remote back ends | HTTPS and S3 first | Proposed |

## 2. Terms

- **Source**: one input dataset: a LAS or LAZ file, a COPC file, or an EPT
  dataset (`ept.json` and its directory). A source can be local or remote.
- **Catalog**: the set of sources of a run, with their bounds, point counts,
  schemas and CRS.
- **Chunk**: the unit of work of a run. A chunk has a core region, a buffer
  width, and the list of sources that intersect it.
- **Core region**: the part of a chunk whose points and cells the chunk owns.
- **Buffer**: a strip around the core region. Buffer points are read so that
  algorithms see their neighbourhood, but they belong to another chunk.
- **Read unit**: the smallest piece a source can be read in: a range of
  records of an uncompressed LAS file, a LAZ chunk, a COPC node, an EPT tile.
- **Batch**: the decoded points of one or several read units, in columns.
- **Stage**: one step of a pipeline.
- **Product**: something a stage makes for other stages to use: a raster, a
  triangulation, a transformation matrix, a set of features.
- **Sink**: an output file, or a set of output files, that a stage writes to.
- **Run**: one execution of a pipeline over a catalog.

## 3. Architecture

Five crates in one Cargo workspace:

```text
lasr-cli      command line, exit codes
lasr-engine   pipeline model, JSON, planner, scheduler, stages
lasr-algo     algorithms and spatial indexes working on columns
lasr-io       byte sources, I/O scheduler, point formats, GeoTIFF, vectors
lasr-core     schema, columns, point cloud, regions, raster grid, CRS, errors
```

- **AR-1.** Dependencies point downwards only: `lasr-core` depends on no other
  workspace crate; `lasr-io` and `lasr-algo` depend on `lasr-core`;
  `lasr-engine` depends on the three; `lasr-cli` depends on `lasr-engine`.
- **AR-2.** `lasr-algo` MUST NOT perform I/O and MUST NOT depend on `lasr-io`.
  An algorithm is a function of columns, indexes and parameters. This keeps
  algorithms testable and benchmarkable without files.
- **AR-3.** `lasr-io` MUST be usable on its own as a library to read and write
  the supported formats.
- **AR-4.** Network access is behind the Cargo feature `remote`, on by default.
  With the feature off, the workspace contains no native code.

## 4. Data model

### 4.1 Attributes and schema

A schema is an ordered list of attributes. An attribute has a name, a storage
type, a scale, an offset and a description. The value of an attribute is
`offset + scale × stored`, as in lasR.

- **DM-1.** Storage types are `u8`, `i8`, `u16`, `i16`, `u32`, `i32`, `u64`,
  `i64`, `f32`, `f64`, and fixed-width opaque bytes.
- **DM-2.** The canonical attribute names are lasR's:

| Name | Storage | Notes |
|---|---|---|
| `X`, `Y`, `Z` | `i32` | Scaled, see 4.3 |
| `Intensity` | `u16` | |
| `ReturnNumber`, `NumberOfReturns` | `u8` each | Unpacked from the LAS bit fields |
| `Classification` | `u8` | For formats 0 to 5 the three flag bits are split off |
| `UserData` | `u8` | |
| `ScanAngle` | `i8`, scale 1 (formats 0 to 5) or `i16`, scale 0.006 (formats 6 to 10) | Reads as degrees in both cases |
| `PointSourceID` | `u16` | |
| `gpstime` | `f64` | Formats that have it |
| `ScannerChannel` | `u8` | Formats 6 to 10 |
| `R`, `G`, `B`, `NIR` | `u16` each | Formats that have them |
| `ScanDirectionFlag`, `EdgeOfFlightline`, `Synthetic`, `Keypoint`, `Withheld`, `Overlap` | one bit each | Packed in one `u8` column |
| extra-bytes attributes | per descriptor | Name, type, scale and offset from the LAS extra-bytes record |
| waveform fields | 29 opaque bytes | Formats 4, 5, 9, 10; never interpreted |

- **DM-3.** Attribute lookup by name MUST accept lasR's aliases (appendix A),
  in filters, metric names and stage parameters such as `use_attribute`.
- **DM-4.** Reading an attribute that the schema does not have yields 0, as in
  lasR, and MUST produce one warning per run and attribute.

### 4.2 Point cloud in memory

A point cloud holds the points of one chunk as one column per attribute.

- **DM-5.** All columns have the same length. `X`, `Y`, `Z` are always present.
- **DM-6.** A point cloud carries, beside its columns: the coordinate scale
  and offset (4.3), the CRS metadata (4.7), a `buffered` bit per point, and
  the header fields needed to write the points back (LAS version, point
  format, GPS time type, creation date, project identifier, and the variable
  length records that are passed through, see IO-14).
- **DM-7.** A stage that removes points marks them; the engine compacts the
  columns when the stage returns. Spatial indexes built on the cloud are
  invalidated by compaction, by sorting, and by any change of coordinates.
- **DM-8.** Algorithms access columns as typed slices. No per-point dynamic
  dispatch is allowed in a loop over points; a generic attribute is converted
  to `f64` in blocks.
- **DM-9.** A chunk holds at most 2³² − 1 points, so indexes into a cloud fit
  in `u32`. The planner MUST split or refuse a chunk whose estimate exceeds
  this.

### 4.3 Coordinates

- **DM-10.** `X`, `Y`, `Z` are stored as `i32` with one scale and one offset
  per axis for the whole chunk. The coordinate is `offset + scale × stored`.
- **DM-11.** The scale and offset of a chunk are those of its first source.
  Points of a source with another scale or offset are converted when decoded:
  `stored' = round((offset + scale × stored − offset') / scale')`. The
  conversion is exact when the scales are equal and the offsets differ by a
  multiple of the scale. A value that does not fit in `i32` is an error that
  names the source.
- **DM-12.** Writing a cloud whose coordinates were not changed MUST reproduce
  the stored integers of the input exactly.

Rationale: 12 bytes per point instead of 24, and a lossless round trip. Phase 0
measures the cost of the conversion in the algorithms (D9).

### 4.4 Chunks, regions and ownership

The chunks of a run are made in one of three ways, as in lasR
(`FileCollection.cpp`):

1. **By file** (default): one chunk per source. The core region is the bounding
   box of the file header. The buffer points come from the other sources that
   intersect the box grown by the buffer width.
2. **By grid** (`chunk` option greater than 0): the bounding box of the catalog
   is cut into squares of the given size, aligned as in 4.5. A square that
   intersects no source makes no chunk.
3. **By query** (reader with circles or rectangles): one chunk per query. The
   core region is the query shape clipped to the bounding box of the catalog.

A by-file chunk on an octree source (COPC, EPT) that is too large for the
memory budget is split by the planner (EN-9).

- **DM-13.** A point is flagged `buffered` when it lies outside the core region
  of its chunk. The engine sets the flag in one place, when the batch is
  decoded, for every kind of source.
- **DM-14.** Core regions of by-file and by-query chunks are closed, as in
  lasR: a point on the boundary is inside.
- **DM-15.** Core regions of by-grid chunks are half-open: a point belongs to
  the square `[xmin, xmax) × [ymin, ymax)`. A square on the upper edge of the
  catalog is closed on that edge. Every point of the catalog therefore belongs
  to exactly one grid chunk. This deviates from lasR (section 12, V1).
- **DM-16.** The name of a chunk follows lasR: the file stem without `.copc`
  for by-file chunks, and the stem of the file that contains the centre of the
  query followed by `_<index>` for the others.

### 4.5 Rasters

- **DM-17.** A raster is a north-up grid of square cells with one or more
  `f32` bands. A band has a name. The no-data value is −9999.
- **DM-18.** Grid alignment follows lasR (`Grid.cpp`, `ROUNDANY` in
  `macros.h`). For a box and a resolution `r`, with `round` rounding halves
  away from zero:

```text
xmin' = round((xmin − r/2) / r) × r
xmax' = round((xmax − r/2) / r) × r + r
ymin' = round((ymin − r/2) / r) × r
ymax' = round((ymax − r/2) / r) × r + r
```

- **DM-19.** The raster of a chunk covers the aligned core region grown by
  `ceil(buffer / r)` cells on each side. Only the cells of the aligned core
  region are written to the output. For a circular query, cells farther from
  the centre than the radius are written as no-data, with the test lasR uses
  in `Raster::write`, so that the edge cells agree.
- **DM-20.** When two chunks write the same cell of a merged raster, a value
  wins over no-data, and between two values the chunk with the lower index
  wins. This makes the result independent of the order of execution
  (section 12, V8).

### 4.6 Vectors

- **DM-21.** A vector output is a list of features. A feature has a geometry
  (point, line string, polygon or multipolygon, with or without Z) and named
  attributes of type integer, real or text.

### 4.7 CRS metadata

Version 1 carries the CRS and never transforms coordinates (D4).

- **DM-22.** The CRS of a source is read from, in order of priority: the WKT
  record of a LAS file, its GeoTIFF key records, the `srs` object of
  `ept.json`. All of them are kept as read.
- **DM-23.** The CRS module extracts from a WKT string, without a CRS
  database: the EPSG code when the root object carries one; for a compound
  CRS, the EPSG codes of the horizontal and vertical parts; and the linear
  unit of the horizontal part. From GeoTIFF keys it extracts the same codes.
  WKT 1 and WKT 2 are both accepted.
- **DM-24.** `set_crs` replaces the CRS of the pipeline from that stage on,
  with an EPSG code or a WKT string, as in lasR.
- **DM-25.** A writer that needs a WKT string when only an EPSG code is known
  (a LAS 1.4 file with point format 6 or more, a COPC file) MUST fail with a
  message that says so and asks for `set_crs` with WKT. Open question OQ-3
  covers embedding an EPSG table to lift this limit.
- **DM-26.** Sources of one catalog with different CRS produce a warning, as
  in lasR, and the CRS of the first source is used.

## 5. Input and output

### 5.1 Byte sources and URLs

- **IO-1.** All readers work on a byte source: an object with a length and a
  "read this range" operation. Local files, HTTP objects and S3 objects are
  byte sources. Readers never assume a file system.
- **IO-2.** Accepted locations: a local path; `http://` and `https://` URLs,
  whose query string is kept for every request (signed URLs); `s3://bucket/key`.
  For compatibility with lasR pipelines, the prefixes `/vsicurl/` and `/vsis3/`
  are accepted and mapped to the two forms above. Other `/vsi…/` prefixes are
  an error that names the prefix.
- **IO-3.** Local files are read with positional reads from the calling
  thread. They do not go through the I/O scheduler.

### 5.2 I/O scheduler

One scheduler serves every remote request of a run. It exists because in lasR
each reader owns its own downloads, so the number of connections is the
product of the reader count and the per-reader prefetch depth, which stalled
remote EPT runs (16 × 4 = 64 streams against one S3 prefix).

- **IO-4.** The number of requests in flight is limited globally, not per
  reader. The limit adapts: it starts at 8, grows by one after a window of
  successful requests up to a ceiling of 32, and halves on a throttling
  response (HTTP 429 or 503), a timeout, or a reset connection. The start
  value and the ceiling are settings. These numbers are initial defaults that
  the phase 1 benchmark tunes.
- **IO-5.** Every request has a connection timeout (default 10 s) and an idle
  read timeout (default 30 s). No request can block for ever.
- **IO-6.** A failed request is retried up to 5 times with exponential
  back-off and jitter when the failure is transient: connection errors,
  timeouts, HTTP 408, 429, 500, 502, 503, 504. Other failures are final. The
  final error names the URL, the byte range and the last cause.
- **IO-7.** Ranges of the same object are merged into one request when the gap
  between them is at most 64 KiB and the merged request is at most 8 MiB.
- **IO-8.** Small metadata (headers, COPC hierarchy pages, `ept.json`, EPT
  hierarchy files) is cached in memory for the run. Compressed octree nodes
  are cached in a least-recently-used cache with a byte limit (default
  256 MiB), because shallow nodes are needed by many chunks.
- **IO-9.** The scheduler counts, per host and in total: requests, bytes
  received, retries, throttling responses, and time waiting. The counts are
  part of the run report (EN-31).
- **IO-10.** Readers ask the scheduler for the read units of the next chunks
  ahead of time. The bytes waiting to be decoded are limited (default
  512 MiB); when the limit is reached the scheduler stops issuing requests
  until decoding catches up.
- **IO-11.** A server that ignores the `Range` header and answers 200 with the
  whole object is an error, except when the whole object was asked for.

### 5.3 S3

- **IO-12.** S3 requests are signed with Signature Version 4, implemented in
  this project. Credentials are looked up in this order: none when
  `AWS_NO_SIGN_REQUEST` is `YES`; the environment (`AWS_ACCESS_KEY_ID`,
  `AWS_SECRET_ACCESS_KEY`, `AWS_SESSION_TOKEN`); the shared credentials and
  config files for the profile in `AWS_PROFILE` (static keys only); the
  container credentials endpoint (`AWS_CONTAINER_CREDENTIALS_RELATIVE_URI` or
  `AWS_CONTAINER_CREDENTIALS_FULL_URI`, used by ECS); the EC2 instance
  metadata service, version 2. Temporary credentials are refreshed before
  they expire. When nothing is found, requests are sent unsigned.
- **IO-13.** The region comes from `AWS_REGION` or `AWS_DEFAULT_REGION`, else
  from the bucket (`x-amz-bucket-region`). `AWS_REQUEST_PAYER=requester` adds
  the requester-pays header. `AWS_ENDPOINT_URL` or `AWS_S3_ENDPOINT` selects
  another endpoint with path-style addressing (MinIO and similar). These are
  the names the AWS tools and GDAL use, so existing deployments keep working.
  Single sign-on and role assumption are out of scope for version 1.

### 5.4 LAS

- **IO-14.** Read LAS 1.0 to 1.4, point formats 0 to 10. Variable length
  records and extended ones are kept as opaque records and written back,
  except the records the writer rebuilds: the LASzip record, the COPC records,
  the projection records, and the extra-bytes record.
- **IO-15.** Write LAS 1.0 to 1.4. By default the version and point format of
  the input are kept. `write_las` can force them with `version` and `pdrf`
  under lasR's compatibility rules (`api.cpp`).
- **IO-16.** The header reader is tolerant where LASlib is: when the legacy
  and the 64-bit point counts disagree, when the count does not match the file
  size, when the extra-bytes record is malformed (lasR issue 117). Each
  tolerated defect produces a warning that names the file. A file that cannot
  be read safely is an error, never a crash.
- **IO-17.** Bounds and point counts in a written header are computed from the
  points written.
- **IO-18.** LAS 1.5 is detected and refused with a clear message until open
  question OQ-5 is settled.

### 5.5 LAZ

- **IO-19.** LAZ is decoded and encoded with the `laz` crate, version 0.14 or
  later (earlier versions seek wrongly in files with variable-size chunks,
  which COPC uses).
- **IO-20.** The read units of a LAZ file are its chunks, taken from the chunk
  table. Units are decoded in parallel, each from its own byte range. Several
  small units MAY be grouped into one batch (target: 0.5 to 1 million points).
- **IO-21.** For point formats 6 to 10 the reader decodes only the layers that
  hold the attributes the pipeline uses (EN-8). The mapping is the one of the
  `laz` crate: Z, classification, flags, intensity, scan angle, user data,
  point source, GPS time, RGB, NIR, wave packet, extra bytes. X, Y, return
  number, number of returns and scanner channel are always decoded.
- **IO-22.** The writer compresses chunks in parallel and writes them in
  order, 50,000 points per chunk by default. A given sequence of points
  produces the same bytes whatever the number of threads.

### 5.6 COPC, reading

- **IO-23.** A file is treated as COPC when its first variable length record
  is the COPC info record (user `copc`, record 1) placed right after a LAS 1.4
  header. The reader then requires point format 6, 7 or 8.
- **IO-24.** Opening a COPC file costs one request for the header and its
  records. Hierarchy pages are loaded when a query reaches them, never all at
  once.
- **IO-25.** The read units are the octree nodes. A node is selected when its
  cube intersects the region asked for and its depth is at most the depth
  limit. Each node is one LAZ chunk with its own point count, decoded from
  memory.
- **IO-26.** The depth limit comes from the reader option `-depth N` (lasR).
  With no limit all depths are read.
- **IO-27.** The hierarchy gives the number of points and the compressed size
  of every selected node before any point is read. The planner uses these for
  its estimates (EN-10).

### 5.7 EPT, reading

- **IO-28.** An EPT source is the URL or path of an `ept.json` file. Version 1
  reads datasets whose `dataType` is `laszip`. The `binary` and `zstandard`
  types are refused with a clear message (deferred).
- **IO-29.** The hierarchy is walked from `ept-hierarchy/0-0-0-0.json`. A
  count of −1 points to another hierarchy file, which is loaded only when the
  query reaches it. The cube of a node follows from `bounds` and its key.
- **IO-30.** The read units are the tiles `ept-data/D-X-Y-Z.laz`. A tile is a
  complete LAZ file, fetched whole in one request. Its header gives the scale
  and offset of that tile; points are converted to the scale and offset of the
  chunk (DM-11).
- **IO-31.** The schema is taken from `ept.json` and checked against the
  header of the first tile read. A mismatch is a warning and the tile header
  wins. Attribute names are mapped with the alias table.
- **IO-32.** Bounds of the source are `boundsConforming` when present, else
  `bounds`. The CRS is the `srs` object.

### 5.8 Catalog and VPC

- **IO-33.** The inputs of a run can be: files, directories (their `.las` and
  `.laz` files, not recursive, as in lasR), one or more `ept.json`, and `.vpc`
  files. Mixing LAS/LAZ sources with EPT sources in one run is an error, as in
  lasR, which uses one reader per catalog.
- **IO-34.** Headers of the sources are read in parallel through the I/O
  scheduler. Building the catalog of N remote files costs about N small
  requests, not N sequential round trips.
- **IO-35.** A `.vpc` file (virtual point cloud, a STAC item collection) is
  read as a catalog without opening the files it lists. `write_vpc` writes one
  with lasR's options (`absolute_path`, `use_gpstime`).
- **IO-36.** For every source the catalog records: location, kind, bounds,
  point count, schema, scale and offset, CRS, and which spatial index is
  available (none, LAX, COPC, EPT).

### 5.9 Reading buffers from sources without an octree

A by-file chunk needs the points of its neighbours that fall in the buffer.

- **IO-37.** When the neighbour is COPC or EPT, only the nodes that intersect
  the buffer strip are read.
- **IO-38.** When the neighbour is a plain LAS or LAZ file with a `.lax` file
  beside it, the reader uses it to select the point intervals to decode. The
  LAX reader is a port of LASlib's (`lasindex`, `lasquadtree`, `lasinterval`).
- **IO-39.** Otherwise the neighbour is decoded and filtered by position.
  While doing so the reader records the bounding box of each LAZ chunk, and
  keeps it for the run, so later reads of the same file decode only the chunks
  that intersect.
- **IO-40.** The engine never writes index files next to the inputs unless the
  pipeline contains `write_lax` (section 12, V4).

A later optimisation keeps the edge strips of every decoded file in a cache so
that each file is decoded once per run. It is not required for version 1; the
plan schedules a measurement first.

### 5.10 Writing point clouds

- **IO-41.** `write_las` writes LAS or LAZ according to the extension. With a
  plain output name all chunks go to one file, in chunk order (EN-23). With a
  name that contains `*` or a tag (EN-22) each chunk gets its own file.
- **IO-42.** Points flagged `buffered` are never written unless `keep_buffer`
  is true. This holds for every kind of source and chunk (section 12, V2).
- **IO-43.** COPC writing (`write_las` with a `.copc.laz` name, lasR's
  `write_copc`) is delivered in phase 5. Its requirements are in 5.13.

### 5.11 GeoTIFF

- **IO-44.** Rasters are written as tiled GeoTIFF: 32-bit float samples,
  512 × 512 tiles, Deflate compression with the floating-point predictor,
  BigTIFF when the file may exceed 4 GiB. Band names and the no-data value are
  written the way GDAL reads them (tags 42112 and 42113).
- **IO-45.** Georeferencing is written as pixel scale and tie point tags. The
  CRS is written as GeoKeys when an EPSG code is known (projected or
  geographic code, plus the vertical code of a compound CRS). When only a WKT
  string without a code is known, the raster is written without CRS keys, a
  warning is issued, and the WKT is written to a `.aux.xml` file beside it in
  the form GDAL reads. This fallback MUST be checked against GDAL before it is
  relied on.
- **IO-46.** Tiles are compressed in parallel and written in tile order, so a
  raster is the same file whatever the number of threads. Tiles that hold only
  no-data MAY be omitted (sparse file) if GDAL reads the result correctly.
- **IO-47.** An output name ending in `.vrt` makes one GeoTIFF per chunk named
  `<chunk>_<stem>.tif` and a VRT file that lists them, as in lasR.
- **IO-48.** `load_raster` reads single-band GeoTIFF files with strips or
  tiles, uncompressed or with Deflate or LZW, with or without predictor.
  Other raster formats are refused with a message that names the format.
- **IO-49.** `write_cog` (phase 5) writes a Cloud Optimized GeoTIFF with
  overviews and the resampling methods of lasR.

lasR writes ZSTD at level 9. Deflate is the default here because it needs no
native code. ZSTD MAY be added later behind a feature (section 12, V5).

### 5.12 Vector output

- **IO-50.** Vector outputs are GeoJSON (phase 4) and FlatGeobuf (phase 5),
  chosen by the extension `.geojson` or `.fgb`. Any other extension, including
  `.gpkg` and `.shp`, is an error that lists the supported ones.
- **IO-51.** GeoJSON files carry the CRS in the legacy `crs` member with the
  EPSG code when it is known, as GDAL writes it, because the coordinates are
  projected.

### 5.13 COPC, writing (phase 5)

The writer is a port of the experimental writer of the lasR `copc-stack` branch
(`COPCwriter`, `COPCspill`, `COPChierarchy`).

- **IO-52.** The output is valid COPC 1.0 and passes the checks of PDAL and of
  the `copc-reader` crate.
- **IO-53.** Memory use is bounded by a setting; points beyond the budget
  spill to temporary files.
- **IO-54.** The level of detail does not depend on the order of the input:
  the same points in sorted, shuffled and original order give the same number
  of points at every depth, within a tolerance set in the plan.
- **IO-55.** `density` and `max_depth` have the meaning they have in lasR.
  When the source is an octree, the point count and bounds used for the
  automatic depth come from the planner's estimate for the region actually
  written, not from the whole dataset.

## 6. Engine

### 6.1 Pipeline model

A pipeline is an ordered list of stages. A stage has a kind (`algoname`), a
unique identifier (`uid`), parameters, an optional point filter, an optional
output, and optional connections to earlier stages by identifier.

- **EN-1.** A pipeline has exactly one reader, before any stage that needs
  points. A connection must name an earlier stage whose product has the kind
  the stage expects. Violations are reported before anything is read.
- **EN-2.** An output that is also an input of the run is refused, as in lasR.
- **EN-3.** The library exposes typed constructors for stages that mirror
  lasR's `api.h`. JSON is one way to build a pipeline, not the only one.

### 6.2 JSON format

- **EN-4.** The engine reads the JSON document lasR writes: an object with
  `processing` and `pipeline`. Appendix B lists the keys of every stage.
- **EN-5.** `processing` keys and their meaning here:

| Key | Meaning |
|---|---|
| `files` | Inputs, used when the pipeline has no `build_catalog` stage |
| `buffer` | Buffer asked by the user; the engine uses the largest of this and what the stages need |
| `chunk` | Size of by-grid chunks; 0 means none |
| `ncores`, `strategy` | Mapped to a thread count: `sequential` gives 1; `concurrent-points` and `concurrent-files` give `ncores[0]`; `nested` gives `ncores[0] × ncores[1]`. The result is capped by the number of available threads. A command-line thread count takes precedence |
| `independent_files` | Each file is processed alone: no buffer, no neighbours. Requires `buffer` 0 and `chunk` 0 |
| `noprocess` | One boolean per source; a flagged source is only used as a buffer |
| `progress`, `verbose` | As in lasR |
| `progress_file`, `log_file`, `profile_file` | As in lasR: a percentage, a log, per-stage timings |

- **EN-6.** A stage that is not supported makes the run fail before reading,
  with a message that names the stage and says whether it is planned
  (section 8). Unknown keys of a supported stage produce a warning.
- **EN-7.** The result of a run is a JSON array with one object per stage that
  returns something, keyed by stage name, as `Engine::to_json` builds it. A
  writer returns the list of files it wrote, ordered by chunk. `summarise`
  returns the object of `LASRsummary::to_json`.

### 6.3 Planning

Before reading any point the planner decides what to read and how.

- **EN-8.** Attribute pruning. Each stage declares the attributes it reads,
  writes, adds and removes. The planner derives the set of attributes that
  must be decoded. A point cloud writer needs all attributes of its input.
- **EN-9.** Chunks are made as in 4.4. A folder of COPC tiles is chunked by
  file like any other folder. In loaded mode, when the memory estimate of a
  by-file chunk on an octree source exceeds one quarter of the budget (a
  setting), the planner splits it. It picks the smallest depth D at which every
  cell of the octree, projected on XY, fits in that quarter, and uses those
  cells as chunks, with the ownership rule of DM-15 and names of the form
  `<stem>_<index>`. Nodes at depth D or deeper then belong to one chunk each.
  A plain LAS or LAZ file is never split; EN-16 applies to it. Nothing is
  split in streaming mode, where memory does not depend on the chunk size
  (section 12, V12).
- **EN-10.** For every chunk the planner lists the read units of the core
  region and of the buffer, and estimates points, bytes to fetch and memory.
  Estimates come from headers and hierarchies. For a plain file read partly,
  the estimate is the file's point count scaled by the area ratio.
- **EN-11.** The buffer of a run is the largest of the user's value and the
  needs of the stages. A stage states its need from its parameters, as lasR's
  `need_buffer()` does.
- **EN-12.** A pipeline whose stages all process points independently of each
  other is run in streaming mode (6.4). A pipeline that reads no points (only
  headers) reads none.
- **EN-13.** `lasr plan` prints the plan without executing it: chunks, buffer,
  mode, attributes decoded, and the estimates of EN-10 in total.

### 6.4 Scheduling and memory

- **EN-14.** All computation runs on one work-stealing thread pool of T
  threads. Decoding read units, running chunks, and loops inside stages all
  submit work to this pool. There are no nested pools and no user-visible
  strategies.
- **EN-15.** Remote I/O runs on its own threads (5.2). A thread of the
  computation pool never blocks on the network.
- **EN-16.** Chunks are started in catalog order. A chunk is admitted when the
  sum of the memory estimates of the running chunks plus its own fits the
  budget, or when no chunk is running. The default budget is 60 % of the
  memory available at start; it is a setting. A chunk larger than the budget
  runs alone, with a warning that suggests the `chunk` option.
- **EN-17.** Loaded mode: the read units of a chunk are decoded in parallel,
  assembled into one point cloud in unit order, then the stages run in order.
- **EN-18.** Streaming mode: each batch goes through the stages on its own and
  is dropped. Batches of one chunk are processed in parallel. Memory is
  proportional to the batch size and the thread count, not to the chunk.
- **EN-19.** The engine measures the resident memory of the process during
  the run and reports the peak.

### 6.5 Stage contract

Stages are objects that hold parameters only. They are shared by all chunks
and never cloned. Everything that changes during a run lives in the chunk
being processed, or in a sink or reducer owned by the engine. This replaces
lasR's `clone()`, `merge()` and `sort()`.

A stage provides:

- a description: name, identifier, buffer need, attributes read, written,
  added and removed, the kind of product it makes, whether it can stream,
  whether its result depends on the order of points, and an estimate of the
  extra memory it uses per point;
- `prepare`, called once before reading: checks parameters and connections,
  opens sinks;
- for loaded mode, `process`, called once per chunk with the point cloud and
  the products of earlier stages;
- for streaming mode, `begin_chunk`, `process_batch` (called concurrently for
  the batches of a chunk) and `end_chunk`;
- `finish`, called once after all chunks, in a single thread, with the partial
  results in chunk order.

A sketch, to fix ideas. Names and signatures are not normative.

```rust
pub trait Stage: Send + Sync {
    fn describe(&self) -> StageInfo;
    fn prepare(&self, run: &RunContext) -> Result<()>;
    fn process(
        &self,
        cloud: &mut PointCloud,
        cx: &ChunkContext,
    ) -> Result<Partial>;
    fn finish(
        &self,
        partials: Vec<(ChunkId, Partial)>,
        run: &RunContext,
    ) -> Result<StageResult>;
}

pub trait StreamingStage: Stage {
    type State: Sync;
    fn begin_chunk(&self, cx: &ChunkContext) -> Result<Self::State>;
    fn process_batch(
        &self,
        state: &Self::State,
        batch: &mut Batch,
        cx: &ChunkContext,
    ) -> Result<()>;
    fn end_chunk(
        &self,
        state: Self::State,
        cx: &ChunkContext,
    ) -> Result<Partial>;
}
```

- **EN-20.** A stage with a `filter` applies its operation to the points that
  pass the filter and leaves the others untouched. Only `filter`
  (`delete_points`) and the reader's own filter remove points.

### 6.6 Products and connections

- **EN-21.** A product is immutable once made. It is addressed by the
  identifier of the stage that made it. Chunk products (a raster window, a
  triangulation, features) live as long as their chunk. Run products (a loaded
  raster, a matrix) live as long as the run. A stage that "modifies" a
  connected raster (`pit_fill`, `focal`) makes a new product.

### 6.7 Output files

- **EN-22.** Output names follow lasR (`StageWriter`). A name that contains
  `*`, `{CHUNKNAME}`, `{XCENTER}`, `{YCENTER}`, `{XMIN}`, `{XMAX}`, `{YMIN}` or
  `{YMAX}` makes one file per chunk. Coordinates are rounded to integers. A
  plain name makes one merged file.
- **EN-23.** Merged outputs are assembled in chunk order: points and features
  are appended in that order; raster cells follow DM-20. A chunk that finishes
  early waits in memory, compressed, up to a limit, then in a temporary file.
- **EN-24.** Files are written under a temporary name and renamed when
  complete. A failed or cancelled run leaves no file under a final name unless
  the user asks to keep partial outputs.

### 6.8 Determinism

- **EN-25.** For a given pipeline, catalog and version, the outputs are the
  same for any thread count and any timing: same points in the same order,
  same raster cells, same features in the same order, same result JSON. Point
  cloud and raster files are the same bytes.
- **EN-26.** Stages that draw random numbers (`sampling_*`) derive their seed
  from a run seed, the chunk index and the unit index, never from time or
  thread identity.

### 6.9 Errors and cancellation

- **EN-27.** No input can make the process crash or hang. Malformed data is an
  error with context: stage, chunk, source, byte range.
- **EN-28.** The first error cancels the run: no new request is issued and
  running chunks stop at their next check. The error is reported once, with
  its context. A panic in a chunk is caught and reported as an internal error
  with its location.
- **EN-29.** An interrupt signal cancels the run the same way.

### 6.10 Progress, logs and the run report

- **EN-30.** Progress goes to standard error: chunks done, points read, bytes
  fetched. `progress_file` and `log_file` behave as in lasR.
- **EN-31.** A run report in JSON is available on request. It holds, per
  stage, time and points in and out; the I/O counters of IO-9; the peak
  memory; the plan estimates beside the measured values.

## 7. Filters and metrics

### 7.1 Conditions

- **FX-1.** A condition is `attribute operator values`, as in lasR
  (`PointFilter.cpp`). Operators: `==`, `!=`, `>`, `>=`, `<`, `<=`,
  `%in% a b …`, `%out% a b …`, `%between% a b` (a ≤ value < b) and
  `%outside% a b` (value < a or value > b). When a is greater than b the two
  are swapped.
- **FX-2.** Several conditions on one stage are combined with "and".
- **FX-3.** `|Attribute|` means the absolute value of the attribute.
- **FX-4.** Conditions are compiled once and evaluated on whole columns,
  producing a bit mask.

### 7.2 Reader flags

lasR passes reader filters that start with `-` to LASlib, which accepts the
whole LAStools flag set. This engine supports a subset:

- **FX-5.** `-depth N` limits the octree depth (IO-26).
- **FX-6.** These flags are translated to conditions: `-keep_first`,
  `-keep_last`, `-keep_single`, `-keep_class`, `-drop_class`, `-keep_return`,
  `-drop_return`, `-keep_z`, `-drop_z_below`, `-drop_z_above`,
  `-drop_withheld`, `-drop_overlap`, `-keep_scan_angle`, `-keep_intensity`,
  `-keep_point_source`, `-drop_point_source`. The exact list is fixed in
  phase 2 from the flags lasR's own tests and documentation use.
- **FX-7.** Any other flag is an error that names it (section 12, V9).

### 7.3 Metrics

- **FX-8.** A metric name is `attribute_function`, as in lasR
  (`Metrics.cpp`). Without an underscore the attribute is `Z`. Functions:
  `max`, `min`, `mean`, `median`, `sd`, `cv`, `sum`, `count`, `mode`, `pNN`
  (percentile, 0 to 100), `aboveNN` (share of values above NN), `skew`,
  `kurt`.
- **FX-9.** `max`, `min` and `count` (and `z_max`, `z_min`) are computed
  cell by cell without keeping the points, so a `rasterize` that asks only for
  these, with a `window` not larger than `res`, streams. The others need the
  points of each cell.
- **FX-10.** Results are `f32`. A cell with no point holds no-data, or the
  stage's `default_value` when given.
- **FX-11.** In `rasterize`, a `window` larger than `res` makes each point
  count in every cell within `(window − res) / 2` of it, as in lasR. The
  buffer need of the stage is the larger of `res` and that distance.

## 8. Stage catalogue

The phase is the one of the plan in which the stage is delivered. Parameters
are the JSON keys of appendix B and have the meaning they have in lasR unless
section 12 says otherwise.

| `algoname` | lasR function | Phase | Notes |
|---|---|---|---|
| `build_catalog` | internal | 2 | `type` must be `files` |
| `reader` | `reader_coverage`, `reader_circles`, `reader_rectangles` | 2 | LAS, LAZ, COPC, EPT |
| `info` | `info` | 2 | Headers only |
| `summarise` | `summarise` | 2 | Streams |
| `filter` | `delete_points` | 2 | Streams |
| `edit_attribute` | `edit_attribute` | 2 | Streams |
| `add_attribute` | `add_extrabytes` | 2 | |
| `remove_attribute`, `remove_attributes` | `remove_attribute(s)`, `keep_attributes` | 2 | |
| `add_rgb`, `remove_rgb` | same | 2 | |
| `set_crs` | `set_crs` | 2 | Metadata only |
| `stop_if` | `stop_if_outside`, `stop_if_chunk_id_below` | 2 | |
| `nothing` | internal | 2 | For tests |
| `rasterize` without `connect` | `rasterize` | 2 | Streams for `max`, `min`, `count` |
| `write_las` | `write_las` | 2 | LAS and LAZ; COPC in phase 5 |
| `write_vpc` | `write_vpc` | 2 | |
| `sort` | `sort_points` | 3 | |
| `sampling_voxel`, `sampling_pixel`, `sampling_poisson` | same | 3 | |
| `filter_grid` | `filter_with_grid` | 3 | |
| `triangulate` | `triangulate` | 3 | Vector output in phase 4 |
| `rasterize` with `connect` | `rasterize_triangulation` | 3 | |
| `transform_with` | `transform_with` | 3 | Raster, triangulation or matrix |
| `load_raster` | `load_raster` | 3 | GeoTIFF only |
| `load_matrix` | `load_matrix` | 3 | |
| `focal` | `focal` | 3 | |
| `pit_fill` | `pit_fill` | 3 | |
| `spikefree` | `spikefree` | 3 | |
| `classify_with_sor`, `classify_with_ipf`, `classify_with_ivf` | same | 3 | |
| `classify_with_csf` | same | 3 | |
| `classify_with_ptd` | same | 3 | |
| `local_maximum` | `local_maximum`, `local_maximum_raster` | 4 | |
| `region_growing` | `region_growing` | 4 | |
| `hulls` | `hulls` | 4 | |
| `svd` | `geometry_features` | 4 | |
| `neighborhood_metrics` | internal | 4 | |
| `write_las` with `.copc.laz` | `write_copc` | 5 | |
| `write_cog` | `write_cog` | 5 | |
| `write_lax` | `write_lax` | 5 | Optional |
| `write_pcd`, PCD reader | `write_pcd` | Deferred | |
| `aggregate`, `callback`, `xptr`, data-frame reader | same | Not planned | They run R or Python code |

## 9. Command line

```text
lasr run <pipeline.json> [options]    execute a pipeline, print the result
lasr plan <pipeline.json> [options]   print the plan and its estimates
lasr info <source>... [--json]        print headers and a catalog summary
lasr version
```

Options common to `run` and `plan`:

| Option | Meaning |
|---|---|
| `--threads N` | Size of the computation pool. Default: the pipeline's value, else all available threads |
| `--memory SIZE` | Memory budget, for example `16G` |
| `--io-concurrency N` | Ceiling of the requests in flight |
| `--report FILE` | Write the run report (EN-31) |
| `--result FILE` | Write the result JSON to a file instead of standard output |
| `--keep-partial` | Keep incomplete outputs after a failure |
| `--progress`, `--no-progress` | Override the pipeline's setting |

- **CL-1.** Exit status: 0 on success, 1 when the run failed, 2 when the
  command line or the pipeline is invalid.
- **CL-2.** Nothing but the result JSON is written to standard output.
  Progress, warnings and errors go to standard error.

## 10. Quality requirements

### 10.1 Performance targets

These are initial targets. Phase 0 measures the baseline and they are revised
once, in writing, at the end of phase 0. All comparisons are with lasR on the
same machine, same data, same number of threads.

- **QR-1.** Decoding: a `summarise` pipeline over a 45-million-point LAZ tile
  runs at least as fast as lasR.
- **QR-2.** Pruning: the same pipeline on a point format 6 file, asking only
  for `Z` and `Classification`, decodes at least 1.5 times faster than with
  all attributes.
- **QR-3.** Rasters: a 1 m `max` raster over a folder of tiles takes no more
  wall time and no more peak memory than lasR's best strategy.
- **QR-4.** Remote: for a bounded query on a remote EPT dataset, the bytes
  fetched are at most 1.05 times the size of the tiles that intersect the
  query, and the number of requests is at most the number of those tiles plus
  the hierarchy files read plus two.
- **QR-5.** Remote stability: the run of QR-4 completes at default settings
  with 16 threads, without manual tuning.
- **QR-6.** Scaling: a streaming pipeline on local files keeps at least 70 %
  parallel efficiency up to 16 threads.
- **QR-7.** Memory: the measured peak stays below the budget plus 15 % when
  every chunk estimate is below the budget.

### 10.2 Robustness and portability

- **QR-8.** Parsers of external data (LAS headers and records, chunk tables,
  COPC hierarchy, EPT JSON, VPC, TIFF, pipeline JSON, filter and metric
  strings) are fuzzed. A crash or a hang found by fuzzing is a bug of the
  highest priority.
- **QR-9.** Supported platforms: Linux x86-64 and arm64, macOS arm64, Windows
  x86-64. Continuous integration builds and tests the first, third and fourth
  from phase 0.
- **QR-10.** The toolchain is stable Rust, pinned in `rust-toolchain.toml` to
  the release current when phase 0 starts.

### 10.3 Dependencies

- **QR-11.** No system library is required to build or run.
- **QR-12.** The allowed direct dependencies are listed here. Adding one needs
  a line in section 1.3 with the reason. Dependencies used only for tests,
  benchmarks and fuzzing are not bound by this list, but QR-14 applies to
  them.

| Crate | Used for | In crate |
|---|---|---|
| `laz` | LAZ codec | `lasr-io` |
| `rayon` | Thread pool | `lasr-algo`, `lasr-engine`, `lasr-io` |
| `serde_json` | Pipelines, EPT, VPC, reports | `lasr-io`, `lasr-engine` |
| `ureq` with `rustls` | HTTPS, feature `remote` | `lasr-io` |
| `miniz_oxide` | Deflate for GeoTIFF | `lasr-io` |
| `tiff` | Reading GeoTIFF inputs (phase 3), with only its Deflate and LZW features so that no native code comes in | `lasr-io` |
| `delaunator` | Delaunay triangulation (phase 3) | `lasr-algo` |
| `spade` | Incremental triangulation (phase 3, after evaluation) | `lasr-algo` |
| `lexopt` | Command-line parsing | `lasr-cli` |

- **QR-13.** SHA-256 and HMAC for request signing come from the crypto
  provider already linked for TLS, or are implemented in this project. No
  extra crate is added for them.
- **QR-14.** A check in continuous integration (`cargo deny`) verifies that
  every dependency, direct or not, has a license compatible with GPL-3 and no
  open security advisory, and reports duplicated versions.
- **QR-15.** `unsafe` is forbidden in every crate except in one module of
  `lasr-core` for reinterpreting byte buffers as typed columns. Every `unsafe`
  block there has a comment that states why it is sound and is covered by
  tests run under Miri.

## 11. Verification

- **VF-1.** Conformance with lasR. A harness runs the same JSON pipeline
  through lasR and through this engine and compares the outputs:
  - point clouds: the same multiset of points with all attributes; the same
    order when lasR's order is defined (one file, one thread);
  - rasters: the same grid, no-data in the same cells, values equal within a
    tolerance fixed per stage (0 for `max`, `min`, `count`);
  - vectors: the same features after sorting, coordinates within tolerance;
  - result JSON: the same structure, numbers within tolerance.
- **VF-2.** The test suite of this repository does not need R. Reference
  outputs of small cases are generated once by a script and stored as golden
  files. Large and remote cases run in a separate, optional job.
- **VF-3.** Invariants tested on every source kind (LAS, LAZ, LAZ with LAX,
  COPC, EPT) and every chunking mode:
  - partition: the core points of all chunks are the points of the catalog,
    each exactly once (by grid and by file without overlap);
  - equivalence: the same data stored as LAS, LAZ, COPC and EPT gives the
    same multiset of points;
  - determinism: 1, 2 and 8 threads give the same output bytes;
  - round trip: read then write then read gives the same points and records.
- **VF-4.** PDAL is used as a second opinion for point counts, bounds and COPC
  validity.
- **VF-5.** Remote code is tested against a local HTTP server that can delay,
  throttle, drop and truncate responses. Tests against public data are
  optional and report requests and bytes, not wall time.

## 12. Intentional deviations from lasR

| ID | lasR | lasr-rs | Why |
|---|---|---|---|
| V1 | By-grid chunks are closed boxes; a point on a shared edge is in two chunks | Half-open boxes (DM-15) | Each point is processed once |
| V2 | `write_las` keeps buffer points when the chunk buffer is 0; the EPT reader does not clip to the query | Buffer points are flagged by the engine and never written unless asked (IO-42) | Fixes the bounded-query bug found in October 2026 |
| V3 | An EPT source enters the catalog with 0 points and the bounds of the whole dataset | The planner estimates points and bounds per chunk from the hierarchy (EN-10) | Needed for memory admission and COPC depth |
| V4 | `.lax` files are written beside inputs on the fly | Never, unless `write_lax` is in the pipeline (IO-40) | Inputs may be remote or read-only |
| V5 | GeoTIFF with ZSTD level 9 | Deflate (IO-44) | No native code |
| V6 | Four parallel strategies | One thread count (EN-5) | One scheduler |
| V7 | A missing attribute reads as 0 silently | Same value, with a warning (DM-4) | Typos become visible |
| V8 | Merged outputs depend on which thread finishes first | Chunk order (EN-23, DM-20) | Determinism |
| V9 | The reader accepts every LAStools flag | A documented subset (FX-6) | LASlib is not used |
| V10 | Any GDAL raster or vector format | GeoTIFF, VRT, GeoJSON, FlatGeobuf | GDAL is not used |
| V11 | CRS handled by GDAL and PROJ | Metadata only (4.7) | Decision D4 |
| V12 | An EPT dataset or a COPC file is one chunk unless `chunk` is set | In loaded mode, a chunk on an octree source that does not fit the memory budget is split along the octree (EN-9) | A whole dataset rarely fits in memory |

A behaviour of lasR that looks like a defect and is not listed here is
reproduced, and raised as an open question, not silently changed.

## 13. Bindings later

Nothing in version 1 implements bindings, but two properties are kept so that
they stay cheap:

- **BN-1.** The engine can be driven entirely by a JSON string and returns a
  JSON string, with no global state. A C function `lasr_execute(json)` is then
  a thin wrapper.
- **BN-2.** Columns are plain contiguous arrays with a scale and an offset, so
  they can be exposed without copying.

## 14. Open questions

| ID | Question | Needed by |
|---|---|---|
| OQ-1 | Name. `lasr` is taken on crates.io; `lasr-rs`, `lasr-core` and `lasr-io` were free on 2026-12-11. Nothing in version 1 requires publishing | Before any release |
| OQ-2 | Relationship with the lasR project: same organisation, same issue tracker, shared test data? | Phase 0 |
| OQ-3 | Embed an EPSG table (code to WKT) so that `set_crs` with a code can feed COPC and LAS 1.4 writers. About 7,000 definitions; the `crs-definitions` crate (CC0) is a candidate | Phase 5 |
| OQ-4 | FlatGeobuf: the `flatgeobuf` crate and its dependencies, or a writer of our own without spatial index | Phase 5 |
| OQ-5 | LAS 1.5: read it, and from when? | Phase 1 |
| OQ-6 | Defaults of the I/O scheduler (IO-4, IO-7, IO-8, IO-10): confirm with the phase 1 benchmark | Phase 1 |
| OQ-7 | The share of the budget that triggers the split of an octree chunk (EN-9) and the constants of the memory estimates (EN-16) | Phase 2 |
| OQ-8 | Incremental triangulation for PTD and spike-free: the `spade` crate or a port of the vendored `hporro` code | Phase 3 |
| OQ-9 | Edge-strip cache so each file is decoded once per run (5.9): worth its complexity? | Phase 3 |
| OQ-10 | Writing outputs directly to S3 | Phase 5 |

## 15. References

- lasR, `devel`, commit `d106d8a45ef7ce8892963ab710b122f2995ecff4`.
- ASPRS LAS specification 1.4, revision 15.
- LASzip, and the `laz` crate: <https://github.com/tmontaigu/laz-rs>.
- COPC specification 1.0: <https://copc.io>.
- Entwine Point Tile specification: <https://entwine.io/entwine-point-tile.html>.
- Virtual Point Cloud specification: <https://github.com/PDAL/wrench/blob/main/vpc-spec.md>.
- OGC GeoTIFF 1.1 and the Cloud Optimized GeoTIFF layout.

## Appendix A. Attribute aliases

From `src/LASRreaders/PointSchema.h`. The first name is the canonical one.

| Canonical | Also accepted |
|---|---|
| `X` | `x` |
| `Y` | `y` |
| `Z` | `z` |
| `Intensity` | `intensity`, `i` |
| `ReturnNumber` | `return`, `Return`, `return_number`, `r` |
| `NumberOfReturns` | `NumberReturns`, `numberofreturns`, `n` |
| `Classification` | `classification`, `class`, `c` |
| `gpstime` | `gps_time`, `GPStime`, `t`, `time`, `gps` |
| `Synthetic` | `synthetic`, `Synthetic_flag`, `s` |
| `Keypoint` | `keypoint`, `Keypoint_flag`, `k` |
| `Withheld` | `Withheld_flag`, `w` |
| `Overlap` | `overlap`, `Overlap_flag`, `o` |
| `UserData` | `userdata`, `user_data`, `ud`, `u` |
| `PointSourceID` | `point_source`, `point_source_id`, `pointsourceid`, `psid`, `p` |
| `EdgeOfFlightline` | `edgeofflightline`, `e` |
| `ScanDirectionFlag` | `scandirectionflag`, `d` |
| `ScanAngle` | `angle`, `Angle`, `ScanAngleRank`, `scananglerank`, `scan_angle`, `a` |
| `R` | `Red`, `red` |
| `G` | `Green`, `green` |
| `B` | `Blue`, `blue` |
| `NIR` | `N`, `nir` |

## Appendix B. JSON keys per stage

From `src/LASRapi/api.cpp`. Every stage also has `algoname` and `uid`. Keys in
brackets are optional.

| `algoname` | Keys |
|---|---|
| `build_catalog` | `files`, `buffer`, [`chunk`], [`independent_files`], [`noprocess`], [`type`] |
| `reader` | `filter`, [`xcenter`, `ycenter`, `radius`], [`xmin`, `xmax`, `ymin`, `ymax`]. A depth limit is the filter `-depth N` |
| `add_attribute` | `data_type`, `name`, `description`, `scale`, `offset` |
| `add_rgb`, `remove_rgb`, `info` | none |
| `classify_with_sor` | `k`, `m`, `class` |
| `classify_with_ipf` | `radius`, `n`, `class` |
| `classify_with_ivf` | `res_x`, `res_y`, `res_z`, `n`, `class`, `filter` |
| `classify_with_csf` | `slope_smooth`, `class_threshold`, `cloth_resolution`, `iterations`, `time_step`, `class`, `filter`, [`rigidness`]. The stage reads `rigidness` (default 1) but lasR's `api.cpp` never writes it, so pipelines made by lasR always use 1 |
| `classify_with_ptd` | `distance`, `angle`, `res`, `spacing`, `max_iter`, `class`, `filter` |
| `svd` | `k`, `r`, `features`, `always_up` |
| `filter` | `filter` |
| `edit_attribute` | `filter`, `attribute`, `value` |
| `filter_grid` | `res`, `operator`, `filter` |
| `focal` | `connect`, `size`, `fun`, `output` |
| `hulls` | `output`, [`connect`] |
| `load_raster` | `file`, `band` |
| `load_matrix` | `matrix` (16 numbers), `check` |
| `local_maximum` | `ws`, `min_height`, `filter`, `output`, [`connect`], [`use_attribute`, `record_attributes`, `store_in_attribute`], [`ws_lut`, `ws_lut_min`, `ws_lut_step`] |
| `neighborhood_metrics` | `connect`, `k`, `r`, `metrics`, `output` |
| `nothing` | `read`, `stream`, `loop` |
| `pit_fill` | `connect`, `lap_size`, `thr_lap`, `thr_spk`, `med_size`, `dil_radius`, `output` |
| `rasterize` | `res`, `output`, and either `window`, `method`, `filter`, [`default_value`] or `connect` |
| `region_growing` | `connect1` (raster), `connect2` (seeds), `th_tree`, `th_seed`, `th_cr`, `max_cr`, `output` |
| `remove_attribute` | `name` |
| `remove_attributes` | `names` or `keep` |
| `sampling_voxel` | `res`, `filter`, `method`, `shuffle_size` |
| `sampling_pixel` | `res`, `filter`, `method`, `use_attribute`, `shuffle_size` |
| `sampling_poisson` | `distance`, `filter`, `shuffle_size` |
| `set_crs` | `epsg`, `wkt` |
| `sort` | `spatial` |
| `spikefree` | `res`, `freeze_distance`, `height_buffer`, `filter`, `output` |
| `stop_if` | `condition`: `outside_bbox` with `xmin`, `xmax`, `ymin`, `ymax`, or `chunk_id_below` with `index` |
| `summarise` | `zwbin`, `iwbin`, `filter`, [`metrics`] |
| `transform_with` | `connect`, `operator`, `bilinear`, `store_in_attribute` |
| `triangulate` | `max_edge`, `filter`, `output`, `use_attribute` |
| `write_cog` | `connect`, `output`, `resampling` |
| `write_las` | `output`, `filter`, `keep_buffer`, [`version`], [`pdrf`]; for COPC: [`density`], [`max_depth`] |
| `write_lax` | `embedded`, `overwrite` |
| `write_pcd` | `output`, `binary` |
| `write_vpc` | `output`, `absolute_path`, `use_gpstime` |
