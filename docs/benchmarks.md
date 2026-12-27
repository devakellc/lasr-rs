# lasrust benchmarks

Measurements that a work package of the [plan](plan.md) records (plan 2.1),
with the machine, the data and the commands. Numbers are wall time on one
machine; compare them only with numbers taken the same way.

Until 0.1.0 lasrust was called lasr-rs, its program `lasr` and the variable of the
data directory `LASR_RS_DATA` (D484). This document has the new names; the committed
logs keep the old ones.

Since D459 (2026-12-25) a release build of lasrust has one codegen unit. All
figures before that are of builds with 16, unless a section says otherwise.

The lasR figures of P0-4, P0-6 and P0-7 were measured with lasR at
`d106d8a4`, the reference of phase 0. The reference moved to `v0.23` on
2026-12-21; section P1-0 measures lasR's series of P0-4 again, at `v0.23`
and at `d106d8a4` in the same session: `v0.23` reads 3 % faster on one
thread and 21 % faster at 16.

Times are UTC. `$LASRUST_DATA` is the data directory of the plan (2.3).
The committed logs of P0-4, P0-5 and P0-6 were written with local times,
`uptime` lines and absolute paths; `spikes/scrub_logs.py` replaced them
afterwards with UTC times, the load averages alone and `$LASRUST_DATA`, in
the logs and in this document. `spikes/tables.py` and
`spikes/tables_p06.py` print the same tables from the cleaned logs as from
the original ones, except the start times of their `loads` tables, which
are now UTC, and the library paths of their `setup` output; neither is in
this document. The scripts that write the logs now write UTC times, the
load from `/proc/loadavg` and `$LASRUST_DATA` themselves.

## P0-4 and P0-5: LAZ decoding and column layout

Measured on 2026-12-11 in one complete run of `spikes/run.sh` from commit
`d0c87d6`, 11:29 to 12:24 UTC. Its output is committed as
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
| File | `$LASRUST_DATA/benchmark/USGS_LPC_CA_NorthCoastRanges_B23_502378.laz`, the first benchmark tile of plan 2.3, on an internal disk; the same bytes as `/mnt/external/lasR/benchmarks/copc/data/input.laz` |
| Size | 228,213,464 bytes |
| SHA-256 | `67f01dbd10aaf92f88b7c905e021e7c75fbc5192dbc7d7505109ddcf7718b60c` |
| Points | 45,243,335 |
| Format | LAS 1.4, point format 6, 30-byte records, no extra bytes; scale 0.01, offset 0; X 502,500.01 to 503,500, Y 4,378,000 to 4,378,999.99 |
| Compression | LASzip 3.4 revision 3 ("by laszip of LAStools (221128)"), layered chunked compressor, item `Point14` version 3, fixed chunks of 50,000 points: 905 chunks |

For the run the file was copied to a memory file system,
`/dev/shm/lasrust-bench/input.laz` (same SHA-256), and LAStools `las2las`
wrote its decompressed copy next to it, `input.las`: the reference records
every decoder is checked against. The Rust programs read the whole file
into memory before timing; lasR and LAStools read it from the memory file
system. Both copies were deleted after the run.

### Software and how the references were built

| | |
|---|---|
| Rust | 1.100.1; `laz` 0.14.0 with its `parallel` feature, `rayon` 1.12.0 (`rayon-core` 1.13.0); the rest in `spikes/Cargo.lock` |
| Rust builds | The default `release` profile (opt-level 3, no link-time optimisation, 16 codegen units), baseline x86-64 target, for every table unless named. As references: profile `release-lto` (fat LTO, 1 codegen unit), and `release` with `RUSTFLAGS="-C target-cpu=x86-64-v3"` ("v3") |
| lasR | 0.23.0 from `git -C ~/projects/lasR archive origin/devel`, which was then the reference commit `d106d8a45ef7`, installed with `R CMD INSTALL -l <private library>` (R 4.3.3, GCC 13.3.0, GDAL 3.8.4). Every source file, the vendored LASzip and LASlib included, is compiled with R's flags and lasR's Makevars: `-std=gnu++17 -fopenmp -fpic -g -O2 -fno-omit-frame-pointer -mno-omit-leaf-frame-pointer -fstack-protector-strong -fstack-clash-protection -Wformat -Werror=format-security -fcf-protection -Wdate-time -D_FORTIFY_SOURCE=3 -DNDEBUG -DUSING_R -DUSING_GDAL -DHAVE_PROJ_H` (plus `-ffile-prefix-map` and `-I` options). The link line carries `-flto=auto -ffat-lto-objects` from R, but no object is compiled with `-flto`, so nothing is optimised at link time |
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

The single-thread series of `laz` (11:32) and lasR (11:42) ran under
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
(12:07 and 12:10, load average about 4) (table `p04-references`):

| Variant, one thread | Wall time, median (best) | CPU time, median |
|---|---|---|
| LAStools `laszip -dry`, its own time | 9.71 s (9.65 s) | 9.70 s (process) |
| LAStools `laszip -dry`, process time | 9.71 s (9.65 s) |  |
| `laz` `release-lto`, decode-seq-all | 9.11 s (9.06 s) | 9.11 s |
| `laz` `release-lto`, decode-chunks-all | 9.04 s (9.01 s) | 9.04 s |
| `laz` `release-lto`, decode-load-all | 9.48 s (9.41 s) | 9.48 s |

The link-time-optimised build decodes per chunk in 9.04 s, against 9.33 s
for the default build in the series that followed (12:12, as quiet, table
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
of the run, `laszip -dry` took 9.71 s (12:10) and `laz` 9.33 s per chunk
(12:12). A run on a quiet machine confirmed it on 2026-12-12: 1.064, rounds
1.062 to 1.093 (section P0-7 below). LAStools'
LASzip is not lasR's copy of it: it is built with `-O3`, lasR's with `-O2`
and R's hardening flags.

**QR-1 baseline: loading the tile.** `laz` loading the file into DM-2
columns runs at **1.51 times** lasR's `reader() + nothing(read = TRUE)` on
one thread (paired rounds; lowest round 1.36). With threads, `laz` per
chunk reaches 31 to 33 million points per second from 8 to 16 threads, and
the load 29 to 33; lasR's `read` reaches 16.9 at 16 threads, 5.4 times the
3.11 of its paired one-thread time. lasR, asked for 16 threads, capped
itself at the 14 logical CPUs available (it warns) while `laz` ran 16
workers on them: the load into columns is 1.98 times lasR's `read` at 16
workers (33.45 against 16.87 million points per second) and 1.84 times at
14, one worker per CPU (31.07); the quiet run of P0-7 gives 2.09 and 2.14.
At 8 and 16 threads lasR's main thread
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

**Note of 2026-12-21, work package P1-1.** The engine's integer cell
(`crates/lasrust-core/src/grid/integer.rs`, spec DM-16) keeps the bound E of
this section and drops the two tests that came before it: the resolution
within one ulp of `fl(k × s)`, and each edge within 4 ulps of
`fl(offset + fl(s × n))`. E already holds the distance of the resolution
(`d_r`) and of the edges (`d_e`), and its rounding term grows with the
offset through D; the separate edge test grew with the edge only. On this
tile it refused the 0.1 m and 0.7 m grids at offsets of 9e6, −9e6, 5e6 and
2e7 at scale 0.01, which the bound accepts and which give lasR's cell on
every line and edge (the test `offsets_far_from_the_data_are_accepted`). The
refusals now name the term of E that fails (`NotWholeUnits`,
`EdgeNotOnUnit`) only when rounding cannot explain it, else `ErrorBound`.
The engine's tests give the accepted and refused grids of the table
`p05-grids` with the same reasons. The text above stays the record of
phase 0.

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
REF=$LASRUST_DATA/ref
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
mkdir -p /dev/shm/lasrust-bench
cp $LASRUST_DATA/benchmark/$TILE \
    /dev/shm/lasrust-bench/input.laz
```

The complete run (about 75 minutes), then the tables:

```sh
spikes/run.sh /dev/shm/lasrust-bench/input.laz $REF/rlib \
    $REF/src/LAStools-c46290e/bin64 7 > spikes/results/p0-4-5.log 2>&1
python3 spikes/tables.py spikes/results/p0-4-5.log all
```

`PARTS` selects some of the parts `setup`, `checks`, `p04`, `chunkapi` and
`p05` (`setup` builds the programs and writes the reference records, which
the others need). The series of one thread, for example, are:

```sh
cd spikes
F=/dev/shm/lasrust-bench/input.laz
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

## P0-7: P0-4 and P0-5 again, on a quiet machine

Measured on 2026-12-12 in one complete run of `spikes/run.sh` from commit
`d22f035` (no uncommitted change), 05:26 to 06:12 UTC, with the same file, the
same lasR and LAStools builds and the same command as the first run (see
Commands above). The owner had said the machine was quiet. Its output is
committed as [spikes/results/p0-7-quiet.log](../spikes/results/p0-7-quiet.log);
every table below is `python3 spikes/tables.py spikes/results/p0-7-quiet.log
NAME`. In the second before each of the 27 series, no performance core was more
than 4 % busy (the first run: up to 99 %, and 50 % or more in 76 of its 378
samples). The load averages of table `loads` rise during the series of 8 and 16
threads, which keep that many threads busy, and fall back to about 1 within
minutes.

**P0-4 rule, confirmed.** In the paired rounds `laz` decodes at **1.064
times** LASzip's speed (rounds 1.062 to 1.093; the first run: 1.053, rounds
0.753 to 1.410). Table `p04-paired`:

| Pair: speed of the first over the second | Wall time | CPU time | Rounds |
|---|---|---|---|
| `laz` sequential decompressor / LAStools `laszip -dry`, its own time | 1.064 (1.062 to 1.093) | 1.064 (1.062 to 1.092) | 7 |
| `laz` sequential decompressor / LAStools `laszip -dry`, process time | 1.064 (1.064 to 1.092) | 1.064 (1.062 to 1.092) | 7 |
| `laz` load into columns / lasR `nothing(read = TRUE)` | 1.505 (1.477 to 1.531) | 1.508 (1.480 to 1.534) | 7 |
| `laz` sequential decompressor / lasR `nothing(stream = TRUE)` | 1.471 (1.466 to 1.499) | 1.471 (1.464 to 1.497) | 7 |

| Program | Wall, median | Wall, best | CPU, median |
|---|---|---|---|
| decode-seq-all | 9.10 s | 9.07 s | 9.09 s |
| decode-load-all | 9.44 s | 9.42 s | 9.43 s |
| lasr-read | 14.24 s | 13.95 s | 14.23 s |
| lasr-stream | 13.37 s | 13.34 s | 13.37 s |
| laszip-dry | 9.69 s | 9.65 s | 9.69 s |
| laszip-process | 9.69 s | 9.65 s | 9.69 s |

Table `p04-references`, the series of one thread outside the rounds:

| Variant, one thread | Wall time, median (best) | CPU time, median |
|---|---|---|
| LAStools `laszip -dry`, its own time | 9.65 s (9.65 s) | 9.64 s (process) |
| LAStools `laszip -dry`, process time | 9.66 s (9.65 s) |  |
| `laz` `release-lto`, decode-seq-all | 8.93 s (8.91 s) | 8.92 s |
| `laz` `release-lto`, decode-chunks-all | 8.91 s (8.90 s) | 8.91 s |
| `laz` `release-lto`, decode-load-all | 9.27 s (9.25 s) | 9.26 s |

**QR-1 baseline.** Loading the tile into columns is **1.505 times** lasR's
`read` on one thread (the first run: 1.507). With threads, the rates in
million points per second (median, best in brackets; the last column is
one thread per online performance core), table `p04-rates`:

| Variant | 1 | 4 | 8 | 16 | 14 |
|---|---|---|---|---|---|
| `laz`, sequential decompressor, all | 4.97 (4.98) |  |  |  |  |
| `laz`, sequential decompressor, Z + classification | 7.71 (7.71) |  |  |  |  |
| `laz`, chunks, all | 4.95 (4.97) | 19.72 (19.91) | 32.48 (35.43) | 44.52 (44.71) | 43.51 (44.78) |
| `laz`, chunks, Z + classification | 7.70 (7.70) | 30.48 (30.94) | 55.72 (55.89) | 73.74 (74.34) | 73.83 (74.42) |
| `laz`, load into columns, all | 4.79 (4.80) | 18.94 (19.18) | 33.89 (34.08) | 42.23 (43.24) | 43.18 (43.29) |
| `laz`, load into pruned columns, Z + classification | 7.51 (7.52) | 29.86 (30.06) | 53.78 (54.07) | 70.75 (71.26) | 71.38 (71.66) |
| lasR, `nothing(read = TRUE)` | 3.20 (3.23) | 12.34 (12.52) | 19.57 (20.88) | 20.17 (20.91) |  |
| lasR, `nothing(stream = TRUE)` | 3.37 (3.42) | 13.58 (13.71) | 24.10 (24.55) | 28.14 (28.67) |  |
| lasR, `summarise()` | 2.47 (2.50) | 10.94 (11.15) | 11.05 (11.30) | 10.29 (10.35) |  |

`laz` per chunk reaches 44.5 million points per second at 16 threads and the
load into columns 42.2, where the first run had 31 to 33 and 29 to 33 from 8 to
16 threads; lasR's `read` reaches 20.2 (the first run: 16.9). At "16" lasR
capped itself at the 14 logical CPUs available ("Number of cores requested 16
but only 14 available", printed 27 times in the log) while `laz` ran 16
workers on them. The load into columns is 2.09 times lasR's `read` at 16
workers (42.23 against 20.17) and 2.14 times at 14 workers, one per CPU
(43.18 against 20.17): the 14 column is the closer comparison.

**QR-2, decoding Z and classification only.** Table `qr2`, the speed-up
over decoding all attributes (median, range over the rounds):

| Mode | 1 | 4 | 8 | 16 | 14 |
|---|---|---|---|---|---|
| seq | 1.55 (1.54 to 1.55) |  |  |  |  |
| chunks | 1.55 (1.55 to 1.56) | 1.55 (1.53 to 1.60) | 1.71 (1.57 to 1.78) | 1.65 (1.47 to 1.95) | 1.65 (1.36 to 1.97) |
| load | 1.57 (1.57 to 1.57) | 1.57 (1.51 to 1.59) | 1.59 (1.58 to 1.61) | 1.65 (1.51 to 2.08) | 1.65 (1.56 to 1.90) |
| direct (series of the single-chunk decoders) | 1.55 (1.55 to 1.55) |  |  | 1.65 (1.59 to 1.85) |  |

The target of 1.5 is met in every mode and at every thread count by the
median; single rounds at 14 and 16 threads go down to 1.36 and 1.47.

**P0-5, column layout.** Table `p05-ratios`:

| Ratio of times | 1 thread | 16 threads | 1 thread, v3 | 16 threads, v3 |
|---|---|---|---|---|
| `i32` converted / `f64` | 1.128 (1.127 to 1.129) | 1.056 (1.051 to 1.065) | 1.191 (1.189 to 1.194) | 1.220 (1.212 to 1.230) |
| lasR packed / `f64` | 1.076 (1.075 to 1.079) | 1.029 (1.026 to 1.031) | 1.219 (1.218 to 1.221) | 1.183 (1.177 to 1.194) |
| `i32`, Z as integer / `f64` | 1.096 (1.095 to 1.097) | 1.080 (1.058 to 1.083) | 1.107 (1.105 to 1.110) | 1.185 (1.169 to 1.194) |
| `i32`, integer cell / `f64` | 0.302 (0.301 to 0.303) | 0.358 (0.334 to 0.361) | 0.567 (0.565 to 0.569) | 0.657 (0.633 to 0.666) |
| `i32` converted / `f64`, both inline rounding | 1.169 (1.167 to 1.172) | 1.217 (1.202 to 1.224) | 1.277 (1.276 to 1.278) | 1.249 (1.237 to 1.255) |
| `i32`, integer cell / `f64`, inline rounding | 0.510 (0.509 to 0.512) | 0.644 (0.626 to 0.649) | 0.526 (0.525 to 0.528) | 0.617 (0.586 to 0.624) |

Median of the 21 rounds of the three series (first to third quartile).

The numbers of the first run hold. Converting `i32` to `f64` per point with
lasR's rounding costs 12.8 % at one thread and 5.6 % at 16 (quartiles 1.127 to
1.129 and 1.051 to 1.065): on a quiet machine the one-thread case is above the
10 % of the P0-5 rule, the 16-thread case below it. The raster cell computed
from the stored integers takes 0.30 and 0.36 of the time of the `f64` kernel
with lasR's rounding in the default build (0.57 and 0.66 with x86-64-v3), and
0.51 to 0.64 with inline rounding in both builds. This is the evidence on which
D9 was confirmed: the integer path where the grid qualifies, conversion
elsewhere.

## P1-0: lasR at v0.23

The reference moved from `devel` at `d106d8a4` to the tag `v0.23` on
2026-12-21 (plan 2.2). `v0.23` changed lasR's read loops: the progress is
updated, and an interrupt checked, every 1,024 points instead of every point
(lasR issue 371, in `Engine::run_streamed` and in the loaded loop of
`LASRlasreader::process`); a streamed pipeline has its own progress bar
(issue 168); `rasterize`, `local_maximum` and `triangulate` no longer update
their progress in an OpenMP critical section (issue 379). The lasR series of
P0-4 were therefore measured again.

Measured on 2026-12-21 from commit `83e71e4` (no uncommitted change), on the
machine of P0-4 with the same file, `laz` 0.14.0 and the same LAStools build,
in two runs of `spikes/run.sh` one after the other, 11:12 to 11:49 UTC:

- lasR `v0.23` (`rlib-c16f7aa9`), `PARTS="setup checks p04lasr"`, 11:12 to
  11:32, committed as
  [spikes/results/p1-0-lasr-v0.23.log](../spikes/results/p1-0-lasr-v0.23.log);
- lasR `d106d8a4` (`rlib`, the build of P0-4), `PARTS="setup p04lasr"`,
  11:32 to 11:49, committed as
  [spikes/results/p1-0-lasr-d106d8a4.log](../spikes/results/p1-0-lasr-d106d8a4.log).

The second run was added to the command first planned here, so that both
pins are measured in the same session. In the second before each of the 10
series, no performance core was more than 1 % busy; the load averages rise
during the series of 8 and 16 threads, which keep that many threads busy,
as in P0-7 (table `loads` of each log). The checks of the first run give
the counts and sums of P0-4 and P0-7 (table `checks`; its text equals that
of P0-7 except the times).

### Build

lasR `v0.23` was built beside the build of `d106d8a4`, which stays in
`rlib`, with the command of P0-4 (one compile job, 3 min 7 s); the two
install logs show the same compile flags and the same link line:

```sh
REF=$LASRUST_DATA/ref
mkdir -p $REF/src/lasR-c16f7aa9 $REF/rlib-c16f7aa9
git -C ~/projects/lasR archive c16f7aa913fd |
    tar -x -C $REF/src/lasR-c16f7aa9
R CMD INSTALL -l $REF/rlib-c16f7aa9 $REF/src/lasR-c16f7aa9
```

### Results

Every table below is `python3 spikes/tables.py
spikes/results/p1-0-lasr-v0.23.log pins spikes/results/p1-0-lasr-d106d8a4.log
spikes/results/p0-7-quiet.log`, where "new" is `v0.23`, "old" `d106d8a4`
and the reference run P0-7, except the last, which is table `p04-paired` of
the first log.

**lasR reads faster with threads.** `nothing(read = TRUE)` is 3.1 % faster
on one thread, 4.5 % at 4 threads, 6.0 % at 8 and **20.6 % at 16** (25.05
against 20.77 million points per second); `nothing(stream = TRUE)` is 1.2 %
slower on one thread, within the spread of its rounds, and 2.0, 4.6 and
9.1 % faster at 4, 8 and 16 threads; `summarise()` does not move (from 1.3 %
slower to 2.1 % faster). The old pin measured on the two days agrees within
3.0 % at every point (last column), so the two days can be compared:

| lasR, threads | New | Old, same session | Old, reference run | New / old | Old / reference run |
|---|---|---|---|---|---|
| lasR, `nothing(read = TRUE)`, 1 | 3.30 (3.27 to 3.33) | 3.20 (3.20 to 3.23) | 3.20 (3.19 to 3.23) | 1.031 | 1.000 |
| lasR, `nothing(read = TRUE)`, 4 | 13.11 (12.90 to 13.30) | 12.55 (12.32 to 12.72) | 12.34 (12.26 to 12.52) | 1.045 | 1.017 |
| lasR, `nothing(read = TRUE)`, 8 | 21.02 (20.48 to 21.49) | 19.83 (19.45 to 20.56) | 19.57 (19.15 to 20.88) | 1.060 | 1.013 |
| lasR, `nothing(read = TRUE)`, 16 | 25.05 (24.18 to 25.97) | 20.77 (20.61 to 20.99) | 20.17 (19.23 to 20.91) | 1.206 | 1.030 |
| lasR, `nothing(stream = TRUE)`, 1 | 3.35 (3.32 to 3.37) | 3.39 (3.35 to 3.40) | 3.37 (3.34 to 3.42) | 0.988 | 1.006 |
| lasR, `nothing(stream = TRUE)`, 4 | 14.15 (13.92 to 14.36) | 13.87 (13.69 to 13.96) | 13.58 (13.52 to 13.71) | 1.020 | 1.021 |
| lasR, `nothing(stream = TRUE)`, 8 | 25.46 (23.37 to 25.62) | 24.35 (24.19 to 24.50) | 24.10 (23.81 to 24.55) | 1.046 | 1.010 |
| lasR, `nothing(stream = TRUE)`, 16 | 31.07 (27.67 to 31.40) | 28.49 (28.08 to 29.02) | 28.14 (27.79 to 28.67) | 1.091 | 1.012 |
| lasR, `summarise()`, 1 | 2.47 (2.46 to 2.49) | 2.48 (2.48 to 2.49) | 2.47 (2.45 to 2.50) | 0.996 | 1.004 |
| lasR, `summarise()`, 4 | 10.98 (10.86 to 11.12) | 11.13 (10.97 to 11.26) | 10.94 (10.68 to 11.15) | 0.987 | 1.017 |
| lasR, `summarise()`, 8 | 11.40 (11.19 to 11.63) | 11.17 (10.88 to 11.31) | 11.05 (10.95 to 11.30) | 1.021 | 1.011 |
| lasR, `summarise()`, 16 | 10.24 (10.03 to 10.73) | 10.34 (9.75 to 10.47) | 10.29 (10.07 to 10.35) | 0.990 | 1.005 |

Million points per second: the median of the seven runs, then the slowest
and the fastest run. The ratios are of medians.

**Where the time went: the main thread.** With threads, lasR decodes on
worker threads and stores the points, and updated its progress, on the main
thread (P0-4). With `v0.23` the CPU time of that thread falls by 35 to 55 %
at 4, 8 and 16 threads, which is what issue 371 removes:

| Pipeline | 1 | 4 | 8 | 16 |
|---|---|---|---|---|
| lasR, `nothing(read = TRUE)` | 13.76 s / 14.14 s | 0.98 s / 1.70 s | 1.07 s / 2.06 s | 1.41 s / 2.16 s |
| lasR, `nothing(stream = TRUE)` | 13.51 s / 13.40 s | 0.59 s / 1.13 s | 0.61 s / 1.35 s | 0.90 s / 1.44 s |

CPU time of lasR's main thread, median, new / old, same session.

**QR-1 baseline at the reference.** `laz` loading the tile into columns
against lasR `v0.23`'s `read`. On one thread the ratio is paired: each round
runs both, and the ratio is taken within the round (median and range of the
seven rounds). At 4, 8 and 16 threads it divides the `laz` rates of P0-7
(2026-12-12) by the lasR rates of 2026-12-21, which no round pairs: the
agreement of the old pin across the two days, within 3 %, bounds what the
change of day adds. The column 14 divides `laz` with 14 workers, one per
online performance core, by lasR at "16", which caps itself at 14 CPUs and
warns:

| lasR | 1, paired | 4 | 8 | 16 | 14 |
|---|---|---|---|---|---|
| New | 1.454 (1.448 to 1.468) | 1.44 | 1.61 | 1.69 | 1.72 |
| Old, same session | 1.500 (1.488 to 1.507) | 1.51 | 1.71 | 2.03 | 2.08 |
| Old, reference run | 1.505 (1.477 to 1.531) | 1.53 | 1.73 | 2.09 | 2.14 |

`laz` stays ahead of lasR at every thread count, by 1.44 to 1.72 times
instead of 1.51 to 2.14: the baseline of QR-1 keeps a smaller margin. The
paired rounds of the `v0.23` run (table `p04-paired`) also show that the
`laz` side did not move: its sequential decompressor is 1.065 times LAStools'
`laszip -dry` (P0-7: 1.064):

| Pair: speed of the first over the second | Wall time | CPU time | Rounds |
|---|---|---|---|
| `laz` sequential decompressor / LAStools `laszip -dry`, its own time | 1.065 (1.061 to 1.072) | 1.065 (1.062 to 1.072) | 7 |
| `laz` sequential decompressor / LAStools `laszip -dry`, process time | 1.065 (1.062 to 1.072) | 1.065 (1.062 to 1.072) | 7 |
| `laz` load into columns / lasR `nothing(read = TRUE)` | 1.454 (1.448 to 1.468) | 1.457 (1.448 to 1.466) | 7 |
| `laz` sequential decompressor / lasR `nothing(stream = TRUE)` | 1.468 (1.457 to 1.492) | 1.469 (1.460 to 1.490) | 7 |

In the `d106d8a4` run the same pairs give 1.061 (1.059 to 1.083), 1.062
(1.060 to 1.085), 1.500 (1.488 to 1.507) and 1.471 (1.465 to 1.504).

**Runs apart from the others.** None changes a conclusion, but they widen
the ranges above:

- `v0.23`, `stream` at 16 threads: three runs took 1.63 to 1.64 s and four
  1.44 to 1.46 s. The median lies in the faster group; on the slowest run
  the rate would be 2.9 % below the old pin's median instead of 9.1 % above
  it.
- `v0.23`, `stream` at 8 threads: the first run took 1.94 s, the other six
  1.77 to 1.80 s.
- `d106d8a4`, paired rounds: `stream` took 13.59 to 13.63 s in rounds 3, 4
  and 7 against 13.32 to 13.38 s in the others, and `laszip -dry` 9.82 s in
  round 4 against 9.63 to 9.65 s; `summarise()` at 16 threads ranged from
  4.32 to 4.64 s.
- Each log holds the warning "Number of cores requested 16 but only 14
  available" 27 times, as P0-7 does; there is no other warning.

The remote figures of P0-6 are not measured again: lasR's best time there
is that of the `parallel-ept-acquisition` branch, which did not move, and
the 3,662 s of `d106d8a4` were spent reading one tile at a time through
GDAL, which v0.23 does not change.

### Commands

The data as in P0-4 (on `/dev/shm`), then the two runs and the tables:

```sh
REF=$LASRUST_DATA/ref
F=/dev/shm/lasrust-bench/input.laz
LASTOOLS=$REF/src/LAStools-c46290e/bin64
PARTS="setup checks p04lasr" spikes/run.sh $F $REF/rlib-c16f7aa9 \
    $LASTOOLS 7 > spikes/results/p1-0-lasr-v0.23.log 2>&1
PARTS="setup p04lasr" spikes/run.sh $F $REF/rlib \
    $LASTOOLS 7 > spikes/results/p1-0-lasr-d106d8a4.log 2>&1
python3 spikes/tables.py spikes/results/p1-0-lasr-v0.23.log checks
python3 spikes/tables.py spikes/results/p1-0-lasr-v0.23.log loads
python3 spikes/tables.py spikes/results/p1-0-lasr-d106d8a4.log loads
python3 spikes/tables.py spikes/results/p1-0-lasr-v0.23.log p04-paired
python3 spikes/tables.py spikes/results/p1-0-lasr-d106d8a4.log p04-paired
python3 spikes/tables.py spikes/results/p1-0-lasr-v0.23.log pins \
    spikes/results/p1-0-lasr-d106d8a4.log spikes/results/p0-7-quiet.log
```

The part `p04lasr` of `spikes/run.sh` runs the four lasR series of P0-4 and
its seven paired rounds against `laz` and LAStools, without the other `laz`
series; `p04-rates` of such a log has lasR rows only.

## P1-11: the readers, for QR-1 and QR-2

Measured on 2026-12-23 in one complete run of `tools/bench/readers.sh` from
commit `70f6a8d`, 18:17 to 19:54 UTC; the comparison with the decoder of phase 0
followed from commit `ed7fbfc`, 19:56 to 20:11. The logs are committed as
[p1-11-readers.log](../tools/bench/results/p1-11-readers.log) and
[p1-11-readers-decoder.log](../tools/bench/results/p1-11-readers-decoder.log);
every table under Results is printed from them by `tools/bench/readers.py`, by
the name given there. **QR-1 and QR-2 are met at every number of threads that
decides.** What the text calls the trial came before, on this section's machine,
which other work kept busy for most of the time: it showed that every part works,
and gives no result.

P0-7 and P1-0 measured the decoder: `laz` driven by a program of phase 0 that
unpacks into columns of its own. This section measures `lasrust_io::las`, the
reader the engine will use, on the same tile, beside lasR `v0.23`.

### Machine

Not the machine of phase 0, whose rates are therefore not compared with those
of this section. QR-1 and QR-2 ask for ratios, and both sides of each are
measured here, in the same rounds.

| | P0-4, P0-7, P1-0 | P1-11 |
|---|---|---|
| Machine | A desktop | A virtual machine of AWS, `c5n.9xlarge` (KVM) |
| CPU | Intel Core i9-14900K: 8 performance cores with 2 threads each, 7 of them online, and 16 efficiency cores | Intel Xeon Platinum 8124M, 3.0 GHz: 18 equal cores with 2 threads each, one socket, one NUMA node; logical CPUs N and N + 18 share a core |
| Frequency | Up to 5.7 GHz, read from `intel_pstate` | No `cpufreq` in the machine: neither the governor nor the limits can be read or set. `/proc/cpuinfo` gives what each CPU ran at a moment ago; 3.4 GHz was seen with every core busy |
| Memory | 64 GB | 92 GB, `/dev/shm` 47 GB |
| System | Ubuntu 24.04.5, Linux 7.0.0-44-generic | Linux 7.0.0-1021-aws; transparent huge pages on `madvise`, as before |

The CPUs are chosen by `tools/bench/readers.sh` from what the system says of its
cores: one CPU of each core first, then the second ones, performance cores alone
where there are two kinds. `PARTS=sets` prints them. On the i9-14900K that gives
the sets of P0-4, which was checked on a copy of what its system said.

| Threads | CPUs here | Cores | CPUs on the i9-14900K |
|---|---|---|---|
| 1 | 0 | 1 | 0 |
| 4 | 0-3 | 4 | 0,2,6,8 |
| 8 | 0-7 | 8 | 0-2,6,8,10,12,14 |
| 16 | 0-15 | 16 | 0-3,6-15, 14 CPUs |
| 18, a thread for each core | 0-17 | 18 | 7 threads there |
| 36, a thread for each logical CPU | 0-35 | 18 | 14 threads there |

**N threads are not the same for both.** The readers run N threads on N CPUs.
lasR above one thread starts N workers that decode (`LAZblocks.cpp`), up to the
number of CPUs it may use, and its main thread stores the points beside them:
N + 1 threads on the N CPUs, at every number of threads above one. In the trial
at 4 threads the main thread used 2.58 s of CPU in a load of 8.05 s and waited
1.54 s for one. This is how P0-4 and P1-0 measured the baselines, and "the same
threads" of QR-1, but it is to the advantage of lasrust: a user who does not pin
lasR to N CPUs gets a faster lasR than these columns show. A row of table `qr1`
says by how much: at 4, 8 and 16 threads each round runs lasR's `read` once more
with its N workers on N + 1 CPUs, each on a core of its own. At 18 no core is
left for that, and at 36 no CPU.

**1, 4, 8 and 16 threads decide QR-1 and QR-2** (D182), the numbers of the
baselines; 18 and 36 are reported and not judged, as is lasR on N + 1 CPUs. On
the i9-14900K 16 threads had 14 CPUs, and lasR ran 14 workers; here every number
of threads has as many CPUs.

**What a virtual machine adds.** The hypervisor may run something else on a
CPU: the system counts that as steal time. All 18 cores of the processor's
socket are in this machine, so that no neighbour should share its cores; what
the host and the other socket do cannot be seen from within, and a change of
frequency only by its reading. The log therefore has a line `WATCH` for each
series and, in the paired rounds, for each process, so that what disturbed one
side alone is not spread over the round:

- `steal_pct`: the steal time of the CPU used that lost most, in per cent;
- `foreign_cpus`: how many CPUs of the whole machine were busy with what the
  script did not start: the busy time of all, less the CPU time of its own
  processes and containers. Those two are counted in different ways, so that it
  is a little off, and can fall below 0;
- `mhz`: the frequency of the CPUs used, read each second: median, lowest,
  highest. It is given and not judged.

**Rounds that do not count.** `readers.py` leaves a round out of a ratio,
whatever the ratio is, when one of the two processes compared had more than
0.5 % of steal, or more than 0.25 CPUs busy with others and 0.01 more for each
thread, or as much below 0, which says that the count is wrong, or when its line
`WATCH` is missing. At one thread it does so too when a run waited for its CPU
for more than 0.5 % of its wall time and 0.01 s, the step in which CPU time is
given. `WATCH` can miss that, since it covers the untimed parts of a process as
well: undisturbed, wall and CPU time are equal, and in the trial they differed
by 0.04 % at most while nothing else ran. Table `quiet` gives the highest ratio
of the two; of a series, that of the medians. For QR-2, whose rounds share one
process, all this leaves out the whole series. The table gives how many rounds
count, and no verdict when fewer than five of the seven do: that number of
threads is then measured again. The limits were set before the measurement. A
burst shorter than a process, which takes from some seconds to a minute, is
averaged over it, and can pass; the range of the rounds shows it.

### lasR and its container

R, CMake and lasR are not installed on this machine. lasR and `las2las` run in
the reference image, `lasr-rs-reference:c16f7aa9`
(`tools/reference/Dockerfile`), which holds lasR `v0.23` (`c16f7aa913fd`) and
LAStools (`c46290ec393c`), the commits of P1-0 and P0-4. The build of the image
is taken as it is, since it is that of P0-4 and P1-0, which is what a user who
installs lasR from source on Ubuntu gets:

| | Native build of P0-4 and P1-0 | Image |
|---|---|---|
| System, R, compiler, GDAL | Ubuntu 24.04.5, R 4.3.3, GCC 13.3.0, GDAL 3.8.4 | The same |
| Command | `R CMD INSTALL` | The same, with `--no-docs --no-multiarch --no-test-load`, which change nothing of the code |
| Flags of every source file, LASlib and LASzip among them | Those of P0-4 | The same, from `/opt/lasr/R-install.log` (142 compilations, all alike), and one more `-fdebug-prefix-map`. The debug information of the library says `-O2 -mtune=generic -march=x86-64` for all |
| Link | `-flto=auto`, of no effect since no object is compiled with `-flto` | The same |
| LAStools, which only writes the reference records | `-O3`, no build type | CMake's `Release`, also `-O3` |

What the container costs:

- it has no limit of CPU or memory (`cpu.max` and `memory.max` are `max`), and
  `taskset` in it gives lasR the CPUs of the readers;
- the tile is the file of the host's `/dev/shm`, mounted: the same pages of
  memory, with no layer of the container's file system between;
- lasR is timed inside R, so that the start of the container is not. It takes
  half a second between two runs, and about 0.1 s of CPU of Docker's daemons;
- a system call passes the container's filter: 0.43 against 0.40 microseconds.
  The filter turns no mitigation on (`Speculation_Store_Bypass` in
  `/proc/self/status` is the same inside and outside);
- the container and the session of the user are in control groups of equal
  weight, so that other work of the same user takes CPU time from the readers
  and hardly any from lasR: that works against lasrust, never for it, and is one
  more reason for a quiet machine.

LAStools' `laszip -dry`, one program file run on the host and in the container
in turn on 4 million points of the tile, took 1.83 and 1.82 s of CPU, and the
first touch of a page of memory 2.06 and 2.08 microseconds: the lowest of nine
rounds each, on the busy machine, where the medians say nothing. So the
container costs lasR less than what can be told apart here.

Not like for like: the readers use the C library of the host (glibc 2.43), and
lasR that of Ubuntu 24.04 (2.39).

### What is timed

`crates/lasrust-io/examples/readers` times, on N threads that each take the next
batch, a batch being one chunk of a LAZ file:

- **load**: opens the file from its path, reads its header and chunk table,
  then every chunk into columns that are all kept to the end: what lasR's
  `exec()` of `reader() + nothing(read = TRUE)` does, the baseline of QR-1;
- **stream**: the same, each batch dropped once read, beside lasR's
  `nothing(stream = TRUE)`;
- **memory**: the load of a file whose bytes were read and whose header was
  parsed before, which is what phase 0 timed as `load`;
- each with every attribute (`all`), or with X, Y, Z and the classification
  (`zc`), which a `max` raster with the filter `Classification == 2` needs
  (QR-2).

Starting the threads and allocating the columns are timed; freeing them is
not, and is reported apart. lasR frees its points before `exec()` returns
(`Engine::clean`), within its time, as it did for the baselines: Results says
what that changes. After every run, timed or not, the count and a sum
of each column kept, which depends on the order of the points, must be those
of the reference, the file that LAStools' `las2las` decompressed, whose records
the harness takes apart itself, not with the reader it measures. Of a stream
that is timed only the count is checked; after the last round each stream runs
once more, untimed, and is summed. A reader that reads nothing is stopped by
these checks at the start of the script. lasR's points are checked once in the
run, untimed (`spikes/lasr/check.R`): the script stops when `summarise()` or a
`callback()` gives another number of points than the reference holds, and the
log has the points of each class and the sums of the coordinates, to be compared
with those of P0-4 (see Correctness there).

`tools/bench/readers.sh` measures, with the CPU sets above, the untimed run and
the seven rounds of P0-7, and lasR through the program of P0-4
(`spikes/lasr/decode.R`):

- QR-1 from paired rounds, a process of the readers and one of lasR one after
  the other, at 1, 4, 8, 16, 18 and 36 threads; P1-0 paired one thread only. The
  target is held against `load`, which reads the file as lasR does; the
  baselines of QR-1 are of the load from memory, whose ratio stands beside, and
  so does that beside lasR with a CPU more than it has workers;
- QR-2 from the rounds of the series, as P0-7 took it, for `load` and, beside,
  from memory as its baselines. It holds for point formats 6 and above, stored
  in layers: a chunk of formats 0 to 5 is decoded whole, and a trial on a file
  of format 1 gave next to nothing;
- the rates of every series;
- an uncompressed file by sizes of batch, for EN-40 (plan, notes of phase 1).

Not like for like with phase 0: each batch has columns of its own, where the
program of phase 0 filled one set of columns for the file; `zc` keeps the four
columns named, where phase 0 also kept the return numbers and the scanner
channel; threads are started for each run, where phase 0 had a pool.

### Before the run

The machine is quiet when nothing but the run keeps a CPU busy. Stop every
agent, build, test and check of the reference image, and let the session that
starts the run wait for its end without asking for its state. Then look:

```sh
sg docker -c 'docker ps'     # no container
top -b -n 2 -d 5 | tail -n +8 | grep -A 12 '%CPU'  # nothing above a few %
vmstat 5 4                   # from the second line: "id" 99 or 100, "st" 0
cat /proc/loadavg            # the first figure falls below 0.5
df -h /dev/shm               # 2 GB or more under "Avail"
free -g                      # 10 or more under "available"
```

### Commands

In the repository, on a commit without changes, all in one shell. The tile of
P0-4 goes to a memory file system, where it takes 1.6 GB with the reference
written beside it:

```sh
. ~/.cargo/env
export LASRUST_DATA=$PWD/data
export LASR_IMAGE=lasr-rs-reference:c16f7aa9
cargo build --release -p lasrust-io --example readers
D=/dev/shm/lasrust-bench
F=$D/input.laz
mkdir -p $D
cp $LASRUST_DATA/benchmark/USGS_LPC_CA_NorthCoastRanges_B23_502378.laz $F
```

**1. One round at 18 and 36 threads**, about 4 minutes. The accounting of
`foreign_cpus` was tried at up to 4 threads only, and this shows whether it
holds where the script itself keeps every CPU busy:

```sh
PARTS="setup selftest paired" THREADS="18 36" sg docker -c \
    "tools/bench/readers.sh $F /opt/lasr/rlib /usr/local/bin 1 \
    > $D/first.log 2>&1"
tail -n 1 $D/first.log
python3 tools/bench/readers.py $D/first.log quiet
```

The last line must be `== done`, and the table must have no process disturbed:
`foreign_cpus` between -0.43 and 0.43 at 18 threads and between -0.61 and 0.61
at 36, on a machine that was seen to be quiet. When it is outside, the run of
record does not start: either something is still running, or the count is wrong
at many threads and its limits are to be looked at first. The ratios of this
round are not looked at.

**2. The run of record**, 97 minutes on this machine: keep it free for two hours.

```sh
sg docker -c "nohup tools/bench/readers.sh $F /opt/lasr/rlib /usr/local/bin 7 \
    > $D/p1-11-readers.log 2>&1" &
```

`== done` ends the log. Then the tables, `quiet` first:

```sh
python3 tools/bench/readers.py $D/p1-11-readers.log quiet
python3 tools/bench/readers.py $D/p1-11-readers.log
```

**3. Only where too few rounds count**, that number of threads again, 16 in
this example, with a log of its own. The variables stand before `sg`:

```sh
PARTS="setup selftest checks series paired" THREADS="16" sg docker -c \
    "nohup tools/bench/readers.sh $F /opt/lasr/rlib /usr/local/bin 7 \
    > $D/p1-11-readers-16.log 2>&1" &
```

**4. The readers beside the decoder of phase 0**, in 14 minutes, which tells what
the reader costs above it:

```sh
PARTS="setup selftest decoder" THREADS="1 4 8 16" sg docker -c \
    "tools/bench/readers.sh $F /opt/lasr/rlib /usr/local/bin 5 \
    > $D/p1-11-readers-decoder.log 2>&1"
python3 tools/bench/readers.py $D/p1-11-readers-decoder.log decoder quiet
```

**5. At the very end**, when no number of threads is left to measure again, all
the logs go into the repository, and the files away:

```sh
mkdir -p tools/bench/results && cp $D/p1-11-readers*.log tools/bench/results/
cp $D/first.log tools/bench/results/p1-11-first.log
rm -r $D
```

The logs are written outside the repository, so that they do not count as a
change in what they say of the tree. A log that is committed between two runs
keeps the tree clean, too.

With lasR and LAStools built on the machine, as on that of phase 0,
`LASR_IMAGE` is left out and the two directories are those of P1-0:
`$REF/rlib-c16f7aa9` and `$REF/src/LAStools-c46290e/bin64`.

### Results

**Nothing disturbed the run** (table `quiet`): of the 161 processes and series
watched, and the 40 of the second log, none was above a limit. The CPU that lost
most lost 0.18 % to the hypervisor, others kept between -0.03 and 0.06 CPUs busy,
and at one thread the wall time of a round was at most 0.08 % above its CPU time.
So every round counts, 7 of 7 and 5 of 5, and nothing was measured again. The
CPUs were read at 3.0 to 3.6 GHz, at 3.4 for the most part. The lowest reading of
lasR's CPU at one thread is 1.2 GHz, in its series and in round 2, whose times
are the medians of the seven rounds: it did not touch the result. A CPU that is
idle is read at its nominal 3.0 GHz. That is why many processes of the readers
have a median of 3.0 in the log at 8 threads and more: one thread reads the
reference there first, untimed.

The round before the run (Commands, 1) had shown the count of other work to hold
at 18 and 36 threads: from -0.01 to 0.03 CPUs, no process disturbed
([p1-11-first.log](../tools/bench/results/p1-11-first.log)).

**The points are the same.** Every run of the readers passed its checks against
the reference that `las2las` wrote. `summarise()` and a `callback()` of lasR gave
the 45,243,335 points, the points of each class and the sums of the coordinates
of P0-4 (Correctness there).

**QR-1 is met**: the readers load the tile 1.27, 1.30, 1.44 and 1.82 times as
fast as lasR at 1, 4, 8 and 16 threads (table `qr1`; the target is 1).

| Pair | Threads | Median | Range | Target met |
|---|---|---|---|---|
| load / lasR `nothing(read = TRUE)` | 1 | 1.267 | 1.260 to 1.285 | yes |
| load / lasR `nothing(read = TRUE)` | 4 | 1.301 | 1.297 to 1.305 | yes |
| load / lasR `nothing(read = TRUE)` | 8 | 1.444 | 1.442 to 1.450 | yes |
| load / lasR `nothing(read = TRUE)` | 16 | 1.815 | 1.794 to 1.827 | yes |
| load / lasR `nothing(read = TRUE)` | 18 | 1.946 | 1.926 to 1.960 | not judged |
| load / lasR `nothing(read = TRUE)` | 36 | 2.698 | 2.664 to 2.951 | not judged |
| load from memory, as the baseline / lasR `nothing(read = TRUE)` | 1 | 1.267 | 1.264 to 1.285 |  |
| load from memory, as the baseline / lasR `nothing(read = TRUE)` | 4 | 1.302 | 1.299 to 1.306 |  |
| load from memory, as the baseline / lasR `nothing(read = TRUE)` | 8 | 1.445 | 1.444 to 1.454 |  |
| load from memory, as the baseline / lasR `nothing(read = TRUE)` | 16 | 1.817 | 1.801 to 1.829 |  |
| load from memory, as the baseline / lasR `nothing(read = TRUE)` | 18 | 1.949 | 1.925 to 1.962 |  |
| load from memory, as the baseline / lasR `nothing(read = TRUE)` | 36 | 2.707 | 2.684 to 2.945 |  |
| stream / lasR `nothing(stream = TRUE)` | 1 | 1.292 | 1.280 to 1.306 |  |
| stream / lasR `nothing(stream = TRUE)` | 4 | 1.249 | 1.244 to 1.258 |  |
| stream / lasR `nothing(stream = TRUE)` | 8 | 1.257 | 1.254 to 1.259 |  |
| stream / lasR `nothing(stream = TRUE)` | 16 | 1.295 | 1.290 to 1.300 |  |
| stream / lasR `nothing(stream = TRUE)` | 18 | 1.324 | 1.302 to 1.336 |  |
| stream / lasR `nothing(stream = TRUE)` | 36 | 1.990 | 1.899 to 2.395 |  |
| load / lasR `nothing(read = TRUE)` with a CPU more than workers | 4 | 1.228 | 1.219 to 1.235 |  |
| load / lasR `nothing(read = TRUE)` with a CPU more than workers | 8 | 1.357 | 1.356 to 1.362 |  |
| load / lasR `nothing(read = TRUE)` with a CPU more than workers | 16 | 1.699 | 1.681 to 1.751 |  |

With a CPU more than lasR has workers, which gives its main thread a core of its
own, lasR is still slower: the ratios are 1.23, 1.36 and 1.70 at 4, 8 and 16
threads.

These ratios favour the readers a little: lasR's time holds the freeing of its
points, and theirs does not (What is timed). With `free_s` added to the time of
the readers, the medians are 1.27, 1.29, 1.42 and 1.72 at 1, 4, 8 and 16 threads,
and QR-1 is met as well.

At 16 threads most of the lead is not in decoding. lasR's main thread alone copies
the points into one cloud: it used 2.65 s of CPU in a `read` of 2.82 s. The
readers keep the columns of each batch and never join them. Where neither side
keeps the points, `stream`, the ratio is 1.25 to 1.30 at every number of threads
that decides.

**QR-2 is met**: a load of X, Y, Z and the classification is 1.67 to 1.71 times
as fast as one of every attribute (table `qr2`; the target is 1.5).

| Pair | Threads | Median | Range | Target met |
|---|---|---|---|---|
| load: X, Y, Z and classification / all | 1 | 1.706 | 1.688 to 1.714 | yes |
| load: X, Y, Z and classification / all | 4 | 1.714 | 1.705 to 1.718 | yes |
| load: X, Y, Z and classification / all | 8 | 1.697 | 1.691 to 1.708 | yes |
| load: X, Y, Z and classification / all | 16 | 1.672 | 1.670 to 1.677 | yes |
| load: X, Y, Z and classification / all | 18 | 1.675 | 1.672 to 1.679 | not judged |
| load: X, Y, Z and classification / all | 36 | 1.671 | 1.658 to 1.685 | not judged |
| load from memory, as the baseline: X, Y, Z and classification / all | 1 | 1.705 | 1.689 to 1.720 |  |
| load from memory, as the baseline: X, Y, Z and classification / all | 4 | 1.712 | 1.702 to 1.715 |  |
| load from memory, as the baseline: X, Y, Z and classification / all | 8 | 1.697 | 1.690 to 1.705 |  |
| load from memory, as the baseline: X, Y, Z and classification / all | 16 | 1.675 | 1.670 to 1.679 |  |
| load from memory, as the baseline: X, Y, Z and classification / all | 18 | 1.676 | 1.672 to 1.681 |  |
| load from memory, as the baseline: X, Y, Z and classification / all | 36 | 1.681 | 1.657 to 1.686 |  |

The rates (table `rates`), in million points per second, median (best). `zc` is
X, Y, Z and the classification:

| Series | 1 | 4 | 8 | 16 | 18 | 36 |
|---|---|---|---|---|---|---|
| readers-load-all | 1.86 (1.88) | 7.39 (7.43) | 14.77 (14.80) | 29.33 (29.36) | 32.78 (32.82) | 43.82 (43.90) |
| readers-load-zc | 3.18 (3.19) | 12.67 (12.69) | 25.06 (25.20) | 49.06 (49.15) | 54.93 (55.01) | 73.21 (73.87) |
| readers-memory-all | 1.87 (1.88) | 7.41 (7.44) | 14.80 (14.84) | 29.37 (29.40) | 32.86 (32.90) | 43.88 (43.90) |
| readers-memory-zc | 3.19 (3.19) | 12.68 (12.71) | 25.10 (25.19) | 49.18 (49.35) | 55.07 (55.18) | 73.49 (73.87) |
| readers-stream-all | 1.95 (1.96) | 7.79 (7.80) | 15.48 (15.53) | 30.52 (30.57) | 34.17 (34.20) | 44.69 (45.05) |
| lasr-read | 1.43 (1.46) | 5.62 (5.63) | 10.18 (10.21) | 16.14 (16.55) | 16.85 (16.98) | 15.90 (16.29) |
| lasr-stream | 1.51 (1.52) | 6.25 (6.25) | 12.29 (12.31) | 23.54 (23.63) | 25.76 (26.11) | 21.96 (22.62) |
| lasr-summarise | 1.16 (1.17) | 4.94 (5.00) | 5.62 (5.73) | 5.69 (5.79) | 5.67 (5.76) | 4.76 (4.89) |

From 16 threads on lasR's `read` stays at 16 to 17 million here, and the readers
gain a third from the second threads of the cores.

**At 1 to 8 threads the lead is smaller than that of the baselines**, which were
1.45, 1.44, 1.61 and 1.69 for the decoder of phase 0 on the i9-14900K. To tell
the machine from the reader, the second log pairs the reader with that decoder on
this machine, both loading from memory, in 5 rounds (table `decoder`):

| Pair | Threads | Median | Range |
|---|---|---|---|
| readers / decoder, all | 1 | 0.928 | 0.925 to 0.929 |
| readers / decoder, all | 4 | 0.939 | 0.936 to 0.941 |
| readers / decoder, all | 8 | 0.942 | 0.941 to 0.946 |
| readers / decoder, all | 16 | 0.951 | 0.948 to 0.955 |
| readers / decoder, zc | 1 | 0.983 | 0.981 to 0.986 |
| readers / decoder, zc | 4 | 0.990 | 0.976 to 0.997 |
| readers / decoder, zc | 8 | 0.978 | 0.976 to 0.984 |
| readers / decoder, zc | 16 | 0.980 | 0.976 to 0.983 |

So the reader takes 5 to 8 % longer than the decoder of phase 0 with every
attribute, and 1 to 2 % longer with four columns. The two are not quite alike:
the reader makes columns for each batch and starts its threads for each run (What
is timed). Dividing one table by the other, which no round paired, the decoder of
phase 0 would be 1.37, 1.39, 1.53 and 1.91 times as fast as lasR here. At 1 to 8
threads about half of what the lead lost is then the reader's. The rest is of
what else differs between the two measurements, the machine above all, and also
the C library of the readers, the container of lasR, and baselines above one
thread that no round paired and that are known to 3 %, so that the half is no
sharp figure. At 16 threads the i9-14900K had 14 CPUs on 7
cores.

**Uncompressed, small batches are faster** (table `batches`), in million points
per second:

| Batch | readers-stream-all, 1 threads | readers-stream-zc, 1 threads | readers-stream-all, 16 threads | readers-stream-zc, 16 threads |
|---|---|---|---|---|
| 4096 | 41.30 | 91.07 | 637.23 | 1342.53 |
| 16384 | 41.51 | 90.65 | 643.58 | 1362.75 |
| 65536 | 36.82 | 80.09 | 356.53 | 681.38 |
| 262144 | 36.36 | 77.90 | 188.36 | 383.74 |
| 1048576 | 23.51 | 47.67 | 166.76 | 335.38 |

Batches of 4,096 and of 16,384 points are alike. At one thread batches of a
million take 1.8 to 1.9 times as long. At 16 threads batches of 65,536 already
take 1.8 to 2.0 times as long, and batches of a million 3.8 to 4.1 times. That
points to the caches, which was not measured. The streams of this table only fill
columns. What the stages do with a batch adds to it, so that the engine chooses
its size with its own measurement (plan, notes of phase 1).

## P0-6: the remote stack

Measured on 2026-12-11 in one run of `spikes/run_p06.sh` from commit
`82ae513`, 13:42 to 15:57. Its last part, the cost of the dependency,
stopped on an error of its script at its start (the first `depcost`
section of the log); it ran again from commit `e021978`, which fixes the
script, at 16:05 (the second). After an independent review, the parts
`lasrwarm`, `threads`, `edges`, `sign` and `tlsroots` ran from commit
`421a3b2` at 16:54 to 16:56; their sections follow in the same log, each
with its commit. The output is committed as
[spikes/results/p0-6.log](../spikes/results/p0-6.log); every number below
is computed from it by `spikes/tables_p06.py`:
`python3 spikes/tables_p06.py spikes/results/p0-6.log NAME` prints table
`NAME`.

What the `dirty` counts of the log are: 1 is the log itself, written
during the run; the 4 of the first `depcost` section are the log, the new
`spikes/gdal_stats.py`, and the table script and a comment of
`spikes/Cargo.toml`, both changed but not yet committed then (they were
committed in `3b7b44b`). Two changes were made to the log after it was
written: GDAL's network statistics, which list every file and ran to
2.6 MB, were shortened to their totals and a summary per kind of file by
`spikes/gdal_stats.py`, which `run_p06.sh` now applies itself; and
`spikes/scrub_logs.py` removed local details (see the top of this
document). Every other line is as written. The commits after `82ae513`
change no result: the fetcher's depth bound (31, depths here go to 11),
its stop at the 20th throttling answer rather than the 21st (none came)
and its messages without query strings (no URL here has one). The
programs are in [spikes](../spikes/Cargo.toml), as for P0-4 and P0-5.

### Host and network

The machine of P0-4 and P0-5, as shared as then, though quieter during
this run: the load average stayed between 0.6 and 5.3 during the sweep
(table `loads`). Every program ran on the 16 efficiency cores, logical
CPUs 16 to 31 (`taskset -c 16-31`), which were busy 0 to 8 % before each
run. The first run ran at niceness 10, seen with `ps` during the run but
not written to the log; the sections added after the review record their
niceness, 5.

The machine reaches the internet over 2.5 Gb/s Ethernet behind a router.
The endpoint, `s3-us-west-2.amazonaws.com`, is far from it: a TCP
connection takes one round trip of about 0.26 s, the TLS handshake one
more, and the first answer on a new connection comes 0.28 s after the
handshake. S3 answers over HTTP/1.1 only. Table `link`:

5 requests of ept.json with curl, seconds, median (lowest to highest):

| Step | Seconds |
|---|---|
| TCP connection | 0.257 (0.256 to 0.258) |
| TLS handshake | 0.261 (0.260 to 0.268) |
| Request to first byte | 0.278 (0.275 to 0.287) |

What limits the throughput between the endpoint and this host was not
measured apart.

### Data and query

| | |
|---|---|
| Dataset | USGS 3DEP `AZ_BrawleyRillito_TL_2018`, `https://s3-us-west-2.amazonaws.com/usgs-lidar-public/AZ_BrawleyRillito_TL_2018/ept.json`: EPT 1.1.0, `laszip` tiles, JSON hierarchy, 2,012,169,181 points, span 128, EPSG:3857 |
| Cube (`bounds`) | X −12,468,418 to −12,358,244, Y 3,703,535 to 3,813,709, Z −53,762 to 56,412 |
| Query | The rectangle of lasR's EPT benchmark (`benchmarks/ept/ept_parallel_acquisition.R` on lasR's branch `benchmark-ept-acqusition`): X −12,416,511.5 to −12,410,150.5, Y 3,755,441.5 to 3,761,802.5, 6,361 m by 6,361 m (10,000 acres) centred in `boundsConforming`, which is also the centre of the cube; no bound in Z |
| Answer | 58,636,837 points inside the rectangle, edges included |
| Tiles | 1,592 touch the rectangle, depths 0 to 11, 390,893,192 bytes, 61,437,980 points; LAS 1.2, point format 1 with one extra byte (29-byte records), scale 0.001 |
| Where the points are | Not spread over the rectangle: the 1,563 tiles of depth 6 to 11, which hold 61,273,628 of the points, all lie in one column of depth-6 cubes, X −12,416,773.9 to −12,415,052.5; inside the rectangle that is its western 1,459 m of 6,361 m (table `populated`) |
| Hierarchy | 9 files, 53,858 bytes: the root file and 8 of the 279 files its depth-6 keys point to |

### What runs

**The fetcher**, `spikes/src/bin/ept_fetch.rs` with `spikes/src/ept.rs`
and `spikes/src/remote.rs`:

- one `ureq` 3.6.0 agent, default features off and `rustls` on (rustls
  0.23.48 with aws-lc-rs 1.19.0 and the roots of `webpki-roots`), shared by
  N worker threads. Its idle pool holds 2N connections per host; it has the
  timeouts of IO-8 (name resolution and connection 10 s, idle read 30 s);
  it sends no `Accept-Encoding`; the program inspects the status codes.
  The User-Agent is `ureq`'s own, `ureq/3.6.0`;
- `ept.json`, then the hierarchy in rounds. Each file is read whole; every
  key is a node, with no assumption that its parent or the root tile exists
  (IO-39); a node is kept when its cube touches the rectangle in X and Y,
  edges included (the closed test of IO-34); a count of −1 puts its file in
  the next round, a count of 0 is skipped. The files of a round are fetched
  concurrently by the same N workers;
- the tiles in key order: each worker takes the next tile, GETs it whole
  (IO-40) and reads its body to the end, so that the connection goes back
  to the pool;
- retries as IO-9: up to 5, back-off 0.2 s × 2^k times a random factor
  from 0.5 to 1.5, for the transient statuses of IO-9 and for every
  transport error (IO-9 names connection errors and timeouts; this program
  does not tell them apart). The run stops at the 20th answer 429 or 503;
- counted per run: requests and bytes of `ept.json`, of hierarchy files and
  of tiles apart; answers per status; retries; answers that carry
  `Connection: close`; connections opened and the time to open them, by
  wrapping `ureq`'s default connector, which its pool calls only when it
  has no idle connection to give; name resolutions and their time, by
  wrapping its resolver; the time of each request to its headers and to the
  end of its body; the CPU time of the process;
- **with decoding** (`--decode 16`), each body goes through a channel to a
  rayon pool of 16 threads, which decodes the whole tile, all attributes,
  with the sequential decompressor of `laz` 0.14.0 and counts the points
  inside the rectangle, edges included, with coordinates computed as LASlib
  and PDAL compute them (`scale × stored + offset` in `f64`). The bytes
  received and not yet decoded are limited to 512 MiB as IO-14 says: a
  worker waits before its next request while the limit is reached. Their
  peak is recorded.

Every run is checked: 1,592 tiles, each answered 200 with the length its
`Content-Length` announced, each a LAS file whose header holds the point
count the hierarchy gives; with decoding, also 61,437,980 points decoded
and 58,636,837 inside. A run that fails a check stops the series.

**PDAL** 2.9.0 runs the pipeline of lasR's benchmark
(`benchmarks/ept/ept_pdal_compare.sh` on the same branch): `readers.ept`
with the rectangle as `bounds` and `requests` 4 or 16, then
`filters.stats`. The count of `filters.stats` is checked. PDAL picks its
stream mode for this pipeline by itself.

**lasR** runs `spikes/lasr/ept.R`: `reader_rectangles(...) + summarise()`
as in lasR's benchmark, checked on `npoints`, after a warm-up that reads
the root tile, `reader(depth = 0) + summarise()`. lasR's benchmark runs
this warm-up with `sequential()`; here it runs with the strategy of the
query:

- the reference, 0.23.0 at `d106d8a45ef7`, with `exec()`'s default
  strategy, `concurrent_points(half_cores())`: 8 threads here, half of the
  16 CPUs it may use (table `threads`). Its EPT reader reads one tile at a
  time through GDAL's `/vsicurl/`;
- the branch `parallel-ept-acquisition` at `67b1cb14` (lasR 0.22.0), built
  from `git archive` into its own private library, with
  `concurrent_files(16)`. Its EPT reader fetches each tile whole into
  memory, up to 4 tiles ahead (`LASR_EPT_PREFETCH`).

GDAL counts the HEAD and GET requests and the bytes of its process and
prints them when R exits (`CPL_VSIL_SHOW_NETWORK_STATS=YES`). The
requests of a query are those of its process minus those of a process
that runs the warm-up alone with the same strategy. The first run made
those warm-up processes with the default strategy, which is the
reference's but not the branch's; they were run again with the query's
strategy after the review (table `warmups`), and the tables subtract
those. In a test on a small rectangle, GDAL's debug log (`CPL_DEBUG` and
`CPL_LOG`) held a size request for every tile but no line for their
downloads, so it is not used.

**Rounds.** The sweep has 3 rounds. Each runs once: the fetcher fetching
only at 1, 2, 4, 8, 16, 32 and 64 connections, decoding at 16 and 64
connections, and, in the first two rounds, PDAL at 4 and 16. The order
turns by three places from one round to the next. A check run, decoding at
16 connections, comes first. lasR runs once per build after the sweep: the
reference takes 61 minutes.

**Download.** One pass over the query is 390,893,192 bytes of tiles and
56,377 bytes of metadata. The run made 28 passes with the fetcher, 4 with
PDAL and 2 with lasR; after the review, the edge counts and the warm-ups
took 0.05 GB more (table `budget`):

One pass of the fetcher: 390,949,569 bytes, metadata included.

| Program | Runs | GB downloaded | How |
|---|---|---|---|
| Fetcher | 28 | 10.95 | counted |
| Fetcher, edge counts (after the review) | 4 | 0.045 | counted |
| PDAL | 4 | 1.56 | one pass each, estimated |
| lasR, warm-ups included |  | 0.96 | GDAL's statistics |
| Total |  | 13.51 |  |

With the tests before the run (one pass and a few small rectangles, about
0.42 GB), the two MinIO images pulled (one of them by mistake, removed at
once) and the crates of the variants of table `tlsroots`, this work
package downloaded about 14 GB.

### Correctness

From tables `check` and `edges`:

- The fetcher selects 1,592 tiles, decodes their 61,437,980 points and
  finds **58,636,837 inside the rectangle, edges included**: lasR's
  number.
- The points on the edges, each edge counted on its own: 49 on the west
  edge, none on the south, east and north edges. The half-open cell of
  DM-21, `[xmin, xmax) × (ymin, ymax]`, keeps the west and north edges, so
  it gives the same count.
- All 28 runs of the fetcher passed their checks; the 7 that decoded found
  58,636,837 points each. The 4 runs of PDAL and the 2 runs of lasR
  returned 58,636,837 points.
- The walk read every key of every hierarchy file it loaded (2,351 keys),
  with no assumption about parents; the root file of this dataset has a
  root tile, so the case without one is covered only by the unit test of
  `spikes/src/ept.rs`.

Points on each edge of the rectangle: the fetcher decodes the tiles that
touch the edge, given as a degenerate rectangle, and counts the points on
it:

| Edge | Tiles | Bytes | Points decoded | Points on the edge |
|---|---|---|---|---|
| west | 170 | 41,048,390 | 5,920,261 | 49 |
| south | 15 | 1,697,495 | 157,735 | 0 |
| east | 9 | 413,520 | 31,534 | 0 |
| north | 23 | 1,501,684 | 121,589 | 0 |

### Results

Fetching only, per number of connections; the rate is the tile bytes over
the time of the tile phase, which starts after the hierarchy (about 2 s);
medians of the rounds (lowest to highest round), table `fetch`:

| Connections | Rounds | MB/s of tiles | Tile phase (s) | Whole run (s) | Connections opened | Requests per run | Retries, all rounds | 429 and 503, all rounds | Answers with `Connection: close` | Answers, all rounds | CPU (s) |
|---|---|---|---|---|---|---|---|---|---|---|---|
| 1 | 3 | 0.81 (0.71 to 0.81) | 484.0 (482.1 to 549.8) | 487.4 (485.5 to 553.2) | 17 (17 to 17) | 1602 | 0 | 0 | 16 (16 to 16) | 200: 4806 | 1.5 |
| 2 | 3 | 1.61 (1.37 to 1.63) | 242.4 (239.8 to 285.5) | 244.9 (242.3 to 288.0) | 17 (17 to 17) | 1602 | 0 | 0 | 15 (15 to 15) | 200: 4806 | 1.5 |
| 4 | 3 | 3.21 (2.94 to 3.22) | 121.7 (121.5 to 133.1) | 123.8 (123.7 to 135.3) | 19 (19 to 19) | 1602 | 0 | 0 | 15 (15 to 15) | 200: 4806 | 1.5 |
| 8 | 3 | 6.39 (6.19 to 6.44) | 61.2 (60.7 to 63.2) | 63.1 (62.7 to 65.1) | 21 (19 to 22) | 1602 | 0 | 0 | 15 (14 to 15) | 200: 4806 | 1.4 |
| 16 | 3 | 12.57 (12.55 to 12.70) | 31.1 (30.8 to 31.1) | 33.0 (32.7 to 33.1) | 24 (24 to 24) | 1602 | 0 | 0 | 11 (11 to 12) | 200: 4806 | 1.2 |
| 32 | 3 | 24.85 (24.79 to 24.89) | 15.7 (15.7 to 15.8) | 17.7 (17.6 to 17.7) | 32 (32 to 32) | 1602 | 0 | 0 | 0 (0 to 0) | 200: 4806 | 1.2 |
| 64 | 3 | 41.77 (39.16 to 43.19) | 9.4 (9.1 to 10.0) | 11.3 (11.0 to 11.9) | 64 (64 to 64) | 1602 | 0 | 0 | 0 (0 to 0) | 200: 4806 | 1.1 |

The rate at twice the connections over the rate in the same round, and
the rate over N times the rate at one connection in the same round
(table `steps`):

| Connections | Rate ratio, same round | Rate over N times the rate at 1 |
|---|---|---|
| 1 to 2 | 1.99 (1.93 to 2.02) | 0.99 (0.96 to 1.01) |
| 2 to 4 | 1.99 (1.97 to 2.15) | 1.00 (0.99 to 1.03) |
| 4 to 8 | 2.00 (1.99 to 2.11) | 1.00 (0.98 to 1.09) |
| 8 to 16 | 1.99 (1.95 to 2.03) | 0.98 (0.97 to 1.11) |
| 16 to 32 | 1.97 (1.96 to 1.98) | 0.96 (0.96 to 1.09) |
| 32 to 64 | 1.69 (1.57 to 1.74) | 0.84 (0.75 to 0.92) |

Per tile request, seconds, median over the rounds of each quantile; the
maximum over all rounds:

| Connections | To headers, p50 | Whole, p50 | p90 | p99 | Max | Opening a connection (s) | Name resolution per request (ms) | Last request issued / tile phase (s) |
|---|---|---|---|---|---|---|---|---|
| 1 | 0.283 | 0.286 | 0.297 | 1.308 | 1.88 | 0.520 | 3.14 | 483.5 / 484.0 |
| 2 | 0.283 | 0.286 | 0.300 | 1.126 | 1.96 | 0.521 | 2.74 | 242.1 / 242.4 |
| 4 | 0.282 | 0.286 | 0.299 | 0.818 | 1.91 | 0.520 | 2.46 | 121.1 / 121.7 |
| 8 | 0.282 | 0.285 | 0.298 | 0.794 | 1.90 | 0.519 | 2.27 | 60.3 / 61.2 |
| 16 | 0.281 | 0.285 | 0.293 | 0.802 | 1.84 | 0.519 | 1.99 | 29.9 / 31.1 |
| 32 | 0.281 | 0.284 | 0.295 | 1.060 | 2.08 | 0.525 | 1.80 | 15.4 / 15.7 |
| 64 | 0.281 | 0.286 | 0.541 | 1.573 | 2.98 | 0.540 | 1.65 | 9.1 / 9.4 |

The last column is when the last tile request was issued and when the tile
phase ended: the tail after the last request is one request long.

Where the time of a request goes, table `phases`:

Per tile request, fetching only: the time to the headers and to the end of
the body, and the rate of the body after the headers for tiles of 200 kB or
more (MB/s); median of the rounds (lowest to highest round):

| Connections | To headers, p50 (s) | To headers, p90 (s) | Whole, p50 (s) | Whole, p90 (s) | Body rate, p50 | Body rate, p10 |
|---|---|---|---|---|---|---|
| 1 | 0.283 (0.282 to 0.327) | 0.291 (0.291 to 0.359) | 0.286 (0.286 to 0.333) | 0.297 (0.296 to 0.369) | 80.3 (70.2 to 87.4) | 39.53 (24.62 to 53.69) |
| 2 | 0.283 (0.282 to 0.332) | 0.293 (0.290 to 0.361) | 0.286 (0.285 to 0.339) | 0.300 (0.295 to 0.377) | 83.5 (60.7 to 83.7) | 47.66 (17.18 to 47.94) |
| 4 | 0.282 (0.282 to 0.316) | 0.291 (0.289 to 0.351) | 0.286 (0.285 to 0.321) | 0.299 (0.296 to 0.360) | 76.2 (70.3 to 82.2) | 36.47 (24.60 to 37.20) |
| 8 | 0.282 (0.282 to 0.286) | 0.290 (0.289 to 0.327) | 0.285 (0.285 to 0.290) | 0.298 (0.293 to 0.339) | 75.5 (73.8 to 83.7) | 29.12 (25.17 to 58.80) |
| 16 | 0.281 (0.280 to 0.282) | 0.288 (0.287 to 0.294) | 0.285 (0.284 to 0.285) | 0.293 (0.292 to 0.305) | 80.5 (79.9 to 88.3) | 49.30 (31.54 to 63.94) |
| 32 | 0.281 (0.281 to 0.281) | 0.288 (0.288 to 0.288) | 0.284 (0.284 to 0.285) | 0.295 (0.293 to 0.297) | 79.4 (78.5 to 87.7) | 42.52 (34.18 to 46.67) |
| 64 | 0.281 (0.280 to 0.281) | 0.290 (0.288 to 0.290) | 0.286 (0.285 to 0.286) | 0.541 (0.539 to 0.541) | 68.4 (62.8 to 71.0) | 1.14 (1.06 to 1.27) |

Up to 32 connections the time to the headers and the whole request differ
by a few milliseconds in every run that only fetched. At 64 the time to
the headers is the same, but the
90th percentile of the whole request is 0.54 s and the slowest tenth of
the bodies arrive at about 1.1 MB/s: at least a tenth of the bodies took
about one more round trip after their headers. One run below 64 shows
the same pattern: the decoding run at 16 connections of round 1 (headers
0.290 s and whole request 0.531 s at the 90th percentile, slowest tenth of
the bodies at 1.56 MB/s); the two other rounds of that setting do not.

The time to the headers drifted during the run (table `drift`): its median
was 0.343 s in the check run and 0.316 to 0.332 s in the runs at 1, 2 and
4 connections of round 1 (13:43 to 13:59), and 0.280 to 0.286 s in every
later run, 11 to 18 % less. This is why round 1 is the lowest round at 1,
2 and 4 connections in table `fetch` (0.71, 1.37 and 2.94 MB/s against
medians of 0.81, 1.61 and 3.21).

Every run of the fetcher in the order it ran: the median time of its tile
requests to the headers and to the end (s):

| Setting | Round | Start (UTC) | To headers, p50 | Whole, p50 |
|---|---|---|---|---|
| check | 0 | 13:42 | 0.343 | 0.349 |
| f1 | 1 | 13:43 | 0.327 | 0.333 |
| f2 | 1 | 13:52 | 0.332 | 0.339 |
| f4 | 1 | 13:57 | 0.316 | 0.321 |
| f8 | 1 | 13:59 | 0.286 | 0.290 |
| f16 | 1 | 14:00 | 0.282 | 0.285 |
| f32 | 1 | 14:01 | 0.281 | 0.284 |
| f64 | 1 | 14:01 | 0.280 | 0.285 |
| d16 | 1 | 14:01 | 0.281 | 0.286 |
| d64 | 1 | 14:02 | 0.281 | 0.285 |
| f8 | 2 | 14:10 | 0.282 | 0.285 |
| f16 | 2 | 14:11 | 0.281 | 0.285 |
| f32 | 2 | 14:11 | 0.281 | 0.285 |
| f64 | 2 | 14:12 | 0.281 | 0.286 |
| d16 | 2 | 14:12 | 0.281 | 0.285 |
| d64 | 2 | 14:13 | 0.281 | 0.286 |
| f1 | 2 | 14:20 | 0.282 | 0.286 |
| f2 | 2 | 14:28 | 0.283 | 0.286 |
| f4 | 2 | 14:32 | 0.282 | 0.286 |
| f64 | 3 | 14:35 | 0.281 | 0.286 |
| d16 | 3 | 14:35 | 0.282 | 0.286 |
| d64 | 3 | 14:35 | 0.281 | 0.284 |
| f1 | 3 | 14:36 | 0.283 | 0.286 |
| f2 | 3 | 14:44 | 0.282 | 0.285 |
| f4 | 3 | 14:48 | 0.282 | 0.285 |
| f8 | 3 | 14:50 | 0.282 | 0.285 |
| f16 | 3 | 14:51 | 0.280 | 0.284 |
| f32 | 3 | 14:51 | 0.281 | 0.284 |

Fetching while decoding on 16 threads, against fetching only in the same
round; points per second are the 58,636,837 points over the wall time of
the run (table `decode`):

| Connections | Rounds | Wall (s) | M points/s | MB/s of tiles | Tile phase over fetch only, same round | Peak bytes waiting (MB) | Waits on the 512 MiB limit | CPU (s) | Peak memory (MiB) |
|---|---|---|---|---|---|---|---|---|---|
| 16 | 3 | 33.3 (33.2 to 35.0) | 1.76 (1.67 to 1.77) | 12.5 (11.8 to 12.5) | 1.02 (1.01 to 1.06) | 2.6 | 0 | 21.8 (21.7 to 23.1) | 79 |
| 64 | 3 | 11.3 (11.1 to 11.7) | 5.17 (5.01 to 5.30) | 41.5 (40.0 to 42.9) | 0.98 (0.97 to 1.04) | 5.9 | 0 | 21.8 (21.8 to 22.7) | 138 |
| 16 (check run) | 1 | 39.4 | 1.49 | 10.4 |  | 2.1 | 0 | 21.6 | 75 |

PDAL and the fetcher (table `baselines`):

Process wall time, seconds; PDAL's time over the fetcher's in the same
round, fetching only and decoding, at the same number of connections:

| Program | Runs | Wall (s) | M points/s | CPU (s) | Peak memory (MiB) | Over fetch only | Over decoding |
|---|---|---|---|---|---|---|---|
| PDAL `requests` 4 | 2 | 268.3 (267.9 to 268.7) | 0.22 (0.22 to 0.22) | 319.5 (319.1 to 319.9) | 125 | 2.07 (1.99 to 2.16) |  |
| PDAL `requests` 16 | 2 | 182.2 (181.3 to 183.0) | 0.32 (0.32 to 0.32) | 323.8 (322.8 to 324.9) | 319 | 5.55 (5.55 to 5.55) | 5.35 (5.23 to 5.47) |
| fetcher, fetch only, 4 connections | 3 | 123.8 (123.7 to 135.2) | 0.47 (0.43 to 0.47) | 1.5 (1.4 to 1.5) | 12 |  |  |
| fetcher, fetch only, 16 connections | 3 | 33.0 (32.7 to 33.1) | 1.78 (1.77 to 1.79) | 1.3 (1.2 to 1.3) | 27 |  |  |
| fetcher, fetch only, 64 connections | 3 | 11.3 (11.0 to 11.9) | 5.21 (4.93 to 5.35) | 1.1 (1.1 to 1.2) | 89 |  |  |
| fetcher, decoding, 16 connections | 3 | 33.3 (33.2 to 35.0) | 1.76 (1.67 to 1.77) | 21.8 (21.7 to 23.1) | 79 |  |  |
| fetcher, decoding, 64 connections | 3 | 11.3 (11.1 to 11.7) | 5.17 (5.01 to 5.30) | 21.8 (21.8 to 22.7) | 138 |  |  |

From `requests` 4 to 16, PDAL's wall time fell from 268.3 to 182.2 s while
its CPU time stayed at 320 to 324 s. In a sample of 3 s taken with
`top -H` during its second run at 16 requests, which is not in the log,
its main thread was busy 100 % of the time and each worker 2 to 5 %.

lasR (tables `lasr`, `warmups` and `threads`):

The query alone: `exec()` and CPU from lasR's RESULT line; requests and
bytes are those of the query process minus those of a process that runs the
warm-up alone with the same strategy; peak memory is that of the query
process:

| lasR | `exec()` (s) | Process (s) | Warm-up process (s) | M points/s | Points | CPU (s) | GET | HEAD | MB | Tile GET | Tile MB | Hierarchy GET | Hierarchy MB | Peak memory (MiB) |
|---|---|---|---|---|---|---|---|---|---|---|---|---|---|---|
| lasR 0.23.0, reference, default strategy | 3662.4 | 3668.4 | 6.4 | 0.02 | 58,636,837 | 371.9 | 9698 | 1599 | 390.9 | 9690 | 390.9 | 8 | 0.04 | 232 |
| lasR 0.22.0, `parallel-ept-acquisition`, `concurrent_files(16)` | 154.7 | 201.6 | 47.7 | 0.38 | 58,636,837 | 272.3 | 2239 | 1880 | 565.6 | 2239 | 565.6 | 0 | 0.00 | 507 |

GET requests per file in the query process, warm-up included (the warm-up
reads `ept.json`, hierarchy files and the root tile), as requests: files:

| lasR | Files | Number | GET per file | Bytes |
|---|---|---|---|---|
| lasR 0.23.0, reference, default strategy | hierarchy | 9 | 1: 9 | 53,858 |
| lasR 0.23.0, reference, default strategy | `ept.json` | 1 | 1: 1 | 2,519 |
| lasR 0.23.0, reference, default strategy | tiles | 1592 | 1: 6, 2: 10, 3: 11, 4: 9, 5: 374, 6: 556, 7: 617, 8: 9 | 390,893,192 |
| lasR 0.22.0, `parallel-ept-acquisition`, `concurrent_files(16)` | hierarchy | 282 | 1: 282 | 1,161,032 |
| lasR 0.22.0, `parallel-ept-acquisition`, `concurrent_files(16)` | `ept.json` | 1 | 1: 1 | 2,519 |
| lasR 0.22.0, `parallel-ept-acquisition`, `concurrent_files(16)` | tiles | 1592 | 1: 1105, 2: 380, 3: 66, 4: 33, 5: 3, 6: 5 | 565,652,536 |

Processes that run the warm-up alone (`reader(depth = 0) + summarise()`):
the first two with the default strategy, from the first run; the last two
with the strategy of the query they belong to, added after the review:

| Section | Start (UTC) | Strategy | Process (s) | CPU (s) | GET | HEAD | Bytes | Hierarchy files | Tile files |
|---|---|---|---|---|---|---|---|---|---|
| `lasr warmup ref` | 2026-12-11 14:52 | default | 5.9 | 2.3 | 6 | 3 | 33,500 | 1 | 1 |
| `lasr warmup pea` | 2026-12-11 15:53 | default | 5.5 | 2.2 | 3 | 3 | 32,892 | 1 | 1 |
| `lasr warmup ref default` | 2026-12-11 16:54 | default(1) | 6.4 | 2.4 | 6 | 3 | 33,500 | 1 | 1 |
| `lasr warmup pea concurrent_files 16` | 2026-12-11 16:54 | concurrent_files(16) | 47.7 | 36.8 | 284 | 284 | 1,184,095 | 282 | 1 |

On the branch, the warm-up with `concurrent_files(16)` reads the whole
hierarchy, 282 files and 1.16 MB, and its process takes 47.7 s; with the
default strategy it reads 1 hierarchy file. The query then added no
hierarchy request: it reads its hierarchy files through GDAL's
`/vsicurl/`, which had them in its cache from the warm-up. The `exec()`
time of the query, 154.7 s, does not include the warm-up; the time of its
process, 201.6 s, does. The reference's warm-up reads the root hierarchy
file only, and its query then fetched the other 8.

What lasR sees, from `ncores()` and `half_cores()`; exec()'s default
strategy is `concurrent_points(half_cores())`:

| Library | CPUs | `ncores()` | `half_cores()` |
|---|---|---|---|
| $LASRUST_DATA/ref/rlib | 16-31 | 16 | 8 |
| $LASRUST_DATA/ref/rlib | 0-3,6-31 | 30 | 15 |
| $LASRUST_DATA/ref/rlib-pea | 16-31 | 16 | 8 |
| $LASRUST_DATA/ref/rlib-pea | 0-3,6-31 | 30 | 15 |

Tiles and bytes per point (table `sizes`); the last columns are the
spread of the bytes per point of single tiles within a depth:

1592 tiles, 390,893,192 bytes, 61,437,980 points: 6.362 bytes per point
Tile sizes (kB): min 2.7, p10 117, p25 146, median 230, p75 336, p90 394,
p99 510, max 708; mean 246
Tiles above 8 MiB: 0; above 1 MB: 0

| Depth | Tiles | Points | Bytes | Bytes per point | Per tile, p10 | Per tile, median | Per tile, p90 | Median tile (kB) |
|---|---|---|---|---|---|---|---|---|
| 0 | 1 | 1,178 | 20,544 | 17.44 | 17.44 | 17.44 | 17.44 | 21 |
| 1 | 6 | 4,853 | 82,359 | 16.97 | 15.70 | 17.16 | 19.85 | 10 |
| 2 | 6 | 15,129 | 218,680 | 14.45 | 13.52 | 14.98 | 16.53 | 30 |
| 3 | 6 | 50,762 | 654,833 | 12.90 | 11.44 | 13.33 | 14.19 | 88 |
| 4 | 6 | 60,475 | 754,372 | 12.47 | 11.73 | 12.95 | 14.03 | 89 |
| 5 | 4 | 31,955 | 400,676 | 12.54 | 11.65 | 13.36 | 14.42 | 94 |
| 6 | 8 | 152,708 | 1,485,691 | 9.73 | 6.71 | 12.31 | 12.58 | 197 |
| 7 | 23 | 431,377 | 4,219,951 | 9.78 | 6.29 | 11.35 | 12.13 | 160 |
| 8 | 73 | 1,892,133 | 16,507,445 | 8.72 | 6.68 | 9.88 | 10.69 | 245 |
| 9 | 182 | 7,286,263 | 54,489,764 | 7.48 | 6.13 | 7.80 | 8.79 | 293 |
| 10 | 574 | 32,566,698 | 194,576,258 | 5.97 | 5.27 | 5.91 | 6.88 | 340 |
| 11 | 703 | 18,944,449 | 117,482,619 | 6.20 | 5.73 | 6.23 | 6.69 | 152 |

Hierarchy files: 9, 53,858 bytes

### QR-4 on the real data

The rectangle split into 2 by 2, 4 by 4 and 8 by 8 chunks, read as
separate chunks with no cache shared between them: how many tiles would be
fetched more than once, computed from the hierarchy and the tile sizes of
the check run (table `qr4`). The column "Peak MB kept" is what IO-12
would keep with the chunks processed row by row, each shared tile kept
from the first chunk that needs it to the last:

The query as run: 1592 tiles, 390.9 MB. Chunks are the parts of the
rectangle, without buffer; a tile is needed by a chunk when its cube touches
it (the closed test):

| Chunks | Tiles needed | Their MB | Fetches without a shared cache | Fetches beyond the first | Their MB | Share of the bytes needed | Tiles needed by several chunks | Their MB | Peak MB kept, row order (IO-12) | Chunks without a tile of depth 6 or more |
|---|---|---|---|---|---|---|---|---|---|---|
| 1 by 1 | 1592 | 390.9 | 1592 | 0 | 0.0 | 0.0 % | 0 | 0.0 | 0.0 | 0 of 1 |
| 2 by 2 | 1592 | 390.9 | 1753 | 161 | 27.2 | 7.0 % | 103 | 23.0 | 23.0 | 2 of 4 |
| 4 by 4 | 1592 | 390.9 | 1986 | 394 | 59.0 | 15.1 % | 180 | 42.9 | 23.0 | 12 of 16 |
| 8 by 8 | 1592 | 390.9 | 2817 | 1225 | 181.2 | 46.4 % | 399 | 102.6 | 25.9 | 48 of 64 |

| Chunks | Tiles needed by every chunk | Their depths | Tiles needed by several chunks, per depth |
|---|---|---|---|
| 2 by 2 | 29 | 0, 1, 2, 3, 4, 5 | 0: 1, 1: 6, 2: 6, 3: 6, 4: 6, 5: 4, 6: 4, 7: 7, 8: 12, 9: 14, 10: 27, 11: 10 |
| 4 by 4 | 1 | 0 | 0: 1, 1: 6, 2: 6, 3: 6, 4: 6, 5: 4, 6: 4, 7: 13, 8: 26, 9: 32, 10: 53, 11: 23 |
| 8 by 8 | 1 | 0 | 0: 1, 1: 6, 2: 6, 3: 6, 4: 6, 5: 4, 6: 8, 7: 21, 8: 52, 9: 79, 10: 137, 11: 73 |

The rectangle is centred on the centre of the EPT cube, so the central
lines of the splits lie exactly on edges of cubes of every depth, and the
closed test gives the tiles on both sides of such a line to the chunks of
both sides: at 2 by 2 the 29 tiles of depths 0 to 5 are needed by all
four chunks; at 4 by 4 and 8 by 8, only the root tile is needed by every
chunk.

Because the points lie in the western 1,459 m of the rectangle, 2 of the
4, 12 of the 16 and 48 of the 64 chunks above need no tile of depth 6 or
more, and the table says little about a query whose points fill it. Table
`populated` gives two more views: the populated part split alone, and a
model of the rectangle filled at the same density, made by repeating the
deep tiles of the populated column of depth-6 cubes in the three other
columns the rectangle covers. The model is arithmetic on real tile sizes,
not data, and it is not gap-free: the deep tiles do not fill the populated
column, so with their copies they cover 24 of the 30 columns of depth 9
that the rectangle spans, 44 of 60 at depth 10 and 88 of 120 at depth 11
(73 %), and leave empty runs of 538 m, one of them on the central vertical
split line. Its chunks have no buffer:

Tiles of depth 6 to 11: 1563 of 1592, holding 61,273,628 of 61,437,980
points. Their cubes span X -12,416,773.9 to -12,415,052.5 (1,721 m) and Y
3,755,179.1 to 3,762,064.9; the rectangle spans X -12,416,511.5 to
-12,410,150.5 (6,361 m). In depth-6 columns: tiles in [30], rectangle over
[30, 31, 32, 33].

The populated part alone, X -12,416,511.5 to -12,415,052.5 (1,459 m) by the
height of the rectangle, split the same way:

| Chunks | Tiles needed | Their MB | Fetches without a shared cache | Fetches beyond the first | Their MB | Share of the bytes needed | Tiles needed by several chunks | Their MB | Peak MB kept, row order (IO-12) | Chunks without a tile of depth 6 or more |
|---|---|---|---|---|---|---|---|---|---|---|
| 1 by 1 | 1584 | 390.5 | 1584 | 0 | 0.0 | 0.0 % | 0 | 0.0 | 0.0 | 0 of 1 |
| 2 by 2 | 1584 | 390.5 | 1879 | 295 | 68.7 | 17.6 % | 225 | 58.1 | 36.2 | 0 of 4 |
| 4 by 4 | 1584 | 390.5 | 2500 | 916 | 197.1 | 50.5 % | 510 | 132.8 | 33.8 | 0 of 16 |
| 8 by 8 | 1584 | 390.5 | 4059 | 2475 | 482.8 | 123.6 % | 856 | 226.2 | 26.8 | 0 of 64 |

A model of the rectangle at the same density, not gap-free (see above): the
tiles of depth 6 and more of column 30 repeated in columns [30, 31, 32, 33],
the shallower tiles as they are: 6281 tiles, 1557.2 MB, 245,258,864 points
in the tiles:

| Chunks | Tiles needed | Their MB | Fetches without a shared cache | Fetches beyond the first | Their MB | Share of the bytes needed | Tiles needed by several chunks | Their MB | Peak MB kept, row order (IO-12) | Chunks without a tile of depth 6 or more |
|---|---|---|---|---|---|---|---|---|---|---|
| 1 by 1 | 6281 | 1557.2 | 6281 | 0 | 0.0 | 0.0 % | 0 | 0.0 | 0.0 | 0 of 1 |
| 2 by 2 | 6281 | 1557.2 | 6756 | 475 | 108.4 | 7.0 % | 377 | 95.1 | 85.5 | 0 of 4 |
| 4 by 4 | 6281 | 1557.2 | 7366 | 1085 | 231.6 | 14.9 % | 703 | 177.5 | 85.5 | 0 of 16 |
| 8 by 8 | 6281 | 1557.2 | 9307 | 3026 | 632.3 | 40.6 % | 1535 | 402.2 | 85.5 | 0 of 64 |

### Request signing

`spikes/src/sigv4.rs` implements SHA-256, HMAC-SHA256 and Signature
Version 4 without a crypto crate, as IO-18 says. Its unit tests check them
against published vectors: SHA-256 against the examples of FIPS 180-2 (the
empty message, `abc`, the 448- and 896-bit messages, a million `a`) and
against itself fed in pieces; HMAC against RFC 4231 cases 1 to 4, 6 and
7; Signature Version 4 against the four examples of the S3 API reference
(GET object with a `Range` header, PUT object, GET bucket lifecycle, list
objects; their canonical request and string to sign too for the first)
and three cases of the AWS Signature Version 4 test suite (`get-vanilla`,
`get-vanilla-query-order-key-case`, `post-x-www-form-urlencoded`, as
shipped in `aws-sdk-ruby`). The S3 examples were also recomputed with
Python's `hashlib` and `hmac`.

`spikes/src/bin/s3_sign.rs` then runs against MinIO in a container. It
creates a private bucket and a 1 MiB object with signed PUTs and reads the
bytes 100,000 to 165,535 back; it writes and reads back, with a range,
objects whose keys need encoding (a space, `+`, non-ASCII letters, the
reserved characters `!$&'()*,;=:@`, `%` and `~`); and it lists the bucket
with signed ListObjectsV2 requests whose `prefix` needs encoding. MinIO's
own images are no longer published on Docker Hub or quay.io (both refused
the pull); the image is `bitnamilegacy/minio`, MinIO built by Bitnami.
Table `sign` is the second `sign` section of the log, run after the
review; the first, which made the same checks on one key only, built its
URLs from the unencoded path and carried a constant check named
`empty_payload`, which the second drops:

| Item | Value |
|---|---|
| Commit | 421a3b2799624f42adbf9a299f59933178e120b5 dirty=1 |
| Image | bitnamilegacy/minio@sha256:451fe6858cb770cc9d0e77ba811ce287420f781c7c1b806a386f6896471a349c |
| Minio | minio version DEVELOPMENT.2025-05-24T17-08-30Z (commit-id=ecde75f9112f8410cb6cacb4b76193f1475b587e) |
| Container | removed |

| Method | Path | Query | Signed | Range signed | Range sent | Status | Bytes | Content-Range |
|---|---|---|---|---|---|---|---|---|
| PUT | `/p06-private` | `-` | true | - | - | 200 | 0 | - |
| PUT | `/p06-private/object.bin` | `-` | true | - | - | 200 | 0 | - |
| GET | `/p06-private/object.bin` | `-` | false | bytes=100000-165535 | bytes=100000-165535 | 403 | 333 | - |
| GET | `/p06-private/object.bin` | `-` | true | bytes=100000-165535 | bytes=100000-165535 | 206 | 65536 | bytes 100000-165535/1048576 |
| GET | `/p06-private/object.bin` | `-` | true | bytes=100000-165535 | bytes=100000-165535 | 403 | 441 | - |
| GET | `/p06-private/object.bin` | `-` | true | bytes=100000-165535 | bytes=0-65535 | 403 | 441 | - |
| GET | `/p06-private/object.bin` | `-` | true | - | - | 200 | 1048576 | - |
| PUT | `/p06-private/a%20b.bin` | `-` | true | - | - | 200 | 0 | - |
| GET | `/p06-private/a%20b.bin` | `-` | true | bytes=100000-165535 | bytes=100000-165535 | 206 | 65536 | bytes 100000-165535/1048576 |
| PUT | `/p06-private/a%2Bb.bin` | `-` | true | - | - | 200 | 0 | - |
| GET | `/p06-private/a%2Bb.bin` | `-` | true | bytes=100000-165535 | bytes=100000-165535 | 206 | 65536 | bytes 100000-165535/1048576 |
| PUT | `/p06-private/%C3%BC/%C3%A9.bin` | `-` | true | - | - | 200 | 0 | - |
| GET | `/p06-private/%C3%BC/%C3%A9.bin` | `-` | true | bytes=100000-165535 | bytes=100000-165535 | 206 | 65536 | bytes 100000-165535/1048576 |
| PUT | `/p06-private/r%21%24%26%27%28%29%2A%2C%3B%3D%3A%40.bin` | `-` | true | - | - | 200 | 0 | - |
| GET | `/p06-private/r%21%24%26%27%28%29%2A%2C%3B%3D%3A%40.bin` | `-` | true | bytes=100000-165535 | bytes=100000-165535 | 206 | 65536 | bytes 100000-165535/1048576 |
| PUT | `/p06-private/pct%2541.bin` | `-` | true | - | - | 200 | 0 | - |
| GET | `/p06-private/pct%2541.bin` | `-` | true | bytes=100000-165535 | bytes=100000-165535 | 206 | 65536 | bytes 100000-165535/1048576 |
| PUT | `/p06-private/~t.bin` | `-` | true | - | - | 200 | 0 | - |
| GET | `/p06-private/~t.bin` | `-` | true | bytes=100000-165535 | bytes=100000-165535 | 206 | 65536 | bytes 100000-165535/1048576 |
| GET | `/p06-private` | `list-type=2&prefix=a%20b` | true | - | - | 200 | 449 | - |
| GET | `/p06-private` | `list-type=2&prefix=%C3%BC%2F` | true | - | - | 200 | 451 | - |

| Check | Result |
|---|---|
| bucket | 200 |
| object | 200 |
| unsigned | 403:AccessDenied |
| signed | 206:65536 |
| signed_bytes_equal | true |
| wrong_secret | 403:SignatureDoesNotMatch |
| range_changed | 403:SignatureDoesNotMatch |
| whole | 200:1048576 |
| encoded_keys | 6/6 |
| signed_lists | 2/2 |
| ok | true |

The unsigned GET is refused (403 `AccessDenied`); the signed GET with a
`Range` header answers **206 with the 65,536 bytes of the range**, equal
to the object's; a wrong secret, and a range changed after signing, are
refused (403 `SignatureDoesNotMatch`), which shows that the range is
signed. The six keys that need encoding sign, write and read back with the
right bytes, and both signed lists answer 200 with the one key wanted. The
container was removed after the run.

What this does not cover: a session token (the signer's credentials have
none, and IO-19 needs `AWS_SESSION_TOKEN`); several headers of one name,
which the signer does not merge into one canonical header; virtual-hosted
addressing and regions other than `us-east-1`; and AWS S3 itself, against
which nothing ran.

### The cost of the dependency

`spikes/depcost.sh` makes three minimal binaries under
`spikes/target/p06-depcost`: `base`, with no dependency; `ureq`, which
GETs a URL with `ureq` 3.6.0, default features off, `rustls` on, as the
fetcher does; `ureq-ring`, the same with `ureq`'s `rustls-no-provider` and
`rustls-webpki-roots` and rustls with *ring*, for comparison. Crates are
the packages of `cargo tree` for normal and build dependencies; the
builds are clean release builds with every CPU of the machine, three
rounds interleaved (table `depcost`, the second `depcost` section):

| Binary | Crates, Linux x86-64 | Crates, every target | Clean release build (s) | Binary (MB) | Stripped (MB) |
|---|---|---|---|---|---|
| base | 0 | 0 | 0.1 (0.1 to 0.1) | 0.45 | 0.34 |
| ureq | 29 | 32 | 13.1 (12.6 to 13.8) | 5.47 | 4.63 |
| ureq-ring | 25 | 36 | 7.2 (6.7 to 7.5) | 3.26 | 2.53 |

| Item | Value |
|---|---|
| RUST | rustc 1.100.1 (20ddd0171 2026-11-25) cargo 1.100.1 (3acc79c0c 2026-11-05) |
| TOOLS | gcc=13.3.0 cc=/usr/bin/cc cmake=/usr/bin/cmake nasm=none clang=none go=none perl=/usr/bin/perl |
| RUNS | variant=base output=87 |
| RUNS | variant=ureq output=200:OK:2519 |
| RUNS | variant=ureq-ring output=200:OK:2519 |
| AWSLC | builder=CC objects=393 |
| RING | objects=30 |

"Every target" counts the crates for all the targets Cargo knows, UEFI and
WASI among them: for each of the four targets of QR-9, the `ureq` binary
has 29 crates (table `tlsroots`, from lock files resolved again after the
review).

**The crypto provider.** `ureq`'s `rustls` feature is `rustls-no-provider`,
`_aws-lc-rs` and `rustls-webpki-roots`: it builds **aws-lc-rs**, whose
`aws-lc-sys` compiles AWS-LC, a C library. Here it needed a C compiler
only: its build script reported the `cc` builder, not CMake, and GCC 13.3.0
compiled 393 objects. CMake was installed but not used; NASM, Clang, Go
and Perl were not needed. The documentation of aws-lc-rs 1.19.0
(`README.md`, and its user guide,
<https://aws.github.io/aws-lc-rs/requirements/>) says, for builds without
FIPS:

- macOS: a C compiler, the Command Line Tools for Xcode; CMake, Go and
  bindgen never;
- Windows x86-64: a C compiler (MSVC, or Clang) and NASM; CMake only for
  FIPS. NASM can be replaced by prebuilt objects that the crate ships, used
  when NASM is absent and the `prebuilt-nasm` feature is on. rustls's
  `aws-lc-rs` feature turns that feature on, so with `ureq` a C compiler
  is enough.

This is the native code that decision D5 allows. *ring*, the alternative
provider, also compiles C with the C compiler (30 objects). rustls 0.23.48
marks its *ring* provider deprecated: building `ureq-ring` warns "use of
deprecated function `rustls::crypto::ring::default_provider`: no support
for post-quantum algorithms" (in the log).

**Licenses** (table `licenses`):

Licenses of the packages of `ureq` (cargo metadata; those built for Linux
x86-64 in bold):

| License | Packages |
|---|---|
| Apache-2.0 AND ISC | ring |
| Apache-2.0 OR ISC OR MIT | **rustls** |
| Apache-2.0 OR MIT | **zeroize** |
| Apache-2.0 WITH LLVM-exception OR Apache-2.0 OR MIT | wasi |
| BSD-3-Clause | **subtle** |
| CC0-1.0 OR MIT-0 OR Apache-2.0 | **dunce** |
| CDLA-Permissive-2.0 | **webpki-roots** |
| ISC | **rustls-webpki**, **untrusted** |
| ISC AND (Apache-2.0 OR ISC) | **aws-lc-rs** |
| ISC AND (Apache-2.0 OR ISC) AND Apache-2.0 AND MIT AND BSD-3-Clause AND (Apache-2.0 OR ISC OR MIT) AND (Apache-2.0 OR ISC OR MIT-0) | **aws-lc-sys** |
| MIT | **bytes**, **fs_extra** |
| MIT OR Apache-2.0 | **base64**, **cc**, cfg-if, **cmake**, **find-msvc-tools**, getrandom, getrandom, **http**, **httparse**, **itoa**, **jobserver**, **libc**, **log**, **once_cell**, **percent-encoding**, **pkg-config**, **rustls-pki-types**, **shlex**, **ureq-proto**, **ureq**, **utf8-zero**, windows-sys, windows-targets, windows_aarch64_gnullvm, windows_aarch64_msvc, windows_i686_gnu, windows_i686_gnullvm, windows_i686_msvc, windows_x86_64_gnu, windows_x86_64_gnullvm, windows_x86_64_msvc |
| MIT OR Apache-2.0 OR LGPL-2.1-or-later | r-efi |

Licenses of the packages of `ureq-ring` (cargo metadata; those built for
Linux x86-64 in bold):

| License | Packages |
|---|---|
| Apache-2.0 AND ISC | **ring** |
| Apache-2.0 OR ISC OR MIT | **rustls** |
| Apache-2.0 OR MIT | **zeroize** |
| Apache-2.0 WITH LLVM-exception OR Apache-2.0 OR MIT | wasi |
| BSD-3-Clause | **subtle** |
| CDLA-Permissive-2.0 | **webpki-roots** |
| ISC | **rustls-webpki**, **untrusted** |
| MIT | **bytes** |
| MIT OR Apache-2.0 | **base64**, **cc**, **cfg-if**, **find-msvc-tools**, **getrandom**, **http**, **httparse**, **itoa**, **libc**, **log**, **once_cell**, **percent-encoding**, **rustls-pki-types**, **shlex**, **ureq-proto**, **ureq**, **utf8-zero**, windows-sys, windows-targets, windows_aarch64_gnullvm, windows_aarch64_msvc, windows_i686_gnu, windows_i686_gnullvm, windows_i686_msvc, windows_x86_64_gnu, windows_x86_64_gnullvm, windows_x86_64_msvc |

`cargo metadata` lists every package the lock file resolves, also those no
target builds: `ring` appears in the list of the `ureq` binary, but
`cargo tree --target all -e all -i ring` finds no path to it (table
`tlsroots`).

All are compatible with GPL-3: Apache-2.0, MIT, ISC, BSD-3-Clause and the
alternatives offered as `OR`. AWS-LC's own `LICENSE` (in `aws-lc-sys`)
states that its code derived from OpenSSL is under Apache-2.0, so no
OpenSSL or SSLeay license remains. One is not a software license:
**CDLA-Permissive-2.0**, of `webpki-roots`, the root certificates that
IO-16 bundles. Its one condition is to make its text available with the
data shared, a notice like MIT's; it puts no condition on results. The FSF
has not classified it. I judged it compatible and added it to `deny.toml`
with ISC and BSD-3-Clause, with a comment that says so;
`cargo deny --manifest-path spikes/Cargo.toml check` passes.

### What `ureq` does by default, against section 5.2

The fetcher sets what it can; the engine will have to do the same. Read
in the source of `ureq` 3.6.0 (`src/config.rs`, `src/run.rs`,
`src/pool.rs`, `src/proxy.rs`, `src/body/mod.rs`, `src/body/limit.rs`,
`src/tls/mod.rs`, `src/tls/rustls.rs`) and seen in the runs:

| Default of `ureq` 3.6.0 | Requirement | What the fetcher does |
|---|---|---|
| The idle pool keeps at most 3 connections per host and 10 in all (`max_idle_connections_per_host`, `max_idle_connections`): a connection that comes back beyond these is closed, so more than 3 concurrent requests to one host keep opening new connections | IO-7: at least the ceiling of IO-6 | Sets both to twice the workers |
| No limit on connections: every request without an idle connection opens one | IO-6: the limit is the scheduler's | The number of workers is the limit |
| No timeout, except `await_100` (1 s): the wait for a `100 Continue` before sending a body, which does not fail when it expires | IO-8 | `timeout_resolve` and `timeout_connect` 10 s, `timeout_per_read` 30 s, which is an idle read timeout |
| A 4xx or 5xx answer is returned as an error (`Error::StatusCode`) | IO-9, IO-15: the scheduler inspects status codes | `http_status_as_error(false)` |
| With the default features, `Accept-Encoding: gzip`; and while the `gzip` feature is compiled in, an answer with `Content-Encoding: gzip` is decoded whatever the request asked for (`src/config.rs`), so the feature must be absent from the whole build | IO-15: no content encoding | Default features off; `accept_encoding("")` |
| `read_to_vec` and `read_to_string` fail with `Error::BodyExceedsLimit` beyond 10 MB | IO-15: answers of any size | Reads with `as_reader()`, which has no limit |
| Up to 10 redirects followed, for every request, and the `Authorization` header dropped on a redirect (`RedirectAuthHeaders::Never`): a signed request would go on unsigned | IO-15: never for signed S3 requests | `max_redirects(0)` in the signing program |
| Proxy from `ALL_PROXY`, else `HTTPS_PROXY`, else `HTTP_PROXY`, for every scheme; `NO_PROXY` honoured | IO-16: and never for the credential endpoints of IO-19 | Nothing (no proxy here); a per-request configuration without proxy would do for IO-19 |
| Roots of `webpki-roots` only; `SSL_CERT_FILE` is not read | IO-16: plus `SSL_CERT_FILE` or `AWS_CA_BUNDLE` | Nothing; three ways to meet IO-16 below |
| The host name is resolved for every request, also when a pooled connection is then reused | Not required | Counted: 1.6 to 3.1 ms per request (table `requests`), 1 % of a request here |
| Idle connections are dropped after 15 s | Fine for IO-7 | 60 s |
| Connections opened are not counted; counting needs the `unversioned` transport API, outside `ureq`'s semver promise | IO-13 | Wraps the connector and the resolver of that API |

**Learned since, building P1-5 (2026-12-21).** Read in the source of `ureq`
3.6.0 and seen in the tests of `lasrust-io` against its local server:

- Through an HTTP proxy, an `http` URL is requested in a `CONNECT` tunnel to
  its port, never in absolute form (`src/unversioned/transport/connect.rs`):
  a proxy that allows `CONNECT` to port 443 only refuses it (OQ-31 of the
  specification).
- A name that does not resolve comes back as an I/O error of no kind, the
  standard library's, not as `Error::HostNotFound`, which only an empty list
  of addresses gives (`src/unversioned/resolver.rs`).
- The read timeout bounds each read, not the answer: a server that sends a
  byte now and then keeps a request alive without limit.
  `timeout_recv_response` bounds the headers; nothing bounds a body, whose
  rate `lasrust-io` measures itself (D33).
- The framing of a body, `Content-Length` or chunks, bounds what is read,
  not `Content-Range`: a 206 for 10 bytes with a chunked body that never ends
  is read for ever.
- Inside one call of the body reader, `ureq` reads from the socket for as
  long as the bytes give no body (`src/run.rs`, the loop of `do_read`), and
  each read starts the read timeout again: trailers, which `ureq-proto`
  takes a line at a time without limit (`src/chunk.rs` of `ureq-proto`
  0.7.2), chunk-size lines, and a TLS record, of which rustls gives no
  plaintext before it is complete. The headers and the TLS handshake are
  bounded as a whole, since `TransportAdapter` gives each read the budget
  left; the body has no budget. `lasrust-io` therefore measures the body on
  the socket, below TLS, in a connector chain of its own made of `ureq`'s
  public connectors (D33).
- With a resolve timeout set, every request spawns a thread to resolve the
  name (`resolve_async`), and the name is resolved for every request, also
  when a pooled connection is then reused.
- The feature `rustls` also links `webpki-roots`, unused once the roots are
  given as certificates (D20). rustls drops a root certificate it cannot
  parse without a word (`RootCertStore::add_parsable_certificates`).
- At the trace level of the `log` crate, `ureq` prints the URLs it requests
  with their query string (`DebugUri`): no logger may enable that level for
  `ureq` (IO-4).

**IO-16: the bundled roots and `SSL_CERT_FILE`.** `ureq` takes extra roots
only as a list that replaces the bundled ones (`RootCerts::Specific`, a
list of certificates), and `webpki-roots`, which its `rustls` feature
bundles, holds trust anchors that cannot be turned back into
certificates. Three ways were looked at. The first and the third give
the bundled roots and those of `SSL_CERT_FILE` or `AWS_CA_BUNDLE`
together, as IO-16 asks; the second does not, and would fit only if IO-16
asked for the trust store of the system. Each needs a direct dependency
outside the list of QR-12; the specification will choose:

- **`webpki-root-certs`**: the same roots as certificates; with those of
  the bundle, read with `ureq::tls::parse_pem`, they go to
  `RootCerts::Specific`. It adds one crate, `webpki-root-certs`
  (CDLA-Permissive-2.0), and no native code;
- **`ureq`'s `platform-verifier` feature**: the verifier of the operating
  system, with its roots instead of bundled ones. It adds 3 crates on
  Linux (`rustls-platform-verifier`, `rustls-native-certs`,
  `openssl-probe`), 6 on macOS, among them bindings to the Security and
  CoreFoundation frameworks, and 3 on Windows (`windows-sys` among them),
  all MIT OR Apache-2.0 or Apache-2.0 OR ISC OR MIT; it compiles no C
  beyond aws-lc-sys, but binds those system libraries, against QR-11 and
  D5. It replaces the bundled roots: on Linux the roots are those that
  `rustls-native-certs` finds, and it fails when there are none; it reads
  `SSL_CERT_FILE` only there, and then instead of the system's store; it
  reads `AWS_CA_BUNDLE` nowhere; and through `ureq` no root can be added
  to it;
- **an own rustls configuration**, in a connector made with `ureq`'s
  `unversioned` transport API: a `RootCertStore` filled from
  `webpki-roots`' trust anchors and from the certificates of the bundle.
  It adds no crate (rustls and `webpki-roots` become direct dependencies),
  but depends on the API that `ureq`'s semver promise does not cover.

The crates are those of `cargo tree` for variants that are resolved and
not built (table `tlsroots`):

Crates of `cargo tree` (normal and build dependencies) per target, from lock
files resolved when this section ran:

| Variant | `x86_64-unknown-linux-gnu` | `aarch64-unknown-linux-gnu` | `aarch64-apple-darwin` | `x86_64-pc-windows-msvc` | `all` |
|---|---|---|---|---|---|
| base | 0 | 0 | 0 | 0 | 0 |
| ureq | 29 | 29 | 29 | 29 | 32 |
| ureq-ring | 25 | 25 | 25 | 24 | 36 |
| ureq-root-certs | 30 | 30 | 30 | 30 | 33 |
| ureq-platform | 32 | 32 | 35 | 32 | 65 |
| ureq-own-rustls | 29 | 29 | 29 | 29 | 32 |

What each variant adds to `ureq` per target, the licenses of what it adds,
and the crates in its tree that compile C (a build dependency on cc or
cmake: aws-lc-sys, ring) or bind a system library (`links`, or a name ending
in -sys); aws-lc-rs appears through aws-lc-sys:

| Variant | Target | Crates added | Which | Their licenses | Native code in the tree |
|---|---|---|---|---|---|
| ureq-root-certs | `x86_64-unknown-linux-gnu` | 1 | webpki-root-certs | webpki-root-certs:CDLA-Permissive-2.0 | aws-lc-rs, aws-lc-sys |
| ureq-root-certs | `aarch64-unknown-linux-gnu` | 1 | webpki-root-certs | webpki-root-certs:CDLA-Permissive-2.0 | aws-lc-rs, aws-lc-sys |
| ureq-root-certs | `aarch64-apple-darwin` | 1 | webpki-root-certs | webpki-root-certs:CDLA-Permissive-2.0 | aws-lc-rs, aws-lc-sys |
| ureq-root-certs | `x86_64-pc-windows-msvc` | 1 | webpki-root-certs | webpki-root-certs:CDLA-Permissive-2.0 | aws-lc-rs, aws-lc-sys |
| ureq-platform | `x86_64-unknown-linux-gnu` | 3 | openssl-probe, rustls-native-certs, rustls-platform-verifier | openssl-probe:MIT OR Apache-2.0 rustls-native-certs:Apache-2.0 OR ISC OR MIT rustls-platform-verifier:MIT OR Apache-2.0 | aws-lc-rs, aws-lc-sys |
| ureq-platform | `aarch64-unknown-linux-gnu` | 3 | openssl-probe, rustls-native-certs, rustls-platform-verifier | openssl-probe:MIT OR Apache-2.0 rustls-native-certs:Apache-2.0 OR ISC OR MIT rustls-platform-verifier:MIT OR Apache-2.0 | aws-lc-rs, aws-lc-sys |
| ureq-platform | `aarch64-apple-darwin` | 6 | bitflags, core-foundation, core-foundation-sys, rustls-platform-verifier, security-framework, security-framework-sys | bitflags:MIT OR Apache-2.0 core-foundation:MIT OR Apache-2.0 core-foundation-sys:MIT OR Apache-2.0 rustls-platform-verifier:MIT OR Apache-2.0 security-framework:MIT OR Apache-2.0 security-framework-sys:MIT OR Apache-2.0 | aws-lc-rs, aws-lc-sys, core-foundation-sys, security-framework-sys |
| ureq-platform | `x86_64-pc-windows-msvc` | 3 | rustls-platform-verifier, windows-link, windows-sys | rustls-platform-verifier:MIT OR Apache-2.0 windows-link:MIT OR Apache-2.0 windows-sys:MIT OR Apache-2.0 | aws-lc-rs, aws-lc-sys, windows-sys |
| ureq-own-rustls | `x86_64-unknown-linux-gnu` | 0 | - | - | aws-lc-rs, aws-lc-sys |
| ureq-own-rustls | `aarch64-unknown-linux-gnu` | 0 | - | - | aws-lc-rs, aws-lc-sys |
| ureq-own-rustls | `aarch64-apple-darwin` | 0 | - | - | aws-lc-rs, aws-lc-sys |
| ureq-own-rustls | `x86_64-pc-windows-msvc` | 0 | - | - | aws-lc-rs, aws-lc-sys |
| ureq-ring | `x86_64-unknown-linux-gnu` | 3 | cfg-if, getrandom, ring | cfg-if:MIT OR Apache-2.0 getrandom:MIT OR Apache-2.0 ring:Apache-2.0 AND ISC | ring |
| ureq-ring | `aarch64-unknown-linux-gnu` | 3 | cfg-if, getrandom, ring | cfg-if:MIT OR Apache-2.0 getrandom:MIT OR Apache-2.0 ring:Apache-2.0 AND ISC | ring |
| ureq-ring | `aarch64-apple-darwin` | 3 | cfg-if, getrandom, ring | cfg-if:MIT OR Apache-2.0 getrandom:MIT OR Apache-2.0 ring:Apache-2.0 AND ISC | ring |
| ureq-ring | `x86_64-pc-windows-msvc` | 3 | cfg-if, getrandom, ring | cfg-if:MIT OR Apache-2.0 getrandom:MIT OR Apache-2.0 ring:Apache-2.0 AND ISC | ring |

`cargo tree --target all -e all -i ring` in the `ureq` binary: warning:
nothing to print.

### Outcomes

These are the evidence, not decisions; the defaults belong to the
specification (OQ-6). All of it comes from one host, one dataset and one
afternoon.

**Where the rate stops improving: not within 64 connections on this
host.** From 1 to 32 connections each doubling doubled the rate (1.97 to
2.00, medians of the per-round ratios). Up to 32, in the runs that only
fetched, every tile request waited about 0.28 s for its headers whatever
the number of connections, and its body followed within a few
milliseconds, so N connections delivered about
N × 0.8 MB/s: the rate was set by the time of a request, not by the
bandwidth. From 32 to 64 the rate grew 1.69 times (1.57 to 1.74 over the
rounds), to 41.8 MB/s (39.2 to 43.2), 5.2 million points per second. At 64
the time to the headers did not change (90th percentile 0.29 s), but the
bodies slowed: the 90th percentile of a whole request rose from 0.30 to
0.54 s and the slowest tenth of the bodies came at about 1.1 MB/s, so at
least a tenth of them took about one more round trip. Where that wait
arises (this host's link, the path or S3) the run does not tell. No answer
429 or 503, no retry, no failed or reset connection in the 28 runs of the
fetcher (44,856 requests). S3 ended connections itself with
`Connection: close`: 16 times per run at one connection, 11 at 16
connections and never at 32 and 64, which fits a limit of about 100
requests per connection (1,602 requests per run).

**IO-6, start at 8, ceiling 32: low on this host.** 8 connections gave
6.4 MB/s, 15 % of the 41.8 MB/s of 64; 32 gave 24.9 MB/s, 59 %, and up to
32 the rate grew in proportion to the connections. At 64 the gain was
smaller and the bodies began to wait, so the evidence for a ceiling above
32 is the 1.69 times of that one step, on this host. On the adaptive rule,
arithmetic from the measured request time, not a measurement: growing by
one from 8 to 32 takes 24 steps; if a step lasts about three request times
(1 s) to see a change in the rate, the limit reaches 32 after about 24 s,
by which time this query, at an average of about 20 connections, has
fetched about 370 MB of its 391 MB. Halving on throttling: no evidence,
none was seen. The 64 of this package is a politeness limit, not something
S3 imposed. lasR's results file (`ept_parallel_acquisition_results.md`, on
another host) gives PDAL 44.9, 45.4 and 45.1 s at `requests` 4, 8 and 16,
and the branch `parallel-ept-acquisition` 33.0, 31.0 and 27.5 s at
`concurrent_files(4)`, `(8)` and `(16)`, each reader 4 tiles ahead. It
attributes both to the network ("the AWS S3 outbound pipe to this host
saturates at ~4 concurrent fetches") without a measurement of it, and
nothing here allows a comparison across the two hosts.

**IO-10, merge gap 64 KiB, at most 8 MiB: no direct evidence.** EPT tiles
are whole files, one request each, so there was nothing to merge. What the
data shows: a request costs 0.28 s before its first byte, and the rest of
a median tile (230 kB) arrives within about 3 ms after the headers. On
this link a request that carries a few hundred kilobytes of unneeded gap
still costs less than a second request; a 64 KiB gap is small against
that. Nothing was learned about the 8 MiB maximum: the largest answer was
0.71 MB.

**IO-12, 256 MiB kept.** The points of this query lie in the western
1,459 m of the rectangle, so its own split says little: 2 of 4, 12 of 16
and 48 of 64 chunks need no tile of depth 6 or more, and the peaks held in
row order, computed from the hierarchy, are 23.0, 23.0 and 25.9 MB.
Split alone, the populated part peaks at 36.2, 33.8 and 26.8 MB. The model
of the rectangle filled at the same density, 6,281 tiles and 1,557 MB,
peaks at 85.5 MB for every split: the tiles on both sides of the central
horizontal line, which lies on
cube edges of every depth, are held from the first row of chunks to the
second. So, as arithmetic on this model and not as a measurement: 256 MiB
is about three times what the model needs with chunks in row order and no
buffer. The model understates a filled rectangle: it covers 73 % of the
width at the two deepest levels and has a gap on the central vertical
line. The review's rough arithmetic on the same hierarchy, which is not in
the log, gives about 106 MB for a gap-free width, and 107.5 and 122.0 MB
for the 8 by 8 split with chunks grown by 20 and 50 m: a margin of about
two to two and a half times. The peak grows with the width of the query,
so a query two to three times as wide at this density would reach
256 MiB. No evidence for other densities or orders.

**IO-14, 512 MiB waiting: never approached.** Decoding on 16 threads kept
up with fetching: the bytes waiting peaked at 2.6 MB at 16 connections and
5.9 MB at 64, the limit was never reached, and the tile phase took the time
of fetching alone in the same round (1.02 and 0.98). As arithmetic, not a
measurement: the decoding runs used 21.8 s of CPU for 61.4 million points,
fetching included (about 1.2 s, the CPU of a run that only fetches), which
is about 2.8 million points per CPU second; if decoding scaled linearly, 16
threads would decode about 45 million points per second, nine times the
5.2 million that 64 connections delivered. On this host the limit would
matter only with a much faster link or a much slower pipeline. No evidence
that 512 MiB is too low.

**IO-42, bytes per point of EPT tiles: 6.36 over the query**, from 17.4
for the root tile and 12.5 to 14.5 at depths 2 to 5 down to 6.0 and 6.2 at
depths 10 and 11, which hold 84 % of the points (table `sizes`; records of
29 bytes, so the compression is 4.6 to 1). An estimate from the tiles read
first, the shallow ones in key order, would be two to three times too high
for the deep tiles that hold the points. One per depth would be closer,
but not tight everywhere: within depths 6 to 9 the bytes per point of
single tiles vary about two times (10th percentile 6.1 to 6.7, median 7.8
to 12.3); only depths 10 and 11 are tight (5.3 to 6.9 between the 10th and
90th percentiles). This is one dataset.

**QR-4 without a shared cache: broken from 4 chunks on.** Computed from
the hierarchy and the tile sizes, not measured: the query as run would
fetch 7.0, 15.1 and 46.4 % more bytes with 4, 16 and 64 chunks; its
populated part alone 17.6, 50.5 and 123.6 %; the filled model 7.0, 14.9
and 40.6 %. All exceed the 5 % of QR-4. With the shared cache it holds: see
"QR-4 on the reads alone" at the end.

**The fetcher against PDAL and lasR on this host.** At 16 connections the
fetcher fetched and decoded the query in 33.3 s (1.76 million points per
second), the median of three rounds (33.2 to 35.0 s); the check run took
39.4 s, and none of the four runs had a retry. PDAL with `requests` 16
took 182.2 s, 5.35 times as long in the same rounds; at `requests` 4 it
took 268.3 s against 123.8 s for the fetcher fetching only at 4
connections. At `requests` 16 PDAL's time is not
set by the network: the fetcher fetched the same tiles at 16 connections
in 33.0 s, and in the sample taken outside the log PDAL's main thread was
busy all the time. At `requests` 4 the fetching counts too: from 4 to 16
requests its wall time fell by a third while its CPU time did not change.
lasR at `d106d8a4`, then the reference commit, took 3,662 s (61 minutes):
it reads one tile at a time through GDAL, with 9,698 GET and 1,599 HEAD
requests for the query (5 to 7 GETs for most tiles), and downloaded exactly
the 390.9 MB of the tiles. The branch `parallel-ept-acquisition` with
`concurrent_files(16)` took 154.7 s in `exec()`, 4.6 times the fetcher's
33.3 s at 16 connections; its query made 2,239 GET and 1,880 HEAD
requests and downloaded 565.6 MB, all of it tiles of 390.9 MB: 487 tiles
had more than one GET. Its warm-up, which with this strategy reads the
whole hierarchy, took about 47 s more in the same process (201.6 s in
all).

**Other findings.**

- `ureq`'s defaults work against section 5.2 in the ways listed above.
  Those that would go unnoticed: the pool of 3 idle connections per host
  (IO-7), no timeout but `await_100` (IO-8), gzip with the default
  features, and gzip decoding whenever the feature is compiled in
  (IO-15), and a followed redirect that drops `Authorization` (IO-15).
  The 10 MB limit of `read_to_vec` fails with an error. Every one has a
  setting or a way around it.
- Counting connections (IO-13) needs `ureq`'s `unversioned` transport and
  resolver API, which its semver promise does not cover.
- Opening a connection costs 0.52 s here (TCP and TLS, two round trips);
  with S3 closing connections every 100 requests or so, a run at one
  connection spent at least 17 × 0.52 = 8.8 s, 2 % of it, opening
  connections: the handshakes alone, before the slower first answers on a
  new connection (the 99th percentile of a request at one connection is
  1.31 s).
- The selection of tiles and the count agree with lasR's number with the
  closed test on X and Y; DM-21's half-open cell gives the same count here
  because the only points on an edge are on the west edge, which it keeps.

### Not like for like

- The fetcher's times in table `fetch` start at its first request; the
  process times of table `baselines` differ from them by less than 10 ms.
  PDAL's process times include its start. lasR's time is that of
  `exec()`, after a warm-up that leaves in GDAL's cache what it read:
  `ept.json`, the root tile and, on the branch with `concurrent_files(16)`,
  the whole hierarchy.
- The fetcher ran at a fixed number of connections. QR-5 asks for default
  settings (IO-6 starts at 8) and five runs; the four runs at 16
  connections with decoding (the check and three rounds) are not that
  setting.
- PDAL's pipeline computes statistics on every dimension of every point;
  the fetcher counts the points in the rectangle, and lasR's `summarise()`
  computes counts and histograms.
- The fetcher decodes every attribute of every tile, as PDAL does; it does
  not build a point cloud, and lasR and PDAL do.
- lasR's two builds differ by more than their EPT readers: the branch
  `parallel-ept-acquisition` is based on lasR 0.22.0.
- Every program ran on the 16 efficiency cores, the first run at niceness
  10. PDAL's main thread and lasR's would run faster on a performance
  core.
- The bytes of PDAL were not counted: its HTTP client reads sockets with
  `recv`, which the counters of `/proc` do not see. The budget assumes one
  pass per run.
- One network path and one dataset whose points fill a quarter of the
  rectangle: at another distance from the bucket the shape of table
  `fetch` changes, and with another layout of the points so do the QR-4
  and IO-12 numbers.

### Commands

lasR at `d106d8a4`, then the reference commit, is the library of P0-4
(above). The branch
`parallel-ept-acquisition`, in its own private library:

```sh
REF=$LASRUST_DATA/ref
mkdir -p $REF/src/lasR-pea-67b1cb14 $REF/rlib-pea
git -C ~/projects/lasR archive 67b1cb14 |
    tar -x -C $REF/src/lasR-pea-67b1cb14
R CMD INSTALL -l $REF/rlib-pea $REF/src/lasR-pea-67b1cb14
```

The MinIO image:

```sh
docker pull bitnamilegacy/minio:latest
```

The complete run (about 140 minutes, about 13 GB downloaded), then
the tables:

```sh
spikes/run_p06.sh $REF/rlib $REF/rlib-pea > spikes/results/p0-6.log 2>&1
python3 spikes/tables_p06.py spikes/results/p0-6.log all
```

`PARTS` selects some of the parts `setup`, `check`, `sweep`, `lasr`,
`sign` and `depcost` (`setup` builds the programs); `REPS`, `PDAL_ROUNDS`
and `CPUS` change the rounds and the CPUs. The `lasr` part now runs the
warm-up processes with the strategies of the queries. The sections added
after the review, appended to the same log:

```sh
PARTS="lasrwarm threads edges sign tlsroots" \
    spikes/run_p06.sh $REF/rlib $REF/rlib-pea >> spikes/results/p0-6.log 2>&1
```

The cleaning of the logs and of this document:

```sh
python3 spikes/scrub_logs.py spikes/results/p0-4-5.log \
    spikes/results/p0-6.log docs/benchmarks.md
```

One run of the fetcher, from `spikes/`:

```sh
EPT=https://s3-us-west-2.amazonaws.com/usgs-lidar-public
EPT=$EPT/AZ_BrawleyRillito_TL_2018/ept.json
target/release/ept_fetch $EPT \
    --rect -12416511.5,3755441.5,-12410150.5,3761802.5 \
    --connections 16 --decode 16 --expect 58636837
```

The unit tests of the signer and of the hierarchy walk:

```sh
cargo test --manifest-path spikes/Cargo.toml --release
```

### What stands behind the defaults of the scheduler

Gone through on 2026-12-24 for OQ-6; nothing was measured for it. "Real" is a
public server, one host and one dataset (P0-6); "local" the test server;
"simulated" the model of P1-5c. The runs of the last column that are named for the
first five rows were made on 2026-12-26, but for `--connections` on the two S3
datasets: "What the hosts gave". The defaults stay (D470).

| Setting | Default | Behind it | What would settle it |
|---|---|---|---|
| `ceiling` | 64 | Real: 1.69 times the rate of 32, no refusal; nothing above 64 | `whole.py --connections 8 16 32 64`, both datasets |
| `initial_limit` | 8 | Arithmetic only: how long the limit takes to rise | `headers` of `hosts.py`, the default beside a fixed 32 and 64 |
| `growth_percent`, `interval`, `rate_margin_percent` | 150, 1 s, 200 | Simulated and local, as one rule with others (D81, P1-9) | `headers`, `slow` and `stops` |
| `failure_percent` | 5 | Simulated and local (D80); no real server has refused | `whole.py --connections`, if one refuses; else it stays open |
| `hold_after_halving` | 5 s | Simulated, never varied alone | `long`, if the limit falls |
| `retries`, `backoff`, `max_backoff` | 5, 0.2 s, 20 s | None: no real request was ever retried | Nothing planned; only a server that refuses |
| `merge_gap` | 64 KiB | Arithmetic: a request costs 0.28 s, the gap far less | Nothing planned: a remote COPC file, by the gap |
| `merge_max` | 8 MiB | None: the largest answer had 0.71 MB | The same |
| `max_held_bytes` | 512 MiB | Real: 6 MB waited at most. Local: the bound holds (IO-14) | Only a link faster than the decoder |
| `max_metadata_bytes` | 256 MiB | None for the number; a bound chosen by the owner (D135) | A dataset with a large hierarchy |
| `max_shared_bytes` | 256 MiB | Real tiles, replayed: none fetched twice in up to 64 chunks, 16.1 % more bytes with 16 MiB and one chunk at a time. A wider query: a model, 85.5 MB | A query two to three times as wide |

So the ceiling, the bytes that are held and the bytes that are shared rest on
real data, from one host. The piece `hosts` and the runs at a fixed number of
connections, which no piece of the night calls, give the first four rows their
second host. The retries, the merging and the metadata have no measurement
planned; no reader was seen to suffer from them, and they can change without
changing a result.

## P1-5c: rules for the limit of requests in flight

For OQ-38 of the specification: rule E, which the scheduler had, falls to one
request at a time in ordinary use, and the owner decided on another with these
tables on 2026-12-22 (D49): the variant \* of the halving (D80) and rule H-4w
(D81), which are now built; "The rule as built", at the end, runs them again
on the product. Measured on 2026-12-22 on the development machine of this
document, shared with other work; nothing here touched a remote host. This is
the second round: an independent review of the first found that the rule then
recommended, H, sticks low when a server refuses now and then, that the
workloads drawn at random did not hold such servers, and that G' had not had
the care H had.

### The rules

Every rule but 64 starts at 8 requests in flight, stays between 1 and 64, and
works in intervals of 1 s; only an interval in which requests waited for a
place moves the limit. A 503 or 429, a timeout or a lost connection halves it,
at most once in an interval, and holds it for 5 s (A: each one halves it). A
raise is by half. The share of a request is twice the minimum rate of D33: 2
KiB/s.

| Rule | Raises | Is taken down, besides halving |
|---|---|---|
| A, IO-6 as first specified | When the bytes of an interval rose by 10 % | Never |
| E, the scheduler's at the time (D40) | On trial; kept when the next interval brought 10 % more bytes, else taken back, with a pause of five intervals | To the bytes of the interval over a share |
| G' | As E, but a raise is judged only on an interval that starts after a request started since the raise has had its headers | As E, but only when the bodies that flowed through the interval received less than 95 % of a share on average |
| G'w, G' tuned | As G', bytes being the mean over as many intervals as twice the time to the headers, 6 at most | As G', the bodies being those that flowed through three intervals |
| H | At an interval with a proof: a request started since the last raise was answered in full, or has flowed for 1 s, its headers within 15 s, half of what they may take, and its body at 1.1 shares or more over its last 5 s (or ended within 1 s); and no more than one in twenty requests that ended failed | To the sum of what the requests in flight count for, when that is under 95 % of the limit: a body that flowed for 1 s, its rate over its last 5 s in shares, 1.5 at most; any other request, 1.5 with a proof and 1 without |
| H-4 | As H, without its memory (below) | As H |
| H-4w, H-4 tuned | As H-4, but not while a quarter of the requests in flight are bodies at less than 95 % of a share | As H-4; and a raise after which more than one in twenty requests fail in a way that does not halve the limit is taken back, and the limit held for 5 s |
| 64 | Never; it is a yardstick, not a candidate | Never, also not by a failure |

H remembers: when a failure halves the limit after a raise, within two minutes
of the failure before, whatever the limit then is, the limit stays below that
for a minute, and for twice as long each time that happens again, 16 minutes
at most.

Two variants, written after a rule's name, answer the reviewer's point that
every rule halves on any single refusal:

- **+**: a failure that would halve the limit does so only when such failures
  are more than one in twenty of the requests that ended in the interval and
  the two before. A share, not a number of refusals in an interval: at 200
  answers a second, 1 % of refusals is two in every interval. With fewer than
  20 answers in that time, one failure halves the limit as before.
- **\***: the same, and the failures that do not halve the limit today (500,
  502, 504, a connection that cannot be opened) count too, and halve it when
  they are more than one in twenty.

The first round also compared F, F', G, N (growth at every interval without a
failure, under the cap of G) and K (64, halved by failures, with no cap). F
and G take back raises that no request can have shown yet; N and K lose most
reads of a slow link or of a server that queues. They are left out here.

### How

`crates/lasrust-io/src/scheduler/compare.rs`, test code, runs the same workloads
in two ways, with the defaults of the product. It now holds the rule of the
product, under the name H-4w\*, and E, G'w, G'w\* and 64 beside it; the tables
up to "What is not known" were printed at commit f2fe1ee, which has every
rule named here.

- **Simulated**: the rules, the retries and the minimum rate of the scheduler,
  driven in steps of 50 ms by a fluid model of hosts and links. A run gives
  the same figures each time.
- **Measured**: the scheduler itself, with its client and threads, on the wall
  clock, against the test server on the loopback interface, whose answers wait
  for the time the workload says and share a link of the rate it says. Each
  test process ran on two processors of its own, six at once in this round,
  beside simulations at times (about 13 at once in the first round); the load
  of the machine at the start of a run was 1.0 to 54.1 on 30 processors.

The seconds are from the first read handed over to the end of the last. "Cut"
counts attempts that timed out, were cut by the minimum rate, lost their
connection or were answered 500, "503" refusals; "failed" counts reads whose
retries ran out. A tile is 250 KB, one request receives 800 KB/s at most,
unless the name says otherwise. `tools/limit/tables.py` makes the tables from
what the tests print, and says how to run them:

```sh
CASES='600 tiles' RULES="E;H-4w*;G'w*" RUNS=3 cargo test --release \
    -p lasrust-io --lib scheduler::compare::measured -- --ignored --nocapture \
    > runs.tsv
python3 tools/limit/tables.py named runs.tsv
```

### Measured

The median, the lowest and the highest when they differ, the most that failed
in a run, and the number of runs in brackets when there were several. The rows
of 64 KiB are what a remote catalog asks, one read for the header of each
file; the second half of the catalog measured the same case with rule E on a
server without a rate: 3,000 files at 0.28 s in 16.6 s, 300 files at 1.5 s in
373.5 s. The time of every workload here is ruled by the delays and rates of
the test server, not by this machine, except in part those of tiles without a
slow link, which carry tens of megabytes a second. "–": not run. Where no
request fails, a rule and its variants are the same rule: a run is then given
under each rule that the simulation takes through the very same run. The runs
of E, but for the headers of files, are those of the first round.

| Workload | A | E | H | H-4 | H-4w | H-4w\* | G' | G'w | G'w\* | 64 |
|---|---|---|---|---|---|---|---|---|---|---|
| wave of 8 503s, 1200 of 10 KB | 24.5 (24.4 to 24.5), 8 × 503 [3] | 6.0 (6.0 to 6.1), 8 × 503 [6] | 6.1, 8 × 503 [3] | 6.1, 8 × 503 [3] | 6.1, 8 × 503 [3] | 6.1, 8 × 503 [3] | 6.1 (6.1 to 6.2), 8 × 503 [3] | 6.1, 8 × 503 [3] | 6.1 (6.1 to 6.2), 8 × 503 [3] | 0.4, 8 × 503 [3] |
| 4 KiB/s steady, 40 tiles | – | 2,044, 8 cut | 2,043, 8 cut | 2,043, 8 cut | 2,043, 8 cut | 2,043, 8 cut | – | 2,046, 18 cut | 2,046, 18 cut | – |
| 2000 of 375 B, headers 0.28 s | 12.3 [3] | 548 [3] | 12.3 [3] | 12.3 [3] | 12.3 [3] | 12.3 [3] | 14.9 (14.8 to 14.9) [3] | 14.9 (14.8 to 14.9) [3] | 14.9 (14.8 to 14.9) [3] | 9.0 [3] |
| 2000 of 375 B, headers 1.5 s | 53.5 [3] | – | 54.5 [3] | 54.5 [3] | 54.5 [3] | 54.5 [3] | 215 [3] | 64.0 [3] | 64.0 [3] | 48.0 [3] |
| 2000 of 375 B, headers 3 s | 105 | – | 109 | 109 | 109 | 109 | 133 | 122 | 122 | 96.0 |
| 600 tiles, headers 0.28 s | 9.1 (9.1 to 9.2) [3] | 9.1 (9.1 to 9.2) [3] | 9.2 [3] | 9.1 (9.1 to 9.2) [3] | 9.1 (9.1 to 9.2) [3] | 9.1 (9.1 to 9.2) [3] | 11.7 [3] | 11.7 [3] | 11.7 [3] | 5.9 [3] |
| 600 tiles, headers 1.5 s | 24.5 [3] | 39.3 [6] | 24.5 [3] | 24.5 [3] | 24.5 [3] | 24.5 [3] | 54.4 (53.5 to 61.0) [3] | 34.0 (34.0 to 34.1) [3] | 34.0 (34.0 to 34.1) [3] | 18.2 (18.1 to 18.2) [3] |
| 3000 headers of files, 64 KiB, headers 0.28 s | 20.6 [2] | 20.6 (20.6 to 20.7) [2] | 20.6 [2] | 20.6 [2] | 20.6 [2] | 20.6 [2] | 23.3 [2] | 23.3 [2] | 23.3 (23.3 to 23.4) [2] | 17.1 [2] |
| 3000 headers of files, 64 KiB, headers 1.5 s | 80.8 | – | 81.7 | 81.7 | 81.7 | 81.7 | 191 | 91.1 | 91.1 | 74.4 |
| 300 headers of files, 64 KiB, headers 1.5 s | 14.3 | 89.5 | 14.8 | 14.8 | 14.8 | 14.8 | 34.3 | 22.5 | 22.5 | 8.0 |
| 200 tiles at the worst phase | 5.8 | 16.3 | 5.9 | 5.9 | 5.9 | 5.9 | 7.1 | 7.1 | 7.1 | 2.4 |
| 1 stalled first, then 2000 of 375 B | 31.2, 1 cut [2] | 581, 1 cut [2] | 31.1 (31.1 to 31.2), 1 cut [2] | 31.2, 1 cut [2] | 31.2, 1 cut [2] | 31.2, 1 cut [2] | 56.8, 1 cut [2] | 56.2, 1 cut [2] | 56.2, 1 cut [2] | 30.9, 1 cut [2] |
| 8 stalled first, then 2000 of 375 B | 33.0 (33.0 to 33.1), 8 cut [2] | – | 51.1, 8 cut [2] | 51.1, 8 cut [2] | 51.1, 8 cut [2] | 51.1, 8 cut [2] | 57.3, 8 cut [2] | 57.0, 8 cut [2] | 57.0, 8 cut [2] | 31.0 (31.0 to 31.1), 8 cut [2] |
| 4 reads of a dead host first, then 2000 of 375 B | 548, 4 failed, 24 cut | – | 335, 4 failed, 24 cut | 335, 4 failed, 24 cut | 335, 4 failed, 24 cut | 335, 4 failed, 24 cut | 271, 4 failed, 24 cut | 271, 4 failed, 24 cut | 271, 4 failed, 24 cut | 189, 4 failed, 24 cut |
| 20 tiles of a 16 KiB/s host among 2000 of 375 B | 307, 18 cut | 248 | 306, 18 cut | 306, 18 cut | 308, 18 cut | 308, 18 cut | 248 | 248 | 248 | 399, 18 failed, 118 cut |
| 16 KiB/s ±0.3 at random, worst seed, 40 tiles | – | 492 | 492 | 492 | 492 | 492 | 492 | 538, 12 cut | 538, 12 cut | – |
| 32 KiB/s, headers 1.5 s, 100 tiles | 625 | – | 625 | 625 | 625 | 625 | 625 | 625 | 625 | – |
| 503 above 2, 1000 of 10 KB | 20.4 (20.4 to 20.5), 8 × 503 [3] | 13.8 (13.7 to 14.3), 205 × 503 [6] | 17.1 (14.1 to 17.1), 201 × 503 [3] | 16.8 (16.4 to 17.7), 203 × 503 [3] | 16.9 (16.0 to 18.9), 186 × 503 [3] | 17.3 (13.9 to 19.2), 207 × 503 [3] | 16.6 (15.6 to 18.3), 194 × 503 [3] | 16.4 (13.9 to 16.6), 196 × 503 [3] | 14.0 (13.9 to 14.2), 209 × 503 [3] | 9.3 (9.3 to 9.4), 924 failed, 5,910 × 503 [3] |
| 503 above 8, headers 0.28 s, 600 tiles | 92.9 (92.9 to 125), 67 × 503 [2] | – | 53.6 (53.6 to 58.9), 16 × 503 [2] | 77.6 (77.6 to 78.2), 57 × 503 [2] | 77.6 (77.6 to 78.0), 56 × 503 [2] | 77.6 (77.6 to 78.2), 67 × 503 [2] | 74.2 (74.2 to 74.5), 38 × 503 [2] | 74.0 (74.0 to 74.2), 34 × 503 [2] | 74.0 (74.0 to 74.5), 49 × 503 [2] | 22.4, 570 failed, 3,530 × 503 [2] |
| 503 above 20, headers 0.28 s, 600 tiles | 70.1, 85 × 503 [3] | 26.5 (26.4 to 27.0), 69 × 503 [6] | 27.1 (26.6 to 27.2), 55 × 503 [3] | 26.5 (26.4 to 26.5), 65 × 503 [3] | 26.5 (26.4 to 26.5), 52 × 503 [3] | 27.1 (26.5 to 27.1), 96 × 503 [3] | 25.7 (25.7 to 28.1), 43 × 503 [3] | 25.6 (25.6 to 26.0), 46 × 503 [3] | 26.1, 60 × 503 [3] | 22.3 (22.3 to 22.4), 470 failed, 3,358 × 503 [3] |
| one request at a time, 1 s each, 200 of 375 B | 200 | 204 | 200 | 200 | 200 | 200 | 200 | 200 | 200 | 522, 170 failed, 1,020 cut |
| 3 in 1000 answered 503, 8000 of 375 B | 130 (114 to 201), 30 × 503 [5] | – | 168 (134 to 1,192), 30 × 503 [5] | 112 (95.4 to 170), 30 × 503 [5] | 95.4, 18 × 503 | 38.8 (38.6 to 39.3), 30 × 503 [4] | 140 (131 to 225), 30 × 503 [5] | 131, 18 × 503 | 41.9 (41.7 to 42.0), 30 × 503 [4] | 35.4 (35.4 to 35.6), 30 × 503 [7] |
| 1 in 100 answered 503, 3000 tiles | 184 (154 to 232), 39 × 503 [3] | – | 890 (660 to 1,343), 39 × 503 [3] | 160 (136 to 203), 39 × 503 [3] | 158, 35 × 503 | 31.7 (31.7 to 35.8), 39 × 503 [2] | 241 (173 to 275), 39 × 503 [3] | 244, 35 × 503 | 34.6 (34.6 to 34.8), 39 × 503 [2] | 28.3 (28.2 to 28.3), 39 × 503 [3] |
| 3 in 1000 lost, 8000 of 375 B | 114, 18 cut | – | – | 95.4, 18 cut | 95.4, 18 cut | 38.7, 18 cut | 131, 18 cut | 131, 18 cut | 41.8, 18 cut | 35.4, 18 cut |
| 500 above 20, 1500 tiles | 77.3 (77.3 to 86.4), 1,305 failed, 8,374 cut [2] | – | 94.9 (94.9 to 96.8), 1,308 failed, 8,331 cut [2] | 95.8 (95.8 to 96.4), 1,319 failed, 8,349 cut [2] | 55.6 (55.6 to 56.4), 693 cut [2] | 65.9 (65.9 to 66.5), 230 cut [2] | 65.3 (65.3 to 65.7), 1,513 cut [2] | 66.0 (66.0 to 66.3), 1,508 cut [2] | 62.7 (62.7 to 62.8), 149 cut [2] | 45.2 (45.2 to 46.0), 1,373 failed, 8,754 cut [2] |
| 503 above 10, 3000 tiles | 712, 322 × 503 | 281, 276 × 503 | 210, 19 × 503 | 281, 276 × 503 | 281, 281 × 503 | 281, 376 × 503 | 271, 201 × 503 | 271, 192 × 503 | 271, 281 × 503 | 85.3, 2,963 failed, 17,913 × 503 |
| 503 above 50 requests a second, 5000 of 375 B | 316, 263 × 503 | – | 126, 23 × 503 | 143, 201 × 503 | 145, 213 × 503 | 177, 406 × 503 | 169, 154 × 503 | 173, 184 × 503 | 143, 274 × 503 | 92.4, 1,007 failed, 15,752 × 503 |
| 16 KiB/s, 40 tiles among 400 of 375 B | 610, 27 cut | – | 566, 19 cut | 566, 19 cut | 561, 16 cut | 561, 16 cut | 507 | 507 | 507 | 384, 40 failed, 240 cut |
| 10 MB/s, nothing for 1.5 s of every 10, 1500 tiles | 47.6 | 347 | 45.4 | 45.4 | 45.4 | 45.4 | 540 | 51.1 | 51.1 | 47.0 |

Failures by chance fall on other requests in each run, on the same ones for
each rule, so that their spread shows which requests fail, not noise. The
review measured H at 3 in 1000 with yet others: stopped at 900 s with 6,307 of
8,000 reads done. In the simulation, with 20 draws of the refusals:

| Workload | A | H | H-4 | H-4w\* | G' | G'w\* | 64 |
|---|---|---|---|---|---|---|---|
| 3 in 1000 answered 503, 8000 of 375 B | 170 (127 to 258), 34 × 503 [20] | 284 (110 to 1,358), 39 × 503 [20] | 128 (79.8 to 184), 34 × 503 [20] | 47.4 (47.4 to 53.9), 33 × 503 [20] | 155 (92.0 to 213), 32 × 503 [20] | 50.9 (50.8 to 58.2), 35 × 503 [20] | 44.1 (44.1 to 44.6), 34 × 503 [20] |
| 1 in 100 answered 503, 3000 tiles | 186 (148 to 295), 45 × 503 [20] | 1,062 (149 to 1,280), 39 × 503 [20] | 151 (119 to 190), 38 × 503 [20] | 34.3 (34.2 to 52.0), 38 × 503 [20] | 173 (127 to 260), 39 × 503 [20] | 37.5 (37.4 to 52.9), 41 × 503 [20] | 30.9 (30.9 to 31.4), 35 × 503 [20] |

Workloads drawn at random (below), measured too, once each: the first twelve
that take 10 to 110 s under every rule of the table in the simulation, the
slowest at least 1.5 times the fastest, so that they show the rules apart:

| Workload | A | H | H-4w\* | G'w\* | 64 |
|---|---|---|---|---|---|
| drawn 2000001 [b] | 18.2 | 26.6 | 26.6 | 29.6 | 11.2 |
| drawn 2000011 [g] | 44.7, 1 cut | 47.3, 1 cut | 46.9, 1 cut | 73.3, 1 cut | 42.8, 1 cut |
| drawn 2000016 [lx] | 54.4 | 56.3 | 56.3 | 79.1 | 34.0 |
| drawn 2000026 [cs] | 96.0, 17 × 503 | 77.0, 15 × 503 | 78.1, 14 × 503 | 73.9, 10 × 503 | 38.2, 16 failed, 152 × 503 |
| drawn 2000031 [gs] | 58.2, 2 cut | 95.6, 2 cut | 97.0, 2 cut | 95.4, 2 cut | 57.2, 2 cut |
| drawn 2000045 [isx] | 46.0, 2 cut | 45.4, 2 cut | 45.5, 2 cut | 83.1, 2 cut | 42.6, 2 cut |
| drawn 2000048 [qx] | 68.2, 9 cut | 50.8 | 50.8 | 50.7 | 83.7, 17 cut |
| drawn 2000052 [ilx] | 49.1 | 27.1 | 27.1 | 49.5 | 24.5 |
| drawn 2000089 [x] | 21.9 | 23.1 | 23.1 | 41.6 | 21.9 |
| drawn 2000131 [cis] | 108, 18 × 503 | 108, 10 × 503 | 108, 19 × 503 | 108, 8 × 503 | 13.6, 30 failed, 230 × 503 |
| drawn 2000133 [c] | 46.6, 8 × 503 | 21.7, 6 × 503 | 21.6, 6 × 503 | 21.4, 10 × 503 | 25.6, 746 × 503 |
| drawn 2000138 [c] | 21.2, 7 × 503 | 19.2, 13 × 503 | 14.6, 9 × 503 | 21.1, 11 × 503 | 12.5, 15 failed, 172 × 503 |

### Simulated

The same workloads and the others. The 20 hand-over phases and the three seeds
of each random link are given by their worst.

| Workload | A | E | H | H-4 | H-4w | H-4w\* | G' | G'w | G'w\* | 64 |
|---|---|---|---|---|---|---|---|---|---|---|
| fast, 3000 tiles | 33.8 | 33.8 | 33.8 | 33.8 | 33.8 | 33.8 | 36.8 | 36.8 | 36.8 | 30.4 |
| 10 MB/s in all, 3000 tiles | 79.2 | 83.4 | 78.3 | 78.3 | 78.3 | 78.3 | 83.1 | 83.1 | 83.1 | 76.9 |
| wave of 8 503s, 1200 of 10 KB | 120, 8 × 503 | 11.3, 8 × 503 | 11.3, 8 × 503 | 11.3, 8 × 503 | 11.3, 8 × 503 | 11.3, 8 × 503 | 13.9, 8 × 503 | 13.9, 8 × 503 | 13.9, 8 × 503 | 1.9, 8 × 503 |
| 503 above 20, 3000 of 10 KB | 263, 7 × 503 | 22.4, 20 × 503 | 22.4, 20 × 503 | 22.4, 20 × 503 | 22.4, 20 × 503 | 21.6, 85 × 503 | 21.0, 20 × 503 | 21.0, 20 × 503 | 20.2, 85 × 503 | 16.8, 6,272 × 503 |
| bursts of 40 every 2 s | 18.1 | 18.5 | 18.1 | 18.1 | 18.1 | 18.1 | 18.4 | 18.4 | 18.4 | 18.1 |
| 4 KiB/s steady, 40 tiles | 2,045, 18 cut | 2,043, 8 cut | 2,042, 8 cut | 2,042, 8 cut | 2,042, 8 cut | 2,042, 8 cut | 2,043, 12 cut | 2,045, 18 cut | 2,045, 18 cut | 370, 40 failed, 240 cut |
| 16 KiB/s steady, 40 tiles | 559, 18 cut | 496 | 496 | 496 | 496 | 496 | 496 | 559, 18 cut | 559, 18 cut | 370, 40 failed, 240 cut |
| 64 KiB/s steady, 40 tiles | 124 | 124 | 124 | 124 | 124 | 124 | 124 | 124 | 124 | 124 |
| 4 KiB/s ±10 % in turn, 40 tiles | 474, 40 failed, 240 cut | 2,044, 8 cut | 2,042, 8 cut | 2,042, 8 cut | 2,042, 8 cut | 2,042, 8 cut | 2,050, 12 cut | 2,047, 18 cut | 2,047, 18 cut | 370, 40 failed, 240 cut |
| 16 KiB/s ±10 % in turn, 40 tiles | 472, 34 failed, 220 cut | 496 | 496 | 496 | 496 | 496 | 496 | 559, 18 cut | 559, 18 cut | 370, 40 failed, 240 cut |
| 64 KiB/s ±10 % in turn, 40 tiles | 124 | 124 | 124 | 124 | 124 | 124 | 124 | 124 | 124 | 124 |
| 4 KiB/s ±30 % in turn, 40 tiles | 474, 40 failed, 240 cut | 2,043, 8 cut | 2,043, 8 cut | 2,043, 8 cut | 2,043, 8 cut | 2,043, 8 cut | 2,050, 12 cut | 2,052, 18 cut | 2,052, 18 cut | 370, 40 failed, 240 cut |
| 16 KiB/s ±30 % in turn, 40 tiles | 472, 34 failed, 220 cut | 496 | 496 | 496 | 496 | 496 | 496 | 559, 18 cut | 559, 18 cut | 370, 40 failed, 240 cut |
| 64 KiB/s ±30 % in turn, 40 tiles | 124 | 124 | 124 | 124 | 124 | 124 | 124 | 124 | 124 | 124 |
| 40 MB/s, 32 KiB/s from 10 s, 2000 tiles | 10,364, 33 cut | 10,355, 30 cut | 10,350, 30 cut | 10,350, 30 cut | 10,350, 30 cut | 10,350, 30 cut | 12,440, 52 cut | 12,440, 52 cut | 12,440, 52 cut | 6,059, 1,026 failed, 6,241 cut |
| 2000 of 375 B, headers 0.02 s | 6.5 | 6.5 | 6.5 | 6.5 | 6.5 | 6.5 | 9.0 | 9.0 | 9.0 | 3.2 |
| 2000 of 375 B, headers 0.1 s | 8.2 | 23.3 | 8.2 | 8.2 | 8.2 | 8.2 | 10.7 | 10.7 | 10.7 | 4.8 |
| 2000 of 375 B, headers 0.28 s | 14.5 | 691 | 14.5 | 14.5 | 14.5 | 14.5 | 17.1 | 17.1 | 17.1 | 11.2 |
| 2000 of 375 B, headers 1.5 s | 55.0 | 3,089 | 56.0 | 56.0 | 56.0 | 56.0 | 222 | 63.0 | 63.0 | 49.6 |
| 2000 of 375 B, headers 3 s | 107 | 6,079 | 111 | 111 | 111 | 111 | 189 | 122 | 122 | 97.6 |
| 600 tiles, headers 0.28 s | 9.8 | 9.8 | 9.8 | 9.8 | 9.8 | 9.8 | 12.2 | 12.2 | 12.2 | 6.5 |
| 600 tiles, headers 0.7 s | 13.6 | 13.7 | 17.4 | 17.4 | 17.4 | 17.4 | 16.4 | 18.7 | 18.7 | 10.5 |
| 600 tiles, headers 1.5 s | 24.8 | 948 | 24.8 | 24.8 | 24.8 | 24.8 | 33.6 | 31.6 | 31.6 | 18.5 |
| 600 tiles, headers 3 s | 43.5 | 1,386 | 46.8 | 46.8 | 46.8 | 46.8 | 43.8 | 57.0 | 57.0 | 33.5 |
| 200 of 8 MiB, headers 0.28 s | 43.2 | 43.2 | 44.4 | 44.4 | 44.4 | 44.4 | 44.2 | 44.2 | 44.2 | 43.2 |
| 3000 headers of files, 64 KiB, headers 0.28 s | 22.4 | 22.8 | 22.4 | 22.4 | 22.4 | 22.4 | 25.0 | 25.0 | 25.0 | 18.8 |
| 3000 headers of files, 64 KiB, headers 1.5 s | 81.6 | 4,190 | 82.4 | 82.4 | 82.4 | 82.4 | 113 | 89.6 | 89.6 | 75.2 |
| 300 headers of files, 64 KiB, headers 1.5 s | 14.4 | 410 | 14.8 | 14.8 | 14.8 | 14.8 | 31.4 | 20.8 | 20.8 | 8.0 |
| 200 tiles at the worst phase | 7.8 | 16.6 | 6.2 | 6.2 | 6.2 | 6.2 | 7.6 | 7.6 | 7.6 | 2.6 |
| 20 bursts of 200 tiles every 10.35 s | 199 | 199 | 199 | 199 | 199 | 199 | 199 | 199 | 199 | 199 |
| 30 bursts of 100 of 375 B every 1.35 s | 39.9 | 1,041 | 39.9 | 39.9 | 39.9 | 39.9 | 39.9 | 39.9 | 39.9 | 39.9 |
| 1 body at 5 KB/s among 2000 of 375 B | 100 | 585 | 100 | 100 | 100 | 100 | 100 | 100 | 100 | 100 |
| 1 body at 1.2 KB/s among 2000 of 375 B | 100 | 791 | 100 | 100 | 100 | 100 | 124 | 124 | 124 | 100 |
| 1 stalled first, then 2000 of 375 B | 31.0, 1 cut | 722, 1 cut | 31.0, 1 cut | 31.0, 1 cut | 31.0, 1 cut | 31.0, 1 cut | 59.1, 1 cut | 58.6, 1 cut | 58.6, 1 cut | 31.0, 1 cut |
| 4 stalled first, then 2000 of 375 B | 31.0, 4 cut | 728, 4 cut | 46.0, 4 cut | 46.0, 4 cut | 53.0, 4 cut | 53.0, 4 cut | 59.4, 4 cut | 59.0, 4 cut | 59.0, 4 cut | 31.0, 4 cut |
| 8 stalled first, then 2000 of 375 B | 56.2, 8 cut | 733, 8 cut | 53.2, 8 cut | 53.2, 8 cut | 53.2, 8 cut | 53.2, 8 cut | 59.5, 8 cut | 59.4, 8 cut | 59.4, 8 cut | 31.0, 8 cut |
| 4 reads of a dead host first, then 2000 of 375 B | 541, 4 failed, 24 cut | 1,327, 4 failed, 24 cut | 277, 4 failed, 24 cut | 277, 4 failed, 24 cut | 277, 4 failed, 24 cut | 277, 4 failed, 24 cut | 229, 4 failed, 24 cut | 229, 4 failed, 24 cut | 229, 4 failed, 24 cut | 188, 4 failed, 24 cut |
| 20 tiles of a 16 KiB/s host among 2000 tiles | 299, 15 cut | 299, 15 cut | 298, 15 cut | 298, 15 cut | 283, 10 cut | 283, 10 cut | 296, 14 cut | 296, 14 cut | 296, 14 cut | 443, 15 failed, 115 cut |
| 20 tiles of a 16 KiB/s host among 2000 of 375 B | 304, 17 cut | 248 | 303, 17 cut | 303, 17 cut | 304, 17 cut | 304, 17 cut | 248 | 248 | 248 | 419, 16 failed, 116 cut |
| 4 KiB/s ±0.1 at random, worst seed, 40 tiles | 751, 40 failed, 240 cut | 2,045, 8 cut | 2,044, 8 cut | 2,044, 8 cut | 2,044, 8 cut | 2,044, 8 cut | 2,051, 12 cut | 2,053, 18 cut | 2,053, 18 cut | 370, 40 failed, 240 cut |
| 16 KiB/s ±0.1 at random, worst seed, 40 tiles | 637, 22 failed, 189 cut | 497 | 497 | 497 | 497 | 497 | 497 | 560, 18 cut | 560, 18 cut | 370, 40 failed, 240 cut |
| 32 KiB/s ±0.1 at random, worst seed, 200 tiles | 1,967, 36 failed, 782 cut | 1,252 | 1,252 | 1,252 | 1,252 | 1,252 | 1,252 | 1,252 | 1,252 | 1,157, 199 failed, 1,199 cut |
| 4 KiB/s ±0.3 at random, worst seed, 40 tiles | 520, 40 failed, 240 cut | 2,048, 8 cut | 2,049, 8 cut | 2,049, 8 cut | 2,049, 8 cut | 2,049, 8 cut | 2,053, 12 cut | 2,055, 18 cut | 2,055, 18 cut | 370, 40 failed, 240 cut |
| 16 KiB/s ±0.3 at random, worst seed, 40 tiles | 506, 34 failed, 220 cut | 499 | 499 | 499 | 499 | 499 | 499 | 562, 18 cut | 562, 18 cut | 370, 40 failed, 240 cut |
| 32 KiB/s ±0.3 at random, worst seed, 200 tiles | 1,643, 124 failed, 1,008 cut | 1,256 | 1,256 | 1,256 | 1,256 | 1,256 | 1,256 | 1,256 | 1,256 | 1,158, 199 failed, 1,199 cut |
| 4 KiB/s ±0.6 at random, worst seed, 40 tiles | 502, 40 failed, 240 cut | 2,052, 8 cut | 2,052, 8 cut | 2,052, 8 cut | 2,052, 8 cut | 2,052, 8 cut | 2,056, 12 cut | 2,058, 18 cut | 2,058, 18 cut | 370, 40 failed, 240 cut |
| 16 KiB/s ±0.6 at random, worst seed, 40 tiles | 489, 34 failed, 219 cut | 503 | 503 | 503 | 503 | 503 | 503 | 613, 32 cut | 613, 32 cut | 370, 40 failed, 240 cut |
| 32 KiB/s ±0.6 at random, worst seed, 200 tiles | 1,598, 134 failed, 1,044 cut | 1,261 | 1,261 | 1,261 | 1,261 | 1,261 | 1,261 | 1,261 | 1,261 | 1,159, 199 failed, 1,199 cut |
| 4 KiB/s ±0.9 at random, worst seed, 40 tiles | 500, 40 failed, 240 cut | 2,055, 8 cut | 2,069, 12 cut | 2,069, 12 cut | 2,069, 12 cut | 2,069, 12 cut | 2,062, 12 cut | 2,120, 22 cut | 2,120, 22 cut | 370, 40 failed, 240 cut |
| 16 KiB/s ±0.9 at random, worst seed, 40 tiles | 472, 35 failed, 224 cut | 509 | 508 | 508 | 508 | 508 | 612, 18 cut | 611, 18 cut | 611, 18 cut | 370, 40 failed, 240 cut |
| 32 KiB/s ±0.9 at random, worst seed, 200 tiles | 1,565, 145 failed, 1,075 cut | 1,266 | 1,264 | 1,264 | 1,264 | 1,264 | 1,270 | 1,274, 11 cut | 1,274, 11 cut | 1,160, 199 failed, 1,199 cut |
| 4 KiB/s, headers 1.5 s, 100 tiles | 5,054, 18 cut | 5,056, 8 cut | 5,058, 8 cut | 5,058, 8 cut | 5,058, 8 cut | 5,058, 8 cut | 5,051, 12 cut | 5,056, 18 cut | 5,056, 18 cut | 615, 100 failed, 600 cut |
| 32 KiB/s, headers 1.5 s, 100 tiles | 625 | 629 | 625 | 625 | 625 | 625 | 625 | 625 | 625 | 702, 76 failed, 576 cut |
| 4 KiB/s, headers 3 s, 100 tiles | 5,061, 12 cut | 5,065, 8 cut | 5,075, 8 cut | 5,075, 8 cut | 5,075, 8 cut | 5,075, 8 cut | 5,057, 12 cut | 5,059, 18 cut | 5,059, 18 cut | 630, 100 failed, 600 cut |
| 32 KiB/s, headers 3 s, 100 tiles | 626 | 694 | 626 | 626 | 626 | 626 | 626 | 626 | 626 | 716, 76 failed, 576 cut |
| 16 KiB/s, 40 of 2 MiB | 5,136, 18 cut | 5,073 | 5,073 | 5,073 | 5,073 | 5,073 | 5,073 | 5,136, 18 cut | 5,136, 18 cut | 370, 40 failed, 240 cut |
| 1.5 KiB/s, 20 tiles | 3,822, 54 cut | 2,703, 8 cut | 2,703, 8 cut | 2,703, 8 cut | 2,703, 8 cut | 2,703, 8 cut | 2,985, 4 failed, 40 cut | 3,615, 1 failed, 68 cut | 3,615, 1 failed, 68 cut | 369, 20 failed, 120 cut |
| 32 KiB/s shared 1 to 5 by chance, 100 tiles | 629, 3 cut | 629, 3 cut | 637, 8 cut | 643, 12 cut | 629, 4 cut | 629, 4 cut | 628, 3 cut | 628, 3 cut | 628, 3 cut | 661, 82 failed, 582 cut |
| 4 KiB/s, 2000 of 375 B | 186 | 798 | 209 | 209 | 209 | 209 | 209 | 232 | 232 | 194 |
| 16 KiB/s, 200 of 30 KB | 367 | 367 | 367 | 367 | 367 | 367 | 367 | 367 | 367 | 1,153, 199 failed, 1,199 cut |
| 16 KiB/s, 500 of 375 B then 40 tiles | 571, 40 cut | 665 | 630, 72 cut | 630, 72 cut | 630, 72 cut | 630, 72 cut | 572, 40 cut | 572, 40 cut | 572, 40 cut | 385, 40 failed, 240 cut |
| 503 above 1, 1000 of 10 KB | 100, 7 × 503 | 100, 63 × 503 | 100, 49 × 503 | 100, 63 × 503 | 100, 63 × 503 | 100, 79 × 503 | 100, 63 × 503 | 100, 63 × 503 | 100, 79 × 503 | 15.6, 924 failed, 5,824 × 503 |
| 503 above 2, 1000 of 10 KB | 99.9, 6 × 503 | 81.9, 37 × 503 | 53.0, 27 × 503 | 81.9, 37 × 503 | 81.9, 37 × 503 | 79.6, 60 × 503 | 76.1, 35 × 503 | 76.1, 35 × 503 | 74.2, 54 × 503 | 15.6, 858 failed, 5,651 × 503 |
| 503 above 4, 1000 of 10 KB | 99.7, 4 × 503 | 39.1, 10 × 503 | 29.7, 7 × 503 | 39.1, 10 × 503 | 39.1, 10 × 503 | 37.3, 32 × 503 | 37.6, 10 × 503 | 37.6, 10 × 503 | 36.4, 28 × 503 | 15.3, 697 failed, 5,262 × 503 |
| 503 above 6, 1000 of 10 KB | 49.8, 2 × 503 | 23.3, 11 × 503 | 24.1, 8 × 503 | 23.3, 11 × 503 | 23.3, 11 × 503 | 23.0, 29 × 503 | 22.6, 8 × 503 | 22.6, 8 × 503 | 22.5, 20 × 503 | 14.8, 515 failed, 4,821 × 503 |
| 503 above 2, headers 0.28 s, 600 tiles | 353, 76 × 503 | 346, 159 × 503 | 205, 21 × 503 | 346, 159 × 503 | 346, 159 × 503 | 346, 159 × 503 | 298, 52 × 503 | 298, 52 × 503 | 298, 52 × 503 | 27.1, 595 failed, 3,585 × 503 |
| 503 above 8, headers 0.28 s, 600 tiles | 168, 104 × 503 | 84.7, 25 × 503 | 53.6, 10 × 503 | 84.3, 39 × 503 | 84.3, 39 × 503 | 84.3, 61 × 503 | 80.3, 19 × 503 | 80.3, 19 × 503 | 80.5, 59 × 503 | 26.9, 571 failed, 3,531 × 503 |
| 503 above 20, headers 0.28 s, 600 tiles | 87.7, 105 × 503 | 29.5, 69 × 503 | 30.1, 58 × 503 | 29.5, 69 × 503 | 29.5, 69 × 503 | 29.5, 75 × 503 | 27.6, 32 × 503 | 27.6, 32 × 503 | 27.6, 39 × 503 | 25.7, 478 failed, 3,366 × 503 |
| one request at a time, 0.02 s each, 1000 of 375 B | 20.1 | 20.1 | 20.1 | 20.1 | 20.1 | 20.1 | 20.1 | 20.1 | 20.1 | 20.1 |
| one request at a time, 0.2 s each, 400 of 375 B | 80.1 | 119 | 80.1 | 80.1 | 80.1 | 80.1 | 80.1 | 80.1 | 80.1 | 80.1 |
| one request at a time, 1 s each, 200 of 375 B | 200 | 219 | 200 | 200 | 200 | 200 | 200 | 200 | 200 | 519, 171 failed, 1,026 cut |
| one request at a time, 3 s each, 60 of 375 B | 522, 114 cut | 185 | 216, 12 cut | 216, 12 cut | 216, 12 cut | 216, 12 cut | 214, 11 cut | 216, 12 cut | 216, 12 cut | 189, 51 failed, 306 cut |
| 503 above 2, headers 0.28 s, 60 of 8 MiB | 360, 34 × 503 | 416, 65 × 503 | 328, 13 × 503 | 367, 48 × 503 | 367, 48 × 503 | 367, 48 × 503 | 472, 66 × 503 | 472, 66 × 503 | 472, 66 × 503 | 10.8, 58 failed, 348 × 503 |
| 503 above 8, headers 0.28 s, 60 of 8 MiB | 122, 28 × 503 | 106, 11 × 503 | 86.4, 14 × 503 | 86.4, 28 × 503 | 86.4, 28 × 503 | 86.4, 28 × 503 | 114, 15 × 503 | 114, 15 × 503 | 114, 15 × 503 | 10.8, 52 failed, 312 × 503 |
| 503 above 2, headers 3 s, 200 of 375 B | 635, 199 × 503 | 607, 6 × 503 | 325, 16 × 503 | 523, 103 × 503 | 523, 103 × 503 | 523, 103 × 503 | 518, 112 × 503 | 458, 85 × 503 | 458, 85 × 503 | 65.8, 172 failed, 1,111 × 503 |
| 503 above 5 requests a second, 1000 of 375 B | 201, 11 failed, 992 × 503 | 197, 16 failed, 1,014 × 503 | 198, 11 failed, 1,036 × 503 | 198, 11 failed, 1,036 × 503 | 198, 11 failed, 1,036 × 503 | 198, 11 failed, 1,036 × 503 | 198, 11 failed, 1,036 × 503 | 198, 11 failed, 1,036 × 503 | 198, 11 failed, 1,036 × 503 | 15.8, 921 failed, 5,856 × 503 |
| 503 above 50 requests a second, 1000 of 375 B | 96.0, 9 × 503 | 26.0, 50 × 503 | 23.0, 25 × 503 | 26.0, 50 × 503 | 26.0, 50 × 503 | 26.0, 60 × 503 | 26.0, 50 × 503 | 26.0, 50 × 503 | 26.0, 60 × 503 | 14.3, 352 failed, 4,233 × 503 |
| 1.5 KiB/s for each request, 200 tiles | 532 | 25,845 | 25,845 | 25,845 | 25,845 | 25,845 | 14,060 | 8,999 | 8,999 | 529 |
| 2.5 KiB/s for each request, 200 tiles | 320 | 325 | 327 | 327 | 327 | 327 | 328 | 328 | 328 | 318 |
| 5 KiB/s for each request, 200 tiles | 162 | 162 | 165 | 165 | 165 | 165 | 166 | 166 | 166 | 160 |
| headers 12 s, 600 of 375 B | 157 | 7,146 | 161 | 161 | 161 | 161 | 149 | 193 | 193 | 120 |
| headers 20 s, 600 of 375 B | 261 | 11,890 | 1,504 | 1,504 | 1,504 | 1,504 | 245 | 265 | 265 | 200 |
| 3 in 1000 answered 503, 8000 of 375 B | 214, 33 × 503 | 2,802, 34 × 503 | 1,221, 32 × 503 | 180, 35 × 503 | 180, 35 × 503 | 47.5, 34 × 503 | 199, 31 × 503 | 199, 31 × 503 | 50.9, 25 × 503 | 44.4, 22 × 503 |
| 1 in 100 answered 503, 3000 tiles | 195, 33 × 503 | 166, 30 × 503 | 994, 36 × 503 | 181, 36 × 503 | 181, 36 × 503 | 34.8, 28 × 503 | 201, 31 × 503 | 201, 31 × 503 | 37.4, 28 × 503 | 31.1, 28 × 503 |
| 3 in 1000 lost, 8000 of 375 B | 214, 33 cut | 2,802, 34 cut | 1,221, 32 cut | 180, 35 cut | 180, 35 cut | 47.5, 34 cut | 199, 31 cut | 199, 31 cut | 50.9, 25 cut | 44.4, 22 cut |
| 3 in 10000 answered 503, 30000 of 375 B | 244, 6 × 503 | 10,494, 10 × 503 | 203, 9 × 503 | 191, 9 × 503 | 191, 9 × 503 | 168, 8 × 503 | 207, 11 × 503 | 207, 11 × 503 | 171, 10 × 503 | 164, 5 × 503 |
| 500 above 20, 1500 tiles | 118, 1,333 failed, 8,397 cut | 62.0, 576 cut | 117, 1,333 failed, 8,397 cut | 117, 1,333 failed, 8,397 cut | 62.0, 602 cut | 79.8, 229 cut | 69.0, 1,107 cut | 69.0, 1,107 cut | 69.3, 113 cut | 56.0, 1,365 failed, 8,747 cut |
| 503 above 10, 3000 tiles | 766, 319 × 503 | 308, 285 × 503 | 207, 25 × 503 | 308, 285 × 503 | 308, 285 × 503 | 354, 338 × 503 | 294, 136 × 503 | 294, 136 × 503 | 294, 203 × 503 | 105, 2,953 failed, 17,903 × 503 |
| 503 above 50 requests a second, 5000 of 375 B | 338, 112 × 503 | 1,741 | 135, 110 × 503 | 131, 121 × 503 | 131, 121 × 503 | 174, 413 × 503 | 147, 152 × 503 | 147, 152 × 503 | 136, 293 × 503 | 93.3, 531 failed, 11,515 × 503 |
| 16 KiB/s, 40 tiles among 400 of 375 B | 547, 11 cut | 507 | 600, 23 cut | 600, 23 cut | 506 | 506 | 506 | 506 | 506 | 392, 39 failed, 239 cut |
| 10 MB/s, nothing for 1.5 s of every 10, 1500 tiles | 46.8 | 401 | 46.2 | 46.2 | 52.9 | 52.9 | 586 | 52.2 | 52.2 | 52.2 |
| 10 MB/s, nothing for 5 s of every 20, 1500 tiles | 60.5 | 100 | 50.5 | 50.5 | 51.0 | 51.0 | 153 | 153 | 153 | 54.7 |
| 10 MB/s, nothing for 20 s of every 60, 1500 tiles | 65.8 | 73.8 | 40.0 | 40.0 | 40.0 | 40.0 | 82.5 | 82.5 | 82.5 | 64.5 |
| 10 MB/s, nothing for 1.5 s of every 10, 100 of 8 MiB | 100 | 262 | 100 | 100 | 100 | 100 | 572 | 100 | 100 | 98.0 |
| 10 MB/s, nothing for 3 s of every 6, 1500 tiles | 80.8 | 956 | 330 | 330 | 224 | 224 | 1,158 | 332 | 332 | 86.3 |
| 40 MB/s, 64 KiB/s from 10 s, 300 of 2 MiB | 5,626, 4 cut | 5,645 | 7,370 | 7,370 | 7,370 | 7,370 | 6,905 | 6,905 | 6,905 | 3,849, 12 failed, 130 cut |
| 4 KiB/s, 500 of 375 B then 100 tiles | 5,096, 27 cut | 5,186 | 5,098, 12 cut | 5,098, 12 cut | 5,098, 12 cut | 5,098, 12 cut | 5,106, 8 cut | 5,095, 18 cut | 5,095, 18 cut | 657, 100 failed, 600 cut |
| 4 KiB/s, headers 0.02 s, 40 tiles | 2,043, 12 cut | 2,042, 8 cut | 2,042, 8 cut | 2,042, 8 cut | 2,042, 8 cut | 2,042, 8 cut | 2,043, 12 cut | 2,043, 12 cut | 2,043, 12 cut | 368, 40 failed, 240 cut |

### Workloads drawn at random

6,000 workloads drawn from a seed, simulated under every rule: one or two
hosts, headers from 0.02 to 25 s, links from 3 KiB/s to 20 MB/s, steady,
varying, falling or stopping now and then, from 1.2 KiB/s for each request,
servers that refuse or break above a number of requests, refuse above a number
of requests a second, answer one at a time, or fail 1 in 10,000 to 1 in 100
requests by chance, a dead host at times, one to three groups of reads of 300
bytes to 4 MB, one after the other or interleaved, a few of them slow or
stalled. They leave out loss that slows a connection, connections that open
slowly, refusals that last for a while and then stop, and any order among
hosts but that of the reads.

"Lost more" counts the workloads in which the rule failed more reads than the
best rule did, "not ended" those still going after 12,000 s. The times are
relative to the fastest rule that failed no more reads than the best, over the
other workloads.

6,000 workloads.

| Rule | Lost more | Not ended | Median | 90 % | 99 % | Worst | Failed reads | Cut | 503 | In flight |
|---|---|---|---|---|---|---|---|---|---|---|
| A | 355 | 15 | 1.07 | 2.5 | 7.1 | 219.4 | 245,148 | 1,706,546 | 326,596 | 16.7 |
| E | 69 | 167 | 1.21 | 21.1 | 57.3 | 180.3 | 12,930 | 203,316 | 91,312 | 6.8 |
| H | 163 | 29 | 1.03 | 2.6 | 13.7 | 180.2 | 166,115 | 1,174,804 | 58,580 | 15.8 |
| H-4 | 167 | 34 | 1.05 | 2.4 | 12.3 | 180.2 | 171,045 | 1,214,543 | 226,882 | 16.1 |
| H-4w | 109 | 34 | 1.05 | 2.4 | 11.5 | 180.2 | 67,985 | 585,460 | 227,667 | 16.0 |
| H-4w+ | 112 | 34 | 1.04 | 2.2 | 10.4 | 180.2 | 67,997 | 588,414 | 237,274 | 16.4 |
| H-4w\* | 18 | 36 | 1.04 | 2.2 | 10.3 | 180.2 | 1,641 | 87,281 | 235,633 | 16.3 |
| G' | 140 | 19 | 1.09 | 3.3 | 21.8 | 205.8 | 147,758 | 996,255 | 124,203 | 10.5 |
| G'w | 146 | 12 | 1.07 | 2.7 | 11.7 | 205.8 | 160,000 | 1,072,137 | 128,907 | 11.4 |
| G'w+ | 146 | 12 | 1.06 | 2.6 | 11.0 | 205.8 | 161,187 | 1,076,674 | 136,462 | 11.9 |
| G'w\* | 14 | 13 | 1.06 | 2.6 | 10.7 | 205.8 | 1,610 | 52,033 | 136,264 | 11.6 |
| 64 | 1,497 | 5 | 1.00 | 1.0 | 1.3 | 3.9 | 1,204,964 | 2,517,600 | 5,718,319 | 32.5 |

Lost more + not ended, by letter:

| Letter | Workloads | A | E | H | H-4 | H-4w | H-4w+ | H-4w\* | G' | G'w | G'w+ | G'w\* | 64 |
|---|---|---|---|---|---|---|---|---|---|---|---|---|---|
| b | 352 | 179 + 2 | 51 + 11 | 153 + 5 | 155 + 5 | 96 + 5 | 97 + 5 | 3 + 7 | 129 + 5 | 134 + 3 | 134 + 3 | 2 + 4 | 221 + 0 |
| c | 1,086 | 36 + 12 | 14 + 39 | 9 + 6 | 12 + 11 | 11 + 11 | 13 + 11 | 8 + 11 | 9 + 7 | 9 + 6 | 9 + 6 | 4 + 6 | 689 + 3 |
| d | 301 | 17 + 2 | 1 + 11 | 10 + 3 | 12 + 3 | 3 + 3 | 3 + 3 | 0 + 4 | 10 + 2 | 10 + 2 | 10 + 2 | 1 + 1 | 66 + 0 |
| g | 869 | 72 + 1 | 11 + 28 | 25 + 6 | 25 + 6 | 16 + 6 | 17 + 6 | 3 + 7 | 24 + 7 | 25 + 4 | 25 + 4 | 5 + 4 | 211 + 0 |
| i | 1,968 | 149 + 4 | 28 + 65 | 66 + 15 | 67 + 16 | 44 + 16 | 45 + 16 | 6 + 17 | 60 + 7 | 65 + 4 | 65 + 4 | 5 + 5 | 571 + 1 |
| l | 937 | 61 + 7 | 6 + 59 | 25 + 17 | 25 + 19 | 15 + 19 | 15 + 19 | 1 + 20 | 21 + 8 | 22 + 7 | 22 + 7 | 2 + 7 | 221 + 1 |
| none | 846 | 0 + 0 | 0 + 16 | 0 + 0 | 0 + 0 | 0 + 0 | 0 + 0 | 0 + 0 | 0 + 0 | 0 + 0 | 0 + 0 | 0 + 0 | 0 + 0 |
| p | 235 | 16 + 0 | 2 + 22 | 4 + 11 | 4 + 11 | 3 + 11 | 3 + 11 | 1 + 11 | 4 + 4 | 6 + 2 | 6 + 2 | 1 + 2 | 67 + 1 |
| q | 752 | 54 + 7 | 6 + 22 | 25 + 2 | 25 + 6 | 19 + 6 | 19 + 6 | 3 + 6 | 19 + 4 | 20 + 3 | 20 + 3 | 2 + 3 | 260 + 5 |
| r | 762 | 42 + 1 | 13 + 17 | 18 + 4 | 19 + 4 | 15 + 4 | 15 + 4 | 9 + 4 | 15 + 5 | 19 + 2 | 19 + 2 | 10 + 1 | 297 + 0 |
| s | 1,752 | 214 + 2 | 23 + 42 | 45 + 6 | 47 + 7 | 32 + 7 | 33 + 7 | 10 + 7 | 42 + 4 | 43 + 3 | 43 + 3 | 7 + 3 | 709 + 2 |
| x | 1,727 | 101 + 5 | 23 + 48 | 45 + 9 | 48 + 9 | 33 + 9 | 35 + 9 | 8 + 9 | 47 + 3 | 50 + 1 | 50 + 1 | 9 + 2 | 445 + 1 |

The letters: `s` a link under 64 KiB/s, `l` headers later than 5 s, `p` under
4 KiB/s for each request, `c` 503 above a number of requests at once, `b` 500
above it, `r` a limit on requests a second, `x` failures by chance, `q` one
request at a time, `g` a link with gaps, `d` a dead host, `i` groups of reads
interleaved, "none" none of these.

Every rule was tuned at most once, and before these workloads were drawn; the
variant \* was found on others, by asking what the losses had in common:
servers that answer 500 above a number of requests (letter `b`), which no
other rule comes down for.

Changing one constant at a time, on 3,000 other drawn workloads: the 1.1
shares to 1.0 or 1.4, the 5 s to 2.5 or 10 s, the quarter of starved bodies to
a half or an eighth, the one in twenty to one in ten or in fifty, the three
intervals of G'w to 2 or 5 and its window to one or three times the headers
moved "lost more" by 1 to 3 of 60 or 84, and the 99 % time of G'w between 8.7
and 12.3. The one that matters is how late headers may come for H's proof:
with a third of their timeout instead of half, 29 workloads do not end instead
of 24; with four fifths, 15.

### What embarrasses each rule

- **A**: a slow link whose rate varies: most or all reads fail. A wave of
  refusals: the limit stays at 1.
- **H**: failures now and then, whatever the load: each one sets a ceiling
  under the last. At 3 in 1000 134 to 1,192 s by which requests are refused,
  and at 1 in 100 660 to 1,343 s, against 35 and 28 s at a fixed 64
  (measured).
- **H, H-4 and H-4w**: small and large reads sharing a slow link, or a slow
  host beside a fast one: the small ones count 1.5 each, the limit grows to 46
  before the tiles are seen to starve, and tiles are cut (19 attempts of 40
  tiles with H and H-4, 16 with H-4w, none with G' and G'w, measured). The
  tuning of H-4w was meant to mend this and does so in the simulation, not on
  the real scheduler.
- **H and H-4**: a server that answers 500 above 20 requests: at 27 in flight
  nearly every request fails, and 1,308 to 1,319 of 1,500 reads are lost
  (measured).
- **H-4w**: a server whose headers take longer than 15 s is no proof, so the
  limit stays at 8 (1,504 s against 200 s at 20 s). A server that gives each
  request less than a share, however many there are: the limit falls to 1 (2.6
  × 10⁴ s against 530 s at 1.5 KiB/s each). Eight stalled bodies first hold
  every place until they time out.
- **G'**: links that stop for seconds now and then (12 times slower at 1.5 s
  of every 10), and headers later than an interval (4 times).
- **G'w**: headers later than an interval are mended (64 s against 215 s,
  measured), and links that stop for 1.5 s (51 s against 540 s, measured), but
  not links that stop for longer: at 5 s of every 20, 153 s, as with G',
  against 51 s with H-4w (simulated), and at 6 s of every 20, 1,348 s with
  G'w\* against 153 s with H-4w\* (the reviewer's model). One stalled body
  holds the limit at 1 until it times out; the limit climbs more slowly, one
  raise in two intervals; a link of 4 to 16 KiB/s gets a few more bodies cut
  at the start, since starvation takes three intervals to show; on 1.5 KiB/s,
  1 read of 20 is lost.
- **Every rule without + or \***: 1 % of refusals by chance makes a run 4 to 6
  times slower than a fixed 64.
- **Every rule without \***: a server that breaks with 500 above few requests.
  Above 20, H-4w comes back by itself and loses no read (55.6 s, against 65.9
  s with \*, measured); above 6 it loses 336 to 368 of 1,500 reads, and H-4w\*
  none (the reviewer's model).
- **64**: any slow link, and every server that refuses above fewer.

### What the variants cost

The gain is above: with 3 refusals in 1,000 by chance, 39 to 42 s instead of
95 to 225 s (measured). Against it stand four things.

- **More refusals**, on servers that refuse above a number of requests at once
  or a second: the limit stays a little above what the server takes. Up to
  three and a half times as many with H-4w, twice with G'w, at 5,000 small
  reads against a limit of 50 a second (simulated, in the table below;
  measured, 406 against 213 in one run here, 299 against 207 in the
  reviewer's). On the servers of the table no read is lost to it, and the time
  changes little either way.
- **The tolerance is a cliff, not a slope.** A server that refuses 4 % by
  chance is not kept at the full limit: now and then more than one in twenty
  fall into three intervals, the limit falls, and with fewer than 20 answers
  in three intervals every failure halves it again. 5,000 tiles take 127 s at
  3 % refused, 560 s at 4 % and 1,247 s at 6 % with H-4w\*, against 729, 992
  and 1,442 s with H-4w and 56 s at a fixed 64 (the reviewer's model). It is
  never worse there than without the variant.
- **A server that shuts out clients that ignore refusals.** At 100 requests a
  second allowed, and a minute without service after more than 30 refusals in
  10 s, H-4w\* loses 931 to 991 of 5,000 small reads and G'w\* 474 to 877,
  H-4w and G'w none (the reviewer's model). Measured later by the reviewer
  on the scheduler, once each, both lose there: 364 of 5,000 with the rule as
  built, 340 with the same rule and the halving of H-4w.
- **Failures that have nothing to do with load.** A read that always gets a
  500 fails six times, so that 1 % of broken objects looks like some 6 % of
  failures. With 30 broken objects among 3,000 small reads, H-4w\* takes 125 s
  against 35 s with H-4w (measured by the reviewer). No run of the product goes
  on so far: the first such read ends it, by default and, since D149, with
  `--allow-missing` too, where an object that is absent or refused is an answer
  and no failure.

Simulated:

| Workload | H-4w | H-4w+ | G'w | G'w+ |
|---|---|---|---|---|
| 503 above 20, 3000 of 10 KB | 22.4, 20 × 503 | 21.6, 85 × 503 | 21.0, 20 × 503 | 20.2, 85 × 503 |
| 503 above 1, 1000 of 10 KB | 100, 63 × 503 | 100, 79 × 503 | 100, 63 × 503 | 100, 79 × 503 |
| 503 above 2, 1000 of 10 KB | 81.9, 37 × 503 | 79.6, 60 × 503 | 76.1, 35 × 503 | 74.2, 54 × 503 |
| 503 above 4, 1000 of 10 KB | 39.1, 10 × 503 | 37.3, 32 × 503 | 37.6, 10 × 503 | 36.4, 28 × 503 |
| 503 above 6, 1000 of 10 KB | 23.3, 11 × 503 | 23.0, 29 × 503 | 22.6, 8 × 503 | 22.5, 20 × 503 |
| 503 above 2, headers 0.28 s, 600 tiles | 346, 159 × 503 | 346, 159 × 503 | 298, 52 × 503 | 298, 52 × 503 |
| 503 above 8, headers 0.28 s, 600 tiles | 84.3, 39 × 503 | 84.3, 61 × 503 | 80.3, 19 × 503 | 80.5, 59 × 503 |
| 503 above 20, headers 0.28 s, 600 tiles | 29.5, 69 × 503 | 29.5, 75 × 503 | 27.6, 32 × 503 | 27.6, 39 × 503 |
| 503 above 2, headers 0.28 s, 60 of 8 MiB | 367, 48 × 503 | 367, 48 × 503 | 472, 66 × 503 | 472, 66 × 503 |
| 503 above 8, headers 0.28 s, 60 of 8 MiB | 86.4, 28 × 503 | 86.4, 28 × 503 | 114, 15 × 503 | 114, 15 × 503 |
| 503 above 2, headers 3 s, 200 of 375 B | 523, 103 × 503 | 523, 103 × 503 | 458, 85 × 503 | 458, 85 × 503 |
| 503 above 5 requests a second, 1000 of 375 B | 198, 11 failed, 1,036 × 503 | 198, 11 failed, 1,036 × 503 | 198, 11 failed, 1,036 × 503 | 198, 11 failed, 1,036 × 503 |
| 503 above 50 requests a second, 1000 of 375 B | 26.0, 50 × 503 | 26.0, 60 × 503 | 26.0, 50 × 503 | 26.0, 60 × 503 |
| 503 above 10, 3000 tiles | 308, 285 × 503 | 354, 338 × 503 | 294, 136 × 503 | 294, 203 × 503 |
| 503 above 50 requests a second, 5000 of 375 B | 131, 121 × 503 | 174, 413 × 503 | 147, 152 × 503 | 136, 293 × 503 |

### What each would cost to build

Estimates, from the test code that exists. Every candidate needs from the
client when the headers of the object arrive, which is not at a redirect on
the way to it nor at an error page, and the bytes of each body: some 60 lines
in the scheduler and one more call of its observer. The observer of the
product has no such call today, so the early start that the review found was
in the test code only; the second stage has to place the call where the
comparison now has it.

- **G'**: some 60 lines more than E's rule. **G'w**: 40 more.
- **H-4**: about as long as E's rule, whose probe, threshold and pause it
  replaces. **H-4w**: 20 more. **H**: the memory, 25 more.
- **+ and \***: some 40 lines beside any rule, and a new sentence of IO-6: a
  single failure no longer halves the limit, and with * 500, 502 and 504
  count.

### Between H-4w\* and G'w\*

The tables single out the variant \*, not the rule under it. Both lose the
fewest reads of the drawn workloads. Each has workloads on which it sticks
low: H-4w sits at 1 on a server that gives each request 1.5 KiB/s, and at 8
where headers take 20 s; G'w sits at 1 beside a stalled body, and climbs back
late from a link that stops for seconds.

- **For H-4w\***: it starts faster. 600 tiles take 9.1 s against 11.7 s, 2,000
  small reads with headers at 1.5 s 54.5 s against 64.0 s, 3,000 file headers
  at 1.5 s 82 s against 91 s; one stalled body does not hold the others back
  (31 s against 56 s); and on five of the twelve drawn workloads measured it
  took 0.55 to 0.75 of the time.
- **For G'w\***: it opens fewer connections (12 in flight on average over the
  drawn workloads, against 16), is refused less, ends more of the slowest
  workloads (13 not ended against 36, most of them for headers later than 15
  s), and does not cut bodies where small reads or a fast host share the run
  with a slow link: no cut against 16 to 18, 507 s against 561 s and 248 s
  against 308 s.

The author recommended H-4w\*, by a small margin: its start is faster in every
run, while what it does worse needs a link of some tens of KiB/s, on which a
body cut costs a retry and no read is lost; and it is the smaller rule to
build. The reviewer, having repeated the rows of the catalog, of 1 refusal in
100 and of 50 requests a second, and both counts of workloads that did not
end, chose the same: very sure that a single refusal must no longer halve the
limit, about 75 % sure of \* over +, and about 65 % sure of H-4w over G'w,
whose gap on links that stop it thinks likelier to be met than headers later
than 15 s. Both rules need the same groundwork, so that changing later is
cheap. The owner chose both on 2026-12-22 (D80, D81).

### What is not known

- Everything here is a model of a link: in the simulation and on the loopback
  interface alike, no round trips, no window that opens slowly, no loss, no
  other traffic, no TLS. Links shared unevenly were only simulated. The
  reviewer's own model, which has round trips and connections that open slowly
  but no server that answers 500 in its drawn workloads, was run with the
  rules of this round: over 3,000 of them no rule but A and 64 lost a read
  that another kept, and 9 in 10 of the times were under 1.9 times the best
  with H-4w\*, 2.5 with G'w\*, 2.0 with H-4 and 2.6 with G'.
- How a real server throttles. S3 answers 503 and asks a client to slow down;
  whether 5 % of refusals let pass is within what it accepts is not known, nor
  whether 64 requests in flight are welcome.
- One in twenty and three intervals are a first setting. The plan's note for
  P2b-4b says what a real host has to show, and two refinements of the reviewer
  that were only simulated.

### The rule as built

The product's rule beside rule E, measured on 2026-12-23 as the tables of
"Measured" were: the scheduler itself against the test server on
the loopback interface, seconds, the median with the lowest and the highest
when they differ, the runs in brackets when there were several. Six test
processes ran at once on a machine shared with other work, whose load was 0.15
to 59.3 at the start of a run on 30 processors; the delays and rates of the
test server set the times of nearly all of these workloads. E ran once each,
as test code. "–": not run. No read failed in a run that ended.

| Workload | E | H-4w\* |
|---|---|---|
| 2000 of 375 B, headers 0.28 s | 548 | 12.3 [3] |
| 600 tiles, headers 0.28 s | 9.3 | 9.1 [3] |
| 600 tiles, headers 1.5 s | 39.3 | 24.5 [3] |
| 4 KiB/s, 2000 of 375 B | 786 | 199 |
| 2000 of 375 B, headers 1.5 s | – | 54.5 [3] |
| 3000 headers of files, 64 KiB, headers 0.28 s | 20.6 | 20.6 [3] |
| 3000 headers of files, 64 KiB, headers 1.5 s | – | 81.7 [3] |
| 300 headers of files, 64 KiB, headers 1.5 s | 96.9 | 14.8 [3] |
| 16 KiB/s, 40 tiles among 400 of 375 B | 507 | 561, 16 cut |
| 200 tiles at the worst phase | 16.4 | 6.0 |
| 20 bursts of 200 tiles every 10.35 s | 201 | 199 |
| 30 bursts of 100 of 375 B every 1.35 s | 829 | 39.7 |
| 2000 of 375 B, headers 3 s | – | 109 |
| wave of 8 503s, 1200 of 10 KB | 6.2, 8 × 503 | 6.1, 8 × 503 [3] |
| 503 above 20, 3000 of 10 KB | 4.9, 24 × 503 | 4.9 (4.8 to 4.9), 123 × 503 [3] |
| 503 above 8, headers 0.28 s, 600 tiles | 77.6, 46 × 503 | 78.2 (77.4 to 78.2), 72 × 503 [3] |
| 503 above 8, headers 0.28 s, 60 of 8 MiB | 106, 11 × 503 | 110, 15 × 503 [3] |
| 3 in 1000 answered 503, 8000 of 375 B | stopped at 900, 3,246 of 8,000 read, 1 cut, 8 × 503 | 38.6 (38.6 to 38.7), 18 × 503 [3] |
| 1 in 100 answered 503, 3000 tiles | 162, 35 × 503 | 31.5 (31.4 to 31.8), 35 × 503 [3] |
| 500 above 20, 1500 tiles | 57.9, 742 cut | 66.5 (66.5 to 67.0), 233 cut [3] |
| 1 body at 5 KB/s among 2000 of 375 B | 551 | 128 |
| 1 stalled first, then 2000 of 375 B | 582, 1 cut | 31.3, 1 cut |
| 8 stalled first, then 2000 of 375 B | 594, 8 cut | 51.0, 8 cut |
| 16 KiB/s steady, 40 tiles | 496 | 496 |
| 16 KiB/s ±0.3 at random, worst seed, 40 tiles | 492 | 492 |
| 32 KiB/s, headers 1.5 s, 100 tiles | 628 | 625 |
| 10 MB/s, nothing for 1.5 s of every 10, 1500 tiles | 345 | 45.6 (45.4 to 45.7) [3] |
| 10 MB/s, nothing for 3 s of every 6, 1500 tiles | – | 98.9 (98.3 to 109) [3] |
| 10 MB/s, nothing for 6 s of every 20, headers 0.28 s, 400 of 2 MB | 203 | 112 (112 to 113) [3] |
| 10 MB/s, nothing for 6 s of every 20, headers 1.5 s, 400 of 2 MB | 630 | 125 [3] |

The runs were made at commit b3475a3, before a raise that lets no request start
stopped asking for a new proof (D148). In the simulation that change moves five
of the named workloads by more than 1 %: the one of 503 above 8 with objects of
8 MiB, and the four with stops of 1.5 s, 3 s and 6 s, the last with two
latencies. Those rows were
measured again with it. Before it they took 89.5 s, 45.4 s, 103 s, and, with
stops of 6 s, 164 s and 343 s, the last three once each; the review measured 152
s and 302 s for those with stops of 6 s.

The change has a cost beside a server that refuses: with 503 above 8 requests at
once, 60 objects of 8 MiB take 110 s where they took 89.5 s, and draw 15
refusals where they drew 10, since the limit climbs back to the number still in
flight before a request sent after the refusals has been answered. Of 5,000
drawn workloads it made one slower by more than 1.25 times and 29 faster than
0.8 times (simulated).

The rule raises the limit on a proof only (OQ-100), which the rule compared
above did not keep to after a fall. It differs in a second point: the rule
compared carried proofs and counts of failures over from intervals in which no
request waited, the rule as built forgets them. Of 5,000 drawn workloads that
changed 189 in the review's simulation, 3 of them slower by more than 1.25 times
and 3 faster, and no read was lost by it.

The rule is slower than E in three rows: small reads that share a slow link with
tiles, where 16 attempts are cut and fetched again; a server that answers 500
above 20 requests at once, where E has three times as many attempts fail; and,
by 4 %, the objects of 8 MiB above.

## P1-6: the read of a private bucket

Read by hand, by the owner, with keys made for the test: the plan asks for one
recorded read of a bucket of AWS that only signed requests can read. The job
`s3` of `nightly.yml` reads another S3 server, a fork of MinIO. Phase 1 ended on
2026-12-24 without this read, which the owner makes later (D189): until the
tables below are filled, S3 with real credentials is untested, as far as is
recorded.

What to have:

- a bucket that is not public, in another region than `us-east-1`: requests go
  there first when no region is given, and a bucket that is there has no other
  to report;
- a file in it of some tens of MB, so that several requests are made at once,
  and its SHA-256, taken where the file came from: `sha256sum FILE` on Linux,
  `shasum -a 256 FILE` on macOS, `Get-FileHash FILE` in PowerShell. The console
  of AWS uploads it from any computer; the AWS command line is not needed, and
  is not on the machine that the commands were tried on;
- a user of IAM whose policy allows `s3:GetObject` on that file and nothing
  else, with an access key of its own (`AKIA...`), deleted afterwards.

The commands run in a shell that has nothing of yours: no `AWS_*` variable, a
session token or an endpoint among them, and an empty home, so that
`~/.aws/config` gives no region and no endpoint either. The keys are typed into
it, and are neither in a command nor in the history. The terminal is one of your
own, on a remote machine an SSH session of your own, and not a shell of an
agent or a command given through one: whatever is typed there is kept in its
transcript. While that shell is open, any program of the same user of the
machine can read its environment, agents among them: hence keys that reach one
file, deleted at once afterwards. In the repository:

```sh
. ~/.cargo/env
cargo build --release -p lasrust-io --example read_source
env -i HOME="$(mktemp -d)" PATH="$PATH" TERM="$TERM" bash --noprofile --norc
```

In the shell that this opens, a bash whatever yours is, enter these lines alone,
nothing after the closing brace, and answer the two questions one at a time. The
braces keep a line that is pasted from being taken for an answer:

```sh
unset HISTFILE
{
  read -rp 'key ID: ' AWS_ACCESS_KEY_ID
  read -rsp 'secret key (not shown): ' AWS_SECRET_ACCESS_KEY
  echo
  export AWS_ACCESS_KEY_ID AWS_SECRET_ACCESS_KEY
}
```

When the prompt is back, with the names of the bucket and the file, and two
regions, that of the bucket and any other:

```sh
file=s3://bucket/key
its=eu-west-3 other=eu-central-1
run=target/release/examples/read_source
$run $file                             # 1: the region left out
AWS_REGION=$its $run $file             # 2: the region of the bucket given
AWS_REGION=$other $run $file           # 3: another region given
unset AWS_ACCESS_KEY_ID AWS_SECRET_ACCESS_KEY
export AWS_EC2_METADATA_DISABLED=true  # on a machine of AWS, its role
AWS_REGION=$its $run $file             # 4: no keys
exit
```

Then delete the access key in the console of IAM.

With single sign-on or a role, and without a key made for the test, there is
another way. It is read in the documentation of the AWS command line, version 2,
and nobody has run it with that program. On a computer that has it and is signed
in, this takes the place of `env -i ... bash` and of the two questions; `NAME`
is the profile:

```sh
(
  eval "$(aws configure export-credentials --profile NAME --format env)"
  for name in ${!AWS_@}; do
    case $name in
      AWS_ACCESS_KEY_ID | AWS_SECRET_ACCESS_KEY | AWS_SESSION_TOKEN) ;;
      *) unset "$name" ;;
    esac
  done
  HOME="$(mktemp -d)" exec bash --noprofile --norc
)
```

In the shell that this opens, `unset HISTFILE` comes first, and before read 4
`unset AWS_SESSION_TOKEN` too. These keys reach whatever the profile does, not
one file, and cannot be deleted: they end by themselves, after some hours at
most. What is said above of an agent's terminal and of other programs holds for
them all the more.

Behind a proxy, `HTTPS_PROXY` is set in that shell too. The program prints the
location, the number of bytes, their SHA-256, the region that the bucket
reported and the counters, and no key. What to expect: 1 and 3 say
`region    eu-west-3, reported by the bucket` and make one request more than 2,
which says that none was reported; 3 also warns that the region given is not
the bucket's; 4 fails with "the request was not signed". The line `sha256` of 1,
2 and 3 is that of the file.

What may be passed on, for the table below: what the program printed, with the
name of the bucket and the file taken out if they are private. What must not be
pasted anywhere, a chat with an agent, an issue or a file of the repository
among them: the secret key, the key ID, and the output of `env`, `export` or
`set` in that shell.

The steps were tried on 2026-12-23 on the machine of P1-11, itself one of AWS,
in a terminal, with keys made up and `AWS_ENDPOINT_URL` set to a small server on
the same machine that reports a region and refuses what is not signed: 1, 2 and
4 gave what is said here, and the secret never showed. At an endpoint that is
given, 3 is an error by D98; against S3 itself, without a signature, a public
bucket read with another region gave the warning and the region it reported.

| | 1: left out | 2: the bucket's | 3: another |
|---|---|---|---|
| Date and commit | not read yet | not read yet | not read yet |
| Region reported | | | |
| Bytes, SHA-256 equal to the file's | | | |
| Requests, retries, connections | | | |

| | 4: no keys |
|---|---|
| The error | not read yet |

What it proves: S3 itself accepts the signatures of whole reads by ranges,
several at once, with the keys of a user; the bucket is private, since the same
requests without a signature are refused; and the region that S3 reports is
followed, from no region and from a wrong one, at S3's own hosts. What it does
not: temporary credentials, whose session token is signed too (the job `s3`
reads with one from the other server; no read from S3 itself has), credentials
that expire during a run, and requester-pays buckets.

## P1-9: headers of remote catalogs under the rule of IO-6

What a catalog of remote files takes (IO-45), a case for the choice of the
rule of the limit of requests in flight (OQ-38, P1-5c). Measured on
2026-12-22, 15:34 to 16:03 UTC, the two runs of 64 KiB answers after 0.28 s a
few minutes before, on the machine of P0-4, shared with other jobs (load
average 12 to 5). That matters little: the time is that of waiting for
answers.

The files come from the local test server, over HTTP, which waits before it
sends the headers of each answer. Each file is asked for once, its first
64 KiB: files of 1, 100 and 4,000 points of 20 bytes, so that the answers
bring 247 bytes, 2,227 bytes and 64 KiB. The scheduler and its settings are
the product's, with rule E (D40), or with a limit fixed at 64 for reference
(`initial_limit` 64, `interval` 0). The requests in flight and the limit were
read every 20 ms. One run each, release build.

| Files | Bytes received of each | Wait before the answer | Limit | Time | In flight, mean | Limit over the run |
|---|---|---|---|---|---|---|
| 3,000 | 247 | 0.28 s | 64, fixed | 13.3 s | 63.8 | 64 |
| 3,000 | 247 | 0.28 s | the rule | 832.8 s | 1.0 | 8, then 1 to the end |
| 3,000 | 2,227 | 0.28 s | 64, fixed | 13.2 s | 63.8 | 64 |
| 3,000 | 2,227 | 0.28 s | the rule | 16.6 s | 50.6 | 8, 12, 18, 27, 41, 62, 64 |
| 3,000 | 65,536 | 0.28 s | 64, fixed | 13.2 s | 63.7 | 64 |
| 3,000 | 65,536 | 0.28 s | the rule | 16.6 s | 50.6 | 8, 12, 18, 27, 41, 62, 64 |
| 300 | 247 | 1.5 s | 64, fixed | 7.5 s | 60.0 | 64 |
| 300 | 247 | 1.5 s | the rule | 439.7 s | 1.0 | 8, then 1 to the end |
| 300 | 65,536 | 1.5 s | 64, fixed | 7.5 s | 59.9 | 64 |
| 300 | 65,536 | 1.5 s | the rule | 373.5 s | 1.2 | 8, then 1 and 2 by turns |

What it says:

- Ordinary tiles, longer than 64 KiB, are catalogued under the rule in 1.26
  times the time of a fixed 64 when the server answers within a third of an
  interval: the growth from 8 is what it costs. So are small files of a few
  kilobytes.
- A server that takes longer than an interval of 1 s to answer brings the
  limit to 1 whatever the size of the answers: 50 to 59 times the time of a
  fixed 64, also for ordinary tiles. This is the case that a new rule must improve
  first, since a catalog of real files meets it.
- Files of one point are a limit case: no real tile is so small, but a header
  asked for alone, as other readers may ask, is.
- Not measured: a real host, HTTPS, a link whose rate limits the answers, more
  than one run.

```sh
cargo test --release -p lasrust-io --test catalog_remote -- --ignored \
    --nocapture headers_under_the_rule_of_the_limit
```

`LASRUST_CASES=2,4` runs the cases of 64 KiB alone, counted from 0 (7 minutes);
all take 29 minutes with rule E.

### What follows the error of a catalog

What a catalog that fails leaves behind in a run that goes on (IO-45), before
and after the scheduler dropped metadata that nobody waits for (P1-5g, IO-11).
Measured on 2026-12-23 against the local test server over HTTP, on a machine of
36 processors shared with other jobs, with the defaults but for the timeouts and
retries named; debug build, three runs of each before and six after. The first
of 200 files is no LAS file. After the error one more file is read through the
same sources; the requests are counted until none comes for 8 s, without that of
the last file. "Before" is commit dceb067.

| The other 199 files | Requests after the error, before | After | The next file, before | After |
|---|---|---|---|---|
| answer after 0.1 s | 51 to 62 | 0 to 7 | 0.42 to 0.73 s | 0.09 to 0.10 s |
| answer after 1.5 s | 8 to 63 | 0 to 6 | 0.99 to 5.00 s | 0.92 to 1.00 s |
| 503, five retries | 367 to 378 | 0 to 4 | 0.01 to 0.04 s | 0.00 to 0.01 s |
| never answer, timeouts of 2 s, no retry | 56 to 61 | 0 to 6 | 103 s | 0.02 to 1.00 s |
| never answer, timeouts of 2 s, one retry | 118 (one run) | 0 to 4 | 230 s (one run) | 0.93 to 2.05 s |
| never answer, timeouts of 2 s, five retries | not run | 0 to 5 | not run | 0.90 to 1.00 s |

- The requests that still come are those that take the places which others leave
  between the answer that is at fault and the moment its reader has seen it: as
  many as the limit at most, 8 here.
- With servers that never answer, the next file waited about 1 s: the limit was
  raised at the end of the interval in which the headers had waited for places,
  and it took one of the new ones. When every place is taken and the limit does
  not rise, it waits for the first request in flight to end, 30 s with the
  default timeouts, which the owner accepted (D169).

```sh
cargo test -p lasrust-io --test catalog_remote -- --ignored \
    --nocapture what_follows_an_error
```

## QR-4 on the reads alone (P2a-4e)

The recording of the remote benchmark query, served by the local test server
over HTTP, its rectangle cut into chunks with buffers of 20 m whose tiles
`Units` of `lasrust-io` gives (IO-12), without the engine and without decoding.
Counted on 2026-12-24. The query grown by the buffer touches the same 1,592
tiles, 390,893,192 bytes, as without. "Needed" adds up the tiles of each chunk:
what would be fetched without a shared cache.

| Chunks | Tiles needed | Their bytes | Requests at the default limit | Bytes | Again with 16 MiB, chunks one after the other | Bytes | Again with 16 MiB, four at a time | Bytes |
|---|---|---|---|---|---|---|---|---|
| 4 | 1,753 | 418,140,536 (+7.0 %) | 1,592 | 390,893,192 | 22 | 397,095,092 (+1.6 %) | 0 | 390,893,192 |
| 16 | 1,986 | 449,876,470 (+15.1 %) | 1,592 | 390,893,192 | 22 | 397,095,092 (+1.6 %) | 0 | 390,893,192 |
| 64 | 3,032 | 631,911,949 (+61.7 %) | 1,592 | 390,893,192 | 282 | 457,426,099 (+17.0 %) | 40 | 400,250,228 (+2.4 %) |

- At the default limit each tile is asked for once and nothing else is fetched
  as point data: 1.00 times the bytes, where QR-4 allows 1.05. No request was
  retried or stopped.
- With 16 MiB the counter of tiles fetched again (IO-13) equals the requests that
  the server saw beyond the first of each tile. Which tiles are dropped depends
  on the order in which they arrive: with 64 chunks two runs differed by one.
- Of 64 chunks the buffers cost more than of 16: without them 2,817 tiles are
  needed, with them 3,032.

```sh
cargo test -p lasrust-io --test ept -- --ignored --nocapture replay
```

## P3c-3a: the cloth of `classify_with_csf`

`lasrust_algo::csf::classify` with the default parameters (ST-18), and lasR's class
`CSF` with one thread, compiled from its source at `c16f7aa9` by GCC 15 with
`-O2 -ffp-contract=off`. Measured on 2026-12-24 on 36 logical CPUs (18 cores) of
a Xeon Platinum 8124M at 3.0 GHz, which other jobs shared: the load average was
30 to 80. Seconds, without the reading of the points; the best of 3 runs for the
first two clouds, one run for the third. The ground points of lasR and of
lasrust are the same ones for the first two; for the third lasR's were not
compared.

| Points | Particles | Steps | lasR, 1 thread | 1 thread | 2 | 4 | 8 | 16 |
|---|---|---|---|---|---|---|---|---|
| `Topography.las`, 73,403 | 330,625 | up to 500 | 5.11 | 0.99 | 0.56 | 0.35 | | |
| 200 m square of the first benchmark tile, 2,077,616 | 163,216 | 88 | 2.71 | 0.55 | 0.35 | 0.36 | | |
| The whole tile, every tenth point, 4,524,333 | 4,016,016 | 173 | 156 | 19.6 | 10.3 | 6.6 | 4.7 | 4.5 |

- One thread is about 5 to 8 times as fast as lasR: 8 rows are worked on side by
  side, and their particles lie side by side in memory.
- A thread gets 65,536 particles at least, so that the second cloud uses 2. The
  wavefront gives 1.9, 2.9 and 4.2 times the speed on 2, 4 and 8 threads for the
  third, and no more with 16: each thread stays some 100 columns of 2,004 behind
  the one before.
- On a machine with several times more work than CPUs, threads that wait for each
  other lose more than they gain: at a load average of 290 the third cloud took
  33 s on one thread and 179 s on 4, before the waiting was made more patient.
  The result is the same.

```sh
cargo run --release -p lasrust-algo --example csf -- <file.las> 2 4 8 16
```

### In chunks

What a cloth of its own for each chunk of 100 m does to the classes, against one
chunk, with the default parameters: how many points get another class, and in
brackets how many of them lie more than 10 m from an edge. "Square" is 400 by
400 m of the first benchmark tile, every fourth point, 1,957,907 of them;
`Topography.las` has 73,403. lasR's buffer is 2.5 m. "One start and grid" is an
experiment, whose changes to the kernel are not kept: every
cloth starts at the height at which that of the one chunk does, and has its
particles where that one has them (OQ-287).

| Buffer, m | Points read, square | Square, as lasR | Square, one start and grid | `Topography.las`, as lasR | One start and grid |
|---|---|---|---|---|---|
| 0 | 1.00 | 33,224 (17,383) | 1,153 (15) | 3,414 (2,110) | 490 (48) |
| 2.5 | 1.09 | 31,830 (16,594) | 273 (2) | 3,269 (2,069) | 281 (46) |
| 5 | 1.18 | 30,997 (15,913) | 62 (1) | 3,316 (2,121) | 202 (37) |
| 10 | 1.38 | 27,534 (14,647) | 53 (1) | 2,881 (1,827) | 67 (28) |
| 20 | 1.82 | 23,245 (12,389) | 7 (0) | 2,825 (1,785) | 41 (25) |
| 40 | 2.90 | 16,913 (9,563) | 0 (0) | 2,643 (1,657) | 6 (2) |

- A wider buffer hardly helps while every cloth starts at the lowest point of its
  own chunk. Of the points that change on the square with lasR's buffer 94 of
  100 are ground in one chunk and not in many.
- One start alone, on `Topography.las` with 2.5 m: 1,610; one grid alone: 2,946.
  The chunks of the square lie on its grid already. In chunks of 100.3 m, with a
  buffer of 5 m, as lasR 35,833 of its points change, with one start alone 9,470,
  with one grid alone 31,024, and with both 273.
- With a `cloth_resolution` of 1 m on `Topography.las` 5,659 points change with
  lasR's buffer of 5 m and 4,078 with 40 m; more `iterations` change nothing.
- `MixedConifer.las`, 37,657 points on nearly level ground, in chunks of 50 m: 9
  with 2.5 m, and 2 with one start and grid.

How far below its points a cloth starts matters too, when all share a start.
One chunk against one chunk that starts lower, and what a run of chunks of 100
m with a buffer of 5 m gets when all its cloths start that much lower than the
lowest point:

| Start, m lower | Steps, `Topography.las` | One chunk, points that change | Chunks against that one | Steps, square | One chunk, points that change | Chunks against that one |
|---|---|---|---|---|---|---|
| 0 | 82 | 0 | 202 | 144 | 0 | 62 |
| 30 | 91 | 2,542 | | 138 | 20,929 | |
| 100 | 129 | 4,931 | | 164 | 24,784 | |
| 300 | 206 | 7,614 | 144 | 234 | 27,929 | 0 |
| 1,000 | 403 | 9,288 | 136 | 440 | 28,966 | 0 |

- A cloth falls 3.6 m a step at most with the default `time_step`, so 500 steps
  are used up some 1,430 m away: at 10,000 m no point is ground, without an
  error. With a `time_step` of 0.4 none is at 300 m.
- Until it meets a point every particle of a cloth is at the same height. One
  number computes that part to the bit, at no cost, and it need not count as
  `iterations`: a start 10,000 m lower then changes 9,537 and 29,675 points
  instead of taking the ground from all.
- 14 copies of `Topography.las` in a row on a slope of 0.25, 1.0 km of relief
  and 1,027,642 points, 164 chunks, a buffer of 5 m: 137,933 points change as
  lasR, 133,428 with one grid alone, 4,467 with one start and grid. The cloths
  take 105 steps on average as lasR, and 256 with one start, 441 at most, but
  only 41 of these after they meet a point: 17.7 s when the others are computed
  as one number, 84.8 s when not, and 35.7 s as lasR.
- On a slope of 0.5, 2.0 km, the one chunk itself uses up its 500 steps, and
  has no ground on the highest part.
- One noise point 1,000 m below the ground, in one chunk, against one chunk
  without it: as lasR 3,533 points of `Topography.las` and 83,757 of the square
  change, and 9,420 and 84,104 when every cloth starts below it.
- Neither is nearer to the ground class that the files bring. Of
  `Topography.las` 15,463 points differ from it in one chunk, 14,036 in chunks
  as lasR and 15,510 with one start and grid; of the square 311,927 in one
  chunk, 311,327 in chunks as lasR and 311,950 with one start and grid. What one
  start gives is that chunks do not show.

#### What the chunks do to a terrain model

The recipe "From points to a terrain model" (noise by `classify_with_sor`, the
ground, `triangulate`, a raster of 1 m), in one chunk and cut, 2026-12-25: the
two tiles of `tests/data/terrain` by files, `Topography.las` in squares of 143 m,
and the four `bcts` tiles of lasR by files. The figures are cells of the terrain
model that differ by more than 0.5 m. First with a `cloth_resolution` of 1, cut
against one chunk:

| | Small tiles | `Topography.las` | `bcts` |
|---|---|---|---|
| Cells | 12,683 | 81,276 | 200,654 |
| lasrust | 2,725 | 18,369 | 4,143 |
| lasR, one thread | 2,738 | 22,543 | 4,281 |
| lasR, several threads | 3,000 | 22,810 | 4,518 |
| The ground classes of the files | 0 | 7 | 17 |
| One start for all cloths | 95 | 1,341 | 3,360 |
| One grid for all | 2,735 | 17,929 | 2,756 |
| One start and grid | 96 | 5 | 1,469 |
| 300 steps for every cloth | 2,730 | 18,396 | 4,133 |
| `buffer` of 60 m | 49 | 12,224 | 4,322 |

- In one chunk every point has the class that lasR gives with one thread, and
  so it has in chunks when both get a `buffer` of 60 m. Without one the classes
  in chunks differ, probably since the two read buffers of other widths. With
  several threads lasR differs from itself, by 3,016 points on `bcts`.
- The rows with one start, one grid, both, and 300 steps are experiments, whose
  changes to the kernel are not kept, each against one chunk with the same
  change.
- The cells lie everywhere and not along the cuts: on `Topography.las` 14 % of
  those within 5 m of a cut, and 30 % of those more than 40 m away.
- The start decides, as for the classes above. Of `bcts` 1,469 cells remain
  with one start and grid, which are not explained.
- In one chunk the model of the small tiles is 0.94 m lower on average than
  that of the ground classes of the files, and 6.9 m at most, in lasR too.

`classify_with_csf` and `classify_with_ptd` with their defaults, and the cloth
of 1 m, against the model of the ground classes that the files bring, and cut
against one chunk with several `buffer`s:

| | Off the ground of the files | Cut, `buffer` 0 or 20 | 50 | 100 |
|---|---|---|---|---|
| Small tiles, CSF, 1 m | 4,905 | 2,725 | 52 | 0 |
| Small tiles, CSF | 2,038 | 287 | 231 | 0 |
| Small tiles, PTD | 687 | 122 | 122 | 0 |
| `Topography.las`, CSF, 1 m | 13,529 | 18,369 | 15,832 | 7,102 |
| `Topography.las`, CSF | 8,004 | 7,877 | 6,479 | 4,319 |
| `Topography.las`, PTD | 5,599 | 864 | 864 | 886 |
| `bcts`, CSF, 1 m | 41,503 | 4,143 | 4,323 | 3,601 |
| `bcts`, CSF | 46,350 | 2,906 | 2,861 | 2,904 |
| `bcts`, PTD | 18,302 | 404 | 404 | 373 |

- PTD depends less on the cut and is nearer to the ground of the files on all
  three. How that ground was made is not known: a method of its kind would
  favour it in the first column, though not in the others.
- With 100 m each of the small tiles reads all of the other, so 0 says nothing.
- `slope_smooth` with the default cloth is nearer to the files on the first two
  (1,166 and 7,170) and farther on `bcts` (50,191). A cloth of 2 m, a
  `rigidness` of 0 and a `time_step` of 0.45 are worse in most columns.

Four cloths side by side on a pool of 8 threads (`Topography.las`, a
`cloth_resolution` of 0.25 m, 60 steps, a load of 47 to 97): 2.9 to 3.5 s with one
thread each, and 1.9 to 4.9 s when each may use all, for some 1.5 times the CPU
time (D322).

```sh
cargo run --release -p lasrust-algo --example csf -- <file.las> chunks 100 2.5 10 40
cargo run --release -p lasrust-algo --example csf -- <file.las> \
    resolution=0.25 iterations=60 cloths=4 most=1 8
```

## P3a-1: the spatial indexes

Measured on 2026-12-24 on the first 10 million points of the first benchmark
tile, in the order of the file: steps of 0.01, 48 points within 1 m of a point
on average. `index_speed` is the program of `lasrust-algo`; `index_nanoflann.cpp`
does the same searches with the nanoflann of lasR, its parameters and its way
to read a coordinate, without the copies of points that lasR makes of each
result. The machine, an Intel Xeon Platinum 8124M at 3.0 GHz with 18 cores and
two threads on each, was shared with other builds, at a load of 28 to 69 on 36
logical CPUs: the programs ran in turns, three times each, on the same 4 or 8
logical CPUs. Seconds, the best run and the slowest; compare the two sides,
and take neither for the time on a quiet machine.

| Threads | 4, lasrust | 4, nanoflann | 8, lasrust | 8, nanoflann |
|---|---|---|---|---|
| Building the tree in space | 0.60 to 0.75 | 2.48 to 3.10 (one thread) | 0.35 to 0.66 | 2.48 to 3.39 (one thread) |
| The 10 nearest of each point | 3.91 to 6.00 | 4.78 to 5.13 | 2.22 to 2.49 | 2.71 to 3.49 |
| All within 1 m of each point; lasrust stops at 7 | 0.71 to 1.00 | 9.90 to 11.02 | 0.49 to 0.73 | 6.01 to 7.49 |
| Building the partition | 0.29 to 0.42 | | 0.17 to 0.30 | |
| Circles of 0.5 m around each point | 2.07 to 2.46 | | 1.11 to 1.52 | |

- Memory: 17.7 bytes a point for the tree, coordinates included, against 21.5 of
  nanoflann beside the points it reads them from.
- A search for the 10 nearest is about as fast as nanoflann's; the gain is in
  building the tree and in the searches that stop early. A loop over all points
  takes 0.14 s for one point, or 16 days for all of them on one thread.
- The order of the searches does not matter on a file in the order of a scanner.
  With the points shuffled the 10 nearest take 2.7 s in the order of the tree
  (`for_each_point`) and 4.8 s in that of the points, with 8 threads.
- nanoflann finds 5,098 more points within 1 m than there are: points at 1.00 m,
  which rounding puts inside (V306).
- `kiddo` 5.3.3, `ImmutableKdTree`, under MIT or Apache-2.0, on 8 threads: 2.4 s
  to build on one thread, 4.2 s for the 10 nearest. It brings 37 other crates,
  leaves the order of points at the same distance open and builds on one thread.
  It is not used.

```sh
RAYON_NUM_THREADS=8 cargo run --release -p lasrust-algo --example index_speed -- xyz.bin
g++ -O2 -std=c++17 -fopenmp -I <lasR>/src/vendor \
    tools/bench/index_nanoflann.cpp -o index_nanoflann
./index_nanoflann xyz.bin 8
```

`xyz.bin` holds the first 12 bytes of each record, X, Y and Z, of the tile
decompressed. Without a file the program makes scan lines by a formula.

## P3c-1a: the kernels on voxels and cells

The first 10,000,000 points of the benchmark tile `502378`, whole in memory, on
2026-12-24, on the development machine (36 logical CPUs) while other builds
loaded it with 29 to 160 runnable threads: the times are rough, the best of
three for lasrust and one run for lasR, and only large differences mean
something. Those of lasR are of the stage in its profile, one thread; at eight
its `filter_grid` and `sampling_poisson` took as long. Those of lasrust are of
the kernel, without marking or moving points. "First" is the order of the cloud,
a `shuffle_size` of 0. The points kept are equal in number but for
`sampling_poisson` in a random order.

| Kernel | lasrust, 1 thread | 8 threads | lasR | Points kept, lasrust | lasR |
|---|---|---|---|---|---|
| `sampling_voxel` 0.5 m, random | 1.56 s | 0.60 s | 3.33 s | 3,598,555 | 3,598,555 |
| the same, first | 1.21 s | 0.30 s | 0.98 s | 3,598,555 | 3,598,555 |
| `sampling_voxel` 2 m, random | 1.77 s | 0.27 s | 2.52 s | 332,079 | 332,079 |
| `sampling_pixel` 0.5 m, random | 1.42 s | 0.24 s | 2.65 s | 813,970 | 813,970 |
| `filter_grid` 0.5 m, `max` | 1.15 s | 0.18 s | 0.75 s | 813,970 | 813,970 |
| `sampling_poisson` 0.5 m, random | 10.6 s | 2.13 s | 34.1 s | 1,759,126 | 1,759,284 |
| the same, first | 8.4 s | 2.13 s | 15.0 s | 1,722,851 | 1,722,851 |
| `sampling_poisson` 2 m, random | 3.2 s | 0.72 s | 7.2 s | 150,972 | 151,107 |
| the same, first | 2.7 s | 0.80 s | 1.66 s | 167,341 | 167,341 |
| `classify_with_ivf` 1 m | 1.25 s | 0.28 s | 2.35 s | | |
| `sort`, the order alone; lasR's moves the points too | 0.63 s | 0.14 s | 2.23 s | | |

- On one thread lasR is faster where it looks at the points in their order and
  its registry of all voxels of the box fits in memory: `filter_grid`, 0.75
  against 1.15 s, `sampling_voxel` at 0.5 m, 0.98 against 1.21 s, and
  `sampling_poisson` at 2 m, 1.66 against 2.7 s.
- The numbers of lasR's voxels collide in `sampling_poisson` alone, where they are
  C `int`s: a box of more than 2³¹ voxels wraps, and points far from each other
  are compared, which costs time and changes nothing. Those of `sampling_voxel`
  have 64 bits since v0.23, `classify_with_ivf` compares the three numbers, and
  a grid of more cells than an `int` counts is refused (V63). Here none collide.
- The table is older than two changes of the same day. `filter_grid` now takes an
  array of the cells of the box where it has at most four for each point and
  thread: beside the older kernel, each run in turn with 140 to 190 runnable
  threads, 0.69 against 1.35 s at 0.5 m and 0.78 against 1.14 s at 2 m on one
  thread, 0.32 against 0.41 s and 0.19 against 0.40 s on eight. The rank that a
  conversion without loss keeps (FX-18) costs time: `sampling_voxel` at 0.5 m,
  random, 3.2 against 2.9 s on one thread and 0.76 against 0.52 s on eight. The
  points kept in a random order are others, 1,759,461 for `sampling_poisson` at
  0.5 m.
- A map of voxels filled one point after the other, the obvious way, took
  1.44 s for the first point of each voxel of 0.5 m, about as long as the kernel
  on one thread, and 4.9 s for `sampling_poisson` at 2 m, where the kernel took
  2.7 s in the same minute.

```sh
cargo run --release -p lasrust-algo --example voxels -- 8 first10m.las
```

## P3c-1b: the stages on voxels and cells

The whole benchmark tile `502378`, 45,243,335 points in one chunk, on
2026-12-24, on the development machine (36 logical CPUs) while other builds
loaded it: the load average was between 41 and 126 from row to row, so the times
are rough, and only large differences mean something. For each row lasrust on one
thread, lasR on one thread and lasrust on eight ran in turn, twice, and the
smaller time counts. Both are the time of the stage alone, without the reader:
that of lasrust from the report of the run, that of lasR from its profile. "First"
is the order of the cloud, a `shuffle_size` of 0. The program is that of 67d842d.

| Stage | lasrust, 1 thread | 8 threads | lasR, 1 thread | Points after it, lasrust |
|---|---|---|---|---|
| `sampling_voxel` 0.5 m, random | 19.81 s | 3.99 s | 24.96 s | 16,130,438 |
| the same, first | 9.00 s | 2.99 s | 19.65 s | 16,130,438 |
| `sampling_voxel` 2 m, random | 10.79 s | 1.70 s | 6.01 s | 1,418,622 |
| `sampling_pixel` 0.5 m, random | 8.42 s | 1.86 s | 6.30 s | 3,997,869 |
| `sampling_pixel` 0.5 m, `max` | 5.99 s | 1.13 s | 4.47 s | 3,997,869 |
| `filter_grid` 0.5 m, `max` | 2.46 s | 0.93 s | 3.92 s | 3,997,869 |
| `sampling_poisson` 2 m, random | 24.85 s | 4.21 s | 12.35 s | 649,470 |
| the same, first | 18.51 s | 8.84 s | 7.52 s | 725,442 |
| `classify_with_ivf` 1 m | 8.25 s | 1.41 s | 10.55 s | 45,243,335 |
| `sort` | 5.17 s | 1.23 s | 10.66 s | 45,243,335 |

- On one thread lasR is faster in `sampling_poisson`, in `sampling_voxel` at 2 m
  and in `sampling_pixel`; lasrust in the others. The table below says why.
- On eight threads lasrust is faster than lasR on one in every row but
  `sampling_poisson` in the order of the cloud. lasR was not run on eight.
- The run counted at most 1.9 GB of memory for the stages on cells, 2.2 for
  `sampling_pixel` with `max`, 1.2 for `filter_grid`, 2.0 for `classify_with_ivf`
  and 2.6 for `sampling_poisson`. The plan expects 2.7, 3.0, 2.7, 5.2 and 5.4.

A run is a pipeline of the reader, the stage and `{"algoname": "nothing",
"loop": true}`, which adds no time of its own:

```sh
lasrust run pipeline.json --threads 1 --memory 20G --report report.json
```

Where the time goes on one thread, as user CPU time on one processor, lasrust and
lasR in turn, the medians of three runs, on 2026-12-24 with a load of 60 to 180.
The tile was an uncompressed LAS file. The time of lasR is that of a run less that
of one without the stage. "Pieces" is the default `shuffle_size` of 10,000,
"whole" the largest, 2,147,483,647; for lasrust both are the same random order.

| Stage | lasrust | lasR, pieces | lasR, whole |
|---|---|---|---|
| `sampling_poisson` 2 m, random | 23.4 s | 9.9 s | 41.2 s |
| `sampling_voxel` 2 m, random | 10.9 s | 4.9 s | 18.5 s |
| `sampling_pixel` 0.5 m, random | 10.2 s | 6.9 s | 17.1 s |

- lasR shuffles the points within pieces of the file, so that it goes through
  them nearly in the order of the file, where neighbours are near in memory. In
  an order that is random all over it takes more than lasrust. The kernels of
  P3c-1a were most likely compared with that one: of the first 10,000,000 points
  lasR's `sampling_poisson` takes 2.5 s in pieces and 8.1 s whole (one run), and
  7.2 s are in the table there.
- lasrust puts the points together by voxels first, 5 to 6 s in each row, and ranks
  them in the order of the voxels, some 5 s more. `sampling_poisson` then decides
  for 9 s: a voxel that has to wait for another is taken up again, 3 to 4 times
  each, and gathers the points kept around it anew.
- In the order of the cloud `sampling_poisson` took 16.5 s, 9 of them to decide,
  where lasR takes 7.0. With fewer than four threads one thread now goes from point
  to point, and no voxel waits: 9.6 s, in turn with the other two. From four
  threads on the voxels side by side are as quick or quicker: 3.8 to 4.5 s against
  5.3 to 6.1 on eight. The table above is of the time before.

## The triangulation (P3b-1)

`lasrust_algo::delaunay` beside lasR's own delaunator (`v0.23`, compiled with `g++
-O2`, without the noise of the stage), on 2026-12-24, both pinned to one and the
same CPU and one after the other. The machine was very busy (a load of 60 to 170
on 36 CPUs), so the seconds are rough, and only those of one line can be
compared. The memory is what the resident set grew by, without the input.

| Points | lasrust, s | MB | lasR, s | MB |
|---|---|---|---|---|
| 1,000,000 ground points of a benchmark tile, in file order | 0.74 to 0.82 | 65 | 0.86 to 1.00 | 136 |
| 10,000,000 at random, one for each square metre | 12.5, 14.0 | 640 | 57.8, 33.2 | 1,360 |
| 1,000,000 on a square grid | 0.89 to 1.83 | 65 | 1.28 to 2.08 | 136 |
| 1,000,000 nearly on one circle | 3.7, 4.1 | 58 | 48 to 57 | 121 |

- Three more pairs, measured while the load was highest, are not in the table:
  2.58 against 3.48 s and 1.41 against 2.22 s for the ground points, and 67.9
  against 85.8 s for those at random.
- The points are numbered in the order in which they are added, so that the
  neighbours of a point are near it in memory. That is most of the difference
  for points that come at random.
- The tests on whole numbers against the same code on the predicates of `robust`
  1.2.0, in `f64`: 1.06 against 1.23 s for 1,000,000 points at random, and 1.41
  against 2.23 s for a grid, where the circles come out even and `robust` goes
  through all its stages (the least of eight runs, side by side).
- Finding the triangle of a place and the value there took 0.4 µs for places in
  the order of the ground points and 1.2 µs for places at random among 2,000,000
  triangles, which is the time of the caches. With one point 100 widths away from
  the others it took 5.9 to 6.4 µs at random, and 1.4 to 1.8 since such points do
  not count for the grid, beside 1.4 without that point. The cells of a raster
  row by row took 0.6 to 1.0 µs in all of these.
- Not remedied then, and since in part ("Rasters across gaps between the
  points"): points on two lines far apart, where nearly all cells of the grid are
  empty. Places on the lines took 0.1 ms each among 20,000 points, in an order
  that jumps from one line to the other. A tree over the triangles in place of the
  grid took more there, 1.6 ms, and 1.7 times as long for usual points.
- Since 2026-12-25 the hash of the hull is searched as far as the hull is long,
  not for 8 buckets alone. Without a point in those 8 the walk to the side that
  a new point sees began anywhere on the hull, and grew with it: 2.4, 5.5 and
  14.2 steps a point among 0.14, 0.57 and 2.5 million ground points of a
  benchmark tile, 4.6, 11.4 and 27.5 among 0.49, 2.0 and 8.1 million of all its
  points, up to 451 for one. Now it is 1.0 on average at each size; among 9.0
  million of another tile 1.01, and 60 at most. A growing spiral of 1,000,000
  points can cost more than before, 36.7 buckets and steps a point against 8.4,
  and was not slower in two pairs of runs. The triangles are the same bytes, for
  the clouds of the next table and for each kind of the example (300,000 or
  1,000,000 points). Processor seconds of the example without its search of
  places, on one thread, before and now in turn, three times, on a busy machine
  (a load of 130 to 150):

| Points | Before | Now |
|---|---|---|
| 2,025,911, every fourth of the tile | 2.5 to 2.6 | 2.1 to 2.2 |
| 2,520,783, its ground | 3.2 to 3.4 | 2.6 to 2.9 |
| 8,103,641, all | 13.5 to 14.2 | 10.1 to 10.7 |

```sh
cargo build --release -p lasrust-algo --example delaunay
RAYON_NUM_THREADS=1 taskset -c 9 target/release/examples/delaunay spread 10000000
```

## The triangulation with frozen triangles (P3b-2)

`lasrust_algo::delaunay::incremental` beside lasR's incremental code
(`tools/bench/incremental.cpp`, `v0.23`, compiled with `g++ -O2`), on 2026-12-24,
one thread, both pinned to one and the same CPU and one after the other, three
rounds. The machine was very busy (a load of 33 to 100 on 36 CPUs), and other
measurements shared the CPU in some rounds, so the seconds are rough: compare the
pairs, which stand in the order of the rounds. The memory is what the resident
set grew by, without the input.

| Points | lasrust, s | MB | lasR, s | MB |
|---|---|---|---|---|
| 1,000,000 ground points of a benchmark tile, the lowest first | 0.85, 0.90, 2.02 | 82 | 14.6, 12.7, 32.5 | 158 |
| The same after a ring of points 30 m around them, as `classify_with_ptd` has it | 1.88, 1.96, 2.68 | 83 | 22.1, 21.3, 22.8 | 159 |
| The first 1,000,000 points of the tile, the highest first, freezing as `spikefree` (2 m, 0.5 m) | 0.65, 1.75, 1.58 | 29 | 5.2, 11.2, 5.8 | 75 |
| 1,000,000 at random, two for each square metre | 2.9, 6.3, 3.1 | 93 | 9.4, 21.5, 10.3 | 193 |

- The triangles of the ground points are lasR's but for 414 of 1,999,774, all of
  which have a fourth point on their circle.
- lasR writes every triangle that it makes or turns into all cells of 1 m that its
  box meets. Without the first points in each square of 10 m, which both programs
  insert before all others, it did not end within 60 s on the ground points;
  lasrust took 1.5 s.
- One point 10,000 km away, among 1,000,000 at random, takes lasrust no longer than
  without it (3.5 against 4.2 s).

```sh
cargo build --release -p lasrust-algo --example incremental
taskset -c 9 target/release/examples/incremental gen spread 1000000 spread.xyz
taskset -c 9 target/release/examples/incremental insert spread.xyz
```

## The densification (P3c-3b)

`lasrust_algo::ptd` beside lasR's own code (`tools/reference/ptd_cases.cpp`,
`v0.23`, compiled with `g++ -O2`), on 2026-12-24, one thread, both pinned to one
CPU and one after the other, three rounds, on a busy machine (a load of 60 on 36
CPUs). The parameters are `distance` 2, `angle` 30, `res` 10 and `spacing` 0.25.

| Points | lasrust, s | lasR, s |
|---|---|---|
| `Topography.las`, 73,403 | 0.25 to 0.29 | 0.69 to 0.86 |
| The square of P3-0, 1,601,917 | 3.4 to 3.6 | 9.9 to 11.5 |

- The memory that the second took was 67 MB, beside the 483 MB that are told
  beforehand, which are for points that are all candidates; with cells of 1 cm
  they nearly were, and took 315 MB. By an allocator that counts, 1,000,000 points
  that are nearly all vertices take 230 MB of the 302 that are told.

```sh
cargo build --release -p lasrust-algo --example ptd
RAYON_NUM_THREADS=1 target/release/examples/ptd square.bin 2 30 10 0.25
target/release/examples/ptd Topography.bin 2 30 10 0.25 chunks 100 30
```

How far the classes are from lasR's (D320, V344), by the review of the kernel on
2026-12-24. The vertices, ground and outliers together, that are so in one only,
in 1,000 points:

| Points | lasrust and lasR | lasR built with GCC 15 and 13 |
|---|---|---|
| The three clouds and two dense squares, 3 to 5 sets of parameters each | at most 0.36 | |
| Coordinates in steps of 10 cm | 0.8 to 2.1 | |
| In steps of 25 cm | 3.8 to 8.9 | |
| A grid of 1 m | 58 to 93 | |
| Straight scan lines | 69 to 159 | 0 to 13 |

- The more regular the points, the more of them lie on a side of a triangle, where
  lasR's choice follows the order of its lists. Against the true ground, which is
  known for the points made by a formula, both are equally good.
- With places 20 times finer, and V322 and V335 corrected in lasR, every point of
  the three clouds has the same class, with up to 6,009 outliers.

What the other choice of outliers does to the surface through the ground points,
against lasR's:

| Cloud and parameters | rms | 99th percentile | Most |
|---|---|---|---|
| `Topography.las`, the usual | 8 cm | 44 cm | 136 cm |
| `Megaplot.las`, the usual | 7 to 18 cm | | 400 cm |
| `distance` 3, `angle` 60, `res` 5 | up to 134 cm | | |
| Dense squares | | | 0.45 cm |

- Neither surface is higher than the other on average. The two builds of lasR differ
  as much between them on `Megaplot.las` and `MixedConifer.las`, but not on
  `Topography.las`.

### In chunks (P3c-3c)

The classes of the clouds cut into squares, each classified with the points of a
buffer around it, against those of the whole, with the parameters above: the
points that are ground or outliers in one only, and those that are outliers in
one only. The stage asks for 30 m. Whole, the clouds have 24,508, 7,649 and
10,488 ground points and 975, 63 and 335 outliers.

| Buffer, m | `Topography.las`, 100 m | 50 m | `MixedConifer.las`, 50 m | `Megaplot.las`, 100 m | 50 m |
|---|---|---|---|---|---|
| 0 | 359, 1,163 | 463, 1,269 | 33, 141 | 199, 448 | 285, 530 |
| 5 | 182, 973 | 186, 1,020 | 20, 95 | 169, 450 | 185, 416 |
| 10 | 183, 1,032 | 185, 1,039 | 31, 123 | 150, 395 | 165, 423 |
| 20 | 181, 1,033 | 182, 1,051 | 14, 109 | 152, 389 | 153, 400 |
| 30 | 183, 1,022 | 184, 1,033 | 30, 115 | 145, 415 | 127, 417 |
| 40 | 181, 1,012 | 180, 983 | 9, 73 | 133, 414 | 134, 390 |
| 80 | 141, 1,021 | 159, 1,048 | 0, 0 | 139, 417 | 123, 384 |

- From 5 m on a wider buffer gains little, so what is left is not mainly at the
  edges. The cells of `spacing` and of `res` start at the box of the points of
  each chunk, and the numbers of the vertices, which seed the planes that find
  outliers, are its own. lasR in the same chunks of 100 m differs from lasR on
  the whole `Topography.las` in 183 points too (found by the review of the
  stage), so that this belongs to the method. With 80 m every chunk of
  `MixedConifer.las` holds the whole cloud.

What the bare 0.75 of lasR does (OQ-307): the clouds with their steps read as
feet, and `distance`, `res`, `spacing` and the ring converted.

| Cloud | Metres: ground | Outliers | Feet: ground | Outliers |
|---|---|---|---|---|
| `Topography.las` | 24,508 | 975 | 15,639 | 9,832 |
| `MixedConifer.las` | 7,649 | 63 | 7,057 | 708 |
| `Megaplot.las` | 10,488 | 335 | 8,936 | 1,870 |

With the 0.75 m of D342 the stage finds 24,445 and 1,026 in feet, 7,634 and 94,
and 10,502 and 312: as in metres but for the cells, which begin at whole units.

What `lasrust plan` tells of a chunk of the benchmark tile 502378, 45,243,335
points on 1 km², with `summarise` after the stage, and the points of the buffer
counted:

| Chunk | Points | `spacing` 0.25 | `spacing` 1 |
|---|---|---|---|
| The tile | 45,243,335 | 6.2 GiB | 2.1 GiB |
| 500 m | 19,063,660 | 1.9 GiB | 919 MiB |
| 250 m | 5,890,800 | 591 MiB | 285 MiB |

`lasrust run` of the same with 5 threads, on the busy machine, took 70 s and 3.6 GiB
at most for the tile whole, and 59 s and 2.6 GiB in chunks of 500 m, one run
each.

## `spikefree` (P3b-3b)

`lasrust_algo::spikefree` beside lasR (`v0.23`, the reference image, the whole
pipeline of reading and `spikefree`), on 2026-12-24, with a `freeze_distance` of
1 and a `height_buffer` of 0.5 where nothing else is said. "Square" is 200 by
200 m of the tile 502378, 1,601,917 points, as in P3-0.

Cells of 0.5 m that differ by more than 10⁻⁵ relative; none has data in one
only:

| Cloud | Cells with data | Whole | Distinct heights | X and Y moved too |
|---|---|---|---|---|
| `Topography.las`, the first point of each height | 326,920 | 0 | | |
| `Topography.las` | 326,940 | 0 | 0 | |
| `MixedConifer.las` | 32,375 | 31 | 18 | 0 |
| Square | 160,000 | 721 | 337 | 1, 0 |

- "Distinct heights": points of one height are moved apart by less than a step
  of Z, so that there is one order for both programs. What is left are points on
  one circle and points on a side. They go when X and Y get random digits below
  their step: 6 bits, and 12 bits for the 0.
- lasR given the points of the square in other orders changes up to 458 cells of
  its own (P3-0).
- With a `freeze_distance` of 2: 0, 178 (`height_buffer` 0.3) and 865. With one
  of 0 and cells of 1 m: 15 of 81,776 on `Topography.las` and 39 of 8,099 on
  `MixedConifer.las`; with distinct heights 0 and 3.

The square takes 2.3 to 2.6 s of CPU time, and lasR's pipeline 16.0 to 16.3,
three runs of each. The machine had a load of 100 to 240 on 36 CPUs, so that
times on the clock say little: 2.5 to 3.2 s and 16.3 to 16.6. The peak is 158 MB
with the file and its columns, about 66 MB, and 286 MB for lasR's process. Both
peaks are what the system says of the whole process.

- Sorting takes about 0.1 s and the cells 0.15; the rest is finding the
  triangles of the points and inserting them, on one thread.
- Finding the triangles of a batch of points on all threads before the first
  goes in made it slower, 4.3 to 7.0 s on 1 to 8 threads against 3.0 to 4.1 in
  the same rounds: at 40 points for each square metre most triangles have
  changed when their point comes. Threads gain where chunks run side by side.

Rasters of 1,000,000 points, seconds on the clock, one run each at a load of
about 160. "Flat" has one height, and on the slope each point is higher than the
one before, by Y and then X. "X, then Y" is the order that D308 replaced.

| Step | Flat | Flat, X, then Y | Slope |
|---|---|---|---|
| 0.01 m | 3.9 | not run | more than 110 |
| 0.1 m | 3.8 | more than 25 | 9.6 |
| 0.16 m | 3.3 | not run | 6.9 |
| 1 m | 3.6 | 3.0 | 2.5 |
| 10 m | 4.6 | not run | 10.1 |

- 360,000 points 10 m apart: 1.8 s on the slope, and 21.9 when the highest points
  of the cells go in by their heights instead of their mixed numbers.
- On the slope the points within a cell of 10 m still go in side by side, since
  their heights order them. That is a part of the algorithm. At 0.01 m all points
  are in one cell; 90,000 of them took 3.7 s.
- Only a regular grid without noise is that slow. Generated banks, roofs and
  walls of 1 to 2 million points, 10,000 to 20,000 to the square metre, took 0.7
  to 5.5 s with some millimetres of noise. A roof on an exact grid of 1 cm took
  40 to 46 s, and 6.6 with 0.1 mm of noise (measured by the review). lasR did not
  finish 10 of 12 such clouds of 250,000 points in 60 s. So there is no finer
  cell for this case and no error.

The memory was measured once, on 4,000,000 points 10 m apart, each alone in its
cells, as the most that the resident set held less the columns: 156 bytes for each
point, and 233 with a `freeze_distance` of 0, on 1 and on 8 threads. AL-9 said 284
at most, and says 272 since the squares and cells are counted by the area.

`Topography.las` in chunks of 100 m against the whole, cells of 327,184 that are
more than 1 mm and 1 m apart, and that have data in one only:

| Buffer, m | Distance 1 | Distance 0 | Distance 0, cells over the box of each chunk (V339) | Data in one only |
|---|---|---|---|---|
| 0 | 28,716, 5,029 | 35,621, 8,895 | 66,672, 23,935 | 2,746 |
| 2 | 17,814, 866 | 19,748, 1,806 | | 536 |
| 5 | 10,915, 141 | 10,946, 155 | 46,870, 17,778 | 487 |
| 10 | 5,436, 129 | 5,436, 129 | 41,988, 17,948 | 344 |
| 20 | 1,407, 142 | 1,407, 142 | 37,959, 17,961 | 284 |
| 40 | 229, 100 | 229, 100 | 36,781, 17,919 | 264 |
| 160 | 0, 0 | 0, 0 | | 0 |

```sh
cargo build --release -p lasrust-algo --example spikefree
target/release/examples/spikefree square.las 0.5 1 0.5
target/release/examples/spikefree Topography.las 0.5 0 0.5 chunks 100 20
target/release/examples/spikefree flat 1000 10 1
```

These are the figures of the kernel, a cell being that of the chunk with its
centre. The stage writes 1,466 and 153 with 20 m, and 281 with data in the run of
one chunk only, none in the other only: the row of cells beside a line between
chunks is written by both, and the earlier one's stay (DM-32). Its rasters are
those of `lasrust run` with this pipeline and a `chunk` of 0 and of 100, compared
cell by cell after `gdal_translate -of ENVI`:

```json
{
  "pipeline": [
    {"algoname": "build_catalog", "files": "Topography.las", "chunk": 100},
    {"algoname": "reader"},
    {"algoname": "spikefree", "res": 0.5, "freeze_distance": 1,
     "height_buffer": 0.5, "output": "chunks.tif"}
  ]
}
```

### Why cells of a dense strip differ

On a strip of a benchmark tile more cells differ from lasR than the lines of the
exit of phase 3 allow on its own clouds (D418). Each of them was followed to its
cause, on 2026-12-24, with `lasrust run` of b9026c13. The strip is the first
1,000,000 points of the tile 502378, 715 by 27.5 m; `spikefree` had its 300 m in
the middle, 425,858 points, with the parameters above and cells of 0.5 m. Of
33,000 cells with data 181 differ by more than 10⁻⁵ relative and 185 by more than
1 mm, by up to 25.1 m.

For this a program ran a copy of lasR's classes of `spikefree` and of the
incremental triangulation outside of lasR. It is not in the repository, since it
holds lasR's code. It reads the points as the stage does and gives the raster of
the reference image in every cell. (Compiled by GCC with `-O1` or without
optimisation; with `-O2` the copy, not lasR's unchanged code, gives other values
in 93 cells, probably because `orient2d` reads Y through a pointer to X.) Four
of its rules can be exchanged for those of lasrust, and with all four it gives
the raster of lasrust in every cell. So nothing is left without a cause. The
cells of the 185 that each exchange changes, made in this order:

| Exchanged for the rule of lasrust | Cells | Fact |
|---|---|---|
| The order of points of one height, among the first points of the cells too | 106 | V323 |
| The coordinates: the stored whole numbers in place of rounded ones | 18 | V470 |
| Points on a side: which triangle is asked, and a frozen one beyond | 55 | V341, V369, V321 |
| Four points on one circle | 3 | AL-1, D281 |
| More than one of them | 3 | |

Another order of the exchanges shifts these counts, as one choice changes the
triangles that later points meet. That the four together explain all 185 does
not depend on it. The largest difference is one of the order of heights.

- lasR given the same points in three other orders: its four rasters differ from
  each other in 105 to 135 cells for each pair, and the three from that of the
  file in 207 cells together. 100 of the 185 are among these. Of the other 85, 52
  go by points on a side, 18 by the rounding, 12 by the order and 3 by a circle.
  The raster of lasrust is the same for all four orders.
- With the first point of each height only, 8,390 points, no order is open: 5 of
  32,673 cells differ, by up to 2.8 m. Two points on a side, which one of the
  two triangles leaves out and the other takes in, make all five. In the stored
  numbers they are X 50288099, Y 437897774, Z 157288 and X 50274281, Y
  437898405, Z 156230. Without these two no cell differs.

The DTM of 1 m of the ground of the whole strip, 285,636 points of the classes 2
and 9, has 20,040 cells with data. Three runs of lasR differ from lasrust in 7,
8 and 8 of them by more than 1 mm, by at most 7 mm, and from each other in 1 to
3; other runs give other numbers, such as 6. In all nine cells the value of
lasrust is that of a Delaunay triangle that holds the centre, computed with
whole numbers from all ground points.

| Row, column | lasrust, m | lasR, three runs, m | Cause |
|---|---|---|---|
| 8, 301 | 1529.1815 | 1529.1865, 1529.1865, 1529.1815 | Four points on one circle, V296 |
| 8, 353 | 1525.7053 | 1525.7012 in all | The same |
| 23, 483 | 1554.5942 | 1554.5942, 1554.5942, 1554.6003 | The same |
| 24, 660 | 1599.6433 | 1599.6366 in all | The same |
| 26, 50 | 1539.9287 | 1539.9287, 1539.9342, 1539.9342 | The same |
| 27, 106 | 1534.1781 | 1534.1730 in all | The plane of a triangle 0.12 mm beside the centre, V329 |
| 27, 203 | 1540.9199 | 1540.9246 in all | The same, 0.11 mm |
| 27, 256 | 1542.9802 | 1542.9818 in all | The same, 0.11 mm |
| 27, 713 | 1609.3213 | 1609.3149 in all | The same, 0.07 mm |

Rows and columns count from 0. In the five cells with a circle the value of lasR
is that of the other cut of the four points. The last four lie in the row at the
cut, where the ground points along it make long, flat triangles.

To get the numbers again but for the table of causes, in an empty directory and
with `lasrust` of this repository on the path. `strips.py`:

```python
import json, random, struct

data = open("square.las", "rb").read()
start, = struct.unpack_from("<I", data, 96)
size, = struct.unpack_from("<H", data, 105)
count, = struct.unpack_from("<Q", data, 247)
ends = range(start + size, start + size * count + 1, size)
points = [data[end - size:end] for end in ends]
first = {}
for point in points:
    first.setdefault(point[8:12], point)
orders = {"square": points, "first": list(first.values())}
for seed in 1, 2, 3:
    orders[f"shuffle{seed}"] = points[:]
    random.Random(seed).shuffle(orders[f"shuffle{seed}"])
for name, some in orders.items():
    header = bytearray(data[:start])
    struct.pack_into("<QIQ", header, 235, 0, 0, len(some))
    with open(f"{name}.las", "wb") as file:
        file.write(header + b"".join(some))

spikefree = [{"algoname": "spikefree", "res": 0.5, "freeze_distance": 1.0,
              "height_buffer": 0.5, "filter": [""]}]
dtm = [{"algoname": "triangulate", "filter": ["Classification %in% 2 9"],
        "max_edge": 0.0, "use_attribute": "Z", "output": ""},
       {"algoname": "rasterize", "connect": "2", "res": 1.0, "filter": []}]
cases = [(name, name, spikefree) for name in orders]
cases += [(f"dtm{run}", "strip", dtm) for run in (1, 2, 3)]
for who in "ours", "lasr":
    for name, cloud, last in cases:
        stages = [{"algoname": "build_catalog", "files": [f"{cloud}.las"],
                   "buffer": 0.0, "chunk": 0.0, "filter": [],
                   "independent_files": False, "output": ""},
                  {"algoname": "reader", "filter": [""], "output": ""},
                  *last[:-1], last[-1] | {"output": f"{who}_{name}.tif"}]
        stages = [{"uid": str(i)} | stage for i, stage in enumerate(stages)]
        processing = {"ncores": [1, 0], "strategy": "sequential",
                      "buffer": 0.0, "chunk": 0.0, "progress": False}
        with open(f"{who}_{name}.json", "w") as file:
            json.dump({"pipeline": stages, "processing": processing}, file)
```

`compare.py`, which prints for each pair the cells that differ by more than 1 mm,
those by more than 10⁻⁵ relative and the largest difference; then the 207 and the
100:

```python
from osgeo import gdal


def away(one, other):
    a, b = (gdal.Open(f"{name}.tif").ReadAsArray().astype("f8")
            for name in (one, other))
    d = abs(a - b)
    print(one, other, (d > 1e-3).sum(), (d > 1e-5 * abs(b)).sum(), d.max())
    return d > 1e-3


orders = ["square", "shuffle1", "shuffle2", "shuffle3"]
for name in *orders, "first", "dtm1", "dtm2", "dtm3":
    ours = away(f"ours_{name}", f"lasr_{name}")
    differ = ours if name == "square" else differ
own = [away(f"lasr_{one}", f"lasr_{other}")
       for i, one in enumerate(orders) for other in orders[i + 1:]]
moved = own[0] | own[1] | own[2]
print(moved.sum(), (moved & differ).sum())
for name in orders[1:]:
    away("ours_square", f"ours_{name}")
```

```sh
in_image() {
    docker run --rm --user "$(id -u):$(id -g)" -e HOME=/tmp -w /work \
        -v "$PWD:/work" -v "$LASRUST_DATA/benchmark:/in:ro" \
        lasr-rs-reference:c16f7aa9 "$@"
}
in_image las2las -i /in/USGS_LPC_CA_NorthCoastRanges_B23_502378.laz \
    -stop_at_point 1000000 -o strip.las
in_image las2las -i strip.las -keep_xy 502708 4378836 503008 4379136 -o square.las
in_image python3 strips.py
for case in ours_*.json; do lasrust run "$case"; done
in_image sh -c 'for case in lasr_*.json; do lasr-run "$case" -o result.json; done'
in_image python3 compare.py
```

## P3-0: terrain

Measured on 2026-12-24 on a machine of 36 logical CPUs (Intel Xeon Platinum
8124M) that about a dozen other jobs kept at a load of 40 to 170. Times are
therefore rough: only series of the same round are compared, and P3-2 measures
again on a quiet machine. Counts and memory do not depend on the load.

### OQ-8: the triangulation

A port of lasR's `delaunator` (`spikes/src/delaunay.rs`), `spade` 2.15.1
(`bulk_load`) and lasR's own C++ (GCC 15.2, `-O2`), each on one pinned thread.
Results: [p3-0-triangulation.log](../spikes/results/p3-0-triangulation.log).
Seconds in the rounds 2 and 3; round 1 fell into a time when the disk held the
machine up, and is in the log. Memory is what the call adds to the peak.

| Points | Port | `spade` | lasR | Port, MB | `spade`, MB | lasR, MB |
|---|---|---|---|---|---|---|
| 1,000,000 ground points of a tile | 1.03, 0.81 | 1.58, 1.23 | 1.21, 0.89 | 57 | 145 | 130 |
| 10,000,000 ground points | 14.8, 18.1 | 17.3, 22.1 | 13.1, 15.1 | 572 | 1,450 | 1,297 |
| 10,000,000 random points, to the centimetre | 27.5, 19.6 | 19.4, 18.6 | 28.0, 24.3 | 572 | 1,450 | 1,297 |

Triangles that differ, on sets of 10,000 points and the 8,159 ground points of
`Topography.las`. "Port, order kept" has no rule for four points on one circle,
as lasR's code. lasR adds its noise with two seeds. "Order" shuffles the points,
and "cut" leaves out those in the east and compares the triangles well inside.

| Set | Triangles | Port and `spade` | Port and lasR without noise | Two seeds of lasR | Port: order, cut | Port, order kept: order, cut |
|---|---|---|---|---|---|---|
| Random | 19,977 | 0 | 0 | 0 | 0, 0 | 0, 0 |
| Random, to the centimetre | 19,975 | 0 | 0 | 0 | 0, 0 | 0, 0 |
| Grid of 100 by 100 | 19,602 | 9,802 | 9,802 | 10,204 | 0, 0 | 396, 6,396 |
| Rows of points | 19,569 | 4 | 6 | 258 | 0, 0 | 0, 0 |
| Several points at each place | 4,718 | 2,292 | 2,294 | 2,342 | 0, 0 | 536, 1,681 |
| On one circle | 9,998 | 0 | 0 | 8,003 | 0, 1 | 0, 1 |
| `Topography.las` | 16,297 | 0 | 0 | 0 | 0, 0 | 0, 0 |

- The columns that compare two programs count the triangles of the first that the
  second lacks; "order" and "cut" count those of either.
- The one difference of the circle is a triangle that the points left out change.
- `spade` was measured with the same program, but is no dependency of `spikes/`:
  it brings `foldhash`, whose license, Zlib, is not in the list of `deny.toml`.
  Its part was a `DelaunayTriangulation` of `bulk_load` over positions of `f64`,
  whose `inner_faces` were counted.
- None of the three has `unsafe` in Rust; `robust` and `spade` are MIT or
  Apache-2.0, `delaunator` is MIT.

### OQ-9: edge strips

`spikes/src/bin/strips.rs`, for the four benchmark tiles. For each buffer: the
points of the LAZ chunks whose box meets the strips that the eight neighbours of
a file read, and the points in these strips, as shares of the points of the file.

| Tile | Points | 2 m | 5 m | 10 m | 20 m | 30 m |
|---|---|---|---|---|---|---|
| 502378 | 45,243,335 | 17 / 0.8 % | 17 / 2.1 % | 22 / 4.1 % | 22 / 8.2 % | 29 / 12.5 % |
| 502379 | 59,552,763 | 16 / 0.7 % | 16 / 1.8 % | 16 / 3.7 % | 16 / 7.5 % | 23 / 11.3 % |
| 503378 | 46,207,076 | 18 / 0.8 % | 18 / 2.0 % | 18 / 4.1 % | 23 / 8.3 % | 29 / 12.8 % |
| 503379 | 44,847,974 | 19 / 0.8 % | 19 / 1.9 % | 19 / 3.9 % | 19 / 7.8 % | 31 / 11.7 % |

- This holds once the boxes are known (IO-49). A file that a neighbour reads
  before its own chunk is decoded whole for its strip, so a run pays that once
  for each such file; a cache would save it too. How often it happens depends on
  the order and the number of chunks at a time, and was not measured.
- At the 32 million points per second of P0-4 with 8 threads, 20 % of 45 million
  points are 0.3 s.

### lasR against itself

`spikes/terrain/run.sh` in the reference image: two runs with 1 thread and two
with 8. Results: [p3-0-lasr.log](../spikes/results/p3-0-lasr.log). The largest
difference among the pairs 1 and 1, 1 and 8, 8 and 8 threads; "square" is 200 by
200 m of the tile 502378, 1,601,917 points.

| Pipeline | `Topography.las` | `MixedConifer.las` | Square |
|---|---|---|---|
| DTM, 1 m | 0 | 0 | 4 of 40,000, 0.0176 m |
| DTM, 0.5 m | 2 of 326,151, 0.000366 m | 4 of 32,270, 0.00635 m | 5 of 159,995, 0.00427 m |
| Normalised heights | 1, 1 step | 0 | 9, 2 steps |
| CHM from a triangulation of first returns, 0.5 m | 6 of 326,914, 0.000244 m | 11 of 32,375, 3.45 m | 515 of 160,000, 26 m |
| `max` of 0.5 m and `pit_fill` | 0 | 0 | 0 |
| That CHM and `pit_fill` | 7 of 323,972, 0.000244 m | 51 of 31,375, 2.03 m | 3,419 of 157,257, 16.5 m |
| `spikefree`, 0.5 m | 0 | 0 | 0 |
| `classify_with_csf` | 118 | 7 | 6,802 |
| `classify_with_ptd` | 25 | 0 | 0 |
| `classify_with_sor` | 0 | 0 | 0 |

- With 1 thread the classes were the same in every run. With 8, those of CSF
  differ from those of 1 thread and, in the second series, from each other (106
  and 2 points); those of PTD differ on `Topography.las`, also between runs.

- `spikefree` on the square takes 11 to 19 s, on 1 and on 8 threads, and `ptd` 6
  to 13 s: the two most to gain.

What the order of the points changes in lasR on one thread
(`spikes/terrain/order.py`, [p3-0-order.log](../spikes/results/p3-0-order.log)):
three shuffles against the order of the file, the largest difference. "Distinct"
keeps the first point of each height.

| Cloud | Points | `spikefree`, 0.5 m: cells | PTD: ground | PTD: outliers |
|---|---|---|---|---|
| `Topography.las` | 73,403 | 0 of 326,940 | 0 of 24,460 | 0 of 1,023 |
| `MixedConifer.las` | 37,657 | 15 of 32,375, 13.5 m | 110 of 7,652 | 45 of 60 |
| Square | 1,601,917 | 458 of 160,000, 26.7 m | 15,839 of 422,154 | 22 of 9 |
| `Topography.las`, distinct | 46,779 | 0 of 326,920 | 0 of 14,284 | 0 of 1,061 |
| `MixedConifer.las`, distinct | 2,804 | 0 of 31,896 | 0 of 168 | 0 of 188 |
| Square, distinct | 12,381 | 0 of 115,351 | 0 of 1,429 | 0 of 222 |

- Differences count the points or cells of either; two of the 9 points of class
  7 of the square have it in the file.
- `max` leaves 61,942 of the 327,184 cells of 0.5 m of `Topography.las` with
  data, `pit_fill` after it 89. At 2 m it is 17,182 and 15,717 of 20,736, and on
  `MixedConifer.las` at 0.5 m 23,156 and 23,472 of 32,400.

## P3-1: the tolerances of rasters of a triangulation

Whether the exit of phase 3 can be met: `spikes/terrain/ranges.sh` in the
reference image, on 2026-12-24, on the machine of P3-0. lasR ran 13 times, on one
thread, on each cloud and on the same cloud with one point at each place, the
highest (D249); the port is `spikes/src/delaunay.rs`, whose triangles were made
into rasters by the rule of ST-12. "Square" is that of P3-0. Results:
[p3-1-ranges.log](../spikes/results/p3-1-ranges.log). First returns share a place
with others on `MixedConifer.las` (37,650 places of 37,657 points) and on the
square (813,372 of 815,998); of the ground points two on the square do.

Cells outside the range of ten runs of lasR, widened by 1 mm, in 1,000 (plan,
exit: at most 1). The most of three further runs of lasR; one of lasR with one
point at each place; the port with one point at each place:

| Raster, 0.5 m | Cells | lasR | lasR, one point | Port |
|---|---|---|---|---|
| CHM of first returns, `Topography.las` | 326,914 | 0 | 0 | 0.05 |
| CHM, `MixedConifer.las` | 32,375 | 0 | 0 | 0.06 |
| CHM, square | 160,000 | 0.01 | 0.01 | 0.10 |
| CHM and `pit_fill`, `Topography.las` | 323,972 | 0 | 0 | 0.01 |
| CHM and `pit_fill`, `MixedConifer.las` | 31,375 | 0 | 0 | 0 |
| CHM and `pit_fill`, square | 157,265 | 0.37 | 0.24 | 0.50 |

Cells that differ by more than 1 mm or have data in one only, and the largest
difference (exit for a DTM: 1 in 5,000, and 0.1 m). The port against the worst of
13 runs of lasR, both with one point at each place, and the worst two of these
runs:

| Raster | Port and lasR | Two runs of lasR |
|---|---|---|
| DTM 1 m, `Topography.las` | 1 of 81,653, 2.3 mm | 0 |
| DTM 0.5 m, `Topography.las` | 2 of 326,151, 2.0 mm | 0 |
| DTM 1 m, `MixedConifer.las` | 0 of 8,085 | 0 |
| DTM 0.5 m, `MixedConifer.las` | 1 of 32,270, 6.4 mm | 1, 6.4 mm |
| DTM 1 m, square | 5 of 40,000, 18 mm | 4, 18 mm |
| DTM 0.5 m, square | 8 of 159,995, 5.1 mm | 7, 5.1 mm |
| CHM 0.5 m, `Topography.las` | 15 of 326,914, 66 mm | 0 |
| CHM 0.5 m, `MixedConifer.las` | 4 of 32,375, 0.45 m | 4, 3.2 m |
| CHM 0.5 m, square | 37 of 160,000, 13.5 m | 21, 17 m |
| CHM and `pit_fill`, square | 311 of 157,259, 11 m | 225, 8.4 m |

- The range holds, with half of what it allows to spare in the worst case.
- The DTM's tolerance holds for DTMs with one point at each place, and not for
  canopy models: 1,873 times four first returns of the square lie on one circle,
  and lasR draws the side between them by its noise.
- On `Topography.las` no two points share a place and no four lie on one circle,
  and lasR repeats itself. The cells that differ there are those of V329.

## P3c-2: the points of noise

Measured on 2026-12-24 on 200 by 200 m of the first benchmark tile, 1,832,772
points in an uncompressed file, with 4 threads on the same 4 logical CPUs, twice
each, one side after the other, on the machine of P3a-1 at a load of 77 to 86.
For lasR: the time of a pipeline of the reader and the stage, less that of
one of the reader alone (0.11 s). Seconds.

| | lasrust | lasR |
|---|---|---|
| `classify_with_sor`, `k` 8, `m` 6 | 0.94, 1.19 | 3.13, 3.33 |
| `classify_with_ipf`, `radius` 1, `n` 6 | 0.57, 0.40 | 4.88, 5.20 |

- Both find 2,788 points with `classify_with_sor`. With `classify_with_ipf`
  lasrust finds 30,925 and lasR 30,924. The one more has 6 neighbours within the
  radius and a seventh at 1 m to the step of the scale, which is outside here
  (D290) and inside for lasR's `f64`.
- At most 30 bytes a point for `sor` and 19 for `ipf`, the index included.
- A loop over all points takes 26 ms for one of them, or 13 hours for all.

```sh
RAYON_NUM_THREADS=4 cargo run --release -p lasrust-algo --example noise_speed -- t.las
```

## P3a-3: reading GeoTIFF files

2026-12-24, the machine of 36 processors, while other work ran on it: a load of
70 to 120. The figures are rough for that, and compare no better than to a half
or so: three runs of the same case differed by up to a third, and some of ours by
more. A raster of 10,000 by 10,000 cells, a smooth surface with noise in steps of
0.01 and an area of no data, was written by GDAL 3.8.4 in tiles of 256 by 256
cells, or in strips. CPU seconds to read all of it as `f32`, whole, and by windows
of 1,000 and of 256 cells in the order of rows, one thread, the better of two.
GDAL reads through `ReadAsArray` in the reference image, with a cache of 64 MiB
and `GDAL_NUM_THREADS=1`. `GeoTiff` has the store that
`store_for` gives for a row of windows: 50 and 20 MiB for tiles of `f32`. The two
columns are of runs one after the other, not side by side.

| File | GDAL: whole, 1,000, 256 | lasrust: whole, 1,000, 256 |
|---|---|---|
| `f32`, tiles, not compressed | 0.32, 0.29, 0.21 | 0.54, 0.25, 0.22 |
| `f32`, strips, not compressed | 0.30, 0.26, 0.29 | 0.51, 0.47, 1.13 |
| `f32`, Deflate | 0.99, 1.26, 1.21 | 3.40, 2.84, 2.86 |
| `f32`, Deflate, predictor 3 | 2.41, 2.41, 2.36 | 3.55, 2.96, 2.86 |
| `f32`, LZW | 2.63, 2.57, 2.60 | 5.44, 4.85, 4.76 |
| `f32`, LZW, predictor 3 | 3.67, 3.61, 3.71 | 7.26, 6.58, 6.44 |
| `u16`, LZW, predictor 2 | 1.11, 1.35, 1.08 | 2.71, 2.25, 2.24 |
| `f32`, ZSTD | 1.34, 1.36, 1.27 | 6.02, 4.96, 5.14 |
| `f32`, ZSTD, predictor 3 | 2.22, 2.11, 2.07 | 4.63, 4.14, 4.08 |
| `u16`, ZSTD, predictor 2 | 1.08, 1.06, 0.88 | 3.22, 2.74, 2.65 |

Strips of one row with Deflate and predictor 3, which run through every window of
a row, with and without the store:

| Windows | Threads | Store | CPU, s | Wall, s |
|---|---|---|---|---|
| 250 cells, 40 side by side | 1 | none | 102.7 | 118.5 |
| 250 cells | 1 | 9 MiB | 2.71 | 2.76 |
| 1,000 cells | 8 | none | 26.2 | 3.58 |
| 1,000 cells | 8 | 76 MiB, two rows of windows | 3.29 | 0.56 |

- Without the store the time grows with the number of windows side by side.
- Deflate, LZW and ZSTD take up to 4.5 times the time of GDAL, whose decoders are
  in C. Nothing was profiled. That is seconds for 100 million cells, and no
  reason for another dependency now; P2b-4 measures a whole run.

## P5a-1: where the time of a COPC file goes

2026-12-24, the machine of 36 processors, while much other work ran on it, on a
disk that others wrote to as well. The seconds are therefore of no use beside
those of another day; the shares are what this is for. A third of the tile 503379
(1,000 m by 333 m, a LAZ file of 71 MB) was written as one COPC file with
`--memory=600M`, by a build with timers at 34045ddf. Seconds of wall time, one run
for each column.

| | 1 thread | 8 threads | 8 threads, scratch file in memory | 8 threads | 8 threads, scratch file in memory | 8 threads |
|---|---|---|---|---|---|---|
| Load before the run | 164 | 193 | 127 | 120 | 114 | 116 |
| The whole run | 44.9 | 23.9 | 18.1 | 18.2 | 16.5 | 16.9 |
| CPU | 33.7 | 34.2 | 34.1 | 33.6 | 33.9 | 33.8 |
| Taking the points in, on one thread | 6.9 | 10.8 | 4.4 | 6.5 | 4.9 | 6.1 |
| of it, writing the scratch file | 3.3 | 7.1 | 0.4 | 2.6 | 0.4 | 2.6 |
| Reading the scratch file | 0.5 | 0.8 | 0.6 | 1.4 | 0.5 | 0.4 |
| Sampling subtrees, on all threads | 3.1 | 1.1 | 1.2 | 0.9 | 1.1 | 1.3 |
| Sorting and encoding nodes, on all threads | 17.2 | 5.7 | 6.5 | 4.6 | 5.6 | 5.3 |
| Writing the COPC file | 0.7 | 0.4 | 0.4 | 0.4 | 0.2 | 0.2 |

- What is left of the run is mostly reading and decoding the source.
- With 8 threads the input is 24 to 45 % of the wall time. Its own work, without
  the scratch file, is 3.5 to 4.5 s, which no second thread shares.
- With the scratch file in memory the wait for it is gone, and the run is hardly
  shorter. A thread that writes the scratch file is then not enough: the first
  pass over the points has to be shared too.
- COPC takes about three times the time of LAZ. The same third of the tile with
  32 threads and `--memory=2G`, one run each at a load of 196 to 234, by the
  same build: 8.9 s as one COPC file, 11.2 s as one in chunks of 100 m, 11.9 s
  as a COPC file for each such chunk, and 3.3 s as a LAZ file for each. P5a-1c
  is to bring this down.

The most memory of a run, resident, read from the system every 50 ms until the
process ended, so that a shorter peak may be missing: 12 million random
points that fill a cube of 1,000 m, a LAS file of 360 MB, as one COPC file, by
the code of 39e136c5. One run each, at a load of 230 to 480:

| Input | Threads | `--memory` | Peak, MiB | Warned |
|---|---|---|---|---|
| Chunks of 250 m | 8 | 1 GiB | 873 | The nodes had 29 MiB too little |
| Chunks of 250 m | 32 | 1 GiB | 1,346 | The nodes and the chunks had too little |
| One chunk | 8 | 1 GiB | 741 | No |
| Chunks of 250 m | 8 | 512 MiB | 830 | The nodes and the chunks had too little |
| Chunks of 250 m | 8 | 2 GiB | 1,172 | No |

- The five files have the same bytes.
- Two runs passed their budget, and both warned of it. One warned and stayed
  under: what encoding takes is counted on the safe side.
- 32 threads were not run with 2 GiB on the cube. A whole tile of 45 million
  points took 1,187 MiB so, at 34045ddf, the code before the last change of the
  memory.
- An earlier state of the change took 1,075 MiB in the first run, and 521 MiB
  with one arena of the allocator (`MALLOC_ARENA_MAX=1`): about half of that peak
  was memory that threads had given back and the process kept.

Once beside lasR, on 2026-12-24: the tile 503379 as it is (44,847,974 points),
in one chunk, one run each, lasR first and `lasrust run` right after it. lasR is
its experimental COPC writer at `4c33c16a`, built in the reference container,
with `ncores` 1 and `density` 128; its time is that of the call that runs the
pipeline. Ours is the release build of `d549c768` with
`--memory=600M --threads 1`; its time is that of the whole process.

| | Time | CPU time (user and system) | Peak memory | File | Load of the machine |
|---|---|---|---|---|---|
| lasR | 172.1 s | not recorded | 536 MiB | 274,301,069 bytes | 79 to 134 |
| `lasrust run` | 125.5 s | 95.2 s | 336 MiB | 274,358,608 bytes | 135 to 178 |

Ours took 0.73 of lasR's time. This is a sign and no measurement: it is one run
each, and builds and test programs of other work ran beside both on the 36
processors, more of them beside ours. More threads and the tiles with their
points in another order were not compared with lasR; the series that D370 asks
for was run on 2026-12-25 ("The long comparison on the 9950X3D"): D370 holds.

## P5a-1c: the input of the octree

2026-12-24, the machine of 36 processors, while much other work ran on it: the
load was 87 to 330. The same third of the tile 503379 as above, 14,953,607 points,
as one COPC file and as one LAZ file, by 34045ddf ("before") and by da2b0d38
("after"), one run after the other. 3 rounds with 1 and 4 threads, 8 with 8 and
16, of which 5 were added because 3 did not settle it; every run is in the table.
Seconds of wall time, median (least to most). "Faster" counts the rounds in which
"after" took less time than "before".

| `--memory` | Threads | Before | After | Faster | LAZ | After, times LAZ |
|---|---|---|---|---|---|---|
| 600M | 1 | 43.3 (34.4 to 61.9) | 44.5 (35.8 to 60.6) | 1 of 3 | 24.5 (21.5 to 32.7) | 1.93 |
| 600M | 4 | 21.6 (16.8 to 37.1) | 15.8 (14.3 to 29.5) | 3 of 3 | 11.0 (7.3 to 20.3) | 1.51 |
| 600M | 8 | 14.2 (10.7 to 23.6) | 11.1 (6.8 to 18.9) | 7 of 8 | 5.9 (4.4 to 13.5) | 1.92 |
| 600M | 16 | 22.5 (19.9 to 35.7) | 10.7 (6.8 to 17.5) | 8 of 8 | 3.9 (2.6 to 8.2) | 2.73 |
| 4G | 1 | 41.9 (38.0 to 94.2) | 40.0 (35.6 to 126.0) | 1 of 3 | 24.5 (23.1 to 48.9) | 1.71 |
| 4G | 4 | 17.0 (14.9 to 34.3) | 13.9 (13.4 to 31.2) | 3 of 3 | 10.2 (8.1 to 17.9) | 1.66 |
| 4G | 8 | 11.9 (7.9 to 24.2) | 8.9 (6.3 to 17.0) | 7 of 8 | 5.9 (4.0 to 12.6) | 1.56 |
| 4G | 16 | 9.8 (5.7 to 16.5) | 7.3 (4.3 to 15.1) | 7 of 8 | 4.2 (2.0 to 7.3) | 2.03 |

- All 88 COPC files have the same bytes.
- "Times LAZ" is the median over the rounds of a run beside the LAZ run of the
  same round. LAZ is the median of both programs.
- The CPU time has not changed: 33 to 34 s before and after, and 20 to 21 s for
  LAZ. About 1.6 times the processor time of LAZ is what sorting into the octree
  costs today. What was gained is that threads no longer wait for one another. On
  one thread nothing was gained.
- The aim of the package, 1.3 times the time of LAZ, is not reached, and is
  out of reach while the CPU time stays: compressing alone takes 11 s of it, and
  beside that the points are read, packed, sampled and sorted.
- With 16 threads and 600 MiB "before" was slower than with 8. The plan had set
  aside memory for compressors while points still came, which left nothing for the
  chunks (`lasrust plan`), and their batches were small. "After" leaves 288 MiB.

In chunks, on the same machine, as busy (load 147 to 254), "after" with the rest
of the phase merged: the same points with 32 threads and 2 GiB, 3 rounds in turns.
Seconds, median (least to most); the CPU time is that of the user, the peak the
most of the 3.

| Chunks | Output | Before | After | CPU, before / after | Peak, before / after |
|---|---|---|---|---|---|
| one | one COPC file | 10.9 (9.4 to 12.4) | 6.3 (5.5 to 7.6) | 33.0 / 33.3 | 976 / 1,025 MiB |
| 100 m | one COPC file | 12.2 (11.3 to 20.4) | 6.3 (6.0 to 8.1) | 40.4 / 40.2 | 1,061 / 1,028 MiB |
| 100 m | a COPC file for each | 12.9 (11.7 to 23.0) | 10.4 (9.3 to 18.8) | 38.5 / 37.6 | 497 / 518 MiB |
| 100 m | a LAZ file for each | 3.3 (3.0 to 4.7) | 3.9 (3.8 to 8.8) | 28.0 / 27.9 | 454 / 457 MiB |

The LAZ files are not touched by the change; their last run fell into the highest
load.

A cube of 12 million random points in chunks of 250 m, one COPC file, one run each,
the same bytes in all. The runs above their budget say so.

| `--memory` | Threads | Peak before | Peak after |
|---|---|---|---|
| 512M | 8 | 877 MiB | 716 MiB |
| 1G | 8 | 961 MiB | 851 MiB |
| 1G | 32 | 1,518 MiB | 1,320 MiB |
| 2G | 8 | 1,235 MiB | 1,007 MiB |

## P5a-1: a COPC file of a whole tile, checked

2026-12-25, 4bbe7cd5, an optimized build, on the machine of 36 processors while
other work ran on it. This is a check of what is written and no measure of speed;
the times only say what the check costs. The tile 503379 of 44,847,974 points,
which take 1,283 MiB as records, as LAS files with the points as they are, sorted
by GPS time, and shuffled (IO-67), `crates/lasrust-engine/tests/write_las/order.rs`:

| Points | Threads | Budget | Peak | Time |
|---|---|---|---|---|
| as they are | 8 | 1,024 MiB | 776 MiB | 84 s |
| by GPS time | 8 | 1,024 MiB | 793 MiB | 80 s |
| shuffled | 8 | 1,024 MiB | 783 MiB | 95 s |
| shuffled | 2 | 300 MiB | 281 MiB | 189 s |
| as they are | 8 | 16,384 MiB | 2,741 MiB | 47 s |

- The five files have the same 274,358,608 bytes, so the points of each depth and
  their spread are the same too, not only within the 1 % and 0.01 of IO-67.
- Every point is in it once, and all assertions of IO-65 hold. Points of the depths
  0 to 5: 65,633, 274,008, 1,083,893, 4,305,617, 14,502,505 and 24,616,318.
- With 300 MiB the run stayed in its budget, but gave two warnings: that its chunk
  needs 141 MiB, where 84 MiB were left for chunks, and that the nodes may have
  needed 28 MiB more, which counts the most that encoding can take.
- `large_fixtures_benchmark_a_copc_file_is_whole`, which the nightly job leaves
  out, passes: the COPC file and a LAS file written from the LAZ file in one run
  have the same points. Its run took at most 634 MiB of 1,024.
- `copcverify` (c7d8c5ac) finds no fault in the file that `lasrust run` makes of the
  LAZ file (D445).

## P3b-4: `triangulate` and `rasterize` with `connect`

`lasrust run` and lasR (`tools/reference/lasr_run.py` in the reference image), on
2026-12-24, on the machine of P3-0, with the pipeline of `dtm_topography`: the
ground points (`Classification %in% 2 9`) and rasters of 1 and 0.5 m, in one
chunk. "Square" is that of P3-0, "tile" the whole tile 502378 of 45,243,335
points.

Cells that differ by more than 1 mm or have data in one only, and the largest
difference (exit: 1 in 5,000, and 0.1 m):

| Raster | Cells with data | Differ | Largest |
|---|---|---|---|
| 1 m, `Topography.las` | 81,653 | 0 | 0.1 mm |
| 0.5 m, `Topography.las` | 326,151 | 1 | 0.5 mm |
| 1 m, `MixedConifer.las` | 8,085 | 0 | 0.01 mm |
| 0.5 m, `MixedConifer.las` | 32,270 | 0 | 0.02 mm |
| 1 m, square | 40,401 | 4 | 18 mm |
| 0.5 m, square | 160,801 | 7 | 4.2 mm |
| 1 m, tile | 1,000,000 | 81 | 44 mm |

The tile, one run each, pinned to the same CPUs:

| | Wall, s | CPU, s | Most memory, MiB |
|---|---|---|---|
| lasrust, 1 CPU | 88.4 | 60.3 | 2,125 |
| lasR, 1 CPU | 109.6 | 107.9 | 5,192 |
| lasrust, 8 CPUs | 51.2 | 58.6 | 2,036 |
| lasR, 8 CPUs | 61.4 | 109.8 | 5,199 |

- The machine was not quiet: 98 to 210 programs wanted its 36 CPUs, and the runs
  shared theirs, which the wall times show and the CPU times less. This is not
  the measurement of the exit of phase 3.
- With 8 threads the sweep of the triangulation is still one thread's work.
- `Topography.las` in chunks of 100 m, `classify_with_sor` with its defaults before
  the triangulation of the points that are not noise: 3,036 cells that are called
  sure differ from the run in one chunk, beside 864 that the warning counts
  (found by the review). The threshold is that of each chunk (D254), which a
  warning says since.

## Stages on the batches of a loaded run (P3c-4)

What `delete_points` costs at the start of a loaded run, before and after EN-26
let such stages work on each batch as it is decoded. One benchmark tile of
45,243,335 points, `USGS_LPC_CA_NorthCoastRanges_B23_502378.laz`, as one chunk;
`lasrust run` with 4 threads and a budget of 16 GiB, two runs of each in turn, on
2026-12-24. Other jobs kept the 36 CPUs of the machine busy: the memory and the
CPU time are to be compared, and not the wall time.
The memory of this section may be too low where a run writes files at its end, as
with `rasterize` and `write_las`: some of it, and perhaps all, is from the report
of the run, which left the end out until a954c338 (EN-28). It is not to be
compared with newer figures.
"Before" is commit a99f6cb5. The last stage of each is `summarise` with `z_p95`,
which needs the whole chunk, but for the first row: a raster of `z_mean` and
`z_p95` at 1 m, whose "before" is commit bdcbe49e, the first that has it.

| Pipeline | Engine | Highest memory, MiB | CPU time, s | Wall time, s |
|---|---|---|---|---|
| `delete_points` of all but ground, `rasterize` | before | 1,229, 1,230 | 29.8, 29.8 | 20.3, 25.6 |
| | after | 647, 650 | 28.6, 29.0 | 20.8, 21.5 |
| `delete_points` of all but ground, 34 % stay | before | 1,623, 1,592 | 34.9, 34.8 | 39.2, 26.9 |
| | after | 775, 776 | 34.0, 33.5 | 33.8, 20.0 |
| the same as a filter of the reader | after | 771, 782 | 32.3, 33.1 | 8.8, 12.5 |
| the same, and `write_las` at the end | before | 2,804, 2,803 | 44.6, 40.4 | 35.2, 15.2 |
| | after | 1,180, 1,179 | 41.6, 37.7 | 21.4, 13.0 |
| `delete_points` of a class that is not there | before | 2,140, 1,905 | 37.0, 36.3 | 32.4, 19.2 |
| | after | 2,116, 1,991 | 36.4, 36.4 | 27.6, 23.1 |
| `edit_attribute` of the ground points | before | 1,993, 2,288 | 34.4, 34.1 | 10.6, 10.6 |
| | after | 2,069, 2,235 | 33.9, 34.2 | 10.6, 11.7 |

- Points that go cost no more memory than those the reader drops: about half
  of the memory went with two thirds of the points.
- Where nothing is deleted, no cost is seen in the CPU time.
- The results, and the files, are the same bytes before and after.
- As many points and bytes are read as before: fewer are kept. No pipeline of the
  corpus that runs so far gains by it. Of those that load their chunks one has a
  stage that leads, `stop_if_chunk_id_below`, and it deletes nothing.

Stages that add attributes led too at first, and took more memory for it. Since
D376 stages lead only as far as one that can delete points. The same tile as one
chunk, 8 threads, a budget of 12 GiB, `summarise` with `z_p95` at the end;
highest memory in MiB. The first two columns are one run each of the review, the
third two runs of the commit with D376 on the same day, one at a time.

| Pipeline | No stage leads | All that can lead | D376 |
|---|---|---|---|
| `add_rgb`, the three set | 2,206 | 2,697 | 2,235, 2,232 |
| one `double` added and set | 2,320 | 2,854 | 2,297, 2,268 |
| four added and set | 3,247 | 4,411 | 3,303, 3,369 |
| four added, not set | 1,948 | 4,588 | 1,905, 1,932 |
| `delete_points` of all but ground, then four added and set | | | 1,246, 1,240 |

The third row is 2 to 4 % above the one run without stages that lead, though
nothing leads there: single runs differ by as much.

A stage that leads and removes nothing cost memory all the same: up to 9 % more
than none. The batches of a chunk were joined when the last was decoded, and
what they had taken stayed with glibc beside the chunk. They are joined as they
are decoded now, in groups of a million points. The same tile as one chunk, 8
threads, a budget of 12 GiB, `summarise` with `z_p95` at the end, on 2026-12-24;
highest memory in MiB from the report, without the end of the run, one run before
and two after. "Before" is the merge of P3c-4, commit 8223bdfa.

| Pipeline | Estimate | Before | After |
|---|---|---|---|
| no other stage | 1,468 | 1,934 | 1,527, 1,526 |
| `delete_points` that removes nothing | 1,468 | 1,847 | 1,527, 1,535 |
| four `double` added and set | 2,849 | 3,348 | 2,912, 2,912 |
| `delete_points` of all but ground | 1,468 | 779 | 560, 558 |
| `sort` | 2,763 | 1,989 | 1,532, 1,535 |
| `write_las` | 2,100 | 2,925 | 2,160, 2,159 |

- What is still above the estimate is 58 to 67 MiB. The estimate of `lasrust plan`
  is that of the chunk alone, with one unit at a time and without the decoders
  and the program itself.
- The CPU time of a `nothing` that has its chunk loaded did not grow, five runs
  of each in turn: 2.5 to 3.4 s before and 2.2 to 2.7 after from LAS with 8
  threads, 21.9 to 22.0 and 21.3 to 21.6 from LAZ with 32. The wall times
  differed more from run to run than between the two, since other jobs ran.

### What a surface and a search for the ground are planned with

`lasrust plan` counted the cells of the triangulation of `spikefree` and
`classify_with_ptd` by the points, as if each lay far from the others. It counts
them by the area since 2026-12-24, and so the squares of the density and the seeds.
One chunk, 1 thread, `reader`, the stage and `summarise`, one run each; "tile" is
8,103,641 points of a benchmark tile, "lattice" 1,000,000 points 0.15 m apart on
flat ground, where almost every point becomes a vertex. MB. "Hard" is `res` 0.1,
`freeze_distance` 3 and `height_buffer` 0.1, and `res` 5, `spacing` 0.05,
`distance` 3 and `angle` 60. "Taken" is all that the process holds.

| Stage | Points | Plan before | Plan | Taken |
|---|---|---|---|---|
| `spikefree` | tile | 2,602 | 1,244 | 804 |
| `spikefree`, hard | tile | 2,731 | 1,373 | 534 |
| `classify_with_ptd` | tile | 1,196 | 924 | 603 |
| `classify_with_ptd`, hard | tile | 2,701 | 1,968 | 978 |
| `spikefree` | lattice | | 195 | 137 |
| `spikefree`, hard | lattice | | 215 | 146 |
| `classify_with_ptd` | lattice | | 224 | 99 |
| `classify_with_ptd`, hard | lattice | | 285 | 228 |

- The plan counts every point as a vertex, or every candidate. That cloud is
  real: on noisy flat ground the surface alone took 93 % of what its kernel
  says, counted by the allocator (`crates/lasrust-algo/tests/spikefree_memory.rs`),
  and the search for the ground 88 % (`ptd_memory.rs`). Which cloud it is only
  the points can tell.
- The plan of a chunk does not have the raster that all chunks write to, which is
  taken off the budget before them (EN-23) and is in what `lasrust plan` leaves for
  chunks. It counts where a raster is long and narrow: a strip of 1 m by 10 km at
  0.1 m has 196 tiles of 1 MiB open, and `rasterize` took 227 MB on it, where the
  same points and as many cells on 100 by 100 m took 43.

## P3-2: the exit of phase 3 beside lasR

`tools/bench/terrain.sh` runs each line of the exit but the time on both
programs, lasR on one thread in the reference image, and prints this table. "The
square" is that of P3-0, cut from the tile by `lasrust run`. Run on 2026-12-24 on
the machine of P3-0, with 0e73403d, in 4 minutes:

```sh
sg docker -c 'tools/bench/terrain.sh OUT'
```

| Line | Cloud | Cells or points | Differ | Largest | Allowed | Met |
|---|---|---|---|---|---|---|
| DTM of 1 m | Topography.las | 81,653 | 0, and 0 with data in one only | 6.1e-05 m | 1 in 5,000, 0.1 m | yes |
| DTM of 0.5 m | Topography.las | 326,151 | 0, and 1 with data in one only | 0.000549 m | 1 in 5,000, 0.1 m | yes |
| DTM of 1 m | MixedConifer.las | 8,085 | 0, and 0 with data in one only | 6.57e-06 m | 1 in 5,000, 0.1 m | yes |
| DTM of 0.5 m | MixedConifer.las | 32,270 | 0, and 0 with data in one only | 2.41e-05 m | 1 in 5,000, 0.1 m | yes |
| DTM of 1 m | The square | 40,000 | 3, and 0 with data in one only | 0.00696 m | 1 in 5,000, 0.1 m | yes |
| DTM of 0.5 m | The square | 159,995 | 7, and 0 with data in one only | 0.00513 m | 1 in 5,000, 0.1 m | yes |
| Normalised heights | Topography.las | 73,403 | 0 by more than a step | 0.00025 m | 1 in 10,000, 0.1 m | yes |
| Normalised heights | MixedConifer.las | 37,657 | 0 by more than a step | 0.01 m | 1 in 10,000, 0.1 m | yes |
| Normalised heights | The square | 1,601,917 | 1 by more than a step; 1 by more than 0.1 m, 1 of them explained (**) | 0.16 m | 1 in 10,000, 0.1 m | yes |
| `max`, 2 m | Topography.las | 17,182 | 0, and 0 with data in one only | 0 m | none | yes |
| `max`, `pit_fill`, 2 m | Topography.las | 15,717 | 0, and 0 with data in one only | 0 m | none | yes |
| `max`, 0.5 m | MixedConifer.las | 23,156 | 0, and 0 with data in one only | 0 m | none | yes |
| `max`, `pit_fill`, 0.5 m | MixedConifer.las | 23,472 | 0, and 0 with data in one only | 0 m | none | yes |
| `max`, 0.5 m | The square | 159,619 | 0, and 0 with data in one only | 0 m | none | yes |
| `max`, `pit_fill`, 0.5 m | The square | 157,750 | 0, and 0 with data in one only | 0 m | none | yes |
| `spikefree` | Topography.las, the first point of each height | 326,920 | 0, and 0 with data in one only | 0 m | 1 in 10,000 | yes |
| `spikefree` | Topography.las | 326,940 | 0, and 0 with data in one only | 0 m | 1 in 200 | yes |
| `spikefree` | MixedConifer.las | 32,375 | 31, and 0 with data in one only | 13.5 m | 1 in 200 | yes |
| `spikefree` | The square | 160,000 | 716, and 0 with data in one only | 26.7 m | 1 in 200 | yes |
| First returns | Topography.las | 326,914 | 15 outside; of a further run of lasR 0 | 0.0658 m | 1 in 1,000 (*) | yes |
| First returns, `pit_fill` | Topography.las | 323,972 | 4 outside; of a further run of lasR 0 | 0.00232 m | 1 in 1,000 (*) | yes |
| First returns | MixedConifer.las | 32,375 | 2 outside; of a further run of lasR 0 | 0.448 m | 1 in 1,000 (*) | yes |
| First returns, `pit_fill` | MixedConifer.las | 31,375 | 0 outside; of a further run of lasR 0 | 0.00034 m | 1 in 1,000 (*) | yes |
| First returns | The square | 160,000 | 12 outside; of a further run of lasR 0 | 9.67 m | 1 in 1,000 (*) | yes |
| First returns, `pit_fill` | The square | 157,265 | 17 outside; of a further run of lasR 0 | 1.56 m | 1 in 1,000 (*) | yes |
| `classify_with_csf` | Topography.las | 73,403 | 0; ground 0, outliers 0 |  | none | yes |
| `classify_with_csf` | MixedConifer.las | 37,657 | 0; ground 0, outliers 0 |  | none | yes |
| `classify_with_csf` | The square | 1,601,917 | 0; ground 0, outliers 0 |  | none | yes |
| `classify_with_ptd` | Topography.las | 73,403 | 2; ground 542, outliers 540 |  | 1 in 1,000 | yes |
| `classify_with_ptd` | MixedConifer.las | 37,657 | 2; ground 81, outliers 79 |  | 1 in 1,000 | yes |
| `classify_with_ptd` | The square | 1,601,917 | 166; ground 174, outliers 8 |  | 1 in 1,000 | yes |

(*) Outside the range of 20 runs of lasR, widened by 1 mm. These are evidence:
the ten runs in the golden files of `chm_tin_first` decide that line (D413).

(**) 0.07 mm outside the hull of the ground points, where lasR takes up to 0.14
mm for inside, with the height above the nearest ground point (D429). Any other
point beyond 0.1 m fails the line.

- Of the normalised heights 1 point of 1,601,917 on the square is 0.16 m from
  that of lasR, 0.07 mm outside the hull of the ground points. It lies at the
  eastern edge, beside a side of 5.9 m. lasR counts what lies up to 0.14 mm
  beside a triangle as inside (V329) and gives it the height between the two
  ends of that side, 1647.22 m; lasrust gives it that of the nearest ground
  point, as every point beyond the hull has in both (D250), 1647.06 m. lasR gave
  the same in 12 further runs. Of the 146 points beyond the hull no other
  differs. The other point that differed by more than a step, by 2 in 6 of the
  12 runs, is in a rectangle of four ground points, where lasR does not repeat
  itself (V296). The script shows the cause of the first by exact arithmetic, so
  that it counts as explained (D429).
- `max` and `pit_fill` are two runs of lasR, the second on the file of the
  first. In one pipeline lasR gives the points a buffer, and those on the
  southern edge of the square, which is a line between cells, are then in no
  cell (V21): 15 cells of `max` differ, and 106 after `pit_fill`.
- Of `classify_with_ptd` the first number is what the exit counts, points that
  are ground or an outlier in one only. Which of the two they are is in the
  others (D320).

### How far the ten runs decide the last line

lasR ran 60 times on the square, one thread each. A range of so many of them,
drawn 1,000 times, leaves these cells of 157,265 outside after `pit_fill`, where
the exit allows 157: of lasrust, and of one more run of lasR.

| Runs in the range | lasrust: median, 95 %, most | Over 157 | lasR: median, 95 %, most | Over 157 |
|---|---|---|---|---|
| 10 | 67, 125, 200 | 7 of 1,000 | 23, 82, 156 | 0 |
| 15 | 40, 74, 124 | 0 | 4, 35, 78 | 0 |
| 20 | 31, 52, 103 | 0 | 0, 18, 82 | 0 |
| 30 | 23, 35, 50 | 0 | 0, 6, 22 | 0 |

- lasR passes more clearly than lasrust. Before `pit_fill` 9 cells of 160,000
  lie outside all 60 runs, and each has its reason: in one, 2 mm, lasR takes the
  plane of a neighbouring triangle (V329); in eight, by up to 9.7 m, four first
  returns lie exactly on one circle, so that both diagonals are right, and lasR
  takes the one in every run and lasrust the other (QR-13).
- That lasR does not waver there comes from its noise, which is below the last
  bit of a Y of 4,378,500: on the same points moved to Y 0 it took both
  diagonals in each of the eight within 20 runs, and moved to X 0 alone the same
  one, but for one run in one cell (V296).
- The rest is chance. In 1,021 cells lasR changes between values from run to
  run, each about half of the time, and `pit_fill` spreads them to 5,881.
- 100 more runs of lasR give more: with all 160, 16 of 1,000 draws of ten leave
  more than 157 cells of lasrust outside, and 1 of lasR. Of 18 tens as they came
  three did, with 162, 174 and 185, which is more than these draws expect.
  Nothing else was different: one thread, the same points, the same raster of
  lasrust, and runs that follow each other are no nearer to each other than
  others.

## P4-0: trees and vectors

What lasR's stages of phase 4 do, `spikes/trees/run.sh` in the reference image
on 2026-12-24, on the machine of P3-0 under load: counts only, no times.
Results: [p4-0-lasr.log](../spikes/results/p4-0-lasr.log). Runs with more than
one thread give other counts each time. The largest that were seen stand here.

Tops of `local_maximum` on points, `min_height` 2, on `Topography.las` 800, and
how many others there are than in one chunk on one thread, which repeats itself:

| Cloud, `ws` | Tops | 8 threads | Points in another order | Chunks of 37 and 50 m |
|---|---|---|---|---|
| `MixedConifer.las`, 3 | 297 | 1 | 3 to 5 | 0 |
| `MixedConifer.las`, 5 | 177 | 1 | 1 to 3 | 0 |
| `Megaplot.las`, 3 | 3,743 | 4 | 16 to 20 | 4 to 7 twice |
| `Megaplot.las`, 5 | 1,007 | 2 | 3 to 5 | 2 twice |
| `Topography.las`, 3 | 7,604 | 0 | 2 to 4 | 0 |
| `Topography.las`, 5 | 2,390 | 0 | 2 to 4 | 0 |
| Two `bcts` tiles, 5, above 330 | 2,234 | 13 | | |

Tops by the rule of lasR and by that of FX-30. The second are always among the
first:

| `ws` | 2 | 3 | 5 | 10 |
|---|---|---|---|---|
| `MixedConifer.las`, points | 771, 765 | 297, 294 | 177, 175 | 70, 70 |
| `Megaplot.las`, points | 10,171, 10,120 | 3,743, 3,708 | 1,007, 1,002 | 301, 300 |
| `Topography.las`, points | | 7,604, 7,599 | 2,390, 2,388 | |
| `MixedConifer.las`, highest Z at 1 m | | 258, 256 | 169, 169 | 75, 75 |
| `Megaplot.las`, highest Z at 1 m | | 2,804, 2,771 | 954, 947 | 339, 337 |

Crowns of `region_growing` at 1 m, seeds of points, cells that have another tree
than in one chunk (OQ-354). Chunks of 50 m:

| Cloud, `ws`, `max_cr` | Cells | Buffer 10, lasR's | 20 | 30 | 40 | 60 |
|---|---|---|---|---|---|---|
| `MixedConifer.las`, 5, 20 | 6,244 | 1 | 0 | 0 | 0 | 0 |
| `Megaplot.las`, 5, 20 | 35,951 | 4 | 0 | 0 | 0 | 0 |
| `Megaplot.las`, 5, 40 | 35,977 | 4 | 0 | 0 | 0 | 0 |
| `MixedConifer.las`, 10, 40 | 6,071 | 44 | 0 | 0 | 0 | 0 |
| `Megaplot.las`, 10, 40 | 35,188 | 258 | 4 | 0 | 0 | 0 |
| `Megaplot.las`, 10, 60 | 35,189 | 258 | 4 | 0 | 0 | 0 |

- With 8 threads up to 33 cells of `MixedConifer.las` and 87 of `Megaplot.las`
  have another tree, since the tops are others.
- FX-33 in Python (`spikes/trees/i.py`), from lasR's tops of the raster, gives
  lasR's crowns in every cell of both clouds; with both limits instead of the
  lower one 118 of 6,236 and 975 of 35,886 cells differ. From the tops of FX-30
  it gives the same on `MixedConifer.las`, and 205 other cells on
  `Megaplot.las`.

`svd` with `k` 10 on `MixedConifer.las`, points whose features differ from those
of one chunk, chunks of 50 m: buffer 0 2,181 of 37,657, 1 m 323, 2 m 41, 5 m and
more 1. That point has its tenth and eleventh neighbour equally far. The
formulas of FX-35 in numpy give every one of the ten scalar features within 6 ×
10⁻⁸ relative of lasR's, `f32`, and the normal and the inclination up to the
sign, on the 37,641 points without such a tie.

On `Megaplot.las` the 8 tops of the raster that have no feature lie at the edge:
each of their crowns has cells whose centre is beyond the box of the file
(V383). Of the 4,536 tops of a raster of the four `bcts` tiles a GeoPackage has
4,383 by file and 4,514 in one chunk (V381).

## P4a-3: the crowns of trees

2026-12-24, the machine of 36 processors while other work ran on it, at a load
of some 120: the figures are rough, and the two programs ran one after the
other, not side by side. `crates/lasrust-algo/examples/crowns.rs` makes rasters of
2,000 by 2,000 cells and grows the crowns with `lasrust_algo::crowns::grow`; lasR's
class `LASRregiongrowing` grew them from the same file in the reference image
(`crown_cases time`). Both work on one thread. The least of five runs in
milliseconds, with the default parameters:

| Raster | Trees | Cells in crowns | lasR | lasrust |
|---|---|---|---|---|
| trees 6 cells apart | 111,556 | 3,999,999 | 4,629 | 473 |
| trees 12 cells apart, rough | 27,889 | 3,914,918 | 6,508 | 522 |
| one crown over noise, `max_cr` 10⁶ | 1 | 1,875,880 | not run | 13,588 (one run) |

- The labels of the first two are those of lasR in all 8,000,000 cells.
- lasR goes over every cell of every region in each round. Here a region is left
  out once a round added nothing to it, and a cell once no neighbour of it can
  join.
- The third is no forest, and shows what a hard case costs: one crown over noise
  has a long border for as many rounds as it is wide. The caller can stop it.
  The review of the kernel, on the same busy machine: 3.6 s for such a crown of
  0.72 million cells and 25.6 s for one of 2.87 million, so that the time grows
  as the power 1.4 of the cells, not as their square. `max_cr` bounds it.
- Memory: at most 40 bytes a cell, 104 a crown and 12 a tree (`crowns::bytes`,
  held by a test).

## P4a-2: tops of trees

2026-12-24, the machine of 36 processors, while other work ran on it: a load of
110 to 145. The figures are rough for that; ours were run twice and differed by
up to a third.

The benchmark tile `503379`, 44,847,974 points, as an uncompressed file, every
point counting (`min_height` 0 on heights above the sea). Seconds of the kernel,
FX-30, and of lasR's `local_maximum`, which is what its run took beyond one of
`summarise` (29.6 with one thread, 14.2 with 8):

| `ws` | Threads | lasrust | lasR | Tops, lasrust | lasR |
|---|---|---|---|---|---|
| 3 | 1 | 10.9, 14.8 | 167 | 41,739 | 42,250 |
| 3 | 8 | 3.6, 4.5 | 21 | 41,739 | 42,250 |
| 5 | 1 | 11.6, 13.9 | 128 | 17,525 | 17,675 |
| 5 | 8 | 4.6, 4.2 | 14 | 17,525 | 17,675 |

- lasR has more tops since it asks for an equal height that is a top already
  (OQ-350). That each of ours is one of lasR's is tested on lasR's own two clouds.
- At most 42 bytes a point, most of them while the partition is built.
- A search through all points takes some 0.2 s for one of them, or 100 days for
  all.

```sh
export RAYON_NUM_THREADS=8
cargo run --release -p lasrust-algo --example tops_speed -- t.las 5 0
```

## P4c-3: the memory of outlines and triangles

What `hulls` with `connect` and `triangulate` with `output` take beside the
triangulation, counted by the allocator on 2026-12-24: 2,000 to 300,000 points,
random, on a shaken lattice and in a strip of two rows, with `max_edge` from 0.8
times the spacing up, just above it where most holes are, below 0 and 0.
Coordinates had two decimals. A small form is a test of `lasrust-engine`,
`outlines_take_what_is_counted`, which fails when less is counted than taken.

| What | Measured at most | Counted |
|---|---|---|
| Which triangles a chunk owns | 2.07 bytes a point | 2 |
| The numbers of these triangles, for `triangulate` | 8.07 bytes a point | 8 |
| Making an outline, its places as positions included | 71 bytes a side | 156 |
| An outline as a feature, and its text | 146 bytes a side | 220 |
| A feature of 50,000 triangles, and its text | 26 MB | 36 MB on one thread, more on others |
| The same in a chunk of fewer triangles | 1,144 bytes a point | 1,212 |

The sides of an outline are up to 0.97 a point, most where `max_edge` is just
above the spacing. No plan knows them: they are counted when the triangles are
there. A side counts more than was measured since a coordinate can have 20
characters. A chunk that was planned at 304 MB so took 686 MB at its peak.

## P4-2: a remote query up to the tops of trees

The remote benchmark query (section 2.3 of the plan), from its recording on the
local test server over HTTP: `triangulate` of the ground, `transform_with`,
`rasterize` with `max` at 1 m, and `local_maximum` with `ws` 5 and `min_height`
2, to GeoJSON. The needs of the stages add up to a buffer of 24.5 m, for which the
query asks for no more tiles than without one.

One run each of `lasrust run` with `--threads 8` and `--memory 8G`, release build,
on 2026-12-25. **The machine was busy**: 36 logical CPUs with a load average of
250 to 290. The seconds are recorded and say nothing about the speed: a second
run of the rectangle, at a load average of about 170, took 94 s, with a peak of
2,162 MiB. Its requests, bytes and tops were the same. The peaks here are from
the report of the run, which left its end out until a954c338 (EN-28): they may
be too low and are not to be compared with newer ones.

| Query | Chunks | Requests | Bytes | Tiles asked for again | Peak memory, MiB | Seconds | Tops |
|---|---|---|---|---|---|---|---|
| The rectangle, 58.6 million points | 22 | 1,602 | 390,949,569 | 0 | 2,111 | 217 | 108,531 |
| A circle of 300 m in it | 1 | 249 | 62,605,699 | 0 | 285 | 4.7 | 3,825 |

- Of the requests for the rectangle 1,592 are for tiles, each once: 390,893,192
  bytes, 1.00 times what the query needs, where QR-4 allows 1.05. The other 10,
  56,377 bytes, are for `ept.json` and the hierarchy.
- The tops of the circle are those of the same run on the files of the recording
  without a server. For the rectangle this was not compared.
- lasR was not run beside it.

```sh
cargo test --release -p lasrust-cli --test tops_remote -- --ignored --nocapture \
    --test-threads=1 replay
```

A test that always runs does the same with a circle in a small COPC file, and
holds its requests and bytes to a bound.

## P4-2: the memory of trees and vectors

Whole runs of the stages of phase 4 on a cloud that a program makes, on
2026-12-25 with 3a37c6d4, a release build. 16 million points on 1 km², so 16 on
each square metre: 160,000 at random on 100 by 100 m, among them 400 cones for
trees, and 100 copies of that side by side. **One run each, on a machine that
others kept busy**: 36 logical CPUs with a load average of 80 to 145 before the
runs and 46 after them. No tile was read, and lasR was not run beside it.

```sh
cargo build --release -p lasrust-cli
python3 tools/bench/trees_memory.py target/release/lasrust DIR
```

The script makes the cloud, holds the pipelines and prints this table, in MiB.
"Peak" is the largest resident memory that the system noted of the process, its
end included. The peak in the report, which has the end of a run since 4bc7f4a3
(EN-28), lies within 5 MiB of it.

| Stages | Chunks | Threads | Budget | Plan of the largest chunk | Peak | Peak in the report | Peak / budget |
|---|---|---|---|---|---|---|---|
| Tops of cells, crowns | one | 8 | 8192 | 1019 | 469 | 469 | 6 % |
| Tops of cells, crowns | 200 m | 8 | 1024 | 109 | 482 | 486 | 47 % |
| Tops of cells, crowns | 200 m | 8 | 2048 | 109 | 490 | 495 | 24 % |
| Tops of cells, crowns | 100 m | 4 | 1024 | 59 | 414 | 418 | 40 % |
| Tops of points, crowns | one | 8 | 8192 | 1092 | 783 | 786 | 10 % |
| Tops of points, crowns | 200 m | 8 | 1024 | 122 | 438 | 438 | 43 % |
| Tops of points, crowns | 200 m | 8 | 2048 | 122 | 518 | 523 | 25 % |
| Tops of points, crowns | 100 m | 4 | 1024 | 63 | 368 | 373 | 36 % |
| Metrics around trees | one | 8 | 8192 | 895 | 763 | 763 | 9 % |
| Metrics around trees | 200 m | 8 | 1024 | 108 | 425 | 425 | 42 % |
| Metrics around trees | 200 m | 8 | 2048 | 108 | 487 | 492 | 24 % |
| Metrics around trees | 100 m | 4 | 1024 | 58 | 335 | 338 | 33 % |
| `svd`, `rasterize` | one | 8 | 8192 | 5818 | 3662 | 3662 | 45 % |
| `svd`, `rasterize` | 200 m | 8 | 1024 | 393 | 628 | 633 | 61 % |
| `svd`, `rasterize` | 200 m | 8 | 2048 | 393 | 868 | 873 | 42 % |
| `svd`, `rasterize` | 100 m | 4 | 1024 | 125 | 501 | 506 | 49 % |
| `triangulate`, `hulls` | 200 m | 8 | 2048 | 420 | 649 | 653 | 32 % |
| `triangulate`, `hulls` | 100 m | 8 | 1024 | 335 | 548 | 551 | 54 % |

- Every peak lies below its budget, at 6 to 61 % of it. QR-7 allows 115 %, for
  the four benchmark tiles and a budget of 4 GiB; those were not run here.
- In one chunk the peak is 46 to 85 % of the plan. In squares several chunks are
  in memory at once, and the plan of one is no bound for the process.
- **A run with `hulls` can take more than its plan.** The plan leaves out the
  outline, whose size only the triangles tell (P4c-3). Here the hulls of
  squares of 200 m have no hole. In the survey of the stages, a limit on edges of
  0.3 m that leaves a great many holes took 26 % more than the plan on one
  thread and 33 % on 8.
- The cloud repeats itself and is even, and says nothing about dense strips or
  points far from the others.

## P5b-1: FlatGeobuf

2026-12-24, on a machine that others kept busy, with ten processes for each CPU:
the times are provisional, and a second run at a lower priority took ten times as
long. The memory is not. `spikes/flatgeobuf/run.sh` writes points with one
attribute to a file, with the writer of `lasrust-io` and with the `flatgeobuf` crate
7.2.0, both with the index, each in a process of its own.

```sh
spikes/flatgeobuf/run.sh DIRECTORY             # 10 million points
spikes/flatgeobuf/run.sh DIRECTORY 1000000
```

| Points | Writer | Seconds | Peak, MiB | File |
|---|---|---|---|---|
| 1 million | `lasrust-io` | 2.6 | 61 | 162.7 MB |
| 1 million | the crate | 9.5 | 65 | 146.7 MB |
| 10 million | `lasrust-io` | 69 | 62 | 1,626.7 MB |
| 10 million | the crate | 69 | 636 | 1,466.7 MB |

- The peak of `lasrust-io` does not grow with the features: it sorts within 64 MiB,
  and within 8 MiB for the file of a chunk (IO-70). That of the crate does, since
  it keeps the box of each.
- The file of `lasrust-io` is larger by the 16 bytes that align each of these
  features (IO-70). Its scratch file had 2,040 MB before the end.
- A signal stopped the end of the file of 10 million points after 0.01 s. The
  longest time between two questions whether to go on was 0.8 s in that run.

## P5b-2: `write_lax`

- *The indexes in lasR and LASlib* (2026-12-24, reference image). `write_lax`
  made the indexes of seven files, four LAS and three LAZ, beside them and, for
  the LAZ files, inside too. For each file one rectangle around all points and 24
  rectangles and circles at random were asked of lasR with and without the index,
  and of LASlib's reader with it: 175 regions, and no difference between lasR with
  either index and without one. LASlib finds as many points as lasR, or as a count
  over all points of a LAS file gives. The two are not one in
  `header_bounds_stale.las`, whose header has a wrong box: 77 points lie in the
  first region and LASlib finds them, and lasR finds 64, with an index or not.
- *Memory.* A LAZ file of 59,552,763 points, 322 MB, on 4 threads (release
  build): 27 MiB resident at the peak with the index beside it, and 35 MiB with
  the index inside a new copy. The index has 198 KB. Times were not taken: the
  machine was under load.

## P6-0: the tests of lasR's own front ends

lasR's R tests (`tests/testthat`) and Python tests of the reference commit, run
in the reference image through lasR itself and again through a shim that takes
the JSON which lasR's package writes and gives it to `lasrust run` of 7ff8c2a7
(phase 2b and parts of phase 3), with 2 processors and no network
(`spikes/results/p6-0-bindings.log`; `tools/bindings` has taken the place of the
scripts). The image has no `testthat`, `terra`, `sf` and `pytest`; small
stand-ins replace the first two. A test that fails or is skipped through lasR
itself says nothing and is not counted below.

| | R | Python |
|---|---|---|
| Tests | 302 | 102 |
| Pass through lasR here | 229 | 100 |
| Of these through `lasrust run`: pass, with a run | 64 | 13 |
| Pass, without a run (they only build pipelines) | 37 | 76 |
| Fail: another text of an error | 13 | 5 |
| Fail: a stage that was not there yet | 52 | 3 |
| Fail: R code or R data (`callback`, `aggregate`, a data frame) | 34 | 0 |
| Fail: PCD, `write_vpc` | 13 | 1 |
| Fail: other | 16 | 2 |

The passes without a run say nothing about lasrust, and 17 of the 37 of R ran
lasR's own engine: the shim lets it read points back for `callback`. Warnings of
lasrust are not shown by the shim; 5 of the passing tests would show one. The
review repeated the trial with the same counts, but for one test of PCD that has
the name of a passing one and was counted as it; a build of the same evening,
with more of the stages of phase 3, passes 77. 55 R tests fail through lasR
here, most for want of `sf` and of functions of `terra`, so that the derived
image of D401 has to come before the list of P6c-1.

The other 16 of R, each looked at:

- Known deviations. `classify_with_ipf`: V305, a radius of 2 here gives lasR's
  classes of a radius of 4 to the point. The points of an EPT query: V2. Two
  tests of a VRT against one file: V8, where a cell of two files holds the
  lowest of both, and the VRT shows one. The means of a moving window on two
  files: V42, through `-keep_every_nth`; without the flag every cell is equal.
  The same file given twice (two tests): D73. `.lax` files made while reading:
  V4.
- Not supported by decision: `-drop_random_fraction` (two tests), Drawflow, and
  `write_lax`, which is optional in phase 5 (two tests).
- The bin 0 of a histogram without points is made by lasR's R code, not its
  JSON.
- One message, of the number of threads that decode.
- A query with a buffer and a metric that streams (below). No row named it; D394
  decides it as lasR has it.

The other two of Python: the points of two files over one place, which lasR
counts twice (V13), and a cell of −1, which its test calls questionable and we
refuse.

The rim of a query. `Megaplot.las`, 1 m, a buffer of 10 m; a circle of 10 m and
a rectangle of 20 by 19 m:

| Metric | Circle: cells with data, lasrust and lasR | Values that differ | Rectangle: cells | Values that differ |
|---|---|---|---|---|
| `max` | 281, 295 | 7 | 367, 376 | 11 |
| `min` | 281, 295 | 5 | 367, 376 | 12 |
| `count` | 281, 295 | 17 | 367, 376 | 33 |
| `z_mean` | 295, 295 | 0 | 376, 376 | 0 |

lasR takes all points that it read for every metric. DM-32 gives the metrics
that stream the core points alone, which for files is made good by the
neighbour; a query has none. So `max` and `z_mean` of one run are not of the
same points there, and a buffer even takes three cells from the circle that it
has without one (284 of `max`; the mask of DM-31).

## D436: what glibc keeps of freed memory

`lasrust run` on 2026-12-24 and 25, on 36 logical CPUs at 3.0 GHz under a load of
100 to 450: the memory is what the system reports for the process at its peak;
the times are a sign, and are taken again with the long comparison. Settings ran
in turns. The input of the rows with "in chunks" is a LAS file of 3,000,000
points at random over 200 m, in chunks of 50 m with a buffer of 100, so that each
chunk reads most of it; the others read a quarter of the tile
`..._503379.laz`, in chunks of 125 m where they are loaded.

An allocator that counts found what was allocated at once, whatever the threads:

| Run | Budget | Allocated at most | Held with 1, 4 and 16 threads |
|---|---|---|---|
| `write_las`, in chunks | 300 MiB | 99 MiB | 163, 464, 917 |
| `classify_with_ivf`, in chunks | 600 MiB | 162 MiB | 306, 440, 884 |
| `local_maximum`, in chunks | 600 MiB | 222 MiB | 342, 441, 768 |

The highest of two runs in MiB, as glibc comes and with the arenas of D436:

| Run | Budget | 8 threads | 16 threads | 36 threads |
|---|---|---|---|---|
| `write_las`, in chunks | 300 MiB | 620, 213 | 975, 215 | 1,554, 213 |
| | 600 MiB | 670, 404 | 967, 373 | 1,252, 375 |
| | 1 GiB | 756, 609 | 1,014, 700 | 1,112, 605 |
| | 2 GiB | 1,011, as it comes | 1,365, 1,028 | 1,465, 1,279 |
| | 4 GiB | 1,234, as it comes | 1,555, as it comes | 1,783, 1,516 |
| `classify_with_ivf`, in chunks | 300 MiB | 652, 231 | 914, 236 | 1,390, 235 |
| | 600 MiB | 658, 354 | 928, 375 | 1,285, 338 |
| | 1 GiB | 729, 492 | 930, 475 | 1,407, 494 |
| | 2 GiB | 933, as it comes | 1,113, 844 | 1,597, 841 |
| | 4 GiB | 1,022, as it comes | 1,221, as it comes | 1,461, 1,318 |
| `rasterize`, loaded | 300 MiB | 279, 155 | 369, 156 | 529, 179 |
| | 600 MiB | 352, 289 | 442, 257 | 599, 260 |
| | 1 GiB | 541, 505 | 543, 432 | 673, 376 |
| | 2 GiB | 751, as it comes | 854, 768 | 854, 644 |
| | 4 GiB | 765, as it comes | 960, as it comes | 977, 911 |

The CPU time with these arenas against glibc as it comes, the median of five
pairs, with 16 and with 36 threads:

| Run | 300 MiB | 600 MiB | 1 GiB |
|---|---|---|---|
| `rasterize`, streaming | +4.1, +6.8 % | +3.3, +4.8 % | +3.8, +3.5 % |
| `rasterize`, loaded | +4.1, +5.7 % | +3.6, +4.2 % | +2.9, +3.8 % |
| `local_maximum` | +3.4, +3.3 % | +3.0, +2.8 % | +2.4, +2.9 % |
| `classify_with_ivf` | +3.8, +5.1 % | +3.4, +5.0 % | +3.4, +3.7 % |
| `write_las`, LAZ | +2.0, +3.4 % | +1.5, +2.6 % | +1.2, +1.4 % |

The highest of all 150 pairs was +7.5 %.

The other way is the threshold from which glibc takes a block from the system
and gives it back when it is freed, here 64 KiB (`MALLOC_MMAP_THRESHOLD_`). The
median of two or three pairs with 1, 8 and 36 threads, and the arenas in the same
rounds with 8 and 36:

| Run | Budget | Threshold | Arenas |
|---|---|---|---|
| `rasterize`, streaming | 600 MiB | +7.7, +8.5, +9.3 % | +3.8, +4.6 % |
| `rasterize`, loaded | 600 MiB | +7.7, +7.6, +9.7 % | +2.4, +3.0 % |
| `classify_with_csf` | 600 MiB | +5.3, +5.7, +6.9 % | +2.6, +3.1 % |
| `write_las`, LAZ | 600 MiB | +6.5, +4.5, +4.8 % | +1.3, +2.1 % |
| `write_las`, COPC | 600 MiB | +6.9, +7.2, +5.3 % | +1.3, -1.0 % |
| `write_las`, in chunks | 300 MiB | +37.1, +34.1, +27.3 % | -3.8, -6.5 % |

The last run had 3,900,000 page faults with the threshold, and 76,000 to 828,000
as glibc comes.

A raster in memory is few large blocks, so that a single thread keeps them too.
`load_raster` and `write_cog` of 20,000 by 20,000 cells with a budget of 400 MiB,
three rounds, the threshold here at 128 KiB:

| Setting | 1 thread | CPU time | 8 threads | CPU time |
|---|---|---|---|---|
| As it comes | 404 to 463 MiB | 162 s | 449 to 481 MiB | 164 s |
| Two arenas | as it comes | | 402 to 418 MiB | 163 s |
| Threshold | 293 to 295 MiB | 171 s | 354 to 356 MiB | 174 s |
| Both | | | 354 to 355 MiB | 174 s |

Eight threads that share 2 arenas are what D436 gives them here. A first run with
8 threads as glibc comes, before the rounds, held 556 MiB.

With smaller budgets (D460): `load_raster` of 6,000 by 6,000 cells of noise and
`write_cog`, in MiB, three to eight runs each. The CPU time was 16 to 17 s, and
17 to 18 with the threshold.

| Setting | 8 threads, 200 MiB | 1 thread, 100 MiB |
|---|---|---|
| As it comes | 326 to 348 | 153 to 185 |
| Arenas of D436 | 186 to 217 | 141 to 182 |
| And `malloc_trim` once, after the chunks | 186 to 192 | 137 to 148 |
| And a threshold of 128 KiB | 165 to 183 | 82 to 84 |

Higher thresholds beside the arenas, in one round: the CPU time against glibc as
it comes, with 1 and with 8 threads:

| Run | Budget | Arenas alone | 256 KiB | 1 MiB | 4 MiB |
|---|---|---|---|---|---|
| `load_raster`, COG | 200 MiB | +0.1, +0.7 % | +4.5, -1.0 % | +5.1, +2.2 % | +1.4, -2.1 % |
| `rasterize`, COG | 200 MiB | 0.0, -0.6 % | +19.7, +23.3 % | +22.3, +21.9 % | +1.1, +1.7 % |
| `write_las`, in chunks | 300 MiB | -1.8, +4.0 % | +35.6, +40.4 % | +20.9, +34.0 % | +2.0, +37.6 % |

All figures above are from before the join with phase 6 and D459. After it, three
runs each on 2026-12-25, one codegen unit, as glibc comes and with D436:

| Run | Budget | As it comes | With D436 | CPU time, s |
|---|---|---|---|---|
| `load_raster`, COG, 8 threads | 200 MiB | 299 to 331 | 187 to 218 | 11.0 to 11.7, 11.0 to 11.4 |
| `write_las`, in chunks, 16 threads | 300 MiB | 219 to 251 | 169 to 174 | 20.7 to 21.0, 20.1 to 20.4 |

The second had held 917 to 975 MiB as glibc comes. Its input was made anew by
the same rule, and the program has changed: which of them lowered the figure was
not looked into.

## P6c-1: lasR's own tests

`tools/bindings`: lasR's tests of R and Python with `lasrust run` in the place of
lasR's engine, in a second image with `testthat` 3.2.1, `terra` 1.7-65, `sf`
1.0-15, `httpuv` and `pytest`, 539 MB compressed where the reference image has
510, built in 57 s on top of it. All 406 tests, two files at once with 2
processors, on a machine that did much else (a load of 150 on 36 processors):
308 s through lasR, 214 and 228 s through `lasrust run`. On a runner of GitHub the
step that builds the program and the image and runs them takes 3.8 minutes.
Three runs of the program gave every test the same class and, but for the names
of temporary files and ports, the same text.

The list is that of lasrust at 5a1d9bab, which has trees, outlines, `svd` and
`write_cog`. At 0b81a458, without them, 105 tests passed with a run and 56
waited for a stage; none waits now.

| Class | Tests |
|---|---|
| Pass, with a run of lasrust | 127 |
| Pass without one: the test only makes pipelines | 96 |
| Pass, but lasR alone ran, for `callback` | 20 |
| Pass behind GeoPackage | 17 |
| Another result behind GeoPackage | 12 |
| Not supported by decision: data of R and its code, PCD, `write_vpc` | 54 |
| Another text of an error (D402) | 23 |
| Another result, or another refusal | 35 |
| Skipped, for a gap of the front end | 1 |
| Do not pass through lasR in this image | 21 |

lasrust refuses GeoPackage by decision (IO-61), and 28 of the tests that waited
ask for it. So that their values are seen, such a run is made again with
GeoJSON, of which `sf` makes the file that the test reads. Of the 12 that
differ then, 10 are by the rule for equal tops (V380), among them the crowns of
two trees; one is by `-keep_every_nth` (V42), and one is `hulls` before the
reader (V474).

An error with other words than the test wants does not end a test any more, so
that the errors after it are seen as well. That showed V474, and V63 in
`sampling_pixel` with cells of 0.001.

Of the three tests that make an index with `write_lax` two pass, one of which
has lasR read with it. The third stops at `write_vpc`. Its first part, run alone
on four files of `bcts`: lasR finds the index in each, the same points as before
in each file, and 6,368 in a circle with its buffer, as with its own indexes.

Of those that pass, 25 look at no value of a stage, but that no error comes or
that a file is there; the list names them.

With the stand-ins of P6-0, 75 tests did not pass through lasR. The reasons of
all that differ are in `known.tsv`. In three of them a raster of
`spikefree` on `Megaplot.las` has 8 cells without data that lasR fills. The
outline of the
points runs through the centres of 401 cells, of which lasR leaves 393 empty and
fills these 8, by the triangle that its index names first; here none has a value
(V341, D421). Beside these, 297, 178 and 202 cells of the three tests have
another value, by up to 16 m, since the surface of lasR depends on the order of
the points (V323): 219 change in lasR itself when the points are sorted.

`pit_fill` on a triangulation of the first returns of two tiles gives 88,554
cells without data where the test wants 88,555, and 2,740 of 1.7 million cells
have another value than in lasR. Two runs of lasR differ in 2,446 (V296).

## Rasters across gaps between the points

`lasrust run` before and after the mend, on 2026-12-24, on 8 threads, one run each.
The machine was very busy (a load of 90 to 290 on 36 CPUs): the CPU times are
rough. The file is a COPC of four tiles cut to 1,000,000 points each, about 800
m apart, in one chunk; most of the 1,908 by 1,028 cells of 1 m lie in the gaps.
Each pair of rasters has the same bytes.

| Pipeline | CPU before, s | CPU after, s |
|---|---|---|
| `triangulate` of the ground and `rasterize`, 1 m | 117 | 5.1 |
| `spikefree`, 1 m | 26.2 | 8.4 |
| `spikefree`, 0.5 m | 77.9 | 11.2 |

The time went into the walks to the triangle of each cell. In a gap no triangle
has a corner, and a walk began at the last cell before it that had one, or for
`spikefree` at a vertex beyond the gap, and crossed the long triangles between.
Triangles that a walk goes through for each of 1,000,000 cells, row by row, of
points in four squares, 2.7 of their sides apart:

| Points | Before | After |
|---|---|---|
| 40,000 | 12.6 | 1.4 |
| 640,000 | 123 | 1.9 |
| 2,560,000 | 355 | 2.0 |

- A cell of the grid without a corner of a triangle now has the triangle at its
  middle. Finding them made the grid of 5,119,668 triangles in 0.15 s in place of
  0.09.
- Not remedied: when nearly all points lie on the borders of gaps, as on two
  slanted lines far apart, 179 triangles for each cell among 100,000 points, 263
  before.
- Shapes made by a program, like those of surveys, take less; no real file of a
  road or a power line was measured. They are 5 km long and at 33 degrees to the
  axes, with 200,000 points. For each cell of a raster, row by row: a corridor of
  30 or 40 m, straight, winding or with corners, and two flight lines 200 m wide
  and 0.8 or 3 km apart, 1.4 to 3.0; the edges of a road or three wires alone, 7
  to 10. For each of the points themselves, as `transform_with` asks for them:
  the straight corridor 34 in the order of flight, and the corridors 23 to 42 in
  no order; the edges of the road and the wires about 100 in the order of flight,
  and 190 to 270 in no order.
- `transform_with` over a triangulation, on 2026-12-25: 1,000,000 points in no
  order all over a square of 3.2 km, whose ground, 1,000,000 points more, lies in
  its four corners. The run took 6.2 and 6.3 s of CPU, and 20.5 and 20.7 before.
- 210 clouds at random, most with gaps, points on sides of triangles, a
  `max_edge` or chunks, for each of the two pipelines and for `transform_with`,
  and the corpus cases with these stages: every file had the same bytes before
  and after.

```sh
cargo build --release -p lasrust-algo --example delaunay
target/release/examples/delaunay squares 2560000
python3 tools/bench/survey_shapes.py corridor30 200000 points.xy  # --ordered
target/release/examples/delaunay points.xy
```

## The engine beside lasR (P2a-4h)

The whole engine (`lasrust_engine::run`), with a stage that counts the points,
against lasR's `nothing`, on the four benchmark tiles. One tile and the memory
were measured on 2026-12-25 ("The long comparison on the 9950X3D"), and the numbers
of D214 and OQ-7 on 2026-12-26. **What is marked
"to be measured" still is**, and the figures under "Trials" were taken on a machine that a dozen other jobs
used. They compare variants by units decoded and CPU time, not by wall time.

### How to make it

```sh
sg docker -c 'tools/bench/engine.sh OUT'
```

- `LASRUST_DATA` names the data directory with the tiles, and `OUT` a directory
  that does not exist yet. The tree must have no changes.
- It takes three and a quarter hours, by an estimate from trials, on the machine
  of the other measurements of 2026-12-23; one tile (QR-1, QR-2) and the four tiles
  come first. `PARTS="tile tiles"` runs these alone.
- It needs that machine alone, docker with the image of `tools/reference`, 5 GB
  in `/dev/shm` and 15 GB of memory. While others keep more than half a CPU busy
  it does not begin, nor go on with the next part, and it gives up after ten
  minutes.
- A round counts for a table when neither of its processes was disturbed, by the
  limits of `tools/bench/readers.py`. On one thread a run that waited for
  its CPU counts as disturbed too. The tables say how many of the seven count.
  Fewer than five give no verdict: then the machine was not quiet enough.
- `OUT/tables.md` holds the tables for the places below, `OUT/engine.log` every
  process, and `OUT/replay.log` the replay of the remote query. The log goes to
  `tools/bench/results`.

Before anything is timed the script holds the points against lasR's: how many of
the core and of the buffer, the sums of their coordinates, how many are ground
and, by file, how many each chunk has. By file lasR gives a point on an edge where
two tiles touch to both chunks (V13): 953 of the 195,851,148 points of the four
tiles, too few for a difference in time. `tools/bench/doubled.py` counts them from
the files, and the script expects those and no other.

### One tile: QR-1 and QR-2

Measured on 2026-12-25: "The long comparison on the 9950X3D".

- QR-1, loaded: met, 1.27 to 1.38 times as fast. The readers alone were 1.27 to 1.82 times as
  fast as lasR (P1-11).
- QR-2, X, Y, Z and the classification against all attributes: met, 1.59 to 1.60 loaded
  and 1.54 to 1.59 streaming, on 2026-12-26 (D474): "The tops and the loading again".
- The engine against the readers alone is not measured. In a trial the joining
  of the parts of the loaded tile into one cloud took 0.23 s of 4.8 on 16
  threads.

### Four tiles

Table: to be measured (`tiles`). lasR has an index beside each file for the
buffer, whose making is not in its time; the engine has none. "At once" are three
runs of lasR with `concurrent_files(8)`, the others with `concurrent_points(8)`:
its best over several files is the faster of the two.

### The memory: QR-7

Met, with 2,141 MiB at most ("The long comparison on the 9950X3D"). The highest peak in the trials, with a budget
of 4,096 MiB, was 3,928 MiB: by file, loaded, with a buffer of 20 m and 4
threads, where 3,037 were estimated for the chunks and 256 reserved.

### The numbers of D214 and D242

Measured on 2026-12-26 on the 9950X3D, commit 456427c5, three rounds, no process
disturbed; the log is `9950x3d-numbers.log` in `tools/bench/results`. The four
tiles by a grid of 250 m with a budget of 4 GiB: medians, with the range of the
rounds, and the highest peak.

| Mode | Threads | Chunks for each thread | Memory for points that wait, MiB | Seconds | CPU seconds | Units decoded | Peak, MiB |
|---|---|---|---|---|---|---|---|
| loaded | 4 | **2** | **256** | 16.84 (16.83 to 16.89) | 66.6 | 4,790 | 1,819 |
| loaded | 4 | 4 | 256 | 17.00 (16.97 to 17.01) | 67.1 | 5,167 | 2,093 |
| loaded | 4 | 8 | 256 | 17.05 (17.03 to 17.06) | 67.3 | 5,172 | 2,251 |
| loaded | 4 | 4 | 64 | 17.02 (16.66 to 17.05) | 67.5 | 4,707 | 2,108 |
| loaded | 4 | 4 | 1,024 | 15.63 (15.62 to 15.69) | 61.5 | 4,963 | 2,761 |
| loaded | 16 | **2** | **256** | 4.80 (4.79 to 4.83) | 68.7 | 4,617 | 2,160 |
| loaded | 16 | 4 | 256 | 4.78 (4.73 to 4.78) | 69.3 | 4,633 | 2,136 |
| loaded | 16 | 8 | 256 | 4.80 (4.79 to 4.82) | 68.9 | 4,615 | 2,279 |
| loaded | 16 | 4 | 64 | 5.06 (5.01 to 5.14) | 73.8 | 4,939 | 1,941 |
| loaded | 16 | 4 | 1,024 | 5.06 (5.00 to 5.08) | 71.1 | 5,649 | 2,768 |
| streaming | 4 | **2** | **256** | 16.31 (16.27 to 16.35) | 65.1 | 4,678 | 346 |
| streaming | 4 | 4 | 256 | 16.79 (16.77 to 16.81) | 67.0 | 5,284 | 372 |
| streaming | 4 | 8 | 256 | 14.95 (14.93 to 14.97) | 59.6 | 4,594 | 398 |
| streaming | 4 | 4 | 64 | 18.29 (18.27 to 18.34) | 73.0 | 5,086 | 184 |
| streaming | 4 | 4 | 1,024 | 14.99 (14.79 to 15.06) | 59.8 | 4,861 | 1,138 |
| streaming | 16 | **2** | **256** | 4.00 (3.99 to 4.03) | 62.3 | 4,559 | 570 |
| streaming | 16 | 4 | 256 | 3.95 (3.93 to 3.96) | 61.7 | 4,548 | 569 |
| streaming | 16 | 8 | 256 | 3.95 (3.95 to 3.98) | 61.4 | 4,541 | 567 |
| streaming | 16 | 4 | 64 | 4.50 (4.45 to 4.58) | 70.0 | 4,536 | 357 |
| streaming | 16 | 4 | 1,024 | 3.83 (3.80 to 3.85) | 60.1 | 4,236 | 1,273 |

In bold what is built. Both numbers stay (D468), by the rule that OQ-219 had set
before:

- Four chunks for each thread are slower than two on 4 threads, by 1 % loaded and
  3 % streaming. On 16 they gain 1 % at most.
- 1,024 MiB beside 256, with four chunks for each thread: streaming it is 11 % faster
  on 4 threads and 3 % on 16, with 2.2 to 3.1 times the peak. Loaded it is 8 %
  faster on 4 threads and 6 % slower on 16.
- Eight chunks for each thread gain 8 % streaming on 4 threads, and 1 % at most elsewhere.
- 1,024 MiB is a quarter of this budget. The eighth of option (c), 512 MiB, was
  not run, nor 1,024 MiB with two chunks for each thread.

### The most points of a piece: OQ-7

Measured on 2026-12-26 in the same run. The four tiles as one COPC file, by file, so
that its one chunk is cut into pieces of at most 2, 8 (as built) or 32 million
points, on 4 and 16 threads with a budget of 4 GiB: a DTM, which has one
triangulation for each piece, and the noise of `classify_with_sor` with a raster
of the rest. The stages run, by the example `split` of `lasrust-engine`: no option
of `lasrust` sets the number. PDAL makes the file, which holds each point once,
195,851,148 in all.

| Stage | Threads | Most points, millions | Pieces | Seconds | CPU seconds | Peak, MiB |
|---|---|---|---|---|---|---|
| DTM | 4 | 2 | 253 | 18.09 (18.07 to 18.32) | 69.3 | 981 |
| DTM | 4 | **8** | 64 | 18.11 (17.81 to 18.93) | 64.5 | 1,724 |
| DTM | 4 | 32 | 16 | 21.01 (20.99 to 21.34) | 63.4 | 1,729 |
| DTM | 16 | 2 | 253 | 7.73 (7.23 to 8.18) | 76.7 | 1,546 |
| DTM | 16 | **8** | 64 | 8.50 (7.85 to 9.35) | 70.3 | 2,050 |
| DTM | 16 | 32 | 16 | 15.93 (14.71 to 16.38) | 67.9 | 1,733 |
| noise | 4 | 2 | 253 | 52.46 (52.42 to 52.54) | 199.6 | 854 |
| noise | 4 | **8** | 64 | 46.24 (46.20 to 46.57) | 180.4 | 1,641 |
| noise | 4 | 32 | 16 | 43.88 (43.76 to 44.45) | 173.3 | 2,958 |
| noise | 16 | 2 | 253 | 17.93 (17.92 to 18.05) | 213.0 | 1,624 |
| noise | 16 | **8** | 64 | 15.45 (15.43 to 16.17) | 193.9 | 2,205 |
| noise | 16 | 32 | 16 | 14.51 (14.13 to 14.69) | 188.3 | 2,658 |

8 million stays (D467). With 32 the noise takes 5 to 6 % less time, but the DTM 16 % more
on 4 threads and 87 % more on 16, and the peak of the noise rises by up to 80 %. With 2
the noise takes 13 to 16 % more, and the ranges of the DTM overlap those of 8 million.
Every peak is below the budget.

A trial on four squares of a million points each, which lie 800 m apart, cannot
stand for it. In one piece their DTM took 110 s of CPU, and 2.2 s without the
raster; in four pieces 5 s with it. The raster has 1.9 million cells, most of
them in the gaps, where the triangles are long and thin: the walk to the
triangle of a cell is long there, some 0.1 ms, as `Locator` of `lasrust-algo` says
of itself. That was before the walk across gaps was mended ("Rasters across gaps
between the points").

### Small chunks, small files, and a chunk beyond the budget

Tables: to be measured (`fine`, `small`, `beyond`).

### QR-4 through the engine

The recording of the remote benchmark query from the local test server, 8
threads, chunks with 20 m of buffer, counted on 2026-12-24. The counts do not
depend on the load of the machine. "16 MiB" bounds the tiles that chunks share,
with nothing for points that wait and one chunk after the other: which tiles are
dropped then depends on the order in which they arrive.

| Chunks | Mode | Memory for tiles | Requests for tiles | Bytes | Of the requests, again | Tiles decoded |
|---|---|---|---|---|---|---|
| 1 | streaming | default | 1,592 | 390,893,192 (+0.0 %) | 0 | 1,592 |
| 4 | streaming | default | 1,592 | 390,893,192 (+0.0 %) | 0 | 1,592 |
| 16 | streaming | default | 1,592 | 390,893,192 (+0.0 %) | 0 | 1,592 |
| 64 | streaming | default | 1,592 | 390,893,192 (+0.0 %) | 0 | 1,592 |
| 4 | loaded | default | 1,592 | 390,893,192 (+0.0 %) | 0 | 1,592 |
| 16 | loaded | default | 1,592 | 390,893,192 (+0.0 %) | 0 | 1,592 |
| 64 | loaded | default | 1,592 | 390,893,192 (+0.0 %) | 0 | 1,592 |
| 4 | streaming | 16 MiB, one chunk at a time | 1,614 | 397,095,092 (+1.6 %) | 22 | 1,753 |
| 16 | streaming | 16 MiB, one chunk at a time | 1,612 | 397,193,006 (+1.6 %) | 20 | 1,986 |
| 64 | streaming | 16 MiB, one chunk at a time | 1,862 | 453,795,889 (+16.1 %) | 270 | 3,032 |
| 4 | loaded | 16 MiB, one chunk at a time | 1,614 | 397,095,092 (+1.6 %) | 22 | 1,753 |
| 16 | loaded | 16 MiB, one chunk at a time | 1,613 | 397,182,820 (+1.6 %) | 21 | 1,986 |
| 64 | loaded | 16 MiB, one chunk at a time | 1,862 | 453,803,022 (+16.1 %) | 270 | 3,032 |

- At the default limits each tile is asked for once and decoded once, as QR-4
  and IO-12 ask.
- What is asked for again is counted as such: the requests that the server saw
  beyond the first of each tile are those that the counter gives.
- With 16 MiB each chunk decodes its tiles itself. The requests are nearly those
  of the reads alone (P2a-4e): 22, 22 and 282 again.
- Up to 16 chunks at once, with the same 16 MiB, asked for no tile again: those
  that run together take a tile before it is dropped.

```sh
cargo test --release -p lasrust-engine --test runs -- --ignored --nocapture replay
```

### Trials

Units decoded and CPU time, 4 threads on 4 CPUs, budget of 4 GiB where no other
is named. The tiles hold 3,919 units. "Before" is the engine of P2a-4f.

| Four tiles | Units before | CPU s | Units now | X and Y first | CPU s |
|---|---|---|---|---|---|
| By file, buffer 20 m, streaming | 4,992 | 180 | 3,919 | 0 | 152 |
| By file, buffer 20 m, loaded | 7,208 | 260 | 4,094 | 2,855 | 192 to 207 |
| Grid of 250 m, buffer 10 m, streaming | 7,192 | 287 | 4,278 | 3,215 | 177 to 199 |
| Grid of 250 m, buffer 10 m, loaded | 7,179 | 293 | 4,245 | 3,189 | 193 to 244 |
| Squares of 20 m, buffer 5 m, streaming, 1 GiB | 10,281 | 469 | 6,458 | 4,743 | 403 |

- "Before" of the last row is the present engine without a look; both ran side by
  side, on 4 CPUs each.
- One run each. The CPU time of a run grows with the load of the machine, since
  two threads share a core. Where two are given, the lower is of a build that
  differed in when it stops looking (OQ-220), at a lower load; the first row is
  of a build before the look.

What a look at X and Y costs, as a part of decoding, on one thread, the best of
five:

| File | Point format | Of all attributes | Of X, Y, Z and classification |
|---|---|---|---|
| a benchmark tile | 6 | 0.40 | 0.69 |
| the same, converted, without colours | 7 | 0.44 | 0.70 |
| the same, converted, without colours | 8 | 0.42 | 0.71 |
| a node of 20,250 points | 7 | 0.47 | 0.67 |
| `bcts_1.laz` | 1 | no look: X and Y are not stored apart | |

What it gives, CPU time of a query on one thread as a part of that without a look,
which was measured beside it. In the mixed file every piece lies everywhere, so
that no look spares anything. "Every piece" is a trial that never stops looking.
The tile has 905 pieces and was run once, the mixed file 50, the median of three
runs, and of seven as built.

| File | Query | Attributes | Every piece | As built |
|---|---|---|---|---|
| tile | 2 % | all | 0.56 | 0.64 |
| tile | 2 % | few | 0.83 | 0.85 |
| tile | 35 % | all | 0.85 | 0.78 |
| tile | 35 % | few | 1.13 | 0.99 |
| mixed | 2 % | all | 1.41 | 1.06 |
| mixed | 2 % | few | 1.69 | 1.12 |
| mixed | 35 % | all | 1.36 | 1.07 |
| mixed | 35 % | few | 1.68 | 1.13 |

- A chunk beyond its budget: 10 million points loaded as one chunk on 4 threads
  with a budget of 300 MiB took 7.8 s with one unit in work at once and 2.4 s as
  built, with peaks of 631 and 633 MiB.

## The long comparison: what to run, and in which order

For who runs it, on a machine of their own. **Nothing here starts by itself**:
each step is a command given by hand. All figures of record before 2026-12-25 were taken on
the server of P1-11, or in phase 0 on a desktop. Figures of two machines do not
mix: every table names its machine, and what a table of 0.1.0 needs is measured
anew.

The machine needs 17 logical CPUs, 24 GB of memory available, 6 GB free in
`/dev/shm`, on the disk 10 GB for the builds and for what is written, 3 GB for
the data and 3 GB for the three images, Docker with control groups of version 2,
Rust, a C compiler, Python 3.11, `curl` and `git`. Nothing in the scripts is of
one machine: the CPUs and their order, the memory and the budgets come from what
the system says. Of cores in two groups with a cache each, up to 8 threads run
on the group with the larger one, for both programs. The 16 threads and the 4
GiB are those of the targets (QR-1, QR-5 to QR-7).

Under WSL a system has half of the memory of Windows: of 64 GB that is enough,
but close for the octree file. `memory=56GB` under `[wsl2]` in `.wslconfig`
gives it more. Keep the repository and the data in the file system of Linux and
not under `/mnt`. What Windows does meanwhile cannot be seen from there, so that
no round is thrown away for it. A plain Linux is the better witness.

The commands are given from the root of the repository. What they write goes
outside it, since the scripts refuse a tree with changes. They are for a user
who may use Docker; where that is by a group that the shell is not in yet, each
stands in `sg docker -c '…'`.

**Each time you open a shell**, on another day too, this comes first. The scripts
refuse to begin without it, and when a setting is left that takes the verdicts
away:

```sh
export LASRUST_DATA=DIRECTORY            # on a local disk, a whole path
export RUNS=$LASRUST_DATA/runs && mkdir -p "$RUNS"
unset CPUS ROUNDS PASSES TRIAL
```

Steps 1 and 2, once. What is there already is not fetched or built again:

```sh
python3 tools/data/fetch.py --group benchmark
python3 tools/data/fetch.py --group replay
tools/reference/build.sh && tools/bench/lasr-ept/build.sh
tools/bench/lasr-copc/build.sh
python3 tools/bench/machine.py check exits readers copc
```

Step 3, the trial. **Go on only when nothing in it is red**:

```sh
python3 tools/bench/engine.py cut "$RUNS/cut"
CPUS=$(python3 tools/bench/machine.py cpus 8) ROUNDS=0 NO_REPLAY=1 \
    PARTS="tile tiles" tools/bench/engine.sh "$RUNS/trial-check" "$RUNS/cut"
CPUS=$(python3 tools/bench/machine.py cpus 8) TRIAL=1 ROUNDS=1 PASSES=1 \
    OFFLINE=1 CHECKED=$RUNS/trial-check/engine.log \
    PIECES="exits readers copc copc-orders" \
    tools/bench/night.sh "$RUNS/trial" "$RUNS/cut"
```

Step 4, whatever else runs:

```sh
CPUS=$(python3 tools/bench/machine.py cpus 8) ROUNDS=0 NO_REPLAY=1 \
    PARTS="tile tiles" tools/bench/engine.sh "$RUNS/check"
```

Step 5, on the machine that stands still:

```sh
CHECKED=$RUNS/check/engine.log tools/bench/night.sh "$RUNS/exits"
python3 tools/bench/machine.py show | tee "$RUNS/tops-remote.txt"
cargo test --release -p lasrust-cli --test tops_remote -- --ignored --nocapture \
    --test-threads=1 replay 2>&1 | tee -a "$RUNS/tops-remote.txt"
```

Step 6, on the machine that stands still:

```sh
PIECES=readers tools/bench/night.sh "$RUNS/readers"
```

A step or a piece that was stopped **begins anew**: what it had measured stays to
be read, but does not count for the next run. The lengths say what that costs.

| Step | What | Length, estimated |
|---|---|---|
| 1 | The tiles, 1 GB, the recording of the remote query, 391 MB, and three images, once. `lasr-copc` is lasR's branch `copc-stack` at 4c33c16a, for step 8, and takes 4 min of them | the download, and 15 min. After a stop only what was not finished |
| 2 | `check`: names all that is missing, measures nothing. It also begins and ends each script without its measurements, and looks into the images | 4 min at most, a guess |
| 3 | **The trial on cut tiles, first of all.** Before 2026-12-25 `night.sh` had not run from end to end, nor had its pieces of steps 5, 6 and 8. Look at `$RUNS/trial/*/tables.md`: every part has its rows, and every verdict says "not judged". For COPC the column "The points of the tile" says "yes", but for lasR v0.23, where "no" may be right (V29). **If anything is red, FAILED, GIVEN UP, missing or otherwise, stop here and send the whole output and `$RUNS/trial`** | 10 min of builds, and some 20, a guess; anew after a stop, with another name than `cut`, `trial-check` and `trial` or without these directories |
| 4 | The comparison of the points, for steps 5 and 7. It holds as long as the code is the same: a commit of logs or documents does not void it, any other does | 45 min, anew after a stop |
| 5 | **All that the exits of the phases 2a to 4 ask for**: QR-1, QR-2, QR-3, QR-5, QR-6, QR-7, the DTM, the tree tops; and, by the last command, the time from the remote query to tree tops | 2 h 30 min, **all of it anew after a stop**; and some minutes for the last command alone |
| 6 | The readers alone, as in P1-11 | 1 h 25 min, anew after a stop |
| 7 | What no exit asks for, each on any other day: `PIECES=` `tiles` 35 min (with `CHECKED`), `raster` 1 h 40 min, `surfaces` 35 min, `terrain` 1 h 10 min, `rest` 35 min, `second` 5 min, `hosts` 1 h 40 min | 6 h 20 min in all; each piece anew after a stop, those that had ended not |
| 8 | COPC files beside lasR (D370): `PIECES="copc copc-orders"` | 1 h 40 min and 1 h 30 min, each anew after a stop |
| 9 | `numbers`, with the octree file: see below. Run on the 9950X3D on 2026-12-26 | 10 min, and 1 h 20 min, each anew after a stop; on the 9950X3D 1 min and 25 min |
| 10 | Optional, and nothing that 0.1.0 needs: the threads of `classify_with_csf` that sleep while they wait. Only on the branch `csf-threads`: see below | 10 min, a guess, anew after a stop |

The lengths are for the server of P1-11 and were computed, not measured, but for
step 6. A desktop with a higher clock should need less. The remote query takes
as long as its network does: 391 MB with `lasrust` and some 570 MB with lasR, five
times each. On a line of 100 Mbit/s one takes more than half a minute, and one
of 80 s or more leaves a row of QR-5 "not known".

The octree file of step 9 **needs 25 GB of memory**; the command looks for 27 GB
before it begins, and `machine.py check octree` does so alone:

```sh
python3 tools/bench/engine.py octree "$RUNS/four.copc.laz"
PIECES=numbers OCTREE=$RUNS/four.copc.laz tools/bench/night.sh "$RUNS/numbers"
```

Step 10 decides whether the branch `csf-threads` is merged: whether its threads
gain or lose on a quiet machine. The script is in no other branch. When `git
fetch` says that the branch is not there, leave this step out. The script needs
the history: after a shallow clone, `git fetch --unshallow` first. Nothing else
should run meanwhile:

```sh
git fetch origin csf-threads
git worktree add --detach ../csf-threads FETCH_HEAD
(cd ../csf-threads && python3 tools/bench/csf_threads.py)
```

It runs on Linux and in WSL 2, and needs no lasR, no Docker and no tiles. It
keeps nothing: what is wanted of it is all that the screen shows from the line
with the processors and the load to the end. After Ctrl-C it still gives the
table of the pairs that are done.

**To stop**: Ctrl-C, at any point. What was measured until then stays, processes
and containers end, `/dev/shm` is freed within seconds, and the last line of
`night.sh` and of the scripts says how to go on. After a stop of any other
command, give it again. A closed terminal or a lost connection does not do that
and can leave a container running up to its limit of 55 minutes, so start a run
of hours in `tmux` or `screen`, also over ssh and in WSL.

**Where the results land**: in `tables.md` of each piece below the directory
that was named, as `$RUNS/exits/exits-program/tables.md`, and the raw log beside
it; `machine.txt` names the machine. The time to tree tops is in
`$RUNS/tops-remote.txt`, below a line that names it too. The last lines on the
screen say how each piece ended. For the record the logs go to
`tools/bench/results`, and the tables into a section of their own in this file,
with the name of the machine in its title.

What of phase 1 a table of 0.1.0 needs, and where it is measured anew:

| Figure | Taken on | Measured anew by | Length |
|---|---|---|---|
| QR-1, QR-2 of the whole engine | the 9950X3D | step 5 | in its 2 h 30 min |
| QR-1, QR-2 of the readers alone (P1-11) | the 9950X3D | step 6 | 1 h 25 min |
| lasR's best time of the remote query, 157.5 s; 154.7 on the desktop of phase 0 (P0-6) | the 9950X3D | step 5, in turn with `lasrust` | in its 2 h 30 min |
| QR-4 (P2a-4e) | the server | no need: it counts requests and bytes, and no time | none |
| The size of a batch (P1-11), the decoder of phase 0 | the server | no table of 0.1.0 needs them; `PARTS="setup batches"` and `PARTS="setup decoder"` of `readers.sh` | 5 and 20 min |
| The limit of requests in flight and the headers of catalogs (P1-5c, P1-9) | the server, on its network | `hosts` | 1 h 40 min |

## The night of the measurements (P2a-4h, P2b-4 and P3-2)

What is still to be measured on a quiet machine, now that the stages of phases
3 and 4 are there, so that lasR runs once for all. `exits`, `readers`, `copc` and
`copc-orders` were measured on 2026-12-25 ("The long comparison on the 9950X3D"),
the other pieces not. Before that the scripts ran on tiles cut to a million points each, on a machine that
others used, and with a remote query of 2 MB.

The commands, in their order, are in the section before this one.

Without `PIECES` it runs `exits` alone, which has all that the exits of the
phases 2a to 4 ask for. Each piece can run alone, when the machine is free for
so long.

**Before 2026-12-25 no case had run on a whole tile**, but for lasR's check of the points. On
cut tiles, on CPUs that others used, each has run once but `normalize`,
`heights-tiles`, `tops` and `canopy-tops`, whose stages came later. No
log of such a run can have a verdict, so "yes" and "no" were seen on made logs
alone.

What `exits` measures:

| Row | For | Length, estimated |
|---|---|---|
| all: checks and builds | what is missing is said here | 10 min |
| the raster of the four tiles on 1 and 16 threads, lasR with each strategy | 2b: QR-3, QR-6 | 40 min |
| the peak with 4 GiB on 16 threads: the raster, also with LAZ files, and the loaded and streaming runs of the engine | 2b: QR-7 | 15 min |
| the remote query, five times | 2b: QR-5 | 20 min |
| the DTM on 1 and 8 threads, in one chunk and in chunks | 3 | 15 min |
| tree tops on 1 and 8 threads, from the points and from the ground on | 4 | 20 min, a guess |
| one tile through the engine, on 1, 4, 8 and 16 threads | 2a: QR-1, QR-2 | 20 min |

What no exit asks for:

| Piece | Script, parts | For | Length, estimated |
|---|---|---|---|
| `readers` | `readers.sh`: `series`, `paired` | QR-1, QR-2, the readers alone (P1-11) | 1 h 25 min |
| `tiles` | `engine.sh`: `tiles`; needs `CHECKED` too | the engine over four tiles | 35 min |
| `raster` | `whole.sh`: `raster` on 8 threads, then on 1 and 16 with LAZ files | QR-3, QR-6 | 1 h 40 min |
| `surfaces` | `terrain_time.sh`: `surfaces`, `ground`, `noise`, three rounds on 1 and 8 threads | the stages beside lasR | 35 min |
| `terrain` | `terrain_time.sh`: `tiles` | the terrain in chunks | 1 h 10 min |
| `copc` | `copc.sh`: `tile`; needs the image of `lasr-copc` | D370: a COPC file of a tile, on 1, 8 and 16 threads | 1 h 40 min |
| `copc-orders` | `copc.sh`: `orders`; the same image | D370: the tile shuffled and sorted by GPS time, on 1 and 8 | 1 h 30 min |
| `numbers` | `engine.sh`: `most`, `split`, three rounds; needs `OCTREE` | D214 (OQ-219), OQ-7 | 1 h 20 min, and 10 min before for the file |
| `rest` | `engine.sh`: `fine`, `beyond`, `small`, `look` | D242 | 35 min |
| `second` | `whole.sh`: `second` | OQ-6 | 5 min |
| `hosts` | `hosts.py`: `headers`, `slow`, `stops`, `absent`, `long`; no quiet machine | OQ-6, both hosts | 1 h 40 min |

The lengths follow from the CPU time on cut tiles, times 0.65: what one thread
took to load a tile on the server of P1-11 when it was quiet, over what the cut
tiles gave on the busy one. They may be off by a quarter.

- **When a part ends**: `raster`, `dtm`, `trees` and `tile` end when in five
  rounds no process was disturbed, after seven at the latest. A row with fewer
  than five rounds that count has no verdict, nor has QR-5 or QR-7 with fewer
  than five runs.
- **When a round is thrown away** was written down in `tools/bench/readers.py`
  on 2026-12-23, before anything was measured with it, and looks at no time
  beside others': more than 0.25 CPUs busy with other work, and 0.01 more for
  each thread; more than 0.5 % of a CPU taken by the hypervisor; or, on one
  thread, more than 0.5 % of the time spent waiting for a CPU. The tables say in
  how many rounds that was so, and which of the three it was. No peak and no
  remote run is left out for it.
- **The points are compared beforehand**, since nothing is timed. `exits` and
  `tiles` do not begin without the log of that, or when it is of other code,
  of other tiles, of a tree with changes or not whole. That comparison passed on
  2026-12-24, for an earlier commit.
- **A stage that is not there yet** is left out by `terrain_time.sh`, which its
  tables and the last lines say.
- **In no piece**: the time from the remote benchmark to tree tops (P4-2), which
  is taken again on a quiet machine, by the ignored test of `tops_remote.rs`, with
  the last command of step 5. Its peak, from the report, then has the end
  of the run in it.
- **What hangs**: a process that takes 55 minutes is ended and its part given
  up, which the tables say; the next part begins. When docker starts no
  container within three minutes, the parts that need it are given up at once.
- **Idle**: the whole machine, from the first part to the last. Each part waits
  up to ten minutes while others keep more than half a CPU busy, then ends its
  script; the next is still begun. The remote query also needs a network that
  nothing else uses.
- **The machine**: `night.sh` begins with `machine.py check`, which names all
  that is missing before anything is built, looks for ten seconds whether the
  machine stands still, and tries in a container what a Docker of another kind
  lacks: that it sees the tiles and counts the CPU time of lasR. A comparison of
  the points that was made on another machine is refused.
- **Memory and disk**: 6 GB in `/dev/shm`, or in the directory `WORK_IN`, freed
  at the end, and 24 GB of memory available, that among them. On disk the logs,
  a few MB, and 5 GB for `target` when nothing is built yet, 4 GB for what the
  pieces `copc` write, and some 3 GB for the three images, which share most of it.
- **Network**: `exits` fetches 4.8 GB from the bucket of the USGS, five times
  391 MB with `lasrust` and some 570 MB with lasR (P0-6), but for what is asked
  again. `second` fetches five times some 400 MB from that of NOAA, and
  `hosts.py` up to 1.35 GB from each, of which the size of the tiles decides
  half.
- The tree must have no changes, and `OUT` must not exist. What came out is in
  `tables.md` in the directory of each piece in `OUT`; the logs go to
  `tools/bench/results`.

### How the program is held against lasR

- Of `lasrust run` the whole process is timed, of lasR `exec()` alone, after one
  over a small file. Both have the tiles in memory and write there.
- **lasR on one CPU more**: with N workers it has its main thread beside them.
  Everything with a target also runs on N + 1 CPUs, as in P1-11, where that made
  1.70 of 1.82 at 16 threads, and the faster of the two is what `lasrust` is held
  against. The remote query alone runs in turn on 17 CPUs and on 16, not on both
  in each round, to spare the public server 2.9 GB: lasR's best run of the five
  is held against `lasrust`, and there must be one of each.
- **No verdict without a comparison that passed**: QR-1 and the engine's QR-7
  need the points of both to be the same, QR-3, QR-6 and the program's QR-7 the
  cells, and the DTM the tolerance of the exit of phase 3; rasters without a
  cell prove nothing. What also writes LAZ files needs their points to be those
  of the tiles, by their number and the sum of a hash of every record, and not
  those of lasR's files, which have the points on the edges twice (V13). Nor is
  there one for a trial on CPUs that were given, for fewer than five rounds that
  count or five runs of QR-7, for a missing run on one CPU more, or when a peak
  or the requests of a run are not known. A log that was added to another is
  refused; the tables say which it was, and `tools/bench/test_tables.py` tries
  each on logs with one thing wrong.
- **A peak is the system's** for both programs: the most memory that the process
  had resident until its end, of lasR until the end of its run. No table of
  these scripts takes it from the report of `lasrust`. Before a954c338 the report
  left out the end of a run (EN-28), so that its figures are too low for a run
  that writes a COG, and may be for others that write files at their end. "At
  most" stands before a figure that is no more than what the script held that
  began the process, and nothing is judged by it.
- **A peak counts** whatever disturbed its round. That of lasR includes R, some
  100 MiB before anything runs, and is held against `lasrust` with and without it.
- Every second round runs in the opposite order.
- **The compression of rasters is not the same**: `lasrust` writes Deflate at level
  6, lasR ZSTD at level 9, which its code fixes. The log has the size of both
  files and the CPU time that GDAL takes to write the same cells in each way, and
  the tables what part of a run that is. For 4 million cells it was 0.46 s with
  Deflate and 0.55 s with ZSTD, by the review; on cut tiles, 85,253 cells in a
  larger raster, 0.13 and 0.08 s.
- **QR-3**: "lasR's best strategy" is the fastest of `concurrent_points(n)`,
  `concurrent_files(n)`, with whole tiles and with chunks of 500 m, and, with
  four files, `nested(4, n / 4)` for the same number of threads, and
  `sequential()` for one. The peak is held against that of the same strategy.
- **QR-6**: the speed-up of the raster, and of the raster with `write_las` to
  one LAZ file for each tile, over that of `examples/compute.rs` of
  `lasrust-engine` in the same round: a loop on 8 KiB for each thread, which waits
  for nothing.
- **QR-5**: `lasrust run --threads 16` at default settings, five times, each
  followed by lasR's branch `parallel-ept-acquisition` with
  `concurrent_files(16)`, whose best time was 154.7 s on the machine of P0-6.
  The report gives the requests and the retries. It does not give the longest
  attempt: a run that is over within 80 s, the least that IO-8 allows an attempt
  before its body, had none beyond the bounds; of a longer run the table says
  "not known" (OQ-345).
- lasR's branch is commit `67b1cb14` of its public repository, the head of its
  pull request 313, version 0.22.0. The image of `tools/reference` has v0.23
  alone, which fetches one tile after the other and took 3,662 s at `d106d8a4`.
  `tools/bench/lasr-ept` builds the branch on top of that image, in a library of
  its own, and the log names the version and the commit that ran.

### The terrain stages beside lasR

`tools/bench/terrain_time.py` runs the same JSON with both programs, but for the
last two cases over one file in one chunk, on 1 and 8 threads, lasR with
`concurrent_points(n)`.

| Case | File | Ends in |
|---|---|---|
| `dtm`: the ground triangulated, a raster of 1 m | a tile, 45 million points | GeoTIFF |
| `tops`: `local_maximum` of 5 m on the points | a tile | GeoJSON |
| `canopy-tops`: the same on a `max` raster of 1 m of the heights above the ground | a tile | GeoJSON |
| `normalize`: heights above the ground | 500 by 500 m of it, some 10 million | `summarise` |
| `pit_fill`: a `max` raster of 0.5 m, its pits filled | the same | GeoTIFF |
| `spikefree` of 0.5 m | 300 by 300 m of it, some 4 million | GeoTIFF |
| `csf`: `classify_with_csf` | 500 by 500 m | `summarise` |
| `ptd`: `classify_with_ptd` | 300 by 300 m | `summarise` |
| `sor`, `ipf`: `classify_with_sor`, `classify_with_ipf` | 500 by 500 m | `summarise` |
| `ivf`, `voxels`: `classify_with_ivf`, `sampling_voxel` | a tile | `summarise` |
| `dtm-tiles`: `dtm` in chunks of 500 m with 25 m of buffer | the four tiles | GeoTIFF |
| `heights-tiles`: heights above the ground in such chunks | the four tiles | LAZ |

- Only `dtm` has a target: no more time than lasR on 1 and 8 threads, by the
  exit of phase 3, and no more memory, by QR-3. On 8 threads both also run it in
  chunks of 250 m, lasR with `concurrent_files(8)`, and the faster way of `lasrust`
  decides beside the fastest of lasR's. All four stand in the table. When the
  pipeline that a user writes first, the whole tile in one chunk, is slower than
  lasR's fastest, a sentence below the verdict says so. Of the others the tables
  give the time, the CPU time and the peak beside lasR's.
- `tops` and `canopy-tops` have the target of the exit of phase 4, the same for
  time. It needs every top to be one of lasR's, by its place, and at most 1 in 100
  of lasR's to be missing. That bound is the script's: the exit names counts for
  its own clouds, from 0 to 1.1 in 100, and none for a tile.
- `summarise` costs little and gives the points of each class. Reading alone
  with it is timed beside, so that the stage's own time can be told: QR-1 and
  QR-2 are measured by the piece `engine`.
- The smaller files are for the stages that take lasR long. On 200 by 200 m, one
  thread, `spikefree` took it 19 s and `classify_with_ptd` 13 (P3-0).
- In the first round, on one thread, the cells of the rasters and the points of
  each class are held side by side, to see that both did the same work. In a
  trial on 730,000 points the classes of `classify_with_sor` and
  `classify_with_csf` were the same in number. Point by point:
  - `classify_with_ipf`: one point differs. It has six neighbours within 1 m,
    and a seventh at exactly 1 m, which lasR counts and D290 does not.
  - `classify_with_ptd`, on 425,858 points: 51 differ, 39 of them in whether
    they are vertices and 12 in whether a vertex is ground or an outlier, though
    the numbers by class are only 1 to 3 apart. With the places made 20 times
    finer, at random within half a step, so that almost no point lies on a side
    of a triangle (V344), 3, 2 and 6 differ in three trials. One of these is the
    same point each time, ground here and not for lasR, as V335 has it for the
    first seed; the others are not traced one by one, and V322 is what is known
    to be left.
- The four tiles run on 8 threads in five rounds and on one in two. Their stages
  need 21 m of buffer: with 25 neither program takes another (V370).
- A trial on 2026-12-24, on strips of 27 by 716 m cut from the tiles, one thread:

  | Case | Cells | Off by more than 1 mm | At most |
  |---|---|---|---|
  | `dtm`, in one chunk and in chunks | 20,040 | 7 | 7 mm |
  | `dtm-tiles` | 105,761 | 20 | 41 mm |
  | `pit_fill` | 52,378 | 0 | 0 |
  | `spikefree` | 33,000 | 185 | 25 m |

  The strip of `dtm` is outside the tolerance of the exit, which allows 4 cells
  there; three runs of lasR differ from each other in 1, 2 and 3 of its cells, by
  up to 6 mm. Of `spikefree`, 181 cells differ by more than 10⁻⁵, 5.5 in 1,000,
  where the exit allows 5 on its clouds; lasR repeats itself. Neither is a cloud
  that the exit names. V296, V329, V323 and V341 may explain them; no cell was
  traced.
- One round on 8 busy CPUs, which decides nothing: `lasrust` in one chunk took 1.23
  times as long as lasR in chunks, and in chunks 0.72 times.

### COPC files beside lasR (D370)

`tools/bench/copc.py` has both programs write one COPC file of the first
benchmark tile, 45 million points, in one chunk. `lasrust` has a budget of 600 MB.

- lasR has two writers. **The one that D370 means** is the experimental writer
  of its branch `copc-stack` at 4c33c16a, whose rule for the octree `lasrust`
  follows (IO-63); it is in no release, and `tools/bench/lasr-copc` builds it.
  That of v0.23, which users have, runs beside it over the tile as it is and
  gets no verdict: it samples with a denser grid, so that its nodes are not the
  same. Each runs with its own defaults.
- **The target**: no more time than the branch, on each number of threads and in
  each of the three orders of the points. The table also has the CPU time, the
  peak and the size of the file, which decide nothing.
- **No verdict without the points**: each file has to be COPC and to hold every
  point of the tile once, by their number and the sum of a hash of every record.
  In the first round that is looked at for each writer, order and number of
  threads. `lasrust` has to write the same bytes in every run.
- **The disk**: the tile is read from memory; the files, and the scratch file of
  `lasrust`, are written to the disk of `OUT`, as a user has it. That needs 4 GB,
  and a disk that is on this machine.
- v0.23 reads a number of returns above 7 as 7 (V29), so that its file does not
  hold the points as the tile has them, and the table says "no".
- Above one thread lasR has one CPU more than threads, and does not run on as
  many too, to spare the hours: that is to its advantage.
- The lengths follow from the one run on the busy server, 172 and 125 s on one
  thread, and from the guess that lasR's writer gains nothing with threads.

### The hosts of the scheduler (OQ-6)

The second host is that of the coastal lidar of NOAA (D337), S3 in us-east-1:
dataset 10418, 28,363,120,672 points in EPSG:6334, and in it the square of 750 m
around (600,000, 6,590,000), for which `lasrust plan` expects 20 million points and
370 MiB. Its page, <https://registry.opendata.aws/noaa-coastal-lidar>, read on
2026-12-24, says that the data "are open to the public and can be used as
desired", asks to be named where they are used or passed on unaltered, and
allows no hint of an endorsement. It names no limit of requests. The requests
are anonymous.

Beside D337's, the owner allowed on 2026-12-26 (D464) the host that is
not S3 at Amazon, which the plan wants too (P2b-4b, OQ-6): the AHN, the height
model of the Netherlands, as COPC tiles on Hetzner Object Storage. It speaks
S3's interface, but it has another operator, another network and another
program, and that is what a second host is for. Three requests on 2026-12-25
were answered with ranges. The AHN calls its point clouds open data
(<https://www.ahn.nl/dataroom>) and names CC BY 4.0 for the AHN6; for the AHN5,
which is read here, no licence was found that is named (looked up on
2026-12-26). No part runs it.

Part 7 runs the square five times at default settings, by `lasrust` alone. Part 8
is runs 3 to 6 of the plan's note on P2b-4, on the scheduler itself with the
defaults of the product (`crates/lasrust-io/src/scheduler/hosts.rs`), against the
tiles of both datasets. Each run ends after 600 MB, or after its time:

| Run of the note | Run | What it asks for | Its time at most |
|---|---|---|---|
| 3 | `long` | 150 reads of 8 KiB every 10 s for an hour, the limit written down each second; both hosts at once | 65 min |
| 4 | `headers` | 16 KiB of each of 3,000 tiles, 1,586 of the USGS; again with the limit fixed at 32 and at 64 | 5 min each |
| 5 | `slow` | 60 tiles and 120 headers through 256 KiB a second | 10 min |
| 5 | `stops` | 100 tiles and 200 headers through 2 MiB a second, nothing for 8 s of each 20 | 10 min |
| 6 | `absent` | 1,000 reads, 200 of objects that are not there | 5 min |

- The links are made by a proxy on the machine that measures, since nothing else
  can slow a public server down.
- `long` asks in bursts: an hour of full load would be 40 GB and a load on a
  public server for nothing. It shows whether the limit comes back after a fall,
  and not what a host does to an hour of full load.
- `absent` shows the limit of the scheduler, not a run with `--allow-missing`.
- Runs 1 and 2, refusals at 8 to 64 requests in flight, are not in the night:
  `whole.py run LOG --parts remote --connections 8 16 32 64`, with `--query
  FILE` for another dataset, some 400 MB each.
- The IGN of France, whose server is not S3, was left out: its terms ban an
  address for five minutes after more than 5 downloads in 5 s, and do not say
  whether a range request is one.

#### What the hosts gave (2026-12-26)

The runs of D464 on the 9950X3D, commit 456427c5: `9950x3d-ahn-connections.log`
and `9950x3d-hosts.log` in `tools/bench/results`. Others built on the PC
meanwhile, and there is one run of each, so the times are rough. No host refused
a request: no 429 and no 503 in some 125,000 requests.

Two COPC tiles of the AHN5, 49,691,362 points, by `lasrust` on 16 threads:

| In flight at most | Connections opened | Seconds | Requests | Retries | MB |
|---|---|---|---|---|---|
| 8 | 8 | 7.9 | 51 | 0 | 368.3 |
| 16 | 16 | 10.2 | 51 | 0 | 368.3 |
| 32 | 26 | 9.8 | 51 | 0 | 368.3 |
| 64 | 24 | 11.9 | 51 | 0 | 368.3 |

- The read has too few requests to fill 32 or 64 places: the most that this host
  saw were 26 connections. What it does with 64 is not known, which the owner
  accepts for 0.1.0 (D471).

`python3 tools/bench/hosts.py tables tools/bench/results/9950x3d-hosts.log`, by
the scheduler:

| Run | Host | Limit | Seconds | Reads | Failed | Retries | MB | Falls of the limit |
|---|---|---|---|---|---|---|---|---|
| `headers` | USGS | the product's | 12.6 | 1,586 | 0 | 0 | 26.0 | 0 |
| `headers` | USGS | 32, 64 | 14.8, 7.6 | 1,586 | 0 | 0 | 26.0 | 0 |
| `headers` | NOAA | the product's | 16.4 | 3,000 | 0 | 0 | 49.2 | 0 |
| `headers` | NOAA | 32, 64 | 20.6, 10.4 | 3,000 | 0 | 0 | 49.2 | 0 |
| `slow` | USGS | the product's | 46.3 | 180 | 0 | 1 | 11.3 | 9 |
| `slow` | NOAA | the product's | 94.4 | 180 | 0 | 3 | 23.9 | 20 |
| `stops` | USGS | the product's | 28.9 | 300 | 0 | 0 | 22.3 | 0 |
| `stops` | NOAA | the product's | 36.9 | 300 | 0 | 1 | 41.3 | 3 |
| `absent` | USGS | the product's | 10.4 | 1,000 | 200, as asked | 0 | 6.6 | 0 |
| `absent` | NOAA | the product's | 8.9 | 1,000 | 200, as asked | 1 | 6.6 | 0 |
| `long` | USGS | the product's | 3,595 | 54,000 | 0 | 12 | 442.4 | 12 |
| `long` | NOAA | the product's | 3,595 | 54,000 | 0 | 10 | 442.4 | 10 |

- No read was lost that could be had, also on the slow link and the one that stops.
- The limit goes from 8 to 64 in 6 s. Thousands of headers take less time than at
  a fixed 32 and 1.6 times that at a fixed 64.
- In `long` the limit came back after every fall, within 11 s, but for once on the
  USGS, when three failures in three bursts took it to 8 and it needed 41 s. It
  stood at 64 for 96 % of the hour.
- Every fall there but two was from 64 to 32, and there are as many falls as
  retries, each in the first second of a burst. A single failure halves the limit
  when few answers came before it (D80), and a burst begins so. What failed is not
  in the log. That S3 had closed a connection which was idle for some 10 s would
  explain it, and is a guess. It costs a retry and the rest of the burst at half the
  limit: the 11 s hold the pause until the next burst, since the limit rises only
  while reads wait. How long it takes under steady load was not measured.
- Objects that are not there do not move the limit.

## The long comparison on the 9950X3D (2026-12-25)

What the exits of phases 2a to 4 and D370 ask for, on commit 456427c5 beside lasR.
That is v0.23, but for D370 and QR-5, which have a branch of it, in no release:
`copc-stack` at 4c33c16a for D370, and `parallel-ept-acquisition` at 67b1cb14 for QR-5.
By steps 4 to 6 and 8 of "The long comparison: what to run, and in which
order". AMD Ryzen 9 9950X3D, 16 cores, 64 GB at 4,800 MT/s, Linux 7.0.0-44, governor
`powersave`. Figures of another machine do not belong beside these.

- Medians, and the range where it is told. Of the 10 to 115 processes of each part one was
  disturbed, a DTM, and its round is left out. Of `lasrust` the whole process is timed, of
  lasR `exec()` alone. lasR's peaks include R.
- lasR has the faster of its runs on as many CPUs as threads and on one more, and of
  its strategies the fastest.
- The points of both are the same in every case that `tools/bench/engine.py` compares,
  but for 953 on edges that lasR gives to two chunks (V13).
- The logs are `tools/bench/results/9950x3d-*.log`, with `$RUNS` for the directory of
  the runs.

| Target | What | Threads | Faster than lasR by | Peak over lasR's | Met |
|---|---|---|---|---|---|
| QR-1 | a tile through the engine, loaded | 1, 4, 8, 16 | 1.38, 1.27, 1.30, 1.35 | - | yes |
| QR-1 | the readers alone | 1, 4, 8, 16 | 1.37, 1.37, 1.53, 1.85 | - | yes |
| QR-3 | `max` raster of 1 m, four tiles | 1 | 2.34 | 0.28 | yes |
| QR-3 | the same | 16 | 2.44 | 0.50 | yes |
| QR-3, phase 3 | DTM of a tile | 1 | 2.06 | 0.33 | yes |
| QR-3, phase 3 | the same, both in chunks | 8 | 2.17 | 0.53 | yes |
| phase 4 | tree tops of the points | 1 | 5.70 | 1.29 | yes; more memory, see below |
| phase 4 | the same | 8 | 4.93 | 1.27 | yes; more memory, see below |
| phase 4 | from the ground to tree tops | 1 | 1.79 | 0.37 | yes, judged by hand, see below |
| phase 4 | the same | 8 | 2.14 | 0.37 | yes, judged by hand |
| D370 | COPC file of a tile, as it is, beside `copc-stack` | 1, 8, 16 | 2.09, 11.97, 10.76 | 0.58, 0.66, 0.56 | yes |
| D370 | shuffled | 1, 8 | 2.05, 13.01 | 0.51, 0.62 | yes |
| D370 | by GPS time | 1, 8 | 2.05, 11.77 | 0.52, 0.60 | yes |

The readers have no run of lasR on one CPU more at 16 threads.

- **QR-2**, X, Y, Z and the classification against all attributes, asks for 1.5. The
  readers alone give 1.60 to 1.61 at 1 to 16 threads, and the engine streaming 1.56 to
  1.59. The case of the engine loading gives 1.20 to 1.25, but it is the wrong case: its
  `summarise` also reads the intensity, the return numbers and two flags. A
  `triangulate` with the same filter, which reads the four alone, was run by hand three
  times on one thread, without a log: 5.96 to 5.98 s against 9.55 to 9.66 with every
  attribute, 1.61 (OQ-462). With that case QR-2 is met on 1 to 16 threads: "The tops and
  the loading again".
- **QR-5**: five of five complete, one retry in 8,011 requests, none throttled, 14.0 to
  15.5 s. lasR's best, of `parallel-ept-acquisition`, was 157.5 s.
- **QR-6**: the raster runs 14.54 times as fast on 16 threads as on one, the loop that
  only computes 15.51 times: 0.93 of it, where 0.7 is asked.
- **QR-7**: with a budget of 4,096 MiB the highest peaks were 149 MiB for the raster,
  428 with the points written too, and 2,141 for the engine loading the four tiles with
  a buffer. 4,710 are allowed.
- With 8 threads and the tile in one chunk the DTM takes 1.08 times as long as lasR in
  chunks, its fastest way. In chunks `lasrust` is the faster.
- From the recording of the remote query to tree tops: 8.0 s, 1,602 requests,
  390,949,569 bytes, a peak of 2,501 MiB of 8 GiB, 108,531 tops.
- AHN5, two COPC tiles of 1 km² beside each other (Waterschapshuis, on an object store
  that is not Amazon's), one run: 49,691,362 points, 368 MB in 47 requests
  for points and 4 for metadata, 8.2 s, no
  retry, none throttled. lasR was not run.

**The memory of the tree tops.** On the points of the tile `local_maximum` holds 1.27 to
1.29 times as much as lasR, 2.2 GiB against 1.7. The script says "no" to that column.
The exit of phase 4 asks for the time alone, and QR-3 speaks of the `max` raster, so no
target is missed. Since D473 it holds 0.39 times as much as lasR: "The tops and the loading
again".

**The cells of the raster.** 72 of 4,000,097 differ by more than 1 mm, by up to 1.80 m.
All lie in the two rows beside the edge between the upper and the lower tiles, at
Y = 4,379,000, on which 1,525 points lie exactly. lasR puts those of the upper tiles
into the last row of their own file (V21), on one thread as on 16. By hand, with scripts
that are not in the repository, both rows were computed from the points: `lasrust` has the
highest point in every cell, and lasR what V21 gives. `not_by_v21` alone would not show
that, since it goes by place and sign and not by size. The log of the times has no count of
this, so `9950x3d-cells.log` compares the same two rasters again, and `not_by_v21` is 0:

```sh
python3 tools/bench/whole.py tables tools/bench/results/9950x3d-program.log \
    --cells tools/bench/results/9950x3d-cells.log
```

**The tops of the canopy.** `lasrust` finds 11,970, lasR 12,002, and 11,964 are the same.
The script gives no verdict, since six are not lasR's. They were looked at one by one, by
hand, against a second pair of runs with the same counts; neither the scripts nor those
runs are in the repository:

- 38 are lasR's alone. Each has a cell of equal height in its window (V380).
- 5 of the six of `lasrust` lie in the last row or column of the tile, where the canopies
  differ because lasR moves or loses the points on its south and east edge (V21).
- For the sixth, at (503080.5, 4378202.5), a height in the window is one step of 1 cm
  apart, which gives lasR two equal cells. Why was not followed.
- The canopies differ by more than 1 mm in 1,579 cells, by up to 2.80 m. 1,521 of them
  are away from the south and the east edge, and all but 4 of these are one step apart,
  up or down. Two runs of lasR differ in 27.

Not run: step 7, which no exit asks for. Step 9 was run on 2026-12-26: "The numbers of
D214 and D242" and "The most points of a piece: OQ-7".

### The tops and the loading again (2026-12-26)

Commit 90c98cb6, on the same machine and beside the same lasR, by the parts `trees` of
`tools/bench/terrain_time.sh` and `tile` of `tools/bench/engine.sh`: five rounds each,
none of the 200 processes disturbed. The logs are `9950x3d-tops-memory.log` and
`9950x3d-loading.log`. Two things differ from commit 456427c5: `local_maximum` indexes only
the points that can still exclude a top (D473), and the case for loading X, Y, Z and the
classification is a `triangulate` and no `summarise` (D474).

Tree tops of the points of the tile:

| Threads | lasR, s | `lasrust`, s | Before, s | Faster than lasR by | Peak of lasR, MiB | Peak of `lasrust` | Before |
|---|---|---|---|---|---|---|---|
| 1 | 44.87 | 7.03 (7.02 to 7.06) | 7.86 | 6.37 | 1,720 | 671 | 2,221 |
| 8 | 6.82 | 1.08 (1.05 to 1.11) | 1.37 | 6.24, with lasR on one CPU more | 1,760 | 689 | 2,237 |

- The tops are the same in number as before: 13,786, each of them one of lasR's 13,854.
- "Before" is of the evening before, and not of the same rounds. lasR's times of both
  days are within 0.3 % of each other.
- From the ground to tree tops nothing changed: 1.77 and 2.15 times as fast as lasR on 1
  and 8 threads, with 0.37 of its memory.

X, Y, Z and the classification against all attributes, for QR-2, which asks for 1.5:

| Mode | 1 thread | 4 | 8 | 16 |
|---|---|---|---|---|
| loaded | 1.60 (1.60 to 1.61) | 1.60 (1.57 to 1.66) | 1.59 (1.56 to 1.66) | 1.60 (1.58 to 1.67) |
| streaming | 1.59 (1.58 to 1.59) | 1.58 (1.57 to 1.59) | 1.54 (1.51 to 1.58) | 1.55 (1.50 to 1.58) |

QR-1, loaded, was measured in the same rounds: 1.38, 1.27, 1.32 and 1.35 times as fast as
lasR on 1, 4, 8 and 16 threads, as before.

## How the stages grow (the survey of 2026-12-25)

Whether the time or the memory of a stage grows faster than its points, and
whether it stands on one thread: every stage alone, behind the reader and before
`summarise`, with its defaults and with a hard setting (`tools/bench/stages.py`
has them). Our own program only, release builds of 8366da33, and of 3ea945e4 for
the stages of trees. The machine was very busy (a load of 83 to 542 on 36 CPUs),
so what is given is processor time, not the time of the clock. Most was run once,
and so most exponents are of one run each; what stood out was run two to four
times, median given ("runs"), and those runs are within 16 % of each other, but
for `classify_with_csf` on 8 threads (up to 2.5 times).

Squares of a benchmark tile with 0.5, 2 and 8.1 million points, each one chunk.
Seconds without what the same pipeline takes without the stage; the exponents of
the points on one thread, where the times are long enough (n log n is 1.07);
then on 8 threads, and by how much more than its busiest thread all threads of
the whole run worked together: the most that threads can bring. The memory is
the most that was resident, beside that of `lasrust plan`. The load is the median
over the runs of a row. Stages below half a second at 8 million points are left
out.

| Stage | 0.5 | 2 | 8 | share of the run | exp. 0.5-2 | exp. 2-8 | 8 threads: cpu | threads, run | GB at 8 | plan | GB at 8, 8 threads | runs | load |
|---|---|---|---|---|---|---|---|---|---|---|---|---|---|
| `nothing` | 0.07 | 0.28 | 1.10 | 100 % | 0.99 | 0.97 | 1.20 | 5.7 | 0.32 | 0.24 | 0.32 | 4 | 367 |
| `nothing`, streaming | 0.07 | 0.25 | 0.90 | 100 % | 0.90 | 0.91 | 1.05 | 5.5 | 0.12 | 0.07 | 0.22 | 3 | 259 |
| `summarise` | 0.03 | 0.15 | 0.52 | 32 % |  | 0.88 | 0.49 | 5.1 | 0.38 | 0.32 | 0.38 | 1 | 417 |
| `summarise`, hard | 0.13 | 0.51 | 1.92 | 64 % | 0.95 | 0.96 | 1.93 | 3.6 | 0.45 | 0.32 | 0.48 | 1 | 417 |
| `sort` | 0.06 | 0.21 | 0.89 | 45 % | 0.93 | 1.05 | 0.85 | 7.1 | 0.45 | 0.57 | 0.45 | 1 | 415 |
| `write_las` | 0.06 | 0.23 | 0.87 | 49 % | 0.99 | 0.95 | 0.87 | 5.6 | 0.11 | 0.11 | 0.29 | 1 | 415 |
| `write_las`, laz | 0.32 | 1.24 | 4.91 | 85 % | 0.95 | 0.99 | 4.88 | 6.9 | 0.11 | 0.11 | 0.40 | 1 | 426 |
| `rasterize` | 0.06 | 0.22 | 0.80 | 47 % | 0.91 | 0.93 | 0.79 | 5.0 | 0.12 | 0.09 | 0.28 | 1 | 412 |
| `rasterize`, mean | 0.18 | 0.67 | 2.89 | 72 % | 0.93 | 1.05 | 2.72 | 5.3 | 0.45 | 0.49 | 0.45 | 1 | 426 |
| `rasterize`, hard | 6.68 | 27.51 | 111.21 | 99 % | 1.01 | 1.00 | 109.99 | 7.7 | 0.45 | 0.50 | 0.46 | 1 | 402 |
| `rasterize`, fine | 0.09 | 0.40 | 1.52 | 63 % | 1.05 | 0.95 | 1.48 | 5.0 | 0.13 | 0.09 | 0.28 | 1 | 417 |
| `triangulate` | 0.15 | 0.67 | 3.90 | 78 % | 1.08 | 1.27 | 3.84 | 1.5 | 0.46 | 0.81 | 0.50 | 1 | 415 |
| `triangulate`, all | 0.60 | 2.94 | 15.43 | 93 % | 1.13 | 1.19 | 15.80 | 1.2 | 0.89 | 0.81 | 0.89 | 3 | 253 |
| `rasterize a mesh` | 0.02 | 0.17 | 1.54 | 9 % |  | 1.57 | -0.58 | 1.3 | 0.89 | 0.81 | 0.90 | 1 | 413 |
| `rasterize a mesh`, hard | 0.83 | 3.70 | 20.35 | 55 % | 1.06 | 1.22 | 18.71 | 2.4 | 0.92 | 0.88 | 0.93 | 3 | 270 |
| `focal` | 0.05 | 0.22 | 1.02 | 37 % | 1.02 | 1.08 | 1.01 | 6.3 | 0.33 | 0.39 | 0.33 | 1 | 409 |
| `focal`, hard | 0.35 | 1.46 | 6.42 | 73 % | 1.01 | 1.06 | 6.33 | 5.9 | 0.32 | 0.46 | 0.35 | 1 | 413 |
| `pit_fill` | 0.05 | 0.23 | 1.04 | 38 % | 1.04 | 1.07 | 1.01 | 5.5 | 0.33 | 0.39 | 0.31 | 1 | 407 |
| `pit_fill`, hard | 1.27 | 4.62 | 18.03 | 88 % | 0.92 | 0.98 | 18.65 | 6.7 | 0.33 | 0.46 | 0.37 | 1 | 407 |
| `spikefree` | 0.87 | 3.99 | 19.71 | 95 % | 1.09 | 1.15 | 19.84 | 1.1 | 0.85 | 2.60 | 0.86 | 3 | 252 |
| `spikefree`, hard | 0.95 | 4.08 | 20.68 | 95 % | 1.03 | 1.16 | 19.38 | 1.9 | 0.57 | 2.73 | 0.56 | 3 | 235 |
| `classify_with_csf` | 0.23 | 0.73 | 3.43 | 76 % | 0.81 | 1.11 | 15.63 | 5.0 | 0.51 | 0.42 | 0.50 | 3 | 235 |
| `classify_with_csf`, hard | 0.63 | 2.85 | 15.62 | 93 % | 1.08 | 1.22 | 74.64 | 6.8 | 0.60 | 0.51 | 0.60 | 3 | 235 |
| `classify_with_ptd` | 1.01 | 4.06 | 18.19 | 94 % | 0.99 | 1.08 | 18.44 | 2.3 | 0.63 | 1.20 | 0.66 | 3 | 230 |
| `classify_with_ptd`, hard | 2.74 | 11.69 | 54.44 | 98 % | 1.03 | 1.10 | 51.52 | 1.6 | 1.03 | 2.70 | 1.11 | 1 | 410 |
| `classify_with_ivf` | 0.06 | 0.24 | 0.95 | 46 % | 0.99 | 0.98 | 0.92 | 6.1 | 0.45 | 1.00 | 0.44 | 1 | 414 |
| `classify_with_ivf`, hard | 0.19 | 0.78 | 3.22 | 74 % | 1.01 | 1.02 | 3.22 | 5.1 | 0.78 | 1.00 | 0.78 | 1 | 411 |
| `classify_with_ipf` | 0.25 | 1.11 | 4.99 | 82 % | 1.07 | 1.08 | 5.10 | 5.9 | 0.45 | 0.36 | 0.45 | 3 | 231 |
| `classify_with_ipf`, hard | 3.12 | 13.16 | 55.60 | 98 % | 1.02 | 1.03 | 54.90 | 7.1 | 0.45 | 0.36 | 0.46 | 1 | 403 |
| `classify_with_sor` | 1.08 | 4.57 | 19.13 | 95 % | 1.03 | 1.03 | 18.92 | 6.6 | 0.51 | 0.47 | 0.53 | 1 | 384 |
| `classify_with_sor`, hard | 7.02 | 29.00 | 118.64 | 99 % | 1.01 | 1.01 | 118.69 | 7.3 | 0.51 | 0.47 | 0.50 | 1 | 432 |
| `filter_grid`, hard | 0.09 | 0.36 | 1.55 | 58 % | 0.99 | 1.04 | 1.57 | 4.8 | 0.45 | 0.57 | 0.44 | 1 | 399 |
| `sampling_pixel` | 0.08 | 0.32 | 1.39 | 56 % | 1.00 | 1.04 | 1.37 | 7.4 | 0.45 | 0.57 | 0.45 | 1 | 399 |
| `sampling_pixel`, hard | 0.09 | 0.35 | 1.53 | 58 % | 1.01 | 1.05 | 1.54 | 6.5 | 0.51 | 0.63 | 0.51 | 1 | 399 |
| `sampling_voxel` | 0.11 | 0.48 | 1.96 | 64 % | 1.03 | 1.01 | 1.89 | 7.7 | 0.45 | 0.57 | 0.44 | 1 | 399 |
| `sampling_voxel`, hard | 0.16 | 0.74 | 3.23 | 75 % | 1.09 | 1.06 | 3.06 | 6.5 | 0.45 | 0.57 | 0.44 | 1 | 384 |
| `sampling_poisson` | 0.37 | 1.69 | 7.05 | 86 % | 1.08 | 1.02 | 6.95 | 6.5 | 0.61 | 1.05 | 0.61 | 1 | 368 |
| `sampling_poisson`, hard | 0.38 | 1.57 | 6.75 | 86 % | 1.02 | 1.04 | 6.70 | 5.5 | 1.06 | 1.05 | 1.07 | 1 | 368 |
| `svd` | 2.23 | 9.83 | 39.90 | 97 % | 1.06 | 1.00 | 41.96 | 6.6 | 0.53 | 0.70 | 0.58 | 1 | 329 |
| `svd`, hard | 9.26 | 38.69 | 156.70 | 99 % | 1.02 | 1.00 | 158.52 | 6.7 | 2.05 | 3.16 | 2.17 | 1 | 224 |
| `local_maximum` | 0.13 | 0.52 | 1.94 | 64 % | 0.97 | 0.94 | 1.97 | 6.8 | 0.53 | 0.54 | 0.56 | 1 | 216 |
| `local_maximum`, hard | 0.11 | 0.49 | 1.84 | 63 % | 1.09 | 0.94 | 1.86 | 5.9 | 0.53 | 0.54 | 0.55 | 1 | 211 |
| `local_maximum`, raster | 0.06 | 0.23 | 1.00 | 35 % | 0.97 | 1.05 | 1.01 | 6.0 | 0.27 | 0.40 | 0.32 | 1 | 206 |
| `local_maximum`, raster, hard | 0.13 | 0.56 | 2.34 | 48 % | 1.03 | 1.03 | 2.28 | 5.0 | 0.34 | 0.54 | 0.43 | 3 | 159 |
| `region_growing`, hard | 0.10 | 0.32 | 1.72 | 26 % | 0.79 | 1.21 | 1.75 | 6.1 | 0.34 | 0.66 | 0.47 | 3 | 156 |
| `neighborhood_metrics` | 0.13 | 0.57 | 2.47 | 47 % | 1.06 | 1.05 | 2.61 | 6.7 | 0.40 | 0.41 | 0.45 | 1 | 210 |
| `neighborhood_metrics`, hard | 1.09 | 4.56 | 18.61 | 87 % | 1.02 | 1.01 | 18.34 | 5.3 | 0.40 | 0.41 | 0.45 | 1 | 245 |
| `hulls`, mesh | 0.13 | 0.37 | 2.46 | 13 % | 0.76 | 1.36 | 0.64 | 1.3 | 0.85 | 0.82 | 0.87 | 3 | 160 |
| `hulls`, hard | 0.33 | 1.35 | 6.99 | 29 % | 1.00 | 1.18 | 5.95 | 1.6 | 1.03 | 0.82 | 1.10 | 3 | 164 |

- `triangulate` stands out: its walk along the hull grew with the cloud. It is
  mended since ("The triangulation (P3b-1)"): these runs are from before.
- `classify_with_csf`, hard, grows with 1.22 (1.17 to 1.26 with the least and the
  most of its three runs) because a larger square of this tile has more relief:
  the cloth falls farther and needs more iterations, and the work in each is the
  same per particle. That is the method, which lasR has too.
- The same stage, hard, took 41 % more time on 76f44a83 than in this table, 4.0
  and 22.1 s at 2 and 8 million points, and a third more when the two programs
  were run in turn at 2 million. The source is the same: `lasrust-algo` had
  grown, the compiler cut it into other units, and no longer worked on the lanes
  of the cloth side by side. Built as one unit both commits are equal. Of the
  stages that both have no other differs by more than 10 %, one pair of runs
  each. `stages.py pairs` compares two programs in this way.
- `spikefree` (1.15, hard 1.16) is above n log n by no more than its runs differ.
- Where the share of the run is below half, the time is the difference of two that
  are not much apart, and the exponent says little; below a fifth it says nothing,
  and one time on 8 threads is even below 0.
- `classify_with_csf` takes 4 to 5 times the processor time on 8 threads, 82 to
  85 % of it in threads that wait for each other. On a quiet machine it is
  faster with them; on this one it was not. In eight chunks it does not happen.
- `spikefree`, `triangulate` and `classify_with_ptd` are on one thread for most
  of a chunk. The tile in eight chunks, 8 threads: the raster of a mesh 18.0 s,
  of which the busiest thread has 3.6; `spikefree` 22 and 6.0; PTD 31, since its
  buffer counts eight times, and 4.5 to 6.7. The largest chunk has 14 % of the
  points, which allows 7 times.
- By these figures one chunk of 45 million points would take `spikefree` 140 s
  on one thread, `classify_with_ptd` 115, `triangulate` of all points 125 before
  its mend. That was not run.
- Of what is up to 0.15 GB over the plan, most is memory that the allocator
  keeps: with `MALLOC_MMAP_THRESHOLD_=65536` the baseline, `summarise` and
  `triangulate` are below their plans. `write_las`, `classify_with_csf`,
  `classify_with_ipf` and `classify_with_sor` were not run so.
- The hard `hulls`, with a limit on edges of 0.3 m that leaves a great many
  holes, holds 26 % more than its plan, 33 % on 8 threads, and 11 % with that
  setting on one thread: the outline is known only when it is there, and no plan
  has it (P4c-3).
- In eight chunks the peak is not to be held against `largest_memory`, which is
  that of one chunk: up to two chunks for each thread are in work at once (D214),
  as far as the budget allows. `triangulate`, all, whose chunks each read the
  whole tile here and are planned at 0.81 GB, took 1.8 GB on one thread with a
  budget of 12 GB, 1.1 with 1.5 and with 1.2 GB; on 8 threads 4.0 to 5.5 with
  12 GB, and 1.5 with 3. No run went beyond its budget.

Hard clouds of 1 million points, 0.25 million in brackets as an exponent, on one
thread: `even`, at random; `cell`, all in one square metre; `lattice`; `same`,
half of them at one place; `strip`, 10 km by 1 m; `spots`, two of 5 m that lie
10 km apart. Where the smaller cloud took under 0.05 s there is no exponent, and
where a run was ended after its limit of processor time, or for memory, it says
so, and in brackets how the smaller one went. Only stages that took a second or
more on one of the clouds; most run once, at a load of 83 to 416, 266 in the
middle:

| Stage | `even` | `cell` | `lattice` | `same` | `strip` | `spots` |
|---|---|---|---|---|---|---|
| `rasterize`, hard | 14.75 (1.00) | 2.70 (0.91) | 8.00 (1.01) | 12.49 (1.02) | 7.47 (0.71), 2.0 × plan | 28.77 (1.05) |
| `triangulate`, all | 1.31 (1.11) | 1.12 (1.02) | 1.44 (1.15) | 1.28 (1.08) | 0.91 (1.18) | 1.81 (1.11) |
| `rasterize a mesh` | 0.06 | 0.05 | 0.11 | 0.04 | 0.16 (-0.06) | > 229 (74.66) |
| `rasterize a mesh`, hard | 2.42 (1.19) | 0.07 | 1.81 (1.20) | 1.95 (1.12) | 2.31 (0.08), 1.7 × plan | memory (memory) |
| `focal` | 0.11 | 0.10 | 0.11 | 0.11 | 0.25 (0.27) | 2.12 (0.05) |
| `focal`, hard | 1.10 (1.09) | 0.11 | 0.48 (0.91) | 1.06 (1.08) | 0.78 (0.08), 2.0 × plan | > 229 (> 114) |
| `pit_fill` | 0.11 | 0.09 | 0.11 | 0.11 | 0.12 | 3.93 (0.04) |
| `pit_fill`, hard | 3.23 (0.96) | 0.14 (0.69) | 0.86 (0.59) | 3.21 (0.90) | 16.25 (-0.01) | memory (memory) |
| `load_raster` | 0.01 | 0.00 | 0.02 | 0.02 | 0.16 (0.01) | 1.90 (0.01) |
| `spikefree` | 2.07 (1.16) | 1.04 (1.47) | 3.77 (1.11) | 1.46 (1.09) | 1.99 (0.64) | > 231 (> 114) |
| `spikefree`, hard | 1.73 (1.04) | 0.56 (1.20) | 5.30 (1.12) | 1.49 (1.02) | 3.00 (0.21) | memory (memory) |
| `classify_with_csf` | 0.41 (1.06) | 0.13 | 0.16 | 0.38 (0.97) | 0.96 (0.23) | > 234 (> 115) |
| `classify_with_csf`, hard | 1.66 (1.01) | 0.13 | 0.28 (0.92) | 1.77 (0.97) | 1.90 (-0.01) | memory (memory) |
| `classify_with_ptd` | 1.60 (1.27) | 0.21 (0.99) | 2.66 (0.99) | 1.14 (1.21) | 1.04 (0.56) | 0.22 (0.85) |
| `classify_with_ptd`, hard | 4.75 (1.35) | 0.20 (0.90) | 7.46 (1.04) | 2.37 (1.32) | 4.53 (1.06) | 0.48 (0.40) |
| `classify_with_ipf`, hard | 8.04 (1.03) | 3.07 (1.01) | 3.54 (1.08) | 4.49 (0.97) | 2.86 (1.43) | 2.89 (0.98) |
| `classify_with_sor` | 2.67 (1.01) | 2.65 (1.03) | 1.89 (1.02) | 2.10 (0.97) | 1.88 (1.05) | 2.69 (1.04) |
| `classify_with_sor`, hard | 16.03 (1.00) | 16.16 (1.03) | 12.04 (1.01) | 13.89 (0.97) | 11.62 (1.04) | 15.96 (0.99) |
| `sampling_poisson` | 2.78 (1.05) | 0.31 (1.00) | 0.38 (1.09) | 1.69 (1.05) | 1.08 (0.80) | 0.42 (0.97) |
| `sampling_poisson`, hard | 0.69 (1.03) | 1.50 (0.67) | 0.48 (0.99) | 0.43 (0.99) | 0.70 (1.08) | 1.01 (1.22) |
| `svd` | 6.04 (1.01) | 5.91 (1.04) | 3.89 (1.02) | 4.33 (0.95) | 4.45 (1.04) | 6.13 (1.04) |
| `svd`, hard | 22.36 (1.01) | 22.26 (1.04) | 16.37 (1.03) | 18.83 (0.97) | 17.00 (1.03) | 22.83 (1.02) |
| `local_maximum` | 0.35 (1.14) | 0.22 (1.02) | 0.23 (1.01) | 0.46 (1.08) | 0.35 (1.01) | 1.11 (1.20) |
| `local_maximum`, raster | 0.13 | 0.11 | 0.12 | 0.12 | 0.10 | 1.81 (0.03) |
| `local_maximum`, raster, hard | 0.43 (1.11) | 0.12 | 0.22 (0.94) | 0.39 (1.07) | 0.24 (0.41) | 26.86 (-0.01) |
| `region_growing` | 0.02 | 0.00 | 0.01 | 0.01 | 0.16 (0.05) | 1.25 (0.00) |
| `region_growing`, hard | 0.27 (1.06) | 0.02 | 0.05 | 0.27 (0.90) | 0.67 (-0.07) | 20.07 (0.04) |
| `neighborhood_metrics`, hard | 6.22 (1.14) | 0.38 (1.04) | 0.25 (1.05) | 4.94 (1.16) | 1.17 (1.05) | 0.60 (0.96) |

- No stage grew as the square of its points on any cloud of which both sizes
  ended. Seven exponents of the table are above 1.2. They were looked into on
  76f44a83 with 4 million points too, three runs each; the second number is from
  1 to 4 million. For the same density no search or walk gets longer:
  - `classify_with_ptd`, on `even` 1.25 and 1.19, hard 1.33 and 1.17; on `same`
    1.29 and 1.21, hard 1.29 and 1.16. Passes (4, hard 5), looks and steps for
    each point and turned sides for each vertex are the same on random points
    from 62,500 to 4 million. `same` was not counted.
  - `spikefree` in one cell: 1.39 and 1.18. Steps, turned sides and marked cells
    for each point get fewer.
  - In both the time for a step grows, and less so in larger clouds. Points come
    in the order of their heights, each at another place in memory, so that this
    is taken to be the caches; it was not measured.
  - `classify_with_ipf`, hard, on `strip`: 1.49 and 1.47. The strip stays as long
    and gets denser, so that more points lie within the radius: 92 were looked at
    for each point, 240, and 632. In a strip that is longer with more points it
    is 240 in all sizes, and at 16 million `n` ends the search.
  - `sampling_poisson`, hard, on `spots`: 1.24 and 1.45. These get denser too. In
    spots that are wider with more points it is 1.07 and 1.06.
- `spots` costs the raster of all that lies between them, 50 million cells of
  1 m; `strip` its cells too. A raster holds about two rows of output tiles that
  the plan did not count: 98 MB with 40,000 columns, for 4 rows as for 280, and
  59 MB with 20,000.

```sh
cargo build --release -p lasrust-cli
python3 tools/bench/stages.py make /dev/shm/survey tile.laz
python3 tools/bench/stages.py run /dev/shm/survey survey.log
python3 tools/bench/stages.py tables survey.log
rm -r /dev/shm/survey  # it is memory
```

## D459: one codegen unit

Processor seconds of whole runs of `lasrust run` on 2026-12-25, one thread on one
processor, the 2 million points square of a benchmark tile, two programs in
turn. `classify_with_csf`, medians of five pairs each:

| Build | Hard setting | 8366da33 beside it | Default | 8366da33 beside it |
|---|---|---|---|---|
| 8366da33, one unit | 3.30 | 3.27 | 1.01 | 1.03 |
| 118f74c0 (`main`), 16 units | 3.13 | 3.24 | 0.98 | 1.01 |
| 70052023 (`main`), 16 units | 3.26 | 3.25 | 0.97 | 1.02 |
| 76f44a83, 16 units | 4.32 | | 1.21 | |
| 76f44a83, one unit | 3.26 | | 0.97 | |
| 76f44a83, 16 units and thin LTO | 4.39 | 3.28 | 1.21 | 1.02 |
| The new loop on e3d4bfcf, 16 units | 3.16 | 3.16 | 0.99 | 0.99 |

- The machine code says why: at 76f44a83 most of the loop over the lanes of the
  cloth worked on single numbers, at 8366da33 on two at a time. The kernel had
  the same source; other parts of `lasrust-algo` had grown. The loop is now written
  so that it becomes vector code in either case, also where the function is kept
  apart from its caller (1.09 of the time).
- All stages at 76f44a83, one unit by 16, one pair each: 0.81 and 0.76 for the
  two settings of `classify_with_csf`, 0.90 to 1.04 for the others. Run again,
  `neighborhood_metrics`, hard, had 1.05 (9 pairs). Single pairs scatter from 0.76
  to 1.27, so that no other stage is clearly slower, and up to 5 % is not told
  apart.
- With the new loop, at d111a971, one unit by 16 is 1.00 for the hard setting of
  `classify_with_csf` (9 pairs), 0.96 and 1.05 for `neighborhood_metrics`, hard
  (9 pairs each), and 1.05 for `classify_with_ptd`, hard (5 pairs). The setting
  is a safeguard from here on.
- A clean `cargo build --release -p lasrust-cli -j 4` on the same 4 processors, once
  each at a load of 15 to 35: 164.5 s by the clock and 358 s of processor time
  with one unit, 99.5 and 372 with 16. The program has 21.8 MB in place of 26.0.
  The jobs on GitHub were not timed.

```sh
python3 tools/bench/stages.py pairs DIRECTORY one/lasr other/lasr
```
