# lasr-rs benchmarks

Measurements that a work package of the [plan](plan.md) records (plan 2.1),
with the machine, the data and the commands. Numbers are wall time on one
machine; compare them only with numbers taken the same way.

## P0-4 and P0-5: LAZ decoding and column layout

Measured on 2026-12-11 in one complete run of `spikes/run.sh` from commit
`36161c4`. Its output is committed as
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

With `s` the scale, `k` the cell size in units of the scale, and X0 and Y0
the west and north edges in stored units, the column is `(X - X0) / k` and
the row `(Y0 - Y) / k` in integer division. `IntegerGrid::new` takes this
path only when, exactly:

- X and Y have the same scale `s`;
- `res = fl(k × s)` for a whole number `k` from 1 to 100,000;
- each edge of the grid is `fl(offset + fl(s × n))` for an integer `n` that
  fits in `i32` (tested by computing it, without tolerance), and the edges
  are `ncols × k` and `nrows × k` units apart;
- (largest |edge| + largest |offset|) / res ≤ 2²⁹.

Why that gives lasR's cell for every point strictly inside the grid: with
u = 2⁻⁵³ and A the sum in the last condition, the coordinate lasR computes,
`offset + scale × X`, is within 2uA of its exact value, and so is the edge
it is compared with; the subtraction adds at most 2uA, the division by
`res` u|q|, and `res = fl(k × s)` u|q| more. With |q| ≤ 2A / res, lasR's
quotient is within 10uA / res of the exact (X - X0) / k, so below 6e-7 when
A / res ≤ 2²⁹. That exact quotient is a whole number or at least
1/k ≥ 1e-5 from one; lasR's `floor_snapped` therefore returns its floor:
a point on a cell line goes east or south, as DM-29 says. On the outer
edges lasR compares coordinates exactly and a rounded coordinate may fall
on either side, so a point on or beyond an outer edge takes lasR's formula.
When a condition fails the kernel must convert per point. The 1 m grid of
this tile with scale 0.01 meets them: k = 100, A / res = 4.4 × 10⁶.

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
- `laszip -dry` times its own read loop, after opening the file.

### Correctness

From the checks of the run (table `checks`):

- **Every run is checked.** All 181 result lines of the log have every run,
  untimed and timed, checked. Before a run the record buffer is filled with
  a sentinel; after it, the records are compared with the reference written
  by LAStools `las2las`: every byte when all attributes are decoded (a
  digest of the 1.36 GB of records, `632262181c72e2b9`), the decoded fields
  otherwise (X, Y, Z, the return numbers, the scanner channel and the
  classification). The columns of a load are packed back into records to
  be compared. A decoder that does nothing is stopped by these checks: the
  run starts with that self-test.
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
  (`reader() + nothing(read = FALSE)`) the run takes 0.001 s, against 17 s
  with `read = TRUE`. With `concurrent_points(16)` lasR warns that only 14
  cores are available and uses 14 (the warnings are in the log).
- P0-5: every run of every kernel gives the reference raster, bit for bit
  (1,000,048 cells of 1,001,000 filled, highest 1,806.35, digest
  `0f9b3cb931f47e11`), in all 12 series. Every run of a mask equals the
  mask of a plain loop (15,258,972 ones, the count of class 2). Every run
  of an unpack packs back into the records it read.
- P0-5, the cells: before timing, each of the 12 series computes the cell
  of every point of the file three ways (lasR's formula, the inline
  `floor_snapped`, the integer path) and stops if one differs: 463,200
  points lie on a vertical cell line, 462,608 on a horizontal one and 467
  on an outer edge; all agree. It also checks 324 synthetic points (every
  pair of coordinates on, just before and just after each outer edge, the
  lines next to it and lines in the middle), 1,999 points on inner lines,
  each of which goes east or south as DM-29 says, and 8 points on and just
  beyond the outer edges.
- Unit tests of the spikes (`cargo test` in `spikes/`): the fine grid the
  review found (scale 0.0001, cells of 0.1 and 0.2 mm near
  y = 4,378,000) is refused, and without the bound on the span it gives
  other cells than lasR's formula; a grid whose offsets (502,500.01 and
  4,378,000.01) are not exact doubles is accepted and gives lasR's cells;
  a point whose stored Z is the lowest `i32` keeps its cell in the integer
  kernels as in the `f64` ones; the inline `floor_snapped` takes lasR's
  decisions near whole numbers and halves; the digests do not depend on
  how the records are cut, and columns pack back into their records.

### P0-4 results

Millions of points per second, median of 7 runs (best in parentheses).
"16" is 16 threads on the 14 online logical CPUs of 0-15; lasR, asked for
16, runs 14 decoding threads there. The column 14 is `laz` with 14 threads
on the same CPUs (table `p04-rates`):

| Variant | 1 | 4 | 8 | 16 | 14 |
|---|---|---|---|---|---|
| `laz`, sequential decompressor, all | 4.83 (4.94) |  |  |  |  |
| `laz`, sequential decompressor, Z + classification | 7.60 (7.64) |  |  |  |  |
| `laz`, chunks, all | 4.90 (4.92) | 13.42 (17.77) | 25.44 (34.70) | 28.98 (33.17) | 35.29 (37.23) |
| `laz`, chunks, Z + classification | 7.61 (7.66) | 21.38 (27.90) | 45.11 (51.65) | 46.47 (58.82) | 59.36 (64.31) |
| `laz`, load into columns, all | 4.72 (4.79) | 12.32 (17.05) | 24.13 (30.02) | 30.91 (32.85) | 32.80 (38.60) |
| `laz`, load into pruned columns, Z + classification | 7.46 (7.47) | 19.60 (26.22) | 41.82 (45.15) | 44.10 (54.23) | 48.50 (55.23) |
| lasR, `nothing(read = TRUE)` | 3.00 (3.11) | 8.79 (11.49) | 15.35 (16.35) | 15.44 (16.39) |  |
| lasR, `nothing(stream = TRUE)` | 3.07 (3.26) | 11.29 (12.45) | 17.06 (21.40) | 17.35 (19.95) |  |
| lasR, `summarise()` | 2.30 (2.43) | 6.70 (8.57) | 7.86 (9.49) | 8.24 (8.89) |  |

Wall time, median, with the CPU time summed over the threads; then the CPU
time of lasR's main thread; then the time to free the columns of a load,
which the load's time does not include (table `p04-times`):

| Variant | 1 | 4 | 8 | 16 |
|---|---|---|---|---|
| `laz`, chunks, all | 9.24 s (CPU 9.2) | 3.37 s (CPU 13.5) | 1.78 s (CPU 12.2) | 1.56 s (CPU 16.2) |
| `laz`, load into columns, all | 9.58 s (CPU 9.6) | 3.67 s (CPU 13.2) | 1.88 s (CPU 12.4) | 1.46 s (CPU 15.6) |
| lasR, `nothing(read = TRUE)` | 15.07 s (CPU 15.1) | 5.14 s (CPU 17.8) | 2.95 s (CPU 18.6) | 2.93 s (CPU 21.8) |
| lasR, `nothing(stream = TRUE)` | 14.73 s (CPU 14.7) | 4.01 s (CPU 15.3) | 2.65 s (CPU 17.9) | 2.61 s (CPU 21.4) |

lasR, CPU time of the main thread, median (share of the median wall time):

| Pipeline | 1 | 4 | 8 | 16 |
|---|---|---|---|---|
| lasR, `nothing(read = TRUE)` | 15.11 s (1.00) | 2.15 s (0.42) | 2.31 s (0.78) | 2.41 s (0.82) |
| lasR, `nothing(stream = TRUE)` | 14.77 s (1.00) | 1.26 s (0.31) | 1.44 s (0.54) | 1.61 s (0.62) |
| lasR, `summarise()` | 19.73 s (1.00) | 4.46 s (0.66) | 4.50 s (0.78) | 5.47 s (1.00) |

Freeing the columns of a load, not in its time:

| Variant | Threads | Median |
|---|---|---|
| decode-load-all | 1 | 0.064 s |
| decode-load-zc | 1 | 0.028 s |
| decode-load-all | 4 | 0.066 s |
| decode-load-zc | 4 | 0.039 s |
| decode-load-all | 8 | 0.061 s |
| decode-load-zc | 8 | 0.034 s |
| decode-load-all | 16 | 0.082 s |
| decode-load-zc | 16 | 0.036 s |
| decode-load-all | 14 | 0.083 s |
| decode-load-zc | 14 | 0.038 s |

The paired single-thread rounds: the speed of the first over the speed of
the second, median of the 7 per-round ratios (lowest to highest); then the
time of each program, median and best over the rounds (table `p04-paired`):

| Pair: speed of the first over the second | Wall time | CPU time | Rounds |
|---|---|---|---|
| `laz` sequential decompressor / LAStools `laszip -dry` | 1.014 (0.796 to 1.194) | 1.012 (0.795 to 1.193) | 7 |
| `laz` load into columns / lasR `nothing(read = TRUE)` | 1.488 (1.112 to 1.532) | 1.488 (1.112 to 1.532) | 7 |
| `laz` sequential decompressor / lasR `nothing(stream = TRUE)` | 1.412 (1.101 to 1.530) | 1.412 (1.101 to 1.530) | 7 |

| Program | Wall, median | Wall, best | CPU, median |
|---|---|---|---|
| decode-seq-all | 9.81 s | 9.09 s | 9.81 s |
| decode-load-all | 9.87 s | 9.59 s | 9.87 s |
| lasr-read | 14.69 s | 14.24 s | 14.69 s |
| lasr-stream | 13.86 s | 13.36 s | 13.86 s |
| laszip-dry | 10.32 s | 9.68 s | 10.24 s |

In the first version of this document the paired ratio of the load to
lasR's `read` was 1.64, above the 1.40 of the separate series: each lasR
run of a round was then the first `exec()` of a fresh R process. With the
warm-up on the small file it is 1.49, and the separate series, which ran one
after the other (14:15 and 14:21) under other loads, give 1.57 (15.07 s against
9.58 s): the
two agree within the spread of single rounds (1.11 to 1.53).

Separate single-thread series of the references (table `p04-references`):

| Variant, one thread | Wall time, median (best) | CPU time, median |
|---|---|---|
| LAStools `laszip -dry` | 11.96 s (11.17 s) | 11.95 s |
| `laz` `release-lto`, decode-seq-all | 10.02 s (9.30 s) | 10.01 s |
| `laz` `release-lto`, decode-chunks-all | 10.23 s (9.45 s) | 10.23 s |
| `laz` `release-lto`, decode-load-all | 10.55 s (9.95 s) | 10.53 s |

They ran at other moments than the default build (14:45 and 14:49, load average
11 and 13): the link-time-optimised build shows no gain above the
noise, and `laszip -dry` alone is slower than in the paired rounds.

Decoding one chunk, the two ways, interleaved: wall time, median (best),
and the time over `par_decompress_selective` in the same round
(table `p04-chunkapi`):

| Way | Threads | All | Ratio | Z + classification | Ratio |
|---|---|---|---|---|---|
| `par_decompress_selective`, one-chunk table, on the pool | 1 | 10.616 s (9.852) |  | 6.963 s (6.519) |  |
| record decompressor, on the pool | 1 | 10.520 s (9.948) | 1.010 (0.977 to 1.141) | 6.664 s (6.530) | 0.963 (0.923 to 1.019) |
| record decompressor, plain loop, no rayon | 1 | 10.350 s (9.885) | 0.975 (0.821 to 1.103) | 6.703 s (6.501) | 0.950 (0.931 to 1.028) |
| `par_decompress_selective`, one-chunk table, on the pool | 16 | 1.405 s (1.379) |  | 0.883 s (0.748) |  |
| record decompressor, on the pool | 16 | 1.326 s (1.266) | 0.925 (0.898 to 1.143) | 0.848 s (0.758) | 0.969 (0.853 to 1.142) |

Gain of decoding Z and classification only (QR-2): the time of the mode
decoding everything over the same mode decoding Z and classification, in
the same round; median (lowest to highest) over 7 rounds (table `qr2`):

| Mode | 1 | 4 | 8 | 16 | 14 |
|---|---|---|---|---|---|
| seq | 1.55 (1.49 to 1.65) |  |  |  |  |
| chunks | 1.55 (1.55 to 1.60) | 1.59 (1.25 to 1.71) | 1.65 (1.33 to 1.88) | 1.60 (1.25 to 1.83) | 1.69 (1.20 to 1.82) |
| load | 1.56 (1.53 to 1.67) | 1.60 (1.43 to 1.69) | 1.73 (1.31 to 1.85) | 1.60 (1.22 to 1.83) | 1.47 (1.27 to 1.79) |
| direct, series of the single-chunk decoders, 1 threads | 1.59 (1.50 to 2.27) |  |  |  |  |
| direct, series of the single-chunk decoders, 16 threads | 1.55 (1.32 to 1.91) |  |  |  |  |

### P0-5 results

Three series per build and thread count. Times are the median of the three
series medians, then the rate and, in parentheses, the rate of the best
run; rates in millions of points per second.

Unpacking LAS records into DM-2 columns (table `p05-unpack`):

| Records | 1 thread | 16 threads | 1 thread, v3 | 16 threads, v3 |
|---|---|---|---|---|
| Format 6, 30 bytes | 0.170 s, 266 (283) | 0.055 s, 829 (844) | 0.102 s, 445 (483) | 0.055 s, 829 (859) |
| Format 7, 36 bytes | 0.215 s, 211 (219) | 0.066 s, 690 (714) | 0.220 s, 205 (218) | 0.068 s, 670 (715) |

Highest Z per 1 m cell (1,001,000 cells), making and merging the
per-thread rasters included (table `p05-kernels`):

| Layout | 1 thread | 16 threads | 1 thread, v3 | 16 threads, v3 |
|---|---|---|---|---|
| `i32` columns, converted per point | 0.550 s, 82 (87) | 0.086 s, 529 (624) | 0.301 s, 150 (157) | 0.051 s, 882 (979) |
| `f64` columns | 0.498 s, 91 (98) | 0.077 s, 585 (660) | 0.252 s, 180 (187) | 0.042 s, 1,067 (1,134) |
| lasR's packed records | 0.543 s, 83 (91) | 0.082 s, 555 (634) | 0.305 s, 148 (156) | 0.051 s, 894 (1,005) |
| `i32` columns, Z as integer | 0.537 s, 84 (90) | 0.088 s, 516 (601) | 0.281 s, 161 (169) | 0.051 s, 885 (999) |
| `i32` columns, converted per point, inline rounding | 0.335 s, 135 (142) | 0.054 s, 833 (952) | 0.347 s, 130 (139) | 0.054 s, 838 (887) |
| `f64` columns, inline rounding | 0.285 s, 159 (171) | 0.044 s, 1,035 (1,163) | 0.270 s, 168 (178) | 0.046 s, 977 (1,106) |
| `i32` columns, integer cell | 0.145 s, 313 (336) | 0.025 s, 1,774 (1,942) | 0.142 s, 319 (334) | 0.026 s, 1,733 (1,893) |

Merging the 16 rasters alone, median of the three series: 1.1 ms

Time of a kernel over the time of another in the same round, median of the
21 rounds of the three series (first to third quartile)
(table `p05-ratios`):

| Ratio of times | 1 thread | 16 threads | 1 thread, v3 | 16 threads, v3 |
|---|---|---|---|---|
| `i32` converted / `f64` | 1.118 (1.089 to 1.151) | 1.070 (1.021 to 1.126) | 1.189 (1.173 to 1.212) | 1.209 (1.159 to 1.249) |
| lasR packed / `f64` | 1.090 (1.063 to 1.122) | 1.036 (0.999 to 1.084) | 1.221 (1.195 to 1.248) | 1.159 (1.126 to 1.208) |
| `i32`, Z as integer / `f64` | 1.108 (1.059 to 1.142) | 1.119 (1.029 to 1.179) | 1.119 (1.102 to 1.137) | 1.188 (1.133 to 1.220) |
| `i32`, integer cell / `f64` | 0.294 (0.275 to 0.312) | 0.329 (0.305 to 0.346) | 0.564 (0.550 to 0.576) | 0.595 (0.584 to 0.643) |
| `i32` converted / `f64`, both inline rounding | 1.168 (1.150 to 1.193) | 1.209 (1.131 to 1.245) | 1.284 (1.260 to 1.321) | 1.239 (1.189 to 1.271) |
| `i32`, integer cell / `f64`, inline rounding | 0.507 (0.499 to 0.516) | 0.564 (0.558 to 0.595) | 0.530 (0.524 to 0.546) | 0.568 (0.553 to 0.600) |

Median of the 21 rounds of the three series (first to third quartile).

In the default build, lasR's `floor_snapped` calls the out-of-line `round`
and `floor` routines four times per point; inline, the `f64` kernel takes
0.57 of the time. With x86-64-v3, `round` and `floor` compile to
instructions and the inline variant is no faster. The integer cell needs
neither the conversion nor the rounding, so it takes the same time in both
builds.

`Classification == 2` into a bit mask (table `p05-masks`):

| Data | 1 thread | 16 threads | 1 thread, v3 | 16 threads, v3 |
|---|---|---|---|---|
| `u8` column | 0.023 s, 1,933 (2,104) | 0.004 s, 11,601 (12,927) | 0.006 s, 7,801 (8,226) | 0.001 s, 37,703 (45,243) |
| lasR's packed records | 0.071 s, 635 (670) | 0.021 s, 2,144 (2,356) | 0.058 s, 781 (863) | 0.023 s, 1,976 (2,240) |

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
**1.01 times** LASzip's speed (wall time; CPU time 1.01); its lowest round
is 0.80, at the threshold. On a shared machine a confirmation on a quiet
one is worth having. LAStools' LASzip is not lasR's copy of it: it is built
with `-O3`, lasR's with `-O2` and R's hardening flags.

**QR-1 baseline: loading the tile.** `laz` loading the file into DM-2
columns runs at **1.49 times** lasR's `reader() + nothing(read = TRUE)` on
one thread (paired rounds; lowest round 1.11), and at 1.57 in the separate
series. With threads, `laz` per chunk reaches 25 to 35 million points per
second from 8 to 16 threads, and the load 24 to 33; lasR's `read` reaches
15.4 (5.1 times its one-thread speed). At 8 and 16 threads lasR's main
thread is busy 78 and 82 % of the wall time of `read`, and at 16 threads all of
it for `summarise`: consistent with its main thread, which copies every point
into the cloud, being the limit, though this run does not prove it.

**P0-5 rule: `i32` kernel within 10 % of the `f64` kernel.** The evidence,
per kernel, as time of the `i32` kernel over the `f64` one in the same
round:

- converting X, Y and Z per point, both with lasR's rounding, default build:
  1.118 at 1 thread and 1.070 at 16, quartiles 1.089 to 1.151 and 1.021 to
  1.126. Both straddle or touch 1.10 and the first version gave 1.127 and
  1.054: **at the threshold, not decided on this machine**;
- the same with the x86-64-v3 build: 1.189 and 1.209, quartiles 1.159 to
  1.249: a clear no;
- the same with the inline rounding, which an engine would use: 1.168 and
  1.209 (default build), 1.284 and 1.239 (x86-64-v3): no;
- the integer cell, where its conditions hold: 0.507 and 0.564 of the time
  of `f64` columns with the inline rounding (default build), 0.530 and
  0.568 (x86-64-v3): `i32` is about twice as fast. Against lasR's rounding
  it is 0.294 and 0.329 (default) and 0.564 and 0.595 (x86-64-v3), but most
  of that gap is the rounding, not the layout.

So where the integer path applies, `i32` costs nothing and saves time;
where it does not, converting per point costs 7 to 28 % on this kernel
(the medians above). `i32` also uses 32 bytes per point against 44, and 13
against 25 for X, Y, Z and classification. The decision on D9 belongs to
the specification.

**QR-2: 1.5 times faster when decoding Z and classification only.**

- Decoding alone, per chunk: met with a small margin, 1.55 to 1.69 as the
  medians over rounds at 1 to 16 threads, but single rounds go down to 1.20
  under load.
- The sequential decompressor: 1.55 (1.49 to 1.65): at the threshold.
- A load into columns that makes and fills only the decoded columns (16
  bytes per point): 1.47 to 1.73 as medians, single rounds down to 1.22:
  met at most thread counts, not at 14 in this run.

### Not like for like

- The P0-4 rule pair: LAStools' LASzip, built with `-O3`, is not lasR's
  copy, built with `-O2` and R's hardening flags; `laszip -dry` times its
  read loop after opening the file, `laz` its decoding from memory.
- lasR's `nothing(read = TRUE)` does more per point than decoding: it
  converts each attribute into its record through an accessor (with
  rounding and clamping), tests the point against the filter and the
  buffer, updates the progress, copies the record into the cloud, and
  reads every point again for the bounding box. The `laz` load decodes and
  unpacks into columns. Its free is not timed (0.06 to 0.08 s, table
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
