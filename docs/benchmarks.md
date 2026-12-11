# lasr-rs benchmarks

Measurements that a work package of the [plan](plan.md) records (plan 2.1),
with the machine, the data and the commands. Numbers are wall time on one
machine; compare them only with numbers taken the same way.

## P0-4 and P0-5: LAZ decoding and column layout

Measured on 2026-12-11. The programs are in [spikes](../spikes/Cargo.toml),
a Cargo package outside the workspace. They are throwaway code; only the
numbers and the way they were taken matter.

### Machine

| | |
|---|---|
| CPU | Intel Core i9-14900K: 8 performance cores with 2 threads each (logical CPUs 0 to 15, CPU 0 and 1 on the same core), 16 efficiency cores (16 to 31) |
| State of the CPU | Logical CPUs 4 and 5, the third performance core, were offline: the performance cores offered 14 logical CPUs on 7 cores. Turbo on, `intel_pstate` governor `powersave` with energy preference `performance`; maximum 5.7 GHz, 6.0 GHz on CPUs 6 and 7 |
| Memory | 64 GB |
| System | Ubuntu 24.04.5, Linux 7.0.0-44-generic, transparent huge pages on `madvise` |
| Load | Shared machine: other jobs ran on the performance cores during all the measurements (load average 8 to 22); the efficiency cores were mostly idle. Each series starts with the busy share of CPUs 0 to 15 over one second |

Every timed run is pinned with `taskset`, lasR and Rust on the same sets:

| Threads | CPUs | Cores | Note |
|---|---|---|---|
| 1 | 0 | 1 | |
| 4 | 0,2,6,8 | 4 | 0,2,4,6 was asked for; 4 is offline |
| 8 | 0-2,6,8,10,12,14 | 7 | Two threads on core 0: only 7 performance cores are online |
| 16 | 0-15 | 7 | 14 online logical CPUs. lasR caps its threads to the CPUs it may use and runs 14 (it warns); `laz` runs 16, and 14 as an extra row |

### Data

| | |
|---|---|
| File | `/mnt/external/lasR/benchmarks/copc/data/input.laz`, the first benchmark tile of plan 2.3 |
| Size | 228,213,464 bytes |
| SHA-256 | `67f01dbd10aaf92f88b7c905e021e7c75fbc5192dbc7d7505109ddcf7718b60c` |
| Points | 45,243,335 |
| Format | LAS 1.4, point format 6, 30-byte records, no extra bytes; scale 0.01, offset 0; X 502,500.01 to 503,500, Y 4,378,000 to 4,378,999.99 |
| Compression | LASzip 3.4 revision 3 ("by laszip of LAStools (221128)"), layered chunked compressor, item `Point14` version 3, fixed chunks of 50,000 points: 905 chunks |

The file is on a USB disk. For every run it was copied to a memory file
system, `/dev/shm/lasr-rs-bench/input.laz`, whose SHA-256 is the same. The
Rust programs read the whole file into memory before timing; lasR reads it
from the memory file system.

### Software

| | |
|---|---|
| Rust | 1.100.1; `laz` 0.14.0 with its `parallel` feature, `rayon` 1.12.0 (`rayon-core` 1.13.0); the rest of the lock file in `spikes/Cargo.lock` |
| Rust build | The default `release` profile (opt-level 3, no link-time optimisation, 16 codegen units), baseline x86-64 target. Two extra builds as references: profile `release-lto` (fat LTO, 1 codegen unit), and `release` with `-C target-cpu=x86-64-v3` |
| lasR | 0.23.0 built from the reference commit `d106d8a4` into a private library, with OpenMP; R 4.3.3, GCC 13.3.0 with R's default flags (`-O2`, `-fstack-protector-strong`, `-D_FORTIFY_SOURCE=3`, `-fcf-protection`), GDAL 3.8.4 |
| LAStools | `laszip` version 260326, commit `c46290e`, built with `-O3`: a reference for LASzip outside lasR |
| PDAL | 2.9.0, for the checks |

### What is timed

The Rust programs read the file into memory, parse the header and the chunk
table, then run each variant once untimed and 7 rounds in which each variant
runs once: the variants compared are interleaved, so that a change of the
load of the machine falls on all of them. The tables give the median of the
7 runs and, in parentheses, the best, as millions of points per second
(45,243,335 points divided by the wall time).

P0-4, `spikes/src/bin/decode.rs`:

- **sequential**: the sequential decompressor of `laz`
  (`LasZipDecompressor::decompress_many`) over the whole file, into one
  buffer of LAS records;
- **chunks**: each LAZ chunk decoded from its byte range into its part of
  that buffer, the chunks spread over a rayon pool of N threads (IO-29),
  with `laz::par_decompress_selective` on a table of one chunk, which
  decodes it on the calling thread of the pool;
- **direct**: the same with the public record decompressor of `laz`,
  `laz::record::LayeredPointRecordDecompressor` with `set_fields_from`,
  `set_selection` and `decompress_many`, on a `Cursor<&[u8]>` over the
  bytes of the chunk; **direct, loop**: the chunks one after the other on
  the calling thread, without rayon;
- **load**: as chunks, but each chunk is decoded into a scratch buffer of
  its thread and unpacked into one column per attribute of DM-2 (`X`, `Y`,
  `Z` as `i32`, the six flags in one `u8`): 32 bytes per point. Allocating
  and freeing the columns is timed, as lasR allocates and frees its point
  cloud inside `exec()`;
- **Z + classification**: the same with
  `DecompressionSelection::base().decompress_z().decompress_classification()`:
  X, Y, return numbers and scanner channel are always decoded (IO-30). The
  load variant still unpacks and allocates every column, so it is an upper
  bound of a pruned load.

lasR, `spikes/lasr/decode.R`, one R process per thread setting, timed with
`system.time(exec(...))` inside R, each pipeline once untimed then 7 rounds:

- **`reader() + nothing(read = TRUE)`**: the stage needs the points and does
  not stream, so lasR loads the whole file. With one thread LASzip decodes
  point by point and lasR converts each point into its record
  (`LASio::read_point`). With more threads `LazBlocks` decodes blocks of whole
  chunks on worker threads, which also convert the points; the main thread
  copies each record into the point cloud (`PointCloud::add_point`), then
  reads every point once more for the bounding box
  (`PointCloud::update_header`). lasR's record is 35 bytes per point;
- **`reader() + nothing(stream = TRUE)`**: every point is decoded and
  converted, one at a time, and none is kept;
- **`reader() + summarise()`**: streams, and counts per point.

P0-5, `spikes/src/bin/layout.rs`, on the points decoded once, untimed:

- **unpack**: LAS records into the DM-2 columns, for format 6 and for
  format 7 (each record followed by a synthetic RGB), into columns allocated
  and written once before timing; pieces of 65,536 points on the pool;
- **highest Z per 1 m cell**: the grid of DM-28 over the header bounds
  (1,001 by 1,000 cells), the cell of DM-29 with lasR's `floor_snapped`, an
  `f32` raster. Each thread of the pool takes pieces of 65,536 points from a
  shared counter into its own raster; the rasters are then merged, cell
  range by cell range, in parallel. Making the rasters and merging them is
  timed. Layouts: scaled `i32` columns converted to `f64` per point; `f64`
  columns (computed before timing as `offset + scale × stored`); lasR's
  packed 35-byte records with `X`, `Y`, `Z` read as `i32` at their offsets
  per point. Two more variants on the `i32` columns, which DM-16 allows
  because they give the same raster: **Z as integer** keeps the stored `Z`
  in the raster and converts once per cell at the end (with a positive
  scale the conversion is monotonic); **integer cell** also computes the
  cell on the stored integers, with no conversion per point. The resolution
  is k = 100 units of the scale and the grid edges are whole numbers of
  units, so the column is `(X − X0) / k` and the row `(Y0 − Y) / k` in
  integer division, X0 the west edge and Y0 the north edge in stored units.
  Inside the grid the exact quotient is a whole number or at least 1/k from
  one, far more than the rounding of the `f64` formula and its 1e-6 snap,
  so both give the same cell, and a point on a cell line goes east or south
  as DM-29 says. On the outer edges lasR's formula compares coordinates
  exactly, and `offset + scale × stored` may round to either side, so a
  point on or beyond an outer edge takes the `f64` formula;
- **condition**: `Classification == 2` into a bit mask, 64 points per word,
  on the `u8` column and on the packed records.

Every result line also gives the time the threads spent on a CPU and the
time they waited for one while runnable, from the scheduler statistics of
Linux (`/proc/self/task/*/schedstat` for Rust; for lasR, the CPU time of
`system.time` and the wait of R's main thread). The wait shows how much of
the machine the other jobs took. CPU time does not remove every effect of
the load: a job on the other thread of the same core, or a lower clock when
many cores are busy, makes the CPU time longer too.

The single-thread comparison of the P0-4 rule is also measured in paired
rounds: each round runs `laz` (sequential decoder and load), lasR (`read`
and `stream`) and LAStools one after the other on CPU 0, without untimed
runs, so that each round gives the speed ratios under one load. The table
gives the median of the 7 per-round ratios.

### Commands

`SRC` and `RLIB` are two new directories; `RLIB` is never the default R
library. lasR at the reference commit, in that private library (once):

```sh
mkdir -p "$SRC" && git -C ~/projects/lasR archive d106d8a4 | tar -x -C "$SRC"
R CMD INSTALL -l "$RLIB" "$SRC"
```

The data, on a memory file system:

```sh
mkdir -p /dev/shm/lasr-rs-bench
cp /mnt/external/lasR/benchmarks/copc/data/input.laz /dev/shm/lasr-rs-bench/
sha256sum /dev/shm/lasr-rs-bench/input.laz
```

All the measurements, in the order of the tables below (about an hour;
`PARTS` selects some of the parts `p04`, `chunkapi` and `p05`). The
script builds the three Rust builds, prints the time, the load and the busy
share of CPUs 0 to 15 before each series, and one `RESULT` line per
variant:

```sh
LASZIP=~/src/LAStools/bin64/laszip64 spikes/run.sh \
    /dev/shm/lasr-rs-bench/input.laz "$RLIB" 7
```

The series it runs, for example with one thread:

```sh
cd spikes
F=/dev/shm/lasr-rs-bench/input.laz
taskset -c 0 target/release/decode $F --threads 1 --reps 7
taskset -c 0 Rscript lasr/decode.R "$RLIB" $F 1 7
taskset -c 0 target/release/layout $F --threads 1 --reps 7
```

The checks of lasR and PDAL:

```sh
taskset -c 0,2,6,8 Rscript spikes/lasr/check.R "$RLIB" $F
pdal info --stats $F
```

### Correctness

- Every Rust variant, at every thread count, returns 45,243,335 points and
  the same checksum: sums of the stored integers X = 2,275,817,981,736,912,
  Y = 19,809,897,841,194,231, Z = 7,626,721,597,876 (as `i128`), and points
  per class 1: 29,982,925; 2: 15,258,972; 7: 69; 18: 1,369. The programs
  stop when two variants differ. The selective variants give the same sums.
- lasR agrees. `summarise()` gives 45,243,335 points and the same counts
  per class. A `callback()` that sums the coordinates lasR hands to R gives
  X 22,758,179,817,369.125, Y 198,098,978,411,942.34, Z 76,267,215,978.76:
  the exact sums (0.01 × the integer sums) are 22,758,179,817,369.12,
  198,098,978,411,942.31 and 76,267,215,978.76, so lasR is within one unit
  in the last place of a `double`.
- PDAL's averages (10 significant digits) are X 503,017.2912,
  Y 4,378,522.901, Z 1,685.71163, classification 1.337788074; the exact means
  are 503,017.291218, 4,378,522.900930, 1,685.711630 and 1.3377880742.
- The lasR pipeline decodes. With `verbose = TRUE` the reader prints
  `Number of point read 45243335`, and with `concurrent_points(4)` also
  `Decoding with 4 threads`. Without reading
  (`reader() + nothing(read = FALSE)`) the run takes 0.001 s, against 18 s
  with `read = TRUE`. With `concurrent_points(16)` lasR warns that 14 cores
  are available and uses 14.
- P0-4, single chunk: the record decompressor gives the same checksum as
  the other paths, with and without selection, and, decoding every
  attribute, the same records byte for byte (FNV-1a digest of the 1.36 GB
  of records) as `par_decompress_selective` and the sequential
  decompressor.
- P0-5: the kernels give bit-identical rasters, at 1 and at 16 threads, in
  both builds (1,000,048 cells of 1,001,000 filled, highest 1,806.35, same
  digest in every series).
- P0-5, integer cell: before timing, the program computes the cell of every
  point of the file both ways and stops if one differs. 463,200 points lie
  on a vertical cell line, 462,608 on a horizontal one and 467 on an outer
  edge; all agree. It also checks 2,333 synthetic points: on, just before
  and just after each outer edge and the cell lines next to them, every
  pair of these; every inner vertical line gives the column east of it and
  every inner horizontal line the row south of it; the east and south outer
  edges give the last column and row; one unit beyond an edge is outside.
- P0-5, the masks: the two masks are equal and hold 15,258,972 ones, the
  count of class 2. The unpacked format 6 and format 7 columns give the
  checksum above, and the RGB columns hold the synthetic values.

### P0-4 results

Series of `spikes/run.sh`, 2026-12-11 12:14 to 12:54, load average 14 to
22. Millions of points per second, median of 7 runs (best in parentheses).
"16" is 16 threads on the 14 online logical CPUs of 0-15; lasR, asked for
16, runs 14 decoding threads there. The column 14 is `laz` with 14 threads
on the same CPUs.

| Variant | 1 | 4 | 8 | 16 | 14 |
|---|---|---|---|---|---|
| `laz`, sequential decompressor, all | 3.87 (4.34) | | | | |
| `laz`, sequential decompressor, Z + classification | 5.83 (6.67) | | | | |
| `laz`, chunks, all | 3.84 (4.36) | 14.58 (16.51) | 23.76 (25.68) | 34.51 (37.42) | 34.69 (39.08) |
| `laz`, chunks, Z + classification | 6.44 (6.85) | 23.76 (25.18) | 38.24 (40.25) | 59.02 (61.67) | 55.54 (65.28) |
| `laz`, load into columns, all | 3.76 (4.10) | 13.68 (14.54) | 22.13 (25.10) | 30.05 (32.60) | 29.90 (36.21) |
| `laz`, load into columns, Z + classification | 5.40 (6.30) | 19.07 (21.91) | 33.36 (36.07) | 40.58 (49.16) | 49.25 (51.75) |
| lasR, `nothing(read = TRUE)` | 2.68 (2.87) | 7.86 (9.41) | 12.43 (15.40) | 13.64 (15.14) | |
| lasR, `nothing(stream = TRUE)` | 2.96 (2.98) | 9.87 (10.53) | 16.02 (17.14) | 17.52 (18.25) | |
| lasR, `summarise()` | 2.11 (2.21) | 5.60 (6.13) | 6.28 (7.49) | 6.87 (7.40) | |

The same as wall time in seconds, median, with the CPU time summed over the
threads:

| Variant | 1 | 4 | 8 | 16 |
|---|---|---|---|---|
| `laz`, chunks, all | 11.8 (CPU 11.8) | 3.10 (11.9) | 1.90 (14.5) | 1.31 (15.2) |
| `laz`, load into columns, all | 12.0 (12.0) | 3.31 (12.6) | 2.04 (15.6) | 1.51 (17.0) |
| lasR, `nothing(read = TRUE)` | 16.9 (16.9) | 5.75 (19.2) | 3.64 (22.0) | 3.32 (24.1) |

With one thread the wait for a CPU was below 0.2 s in every series: the
other jobs did not take CPU 0 from the measured thread, but they shared its
core and the power of the chip, which shows in the CPU time. In a quieter
moment of the same day (11:47 to 11:49, load average 5 to 8), single runs
outside the series took 9.2 s for the `laz` sequential decompressor, 9.65 s
for LAStools and 16.3 s for lasR `read`: the same order.

Paired single-thread rounds, CPU 0 (12:40 to 12:49). Speed of the first
over the speed of the second, median of the 7 per-round ratios (lowest and
highest):

| Pair | Wall time | CPU time |
|---|---|---|
| `laz` load into columns, all / lasR `nothing(read = TRUE)` | 1.64 (1.47 to 2.44) | 1.64 (1.47 to 2.38) |
| `laz` sequential decompressor, all / lasR `nothing(stream = TRUE)` | 1.42 (1.09 to 2.10) | 1.42 (1.09 to 2.08) |
| `laz` sequential decompressor, all / LAStools `laszip -dry` | 1.03 (0.80 to 1.87) | 1.03 (0.80 to 1.48) |

References, one thread:

| Variant | Wall time, median (best) | CPU time, median |
|---|---|---|
| LAStools `laszip -dry`, 12:54 | 11.89 s (11.12 s) | 11.88 s |
| `laz`, `release-lto` profile, sequential decompressor, 12:49 | 13.11 s (10.75 s) | 13.06 s |
| `laz`, `release-lto` profile, chunks | 12.27 s (10.65 s) | 12.26 s |
| `laz`, `release-lto` profile, load into columns | 11.76 s (11.26 s) | 11.76 s |

The LTO build ran at another moment than the default one and shows no gain
above the noise.

Decoding one chunk, the two ways, interleaved (`PARTS=chunkapi`, 13:11 to
13:20, load average 12 to 22): wall time, median of 7 runs (best), and the
median over the rounds of the time of each way over the time of
`par_decompress_selective` in the same round (lowest to highest):

| Way | Threads | All | Ratio | Z + classification | Ratio |
|---|---|---|---|---|---|
| `par_decompress_selective`, one-chunk table, on the pool | 1 | 10.86 s (10.22) | | 7.14 s (6.62) | |
| Record decompressor, on the pool | 1 | 10.64 s (10.24) | 1.003 (0.958 to 1.038) | 6.79 s (6.49) | 0.974 (0.895 to 1.041) |
| Record decompressor, plain loop, no rayon | 1 | 11.01 s (10.11) | 1.013 (0.959 to 1.409) | 6.83 s (6.32) | 0.948 (0.772 to 1.025) |
| `par_decompress_selective`, one-chunk table, on the pool | 16 | 1.230 s (1.164) | | 0.738 s (0.690) | |
| Record decompressor, on the pool | 16 | 1.214 s (1.133) | 0.981 (0.850 to 1.150) | 0.784 s (0.673) | 1.060 (0.936 to 1.135) |

Gain of decoding Z and classification only (QR-2), ratio of the median
times of the interleaved variants:

| Variant | 1 | 4 | 8 | 16 | 14 |
|---|---|---|---|---|---|
| Sequential decompressor | 1.51 | | | | |
| Chunks | 1.68 | 1.63 | 1.61 | 1.71 | 1.60 |
| Load into columns (all columns still unpacked) | 1.43 | 1.39 | 1.51 | 1.35 | 1.65 |

### P0-5 results

Four series of `layout` per build and thread count: one in the run above
(12:55) and three more (`PARTS=p05 spikes/run.sh ...`, 12:58 to 13:02,
load average 18 to 22). Times are the median of the four series medians,
with the best run of all; rates in millions of points per second. The
default build first, then the build for x86-64-v3.

Unpacking LAS records into DM-2 columns:

| Records | 1 thread | 16 threads | 1 thread, v3 | 16 threads, v3 |
|---|---|---|---|---|
| Format 6, 30 bytes | 0.174 s, 261 (best 287) | 0.060 s, 759 (792) | 0.108 s, 419 (465) | 0.060 s, 752 (795) |
| Format 7, 36 bytes | 0.231 s, 196 (226) | 0.072 s, 628 (661) | 0.222 s, 204 (216) | 0.073 s, 621 (666) |

Highest Z per 1 m cell (1,001,000 cells), making and merging the per-thread
rasters included:

| Layout | 1 thread | 16 threads | 1 thread, v3 | 16 threads, v3 |
|---|---|---|---|---|
| `i32` columns, converted per point | 0.584 s, 78 (84) | 0.079 s, 571 (621) | 0.316 s, 143 (151) | 0.056 s, 811 (986) |
| `f64` columns | 0.519 s, 87 (95) | 0.077 s, 589 (677) | 0.265 s, 171 (176) | 0.044 s, 1,021 (1,257) |
| lasR's packed records | 0.539 s, 84 (89) | 0.082 s, 552 (641) | 0.323 s, 140 (144) | 0.053 s, 862 (1,055) |
| `i32` columns, Z kept as integer (extra) | 0.562 s, 81 (87) | 0.083 s, 547 (633) | 0.291 s, 155 (158) | 0.053 s, 857 (1,072) |

Merging 16 rasters takes 0.001 s of the 16-thread times.

Time of each layout over the time of `f64` columns in the same round,
median of the 28 rounds of the four series (first and third quartiles):

| Layout | 1 thread | 16 threads | 1 thread, v3 | 16 threads, v3 |
|---|---|---|---|---|
| `i32` columns, converted per point | 1.127 (1.040 to 1.163) | 1.054 (0.989 to 1.113) | 1.180 (1.108 to 1.194) | 1.225 (1.176 to 1.306) |
| lasR's packed records | 1.076 (0.955 to 1.093) | 0.999 (0.974 to 1.059) | 1.218 (1.195 to 1.231) | 1.201 (1.129 to 1.235) |
| `i32` columns, Z kept as integer | 1.090 (0.938 to 1.128) | 1.057 (1.018 to 1.145) | 1.101 (1.090 to 1.175) | 1.154 (1.080 to 1.247) |

The four series give, as ratio of their medians, 1.075 to 1.308 for `i32`
at 1 thread and 1.026 to 1.133 at 16 threads with the default build; 1.171
to 1.194 and 1.242 to 1.269 with x86-64-v3.

In the default build, `f64::round` and `f64::floor` of DM-29 are calls to
the C library, four per point; the x86-64-v3 build turns them into
instructions. The kernel then takes half the time, and the conversion of
the coordinates becomes a larger share of it.

With the cell computed on integers: three more series with five kernels
(`PARTS=p05 spikes/run.sh ...` after the kernel was added, 13:19 to 13:24,
load average 12 to 22). Time, median of the three series medians, rate and
best; then the time of each kernel over the time of `f64` columns in the
same round, median of the 21 rounds (first and third quartiles):

| Layout | 1 thread | 16 threads | 1 thread, v3 | 16 threads, v3 |
|---|---|---|---|---|
| `i32` columns, converted per point | 0.543 s, 83 (90) | 0.070 s, 649 (698) | 0.295 s, 153 (160) | 0.049 s, 920 (1,095) |
| `f64` columns | 0.482 s, 94 (101) | 0.067 s, 676 (733) | 0.250 s, 181 (191) | 0.041 s, 1,117 (1,347) |
| lasR's packed records | 0.511 s, 89 (94) | 0.070 s, 645 (722) | 0.293 s, 154 (157) | 0.048 s, 943 (1,145) |
| `i32` columns, Z as integer | 0.531 s, 85 (91) | 0.071 s, 640 (700) | 0.268 s, 169 (173) | 0.044 s, 1,038 (1,200) |
| `i32` columns, integer cell | 0.143 s, 317 (341) | 0.021 s, 2,124 (2,332) | 0.135 s, 335 (339) | 0.023 s, 1,976 (2,332) |

| Layout, over `f64` columns | 1 thread | 16 threads | 1 thread, v3 | 16 threads, v3 |
|---|---|---|---|---|
| `i32` columns, converted per point | 1.123 (1.118 to 1.149) | 1.058 (1.037 to 1.080) | 1.194 (1.168 to 1.199) | 1.238 (1.203 to 1.275) |
| lasR's packed records | 1.081 (1.069 to 1.097) | 1.031 (0.968 to 1.074) | 1.220 (1.158 to 1.224) | 1.178 (1.135 to 1.222) |
| `i32` columns, Z as integer | 1.111 (1.096 to 1.131) | 1.057 (1.017 to 1.161) | 1.106 (1.020 to 1.110) | 1.130 (1.080 to 1.157) |
| `i32` columns, integer cell | 0.296 (0.284 to 0.300) | 0.306 (0.294 to 0.335) | 0.560 (0.517 to 0.567) | 0.569 (0.562 to 0.593) |

The integer cell needs neither the conversion nor the rounding functions,
so it takes the same time in both builds: 3.4 times as fast as `f64`
columns in the default build, 1.8 times with x86-64-v3. The ratios of the
other kernels agree with the four earlier series.

`Classification == 2` into a bit mask:

| Data | 1 thread | 16 threads | 1 thread, v3 | 16 threads, v3 |
|---|---|---|---|---|
| `u8` column | 0.024 s, 1,862 | 0.004 s, 11,035 | 0.006 s, 7,417 | 0.001 s, 37,703 |
| lasR's packed records | 0.082 s, 550 | 0.024 s, 1,893 | 0.066 s, 682 | 0.024 s, 1,893 |

Bytes per point:

| Layout | Format 6, all attributes | Format 7, all attributes | X, Y, Z and classification |
|---|---|---|---|
| DM-2 columns, coordinates `i32` | 32 | 38 | 13 |
| The same, coordinates `f64` | 44 | 50 | 25 |
| lasR's packed records | 35 | 41 | 35 (lasR loads every attribute) |
| LAS records | 30 | 36 | 30 |

lasR's records are 1 byte of internal flags, X, Y, Z as `i32`, intensity,
return number, number of returns, classification, user data, point source,
scan angle as `f32`, scanner channel, GPS time, and one byte for the six
flag bits; RGB adds 6 bytes (`LASio.cpp`, `PointSchema.cpp` at the
reference commit). The DM-2 columns do not count the `buffered` bit of
DM-8.

### What the `laz` crate does and does not do (IO-28 to IO-31)

- IO-28: `laz` 0.14.0 decodes the file, sequentially and per chunk.
- IO-29: one chunk can be decoded on its own, from its own bytes, with the
  public `laz::record` module: `LayeredPointRecordDecompressor` (point
  formats 6 and more; `SequentialPointRecordDecompressor` below 6) on a
  `Cursor<&[u8]>` over the chunk, then the `RecordDecompressor` methods
  `set_fields_from(vlr.items())`, `set_selection(...)` and
  `decompress_many(...)`. It involves no rayon. It gives the same records,
  byte for byte, as the sequential decompressor and as
  `par_decompress_selective` on a table of one chunk, and the same checksum
  with selective decoding; its speed is the same (P0-4 results). Only the
  helper that picks the decompressor from the items is private. A first
  version of this document said that no public function decodes one chunk:
  that was wrong. For fixed-size chunks `ChunkTable::read_from` gives the
  chunk size as the count of the last chunk, as its documentation says; the
  count is derived from the header, as IO-29 requires.
- IO-30: selective decoding works for format 6 and gives the same X, Y, Z
  and classification. The fields it skips are not zeroed: every record of
  a chunk holds the value of the first point of the chunk (checked on the
  second chunk: intensity, the flag bits, user data, scan angle, point
  source and GPS time are constant over its 50,000 records). The byte that
  holds the flag bits also holds the scanner channel, which is decoded. The
  engine must not expose an attribute it did not decode.
- IO-31: the writer was not exercised by these measurements.

### Outcomes

**P0-4 rule: `laz` at 80 % or more of lasR's single-thread decoding speed.
Yes.** The closest like-for-like pair is `laz` loading the file into DM-2
columns on one thread against lasR's `reader() + nothing(read = TRUE)` with
`sequential()`: both decode every attribute of every point and keep the
whole cloud in memory, allocated and freed in the timed part. They are not
identical: lasR builds 35-byte records, reads every point once more for the
bounding box, and reads the file from a memory file system where `laz`
reads it from memory. In paired rounds `laz` is **1.64 times** as fast
(lowest round 1.47); from the medians of the two separate series, 1.40
(12.0 s against 16.9 s). Decoding alone, without lasR's conversion and
storage, the `laz` sequential decompressor runs at 1.03 times the speed of
LAStools' `laszip -dry` (0.80 to 1.87 over the rounds): the same speed
within the noise of this machine. With threads, `laz` per chunk reaches
34.5 million points per second at 16 threads (9.0 times one thread) and the
load 30.1; lasR's `read` reaches 13.6 (5.1 times one thread), limited by
its main thread, which copies every point into the cloud.

**P0-5 rule: `i32` kernel within 10 % of the `f64` kernel.** Converting
the coordinates to `f64` per point, as the rule was written: with the
default build **no at 1 thread** (the `i32` kernel takes 1.127 times the
time of `f64` over the four first series, 1.123 over the three last),
**yes at 16 threads** (1.054 and 1.058); with the x86-64-v3 build no at
either (1.180 to 1.194 and 1.225 to 1.238). Keeping Z as an integer helps
little (1.06 to 1.15). Computing the cell on the stored integers, which
DM-16 allows because it gives the same raster, turns the result over: the
`i32` kernel takes **0.296 of the `f64` time at 1 thread and 0.306 at 16**
(default build), 0.560 and 0.569 (x86-64-v3). That path needs a resolution
that is a whole number of units of the scale and grid edges on whole
units, as here (scale 0.01, 1 m cells); otherwise the kernel must convert
per point and the ratios above apply. Points on the outer edges take the
`f64` formula in any case (467 points here). The `i32` layout also uses 32 bytes per point against 44, and 13
against 25 for X, Y, Z and classification.

**QR-2: 1.5 times faster when decoding Z and classification only.**
Measured on decoding alone: 1.51 with the sequential decompressor, 1.60 to
1.71 per chunk at 1 to 16 threads. When every column is still unpacked,
1.35 to 1.65.

### Not like for like

- lasR at "16" runs 14 decoding threads and its main thread; `laz` runs
  16 threads. The 14-thread column of `laz` is the closer comparison there,
  and gives the same speed.
- lasR is built with `-O2` and the hardening flags of R on Ubuntu, as its
  users get it; the Rust programs with opt-level 3. LAStools is built with
  `-O3`.
- lasR reads the file from the memory file system through its own I/O; the
  Rust programs read it into memory before timing.
- The load of `laz` builds DM-2 columns, lasR's `read` its packed records
  plus a bounding box pass.
- With threads, lasR's `read` decodes on worker threads and stores on the
  main thread, so its CPU set holds one thread more than it has CPUs.
