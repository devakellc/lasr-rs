# lasr-rs benchmarks

Measurements that a work package of the [plan](plan.md) records (plan 2.1),
with the machine, the data and the commands. Numbers are wall time on one
machine; compare them only with numbers taken the same way.

## P0-4 and P0-5: LAZ decoding and column layout

Measured on 2026-12-11 in one complete run of `spikes/run.sh` from commit
`d0c87d6`, 15:29 to 16:24. Its output is committed as
[spikes/results/p0-4-5.log](../spikes/results/p0-4-5.log); every number
below is computed from it by `spikes/tables.py`. Each table names its
argument: `python3 spikes/tables.py spikes/results/p0-4-5.log NAME` prints
table `NAME`. The programs are in [spikes](../spikes/Cargo.toml), a Cargo package
outside the workspace: throwaway code, whose numbers and method are what
matter.

### Machine

| | |
|---|---|
| CPU | Intel Core i9-14900K: 8 performance cores with 2 threads each (logical CPUs 0 to 15, CPU 0 and 1 on the same core), 16 efficiency cores (16 to 31) |
| State of the CPU | Logical CPUs 4 and 5, the third performance core, were offline: the performance cores offered 14 logical CPUs on 7 cores. Turbo on, `intel_pstate` governor `powersave` with energy preference `performance`; maximum 5.7 GHz, 6.0 GHz on CPUs 6 and 7 |
| Memory | 64 GB |
| System | Ubuntu 24.04.5, Linux 7.0.0-44-generic, transparent huge pages on `madvise` |
| Load | Shared machine: other jobs ran on the performance cores during the whole run (C++ builds and Python processes). The load average at the start of the series went from 4.5 to 19.0 (table `loads` of the log). Each series starts with the busy share of CPUs 0 to 15 over one second; the efficiency cores were mostly idle |

Every timed run is pinned with `taskset`, lasR and Rust on the same sets:

| Threads | CPUs | Cores | Note |
|---|---|---|---|
| 1 | 0 | 1 | |
| 4 | 0,2,6,8 | 4 | 0,2,4,6 was asked for; 4 is offline |
| 8 | 0-2,6,8,10,12,14 | 7 | Two threads on core 0: only 7 performance cores are online |
| 16 | 0-15 | 7 | 14 online logical CPUs. lasR caps its threads to the CPUs it may use and runs 14 (it warns); `laz` runs 16, and 14 as an extra column |

### Data

| | |
|---|---|
| File | `/home/alex/projects/lasr-rs-data/benchmark/USGS_LPC_CA_NorthCoastRanges_B23_502378.laz`, the first benchmark tile of plan 2.3, on an internal disk; the same bytes as `/mnt/external/lasR/benchmarks/copc/data/input.laz` |
| Size | 228,213,464 bytes |
| SHA-256 | `67f01dbd10aaf92f88b7c905e021e7c75fbc5192dbc7d7505109ddcf7718b60c` |
| Points | 45,243,335 |
| Format | LAS 1.4, point format 6, 30-byte records, no extra bytes; scale 0.01, offset 0; X 502,500.01 to 503,500, Y 4,378,000 to 4,378,999.99 |
| Compression | LASzip 3.4 revision 3 ("by laszip of LAStools (221128)"), layered chunked compressor, item `Point14` version 3, fixed chunks of 50,000 points: 905 chunks |

For the run the file was copied to a memory file system,
`/dev/shm/lasr-rs-bench/input.laz` (same SHA-256), and LAStools `las2las`
wrote its decompressed copy next to it, `input.las`: the reference records
every decoder is checked against. The Rust programs read the whole file
into memory before timing; lasR and LAStools read it from the memory file
system. Both copies were deleted after the run.

### Software and how the references were built

| | |
|---|---|
| Rust | 1.100.1; `laz` 0.14.0 with its `parallel` feature, `rayon` 1.12.0 (`rayon-core` 1.13.0); the rest in `spikes/Cargo.lock` |
| Rust builds | The default `release` profile (opt-level 3, no link-time optimisation, 16 codegen units), baseline x86-64 target, for every table unless named. As references: profile `release-lto` (fat LTO, 1 codegen unit), and `release` with `RUSTFLAGS="-C target-cpu=x86-64-v3"` ("v3") |
| lasR | 0.23.0 from `git -C ~/projects/lasR archive origin/devel`, which is the reference commit `d106d8a45ef7`, installed with `R CMD INSTALL -l <private library>` (R 4.3.3, GCC 13.3.0, GDAL 3.8.4). Every source file, the vendored LASzip and LASlib included, is compiled with R's flags and lasR's Makevars: `-std=gnu++17 -fopenmp -fpic -g -O2 -fno-omit-frame-pointer -mno-omit-leaf-frame-pointer -fstack-protector-strong -fstack-clash-protection -Wformat -Werror=format-security -fcf-protection -Wdate-time -D_FORTIFY_SOURCE=3 -DNDEBUG -DUSING_R -DUSING_GDAL -DHAVE_PROJ_H` (plus `-ffile-prefix-map` and `-I` options). The link line carries `-flto=auto -ffat-lto-objects` from R, but no object is compiled with `-flto`, so nothing is optimised at link time |
| LAStools | `laszip` and `las2las` version 260326 from `git archive c46290ec393c` of a clone of github.com/LAStools/LAStools, built with its CMake files and no build type (`cmake -S <source> -B <build>`, then `cmake --build <build> --target laszip las2las`), which compiles with `-std=gnu++17 -O3 -Wall -Wno-strict-aliasing -Wno-unknown-pragmas -DNDEBUG -fPIC`: a reference for LASzip outside lasR, and the writer of the reference records |
| PDAL | 2.9.0, as installed on the machine (`/usr/local/bin/pdal`), for the checks only |

### What is timed

The Rust programs read the file into memory, parse the header and the chunk
table, then run each variant once untimed and 7 rounds in which each variant
runs once: the variants compared are interleaved, so that a change of the
load of the machine falls on all of them. Every run, untimed or timed, is
checked against the reference after it (see Correctness). The tables give
the median of the 7 runs and, in parentheses, the best, as millions of
points per second (45,243,335 points divided by the wall time); ratios are
taken per round, between variants that ran in the same round.

P0-4, `spikes/src/bin/decode.rs`:

- **sequential**: the sequential decompressor of `laz`
  (`LasZipDecompressor::decompress_many`) over the whole file, into one
  buffer of LAS records;
- **chunks**: each LAZ chunk decoded from its byte range into its part of
  that buffer, the chunks spread over a rayon pool of N threads (IO-29),
  with `laz::par_decompress_selective` on a table of one chunk;
- **direct**: the same with the public record decompressor of `laz`,
  `laz::record::LayeredPointRecordDecompressor` with `set_fields_from`,
  `set_selection` and `decompress_many`, on a `Cursor<&[u8]>` over the
  bytes of the chunk; **direct, loop**: the chunks one after the other on
  the calling thread, without rayon;
- **load**: as direct, each chunk decoded into a scratch buffer of its
  thread and unpacked into one column per attribute of DM-2 (`X`, `Y`, `Z`
  as `i32`, the six flags in one `u8`): 32 bytes per point. Allocating the
  columns is timed, as lasR allocates its point cloud inside `exec()`.
  Freeing them is not; its time is reported apart;
- **Z + classification**: the same with
  `DecompressionSelection::base().decompress_z().decompress_classification()`:
  X, Y, the return numbers and the scanner channel are always decoded
  (IO-30). Its load makes and fills only the columns it decodes: X, Y, Z,
  return number, number of returns, scanner channel and classification,
  16 bytes per point.

Before each run of a mode that writes records, the buffer is filled with a
sentinel, which also touches its pages before timing.

lasR, `spikes/lasr/decode.R`, one R process per thread setting, timed with
`system.time(exec(...))` inside R. Each pipeline first runs once, untimed,
on lasR's small example file of format 6 (`las14_pdrf6.laz`), which loads
and starts what the first `exec()` of a process starts; then once untimed
on the tile, then 7 rounds:

- **`reader() + nothing(read = TRUE)`**: the stage needs the points and does
  not stream, so lasR loads the whole file. With one thread LASzip decodes
  point by point into a `LASpoint`, and lasR converts each point into its
  35-byte record through one accessor per attribute (`LASio::read_point`),
  then tests the point against the filter and the buffer, updates the
  progress and copies the record into the point cloud
  (`LASRlasreader::process`, `PointCloud::add_point`); after the last
  point it reads every point once more for the bounding box
  (`PointCloud::update_header`). With more threads `LazBlocks` decodes
  blocks of whole chunks and converts the points on worker threads, and
  the main thread does the rest;
- **`reader() + nothing(stream = TRUE)`**: every point is decoded and
  converted, one at a time, and none is kept;
- **`reader() + summarise()`**: streams, and counts per point.

P0-5, `spikes/src/bin/layout.rs`, on the points decoded once, untimed:

- **unpack**: LAS records into the DM-2 columns, for format 6 and for
  format 7 (each record followed by a synthetic RGB), into columns allocated
  once and filled with a sentinel before each run; pieces of 65,536 points
  on the pool;
- **highest Z per 1 m cell**: the grid of DM-28 over the header bounds
  (1,001 by 1,000 cells), the cell of DM-29, an `f32` raster. Each thread of
  the pool takes pieces of 65,536 points from a shared counter into its own
  raster; the rasters are then merged, cell range by cell range, in
  parallel. Making the rasters and merging them is timed. The kernels:
  - `i32` columns converted to `f64` per point; `f64` columns (computed
    before timing as `offset + scale × stored`); lasR's packed 35-byte
    records with `X`, `Y`, `Z` read as `i32` at their offsets per point;
    all three with lasR's `floor_snapped`, whose `round` and `floor` are,
    in the default build, calls to software routines linked into the
    program (no C mathematics library is linked);
  - the same `i32` and `f64` columns with an inline `floor_snapped`: a
    truncating conversion, and one comparison of `(f + 1) - q` with 1e-6,
    `f` the floor of `q`. It takes the decisions of lasR's function: both
    compare the same difference with 1e-6 when `q` is more than half a cell
    above `f`, and return `f` otherwise;
  - **Z as integer**: `i32` columns with X and Y converted per point and Z
    compared as the stored integer, converted once per cell at the end;
  - **integer cell**: `i32` columns with the cell also computed on the
    stored integers, no conversion per point, under the conditions given
    below;
- **condition**: `Classification == 2` into a bit mask, 64 points per word,
  on the `u8` column and on the packed records.

The kernels that keep Z as an integer use `i64` cells, so that the mark of
an empty cell is outside the values a point can have.

#### The integer cell (DM-16)

With `s` the scale, `k` the cell size in units of the scale, and X0 and Y1
the west and north edges in stored units, the column is `(X - X0) / k` and
the row `(Y1 - Y) / k` in integer division. `IntegerGrid::new` takes this
path when, with fl() the rounding of `f64`:

- X and Y have the same scale `s`;
- `k = round(res / s)` is from 1 to 500,000 and `res` is within one ulp of
  `fl(k × s)` (`fl(70 × 0.01)` is one ulp above `fl(0.7)`, for example);
- each edge is within 4 ulps of `fl(offset + fl(s × n))`, `n` its nearest
  whole number of units, which must fit in `i32` (lasR's aligned east edge
  of a 0.1 m grid, 503,500.09999999997672, is one ulp below
  `fl(0.01 × 50350010)`, for example); the edges are `ncols × k` and
  `nrows × k` units apart;
- the bound E below is at most 5e-7, half the 1e-6 of lasR's snap.

The bound, per axis. lasR computes `x = fl(o + fl(s × X))`, then
`q = fl(fl(x - xmin) / res)`; the exact value is q* = (X - X0) / k. With
u = 2⁻⁵³, M the largest |edge| and D the largest |edge - offset| of the
axis, N its number of cells, d_e the measured distance of an edge to
`fl(o + fl(s × n))` and d_r = |res - fl(k × s)|:

- x is within u(D + M) of o + sX: the product is at most D in size, the
  sum at most M;
- xmin is within d_e + u(D + M) of o + sX0;
- `res = k × s × (1 + ρ)` with |ρ| ≤ d_r / res + u;
- the subtraction and the division add u|q| each, and |q| < N.

So |q - q*| ≤ E = (2u(D + M) + d_e) / res + N × (d_r / res + 3u), which the
program computes with 1 % more. The magnitude enters as D + M, not as
|edge| + |offset|: with the offset at the data, D is the size of the tile.
With E ≤ 5e-7, for a point strictly inside the grid (X0 < X < X1):

- x - xmin ≥ s - E × res > 0 and xmax - x > 0, since E × k ≤ 0.25: lasR
  finds the point inside and off its edges, so neither the `x == xmax` nor
  the `y == ymin` clamp applies;
- q* is a whole number, which lasR's snap returns, or at least
  1/k ≥ 2e-6 from one; lasR's q, within 5e-7 of q*, is then more than 1e-6
  from any whole number and its floor is the floor of q*: a point on a cell
  line goes east or south, as DM-29 says;
- q < N, so the clamp of the last column or row does not apply either.

On and beyond the outer edges lasR compares coordinates exactly and a
rounded coordinate may fall on either side, so a point there takes lasR's
formula. When a condition fails the kernel must convert per point.

Which resolutions take the path on this tile (its bounds, three scales and
three offsets), each accepted grid checked against lasR's formula on 20,000
random points and on every kind of line and edge, table `p05-grids`:

| Scale | Offset | Accepted (m) | Refused (m, reason) | Accepted, not exact |
|---|---|---|---|---|
| 0.01 | zero | 0.01, 0.05, 0.1, 0.15, 0.2, 0.25, 0.3, 0.35, 0.4, 0.45, 0.5, 0.55, 0.6, 0.65, 0.7, 0.75, 0.8, 0.9, 1, 1.5, 2, 2.5, 3, 5, 7, 10, 20 | 0.001 NotWholeUnits, 0.005 NotWholeUnits, 0.025 NotWholeUnits, 0.125 NotWholeUnits, 0.333 NotWholeUnits | 11 |
| 0.01 | data-minimum | 0.01, 0.05, 0.1, 0.15, 0.2, 0.25, 0.3, 0.35, 0.4, 0.45, 0.5, 0.55, 0.6, 0.65, 0.7, 0.75, 0.8, 0.9, 1, 1.5, 2, 2.5, 3, 5, 7, 10, 20 | 0.001 NotWholeUnits, 0.005 NotWholeUnits, 0.025 NotWholeUnits, 0.125 NotWholeUnits, 0.333 NotWholeUnits | 11 |
| 0.01 | typed-decimal | 0.01, 0.05, 0.1, 0.15, 0.2, 0.25, 0.3, 0.35, 0.4, 0.45, 0.5, 0.55, 0.6, 0.65, 0.7, 0.75, 0.8, 0.9, 1, 1.5, 2, 2.5, 3, 5, 7, 10, 20 | 0.001 NotWholeUnits, 0.005 NotWholeUnits, 0.025 NotWholeUnits, 0.125 NotWholeUnits, 0.333 NotWholeUnits | 11 |
| 0.001 | zero | none | all 32, EdgeOutOfRange | 0 |
| 0.001 | data-minimum | 0.005, 0.01, 0.025, 0.05, 0.1, 0.125, 0.15, 0.2, 0.25, 0.3, 0.333, 0.35, 0.4, 0.45, 0.5, 0.55, 0.6, 0.65, 0.7, 0.75, 0.8, 0.9, 1, 1.5, 2, 2.5, 3, 5, 7, 10, 20 | 0.001 ErrorBound | 12 |
| 0.001 | typed-decimal | 0.005, 0.01, 0.025, 0.05, 0.1, 0.125, 0.15, 0.2, 0.25, 0.3, 0.333, 0.35, 0.4, 0.45, 0.5, 0.55, 0.6, 0.65, 0.7, 0.75, 0.8, 0.9, 1, 1.5, 2, 2.5, 3, 5, 7, 10, 20 | 0.001 ErrorBound | 13 |
| 0.0001 | zero | none | all 32, EdgeOutOfRange | 0 |
| 0.0001 | data-minimum | 0.005, 0.01, 0.025, 0.05, 0.1, 0.125, 0.15, 0.2, 0.25, 0.3, 0.333, 0.35, 0.4, 0.45, 0.5, 0.55, 0.6, 0.65, 0.7, 0.75, 0.8, 0.9, 1, 1.5, 2, 2.5, 3, 5, 7, 10, 20 | 0.001 ErrorBound | 12 |
| 0.0001 | typed-decimal | 0.005, 0.01, 0.025, 0.05, 0.1, 0.125, 0.15, 0.2, 0.25, 0.3, 0.333, 0.35, 0.4, 0.45, 0.5, 0.55, 0.6, 0.65, 0.7, 0.75, 0.8, 0.9, 1, 1.5, 2, 2.5, 3, 5, 7, 10, 20 | 0.001 ErrorBound | 13 |

In short: at scale 0.01 every resolution that is a whole number of
centimetres takes the path, 0.1 m included, whatever the offset; at scales
0.001 and 0.0001, with the offset at or near the data, every whole number
of the unit from 5 mm, 0.125 m and 0.333 m included; 1 mm cells at these
coordinates exceed the bound. A resolution that is not a whole number of
units (0.125 m or 0.333 m at scale 0.01) does not take the path, nor a grid
whose edges in units do not fit in `i32`, where no point could be stored
anyway (offset 0 at scales 0.001 and 0.0001 for Y around 4,378,000).

### Paired rounds and their biases

The single-thread comparisons of P0-4 are also measured in paired rounds:
each round runs, on CPU 0, a `laz` process (sequential decompressor, then
load), an R process (`read`, then `stream`) and LAStools `laszip -dry`, one
after the other, each without an untimed run on the tile, so that each
round gives the speed ratios under one load. The tables give the median of
the 7 per-round ratios. What remains cold in a round:

- the `laz` process fills its record buffer with the sentinel before the
  run, so the first touch of its pages is not timed; its load allocates
  its columns inside the run, as lasR does;
- the R process runs each pipeline once on the small example file first,
  so library loading and the start of OpenMP are not timed; its first run
  on the tile still makes its first large allocation inside the timing;
- for LAStools the time is laszip's own figure for its read loop (`needed
  ... secs`), which leaves out the start of the process, the opening of the
  file and the exit; the wall time of the whole process is in the log too,
  and the table gives the ratio with both.

### Correctness

From the checks of the run (table `checks`):

- **Every run is checked.** In all 181 result lines of the log, every run,
  untimed and timed, was checked (the script requires it). Before a run the
  record buffer is filled with a sentinel; after it, the records are
  compared with the reference written by LAStools `las2las`: every byte
  when all attributes are decoded (a digest of the 1.36 GB of records,
  `632262181c72e2b9`), the decoded fields otherwise (X, Y, Z, the return
  numbers, the scanner channel and the classification). The columns of a
  load are packed back into records to be compared. A decoder that does
  nothing is stopped by these checks: the run starts with that self-test,
  which passes only when the program stops on the check of the records.
- So every `laz` path (sequential, per chunk through either function, on a
  pool or not, loads) gives the records LAStools gives, byte for byte, with
  all attributes; and the decoded fields with Z and classification only.
- The reference itself: 45,243,335 points; sums of the stored integers
  X = 2,275,817,981,736,912, Y = 19,809,897,841,194,231,
  Z = 7,626,721,597,876; points per class 1: 29,982,925; 2: 15,258,972;
  7: 69; 18: 1,369.
- lasR agrees. `summarise()` gives 45,243,335 points and the same counts
  per class. A `callback()` that sums the coordinates lasR hands to R gives
  X 22,758,179,817,369.125, Y 198,098,978,411,942.34, Z 76,267,215,978.76;
  the exact sums are 22,758,179,817,369.12, 198,098,978,411,942.31 and
  76,267,215,978.76: lasR is within one unit in the last place of a
  `double`.
- PDAL's averages (10 significant digits) are X 503,017.2912,
  Y 4,378,522.901, Z 1,685.71163, classification 1.337788074; the exact
  means are 503,017.291218, 4,378,522.900930, 1,685.711630 and
  1.3377880742.
- The lasR pipeline decodes. With `verbose = TRUE` the reader prints
  `Number of point read 45243335`, and with `concurrent_points(4)` also
  `Decoding with 4 threads`. Without reading
  (`reader() + nothing(read = FALSE)`) the run takes 0.001 s, against 27 s,
  under load, with `read = TRUE`. With `concurrent_points(16)` lasR warns
  that only 14 cores are available and uses 14 (the warnings are in the
  log).
- P0-5: every run of every kernel gives the reference raster, bit for bit
  (1,000,048 cells of 1,001,000 filled, highest 1,806.35, digest
  `0f9b3cb931f47e11`), in all 12 series. Every run of a mask equals the
  mask of a plain loop (15,258,972 ones, the count of class 2). Every run
  of an unpack packs back into the records it read.
- P0-5, the cells of the tile: before timing, each of the 12 series computes
  the cell of every point of the file three ways (lasR's formula, the
  inline `floor_snapped`, the integer path) and stops if one differs:
  463,200 points lie on a vertical cell line, 462,608 on a horizontal one
  and 467 on an outer edge; all agree. It also checks 324 synthetic points
  (every pair of coordinates on, just before and just after each outer
  edge, the lines next to it and lines in the middle), 1,999 points on
  inner lines, each of which goes east or south as DM-29 says, and 8 points
  on and just beyond the outer edges. Each grid of table `p05-grids` that
  takes the integer path was checked the same way on 20,000 random points
  and on every pair of coordinates on, just before and just after each
  outer edge, the two lines next to it and a middle line.
- Unit tests of the spikes (`cargo test` in `spikes/`): 24 resolutions
  (0.1, 0.15, 0.3, 0.35, 0.4, 0.45, 0.55, 0.6, 0.65, 0.7, 0.9, 0.2, 0.25,
  0.5, 0.75, 0.8, 1, 1.5, 2, 2.5, 3, 5, 7 and 10 m) take the integer path at
  scales 0.01 and 0.001, with the offset 0, at the data minimum
  (502,500.01, 4,378,000) and typed (502,500.01, 4,378,000.01), on the
  tile's bounds (on its X range for both axes at scale 0.001 and offset 0,
  where its Y does not fit in `i32`), and give lasR's cell on 10,000 random
  points per grid and on the lines and edges above: 1.5 million points. The
  fine grid the first review found (scale 0.0001, cells of 0.1 and 0.2 mm
  near y = 4,378,000, offsets at the data) is refused by the error bound,
  and without it gives other cells than lasR's formula. A point whose
  stored Z is the lowest `i32` keeps its cell in the integer kernels as in
  the `f64` ones; the inline `floor_snapped` takes lasR's decisions near
  whole numbers and halves; the digests do not depend on how the records
  are cut, and columns pack back into their records.

### P0-4 results

Millions of points per second, median of 7 runs (best in parentheses).
"16" is 16 threads on the 14 online logical CPUs of 0-15; lasR, asked for
16, runs 14 decoding threads there. The column 14 is `laz` with 14 threads
on the same CPUs (table `p04-rates`):

| Variant | 1 | 4 | 8 | 16 | 14 |
|---|---|---|---|---|---|
| `laz`, sequential decompressor, all | 3.23 (4.14) |  |  |  |  |
| `laz`, sequential decompressor, Z + classification | 4.96 (6.20) |  |  |  |  |
| `laz`, chunks, all | 3.19 (4.18) | 13.64 (17.14) | 31.34 (32.21) | 31.49 (34.98) | 33.40 (39.25) |
| `laz`, chunks, Z + classification | 5.06 (6.58) | 23.40 (28.04) | 46.03 (49.42) | 58.63 (63.51) | 62.70 (64.83) |
| `laz`, load into columns, all | 3.07 (4.03) | 14.50 (16.66) | 28.74 (30.84) | 33.45 (37.93) | 31.07 (39.03) |
| `laz`, load into pruned columns, Z + classification | 4.80 (6.31) | 22.68 (25.31) | 49.34 (49.50) | 53.62 (60.55) | 59.45 (62.32) |
| lasR, `nothing(read = TRUE)` | 2.16 (2.79) | 10.60 (11.47) | 13.66 (17.88) | 16.87 (19.19) |  |
| lasR, `nothing(stream = TRUE)` | 2.25 (2.90) | 10.55 (12.63) | 19.16 (21.85) | 21.88 (22.36) |  |
| lasR, `summarise()` | 1.68 (2.14) | 7.45 (8.19) | 9.00 (9.95) | 8.99 (9.36) |  |

The single-thread series of `laz` (15:32) and lasR (15:42) ran under
time-sharing: the `laz` threads waited 3.4 s for a CPU in a 14 s run. Their
rates understate both programs; for one thread, use the paired rounds
below and the CPU times.

Wall time, median, with the CPU time summed over the threads; then the CPU
time of lasR's main thread; then the time to free the columns of a load,
which the load's time does not include (table `p04-times`):

| Variant | 1 | 4 | 8 | 16 |
|---|---|---|---|---|
| `laz`, chunks, all | 14.18 s (CPU 10.8) | 3.32 s (CPU 12.0) | 1.44 s (CPU 11.2) | 1.44 s (CPU 16.3) |
| `laz`, load into columns, all | 14.74 s (CPU 11.1) | 3.12 s (CPU 12.3) | 1.57 s (CPU 12.4) | 1.35 s (CPU 15.3) |
| lasR, `nothing(read = TRUE)` | 20.99 s (CPU 16.2) | 4.27 s (CPU 15.3) | 3.31 s (CPU 18.5) | 2.68 s (CPU 21.7) |
| lasR, `nothing(stream = TRUE)` | 20.09 s (CPU 15.6) | 4.29 s (CPU 14.7) | 2.36 s (CPU 16.9) | 2.07 s (CPU 20.8) |

lasR, CPU time of the main thread, median (share of the median wall time):

| Pipeline | 1 | 4 | 8 | 16 |
|---|---|---|---|---|
| lasR, `nothing(read = TRUE)` | 16.26 s (0.77) | 1.94 s (0.46) | 2.33 s (0.70) | 2.40 s (0.90) |
| lasR, `nothing(stream = TRUE)` | 15.67 s (0.78) | 1.26 s (0.29) | 1.48 s (0.63) | 1.57 s (0.76) |
| lasR, `summarise()` | 21.13 s (0.78) | 4.43 s (0.73) | 4.63 s (0.92) | 5.01 s (1.00) |

Freeing the columns of a load, not in its time:

| Variant | Threads | Median |
|---|---|---|
| decode-load-all | 1 | 0.100 s |
| decode-load-zc | 1 | 0.051 s |
| decode-load-all | 4 | 0.067 s |
| decode-load-zc | 4 | 0.028 s |
| decode-load-all | 8 | 0.060 s |
| decode-load-zc | 8 | 0.026 s |
| decode-load-all | 16 | 0.065 s |
| decode-load-zc | 16 | 0.030 s |
| decode-load-all | 14 | 0.069 s |
| decode-load-zc | 14 | 0.031 s |

The paired single-thread rounds: the speed of the first over the speed of
the second, median of the 7 per-round ratios (lowest to highest); then the
time of each program, median and best over the rounds (table
`p04-paired`). LAStools is timed by its own figure for its read loop;
with the wall time of its process the ratio is the same within 0.1 %:

| Pair: speed of the first over the second | Wall time | CPU time | Rounds |
|---|---|---|---|
| `laz` sequential decompressor / LAStools `laszip -dry`, its own time | 1.053 (0.753 to 1.410) | 1.051 (0.753 to 1.409) | 7 |
| `laz` sequential decompressor / LAStools `laszip -dry`, process time | 1.052 (0.753 to 1.410) | 1.051 (0.753 to 1.409) | 7 |
| `laz` load into columns / lasR `nothing(read = TRUE)` | 1.507 (1.355 to 2.271) | 1.507 (1.357 to 2.271) | 7 |
| `laz` sequential decompressor / lasR `nothing(stream = TRUE)` | 1.458 (1.026 to 2.266) | 1.457 (1.025 to 2.263) | 7 |

| Program | Wall, median | Wall, best | CPU, median |
|---|---|---|---|
| decode-seq-all | 9.36 s | 9.23 s | 9.35 s |
| decode-load-all | 9.72 s | 9.54 s | 9.71 s |
| lasr-read | 14.55 s | 14.27 s | 14.55 s |
| lasr-stream | 13.64 s | 13.51 s | 13.64 s |
| laszip-dry | 9.97 s | 9.72 s | 9.95 s |
| laszip-process | 9.96 s | 9.72 s | 9.95 s |

In the first version of this document the paired ratio of the load to
lasR's `read` was 1.64, above the 1.40 of the separate series: each lasR
run of a round was then the first `exec()` of a fresh R process. With the
warm-up on the small file it is 1.51 (1.36 to 2.27 over the rounds); the
separate series, disturbed as said above, give 1.42 in wall time and 1.46
in CPU time (21.0 s and 16.2 s against 14.7 s and 11.1 s).

Separate single-thread series of the references, in a quiet stretch
(16:07 and 16:10, load average about 4) (table `p04-references`):

| Variant, one thread | Wall time, median (best) | CPU time, median |
|---|---|---|
| LAStools `laszip -dry`, its own time | 9.71 s (9.65 s) | 9.70 s (process) |
| LAStools `laszip -dry`, process time | 9.71 s (9.65 s) |  |
| `laz` `release-lto`, decode-seq-all | 9.11 s (9.06 s) | 9.11 s |
| `laz` `release-lto`, decode-chunks-all | 9.04 s (9.01 s) | 9.04 s |
| `laz` `release-lto`, decode-load-all | 9.48 s (9.41 s) | 9.48 s |

The link-time-optimised build decodes per chunk in 9.04 s, against 9.33 s
for the default build in the series that followed (16:12, as quiet, table
below): 3 %, within what another moment gives.

Decoding one chunk, the two ways, interleaved: wall time, median (best),
and the time over `par_decompress_selective` in the same round
(table `p04-chunkapi`):

| Way | Threads | All | Ratio | Z + classification | Ratio |
|---|---|---|---|---|---|
| `par_decompress_selective`, one-chunk table, on the pool | 1 | 9.325 s (9.160) |  | 6.110 s (5.920) |  |
| record decompressor, on the pool | 1 | 9.181 s (9.134) | 0.997 (0.973 to 1.020) | 5.984 s (5.895) | 1.000 (0.973 to 1.017) |
| record decompressor, plain loop, no rayon | 1 | 9.382 s (9.148) | 1.006 (0.971 to 1.040) | 5.991 s (5.879) | 0.994 (0.966 to 1.050) |
| `par_decompress_selective`, one-chunk table, on the pool | 16 | 1.296 s (1.207) |  | 0.818 s (0.651) |  |
| record decompressor, on the pool | 16 | 1.231 s (1.089) | 0.949 (0.840 to 1.011) | 0.758 s (0.688) | 1.025 (0.772 to 1.291) |

Gain of decoding Z and classification only (QR-2): the time of the mode
decoding everything over the same mode decoding Z and classification, in
the same round; median (lowest to highest) over 7 rounds (table `qr2`):

| Mode | 1 | 4 | 8 | 16 | 14 |
|---|---|---|---|---|---|
| seq | 1.53 (1.49 to 1.58) |  |  |  |  |
| chunks | 1.56 (1.50 to 1.80) | 1.64 (1.38 to 1.97) | 1.48 (1.40 to 1.57) | 1.88 (1.69 to 2.03) | 1.67 (1.56 to 2.22) |
| load | 1.56 (1.53 to 1.62) | 1.57 (1.20 to 1.91) | 1.72 (1.55 to 1.90) | 1.56 (1.42 to 1.67) | 1.85 (1.20 to 2.01) |
| direct (series of the single-chunk decoders) | 1.56 (1.47 to 1.57) |  |  | 1.58 (1.26 to 1.84) |  |

### P0-5 results

Three series per build and thread count. Times are the median of the three
series medians, then the rate and, in parentheses, the rate of the best
run; rates in millions of points per second.

Unpacking LAS records into DM-2 columns (table `p05-unpack`):

| Records | 1 thread | 16 threads | 1 thread, v3 | 16 threads, v3 |
|---|---|---|---|---|
| Format 6, 30 bytes | 0.155 s, 291 (293) | 0.053 s, 860 (868) | 0.094 s, 481 (494) | 0.052 s, 863 (872) |
| Format 7, 36 bytes | 0.200 s, 226 (228) | 0.062 s, 724 (731) | 0.200 s, 227 (228) | 0.062 s, 725 (731) |

Highest Z per 1 m cell (1,001,000 cells), making and merging the
per-thread rasters included (table `p05-kernels`):

| Layout | 1 thread | 16 threads | 1 thread, v3 | 16 threads, v3 |
|---|---|---|---|---|
| `i32` columns, converted per point | 0.515 s, 88 (88) | 0.069 s, 656 (677) | 0.285 s, 159 (160) | 0.042 s, 1,088 (1,117) |
| `f64` columns | 0.456 s, 99 (101) | 0.071 s, 638 (729) | 0.241 s, 188 (190) | 0.034 s, 1,339 (1,379) |
| lasR's packed records | 0.498 s, 91 (92) | 0.074 s, 608 (716) | 0.292 s, 155 (157) | 0.040 s, 1,137 (1,184) |
| `i32` columns, Z as integer | 0.501 s, 90 (91) | 0.076 s, 592 (676) | 0.265 s, 171 (172) | 0.040 s, 1,137 (1,175) |
| `i32` columns, converted per point, inline rounding | 0.306 s, 148 (148) | 0.044 s, 1,031 (1,093) | 0.328 s, 138 (139) | 0.045 s, 997 (1,038) |
| `f64` columns, inline rounding | 0.265 s, 171 (171) | 0.035 s, 1,296 (1,323) | 0.258 s, 175 (177) | 0.035 s, 1,274 (1,300) |
| `i32` columns, integer cell | 0.136 s, 332 (337) | 0.022 s, 2,038 (2,154) | 0.136 s, 333 (335) | 0.022 s, 2,075 (2,154) |

Merging the 16 rasters alone, median of the three series: 0.8 ms

Time of a kernel over the time of another in the same round, median of the
21 rounds of the three series (first to third quartile)
(table `p05-ratios`):

| Ratio of times | 1 thread | 16 threads | 1 thread, v3 | 16 threads, v3 |
|---|---|---|---|---|
| `i32` converted / `f64` | 1.130 (1.124 to 1.137) | 1.062 (1.045 to 1.078) | 1.185 (1.173 to 1.188) | 1.239 (1.217 to 1.246) |
| lasR packed / `f64` | 1.090 (1.088 to 1.095) | 1.036 (1.018 to 1.048) | 1.209 (1.200 to 1.214) | 1.184 (1.179 to 1.195) |
| `i32`, Z as integer / `f64` | 1.104 (1.097 to 1.114) | 1.074 (1.062 to 1.089) | 1.100 (1.097 to 1.104) | 1.184 (1.168 to 1.213) |
| `i32`, integer cell / `f64` | 0.298 (0.295 to 0.302) | 0.335 (0.322 to 0.342) | 0.565 (0.559 to 0.569) | 0.642 (0.635 to 0.666) |
| `i32` converted / `f64`, both inline rounding | 1.157 (1.153 to 1.162) | 1.210 (1.198 to 1.215) | 1.275 (1.272 to 1.283) | 1.256 (1.233 to 1.284) |
| `i32`, integer cell / `f64`, inline rounding | 0.511 (0.510 to 0.515) | 0.614 (0.604 to 0.619) | 0.529 (0.528 to 0.531) | 0.610 (0.592 to 0.618) |

Median of the 21 rounds of the three series (first to third quartile).

In the default build, lasR's `floor_snapped` calls the out-of-line `round`
and `floor` routines four times per point; inline, the `f64` kernel takes
0.58 of the time. With x86-64-v3, `round` and `floor` compile to
instructions and the inline variant is no faster. The integer cell needs
neither the conversion nor the rounding, so it takes the same time in both
builds.

`Classification == 2` into a bit mask (table `p05-masks`):

| Data | 1 thread | 16 threads | 1 thread, v3 | 16 threads, v3 |
|---|---|---|---|---|
| `u8` column | 0.021 s, 2,114 (2,124) | 0.004 s, 12,568 (14,139) | 0.006 s, 8,079 (8,378) | 0.001 s, 50,270 (56,554) |
| lasR's packed records | 0.065 s, 695 (698) | 0.019 s, 2,407 (2,459) | 0.053 s, 859 (868) | 0.019 s, 2,332 (2,394) |

Bytes per point (table `p05-bytes`):

| Layout | Format 6, all | Format 7, all | X, Y, Z, classification |
|---|---|---|---|
| columns-i32 | 32 | 38 | 13 |
| columns-i32-pruned | 16 | 16 | 13 |
| columns-f64 | 44 | 50 | 25 |
| lasr-packed | 35 | 41 | 35 |
| las-records | 30 | 36 | 30 |

`columns-i32-pruned` are the columns of a load of Z and classification
only. lasR's records are 1 byte of internal flags, X, Y, Z as `i32`,
intensity, return number, number of returns, classification, user data,
point source, scan angle as `f32`, scanner channel, GPS time, and one byte
for the six flag bits; RGB adds 6 bytes (`LASio.cpp`, `PointSchema.cpp` at
the reference commit). The DM-2 columns do not count the `buffered` bit of
DM-8.

### What the `laz` crate does and does not do (IO-28 to IO-31)

- IO-28: `laz` 0.14.0 decodes the file, sequentially and per chunk, into
  the same records as LAStools.
- IO-29: one chunk can be decoded on its own, from its own bytes, with the
  public `laz::record` module: `LayeredPointRecordDecompressor` on a
  `Cursor<&[u8]>` over the chunk, then the `RecordDecompressor` methods
  `set_fields_from(vlr.items())`, `set_selection(...)` and
  `decompress_many(...)`. It involves no rayon. The decompressor follows
  the LAZ item version, not the point format: versions 1 and 2 are
  point-wise (`SequentialPointRecordDecompressor`), 3 and 4 layered. Only
  the helper of `laz` that picks one is private. The first version of this
  document said that no public function decodes one chunk: that was wrong.
  Its output is checked (above), and it runs at the speed of
  `par_decompress_selective` on a one-chunk table, which builds the same
  decompressor: that last point is read from the source of `laz`, not
  measured.
- IO-29, the point count: for fixed-size chunks `ChunkTable::read_from`
  gives the chunk size as the count of the last chunk, as its documentation
  says; the reader derives it from the header, as IO-29 requires. The
  layered decompressor reads the point count stored at the start of each
  chunk and discards it (`record.rs`), so a wrong derived count is not
  detected by `laz`: it decodes as many points as it is asked for.
- IO-30: selective decoding gives the same X, Y, Z, classification, return
  numbers and scanner channel. The fields it skips are not zeroed: shown by
  the program on the second chunk of the tile, every record of the chunk
  holds the value of the first point of the chunk in intensity, the flag
  bits, user data, scan angle, point source and GPS time, while the true
  values differ for 49,974 of the 50,000 points in intensity, for example.
  The byte that holds the flag bits also holds the scanner channel, which
  is decoded. The engine must not expose an attribute it did not decode.
- Not tested here: variable-size chunks (COPC), RGB, NIR and extra-byte
  layers in a real file, point formats below 6, and the writer (IO-31).

### Outcomes

**P0-4 rule: `laz` at 80 % or more of LASzip's single-thread decoding
speed. Yes, at about the same speed.** The rule is about the decoder, so
the pair is decoder against decoder: the sequential decompressor of `laz`
on all attributes against LAStools `laszip -dry`, which reads every point
through LASzip and does nothing else. In the paired rounds `laz` runs at
**1.05 times** LASzip's speed (wall time; 1.05 in CPU time too); its
lowest round is 0.75, below the threshold, its highest 1.41: single rounds
on this shared machine move by a quarter either way. In the quiet stretch
of the run, `laszip -dry` took 9.71 s (16:10) and `laz` 9.33 s per chunk
(16:12). A confirmation on a quiet machine is worth having. LAStools'
LASzip is not lasR's copy of it: it is built with `-O3`, lasR's with `-O2`
and R's hardening flags.

**QR-1 baseline: loading the tile.** `laz` loading the file into DM-2
columns runs at **1.51 times** lasR's `reader() + nothing(read = TRUE)` on
one thread (paired rounds; lowest round 1.36). With threads, `laz` per
chunk reaches 31 to 33 million points per second from 8 to 16 threads, and
the load 29 to 33; lasR's `read` reaches 16.9 at 16 threads, 5.4 times the
3.11 of its paired one-thread time. At 8 and 16 threads lasR's main thread
is busy 70 and 90 % of the wall time of `read`, and 92 and 100 % of that of
`summarise`: consistent with its main thread, which copies every point
into the cloud, being the limit, though this run does not prove it.

**P0-5 rule: `i32` kernel within 10 % of the `f64` kernel.** The evidence,
per kernel, as time of the `i32` kernel over the `f64` one in the same
round (median of 21 rounds, quartiles):

- converting X, Y and Z per point, both with lasR's rounding, default build:
  1.130 at 1 thread (1.124 to 1.137) and 1.062 at 16 (1.045 to 1.078). In
  this run the quartiles are above 1.10 at 1 thread and below it at 16; in
  the previous run of the same day (commit `36161c4`, whose log is in the
  history of this branch) they straddled it at both (1.089 to 1.151 and
  1.021 to 1.126). **At the threshold: not decided on this machine**;
- the same with the x86-64-v3 build: 1.185 and 1.239: a clear no;
- the same with the inline rounding, which an engine would use: 1.157 and
  1.210 (default build), 1.275 and 1.256 (x86-64-v3): no;
- the integer cell, where its conditions hold (table `p05-grids`): 0.511
  and 0.614 of the time of `f64` columns with the inline rounding (default
  build), 0.529 and 0.610 (x86-64-v3): `i32` is 1.6 to 2 times as fast.
  Against lasR's rounding it is 0.298 and 0.335 (default) and 0.565 and
  0.642 (x86-64-v3), but most of that gap is the rounding, not the layout.

So where the integer path applies, `i32` costs nothing and saves time;
where it does not, converting per point costs 6 to 24 % with lasR's
rounding and 16 to 28 % with the inline rounding an engine would use (the
medians above, both builds and thread counts). `i32` also uses 32 bytes per
point against 44, and 13 against 25 for X, Y, Z and classification. The
decision on D9 belongs to the specification.

One known limit of the program: its test of the edges scales with the edge,
not with the offset, so a grid whose offset is far from the data (9e6 at
scale 0.01, for example) is refused although it qualifies. Realistic offsets
are not affected, and the result is never wrong. The engine's version of the
test (work package P1-1) scales with the offset.

**QR-2: 1.5 times faster when decoding Z and classification only.**

- Decoding alone, per chunk: met at 1, 4, 14 and 16 threads (medians 1.56
  to 1.88), not at 8 (1.48, rounds 1.40 to 1.57); single rounds go down to
  1.38. The record decompressor in the quieter series of the single-chunk
  decoders: 1.56 and 1.58. Met with a small margin, and not in every
  series.
- The sequential decompressor: 1.53 (1.49 to 1.58): at the threshold.
- A load into columns that makes and fills only the decoded columns (16
  bytes per point): medians 1.56 to 1.85, single rounds down to 1.20: met
  as medians, with the same caveat.

### Not like for like

- The P0-4 rule pair: LAStools' LASzip, built with `-O3`, is not lasR's
  copy, built with `-O2` and R's hardening flags. Its time is laszip's own
  figure for its read loop, from a file in memory, while `laz` decodes from
  memory; with the wall time of the laszip process instead, which adds its
  start, the opening of the file and its exit, the ratio is the same within
  0.1 % in this run (1.052 against 1.053): the two times differ by -0.006 to
  0.014 s, the process time being given to 0.01 s.
- lasR's `nothing(read = TRUE)` does more per point than decoding: it
  converts each attribute into its record through an accessor (with
  rounding and clamping), tests the point against the filter and the
  buffer, updates the progress, copies the record into the cloud, and
  reads every point again for the bounding box. The `laz` load decodes and
  unpacks into columns. Its free is not timed (0.06 to 0.10 s, table
  above); lasR's is.
- lasR at "16" runs 14 decoding threads and its main thread; `laz` runs 16
  threads. The 14-thread column of `laz` is the closer comparison there.
- lasR reads the file from the memory file system through its own I/O; the
  Rust programs read it into memory before timing.
- With threads, lasR's `read` decodes on worker threads and stores on the
  main thread, so its CPU set holds one thread more than it has CPUs.

### Commands

`RLIB` (the private R library), `LASTOOLS` (the directory of `laszip64` and
`las2las64`) and `FILE` must be absolute paths: `run.sh` works in its own
directory. lasR and LAStools as built here:

```sh
REF=/home/alex/projects/lasr-rs-data/ref
mkdir -p $REF/src/lasR-d106d8a4 $REF/src/LAStools-c46290e $REF/rlib
git -C ~/projects/lasR archive d106d8a45ef7 |
    tar -x -C $REF/src/lasR-d106d8a4
R CMD INSTALL -l $REF/rlib $REF/src/lasR-d106d8a4
git -C ~/src/LAStools archive c46290ec393c |
    tar -x -C $REF/src/LAStools-c46290e
cmake -S $REF/src/LAStools-c46290e -B $REF/build/LAStools-c46290e
cmake --build $REF/build/LAStools-c46290e --target laszip las2las
```

The data, on a memory file system:

```sh
TILE=USGS_LPC_CA_NorthCoastRanges_B23_502378.laz
mkdir -p /dev/shm/lasr-rs-bench
cp /home/alex/projects/lasr-rs-data/benchmark/$TILE \
    /dev/shm/lasr-rs-bench/input.laz
```

The complete run (about 75 minutes), then the tables:

```sh
spikes/run.sh /dev/shm/lasr-rs-bench/input.laz $REF/rlib \
    $REF/src/LAStools-c46290e/bin64 7 > spikes/results/p0-4-5.log 2>&1
python3 spikes/tables.py spikes/results/p0-4-5.log all
```

`PARTS` selects some of the parts `setup`, `checks`, `p04`, `chunkapi` and
`p05` (`setup` builds the programs and writes the reference records, which
the others need). The series of one thread, for example, are:

```sh
cd spikes
F=/dev/shm/lasr-rs-bench/input.laz
taskset -c 0 target/release/decode $F --reference ${F%.laz}.las \
    --threads 1 --reps 7
taskset -c 0 Rscript lasr/decode.R $REF/rlib $F 1 7
taskset -c 0 target/release/layout $F --threads 1 --reps 7
```

and the checks of lasR and PDAL, from the same directory:

```sh
taskset -c 0,2,6,8 Rscript lasr/check.R $REF/rlib $F
pdal info --stats $F
```
