# lasr-rs

A rewrite of the [lasR](https://github.com/r-lidar/lasR) point cloud processing
engine in Rust.

Status: the engine and the command line are there, with the stages that read,
filter, count, describe and write points, that change their attributes or their
CRS, that thin and order them, that find noise and the ground, that move points
by a matrix or give them heights above the ground, by a raster or by a
triangulation, that make rasters of their metrics, of the terrain or of the
canopy, that filter rasters, that find trees and their crowns, and that describe
the shape of the neighbours of a point. They write LAS, LAZ, COPC, GeoTIFF,
Cloud Optimized GeoTIFF, GeoJSON and FlatGeobuf files, and `.lax` indexes. There
is no release yet. A pipeline with a stage that is not there is refused before
anything is read. The [changelog](CHANGELOG.md) says what the first release has.

## Installing

A release has one archive for each platform: Linux on x86-64 and arm64, macOS on
arm64 and Windows on x86-64. Take it from the
[releases](https://github.com/devakellc/lasr-rs/releases), with the file
`SHA256SUMS`, unpack it, and put `lasr` where your shell finds it. It is one
file that needs nothing else installed; on Linux it needs glibc 2.35 or later
(Ubuntu 22.04, Debian 12). On an older Linux, such as RHEL 8 or 9 or Debian 11,
build it from source there, as below; `ldd --version` prints the version of
glibc.

```sh
sha256sum --check --ignore-missing SHA256SUMS
tar -xzf lasr-VERSION-linux-x86_64.tar.gz
```

The programs are not signed. macOS refuses to start one that a browser fetched
until `xattr -d com.apple.quarantine lasr` has removed its mark; Windows asks
once.

From source, with [rustup](https://rustup.rs) and a C compiler, which the TLS
library needs (on Windows that of the Visual Studio Build Tools, which Rust
needs too):

```sh
git clone https://github.com/devakellc/lasr-rs
cd lasr-rs
cargo build --release      # the program is target/release/lasr
```

`--no-default-features` builds it without network access and without the C
compiler.

## A first pipeline

A pipeline is a JSON file, as lasR writes it. This one, `pipeline.json`, counts
the ground points of a directory of LAS and LAZ files:

```json
{
  "processing": {"ncores": 8},
  "pipeline": [
    {"algoname": "build_catalog", "files": ["tiles/"], "chunk": 500},
    {"algoname": "reader"},
    {"algoname": "summarise", "filter": ["Classification == 2"]}
  ]
}
```

```sh
lasr info tiles/                                # what the headers say
lasr plan pipeline.json                         # what a run would read, and how
lasr run pipeline.json --memory 4G > result.json
```

This one cuts the same files into chunks of 50 m and writes a LAZ file of each
chunk that has points beside noise. The `*` is replaced by the name of the
chunk, and without it one file is written for the run; `clipped/` is made:

```json
{
  "pipeline": [
    {"algoname": "build_catalog", "files": ["tiles/"], "chunk": 50},
    {"algoname": "reader"},
    {"algoname": "write_las", "filter": ["Classification != 7"],
     "output": "clipped/*.laz"}
  ]
}
```

The result goes to standard output, or to the file of `--result`; progress,
warnings and errors go to standard error. The exit status is 0 when all went
well, 1 when the run or a chunk failed, 2 when the pipeline is refused, and 130,
143, 129 or 152 after a signal.

[docs/pipelines.md](docs/pipelines.md) is the reference: every stage and its
keys with examples, filters, metrics, options, result and report. `lasr help`
lists the options. `--memory` is what a run plans with, not a limit that holds:
the process can take more, up to a third more of 1 GiB in what was measured.

`lasr info` prints the headers of LAS, LAZ and COPC files, of the files of
directories, virtual point clouds and EPT datasets, on this machine, over HTTP
or on S3, with `--json` for scripts:

```sh
lasr info tiles/ --json
lasr info s3://bucket/tiles.vpc
```

A file or a directory that is missing or cannot be read is named on standard
error and does not hide the others; the exit status is then 1.

## Documents

- [Pipelines](docs/pipelines.md): the reference of the JSON of a pipeline.
- [Results](docs/results.md): the result and the report of a run, for programs
  that read them.
- [C interface](docs/c-interface.md): lasr-rs as a library, for programs in C and
  in languages that call C.
- [Changelog](CHANGELOG.md): what a release has, and what differs from lasR.
- [Specification](docs/spec.md): what is built, as numbered requirements.
- [Implementation plan](docs/plan.md): in which order, and how each step is
  checked.
- [Benchmarks](docs/benchmarks.md): the measurements of the plan, with the
  machine, the data and the commands. The programs of phase 0 that take them are
  in `spikes/`, outside the workspace; the readers are measured by
  `tools/bench/readers.sh`.

## Building

The Rust toolchain is pinned in [rust-toolchain.toml](rust-toolchain.toml);
rustup installs it on first use, or with `rustup toolchain install` run in the
repository. No system library is needed.

```sh
cargo build --release          # the binary is target/release/lasr
cargo test --workspace
cargo test --workspace --no-default-features   # without network access
cargo fmt --all --check
cargo clippy --workspace --all-targets -- -D warnings
cargo deny check               # needs cargo-deny 0.22
```

The tests need a C compiler, also without network access, and Python 3.8 or
newer: they compile a program that uses the C interface, and run the binding in
Python that its documentation shows. A test fails when one of the two is missing.

Continuous integration runs these on Linux, macOS and Windows; see
[.github/workflows/ci.yml](.github/workflows/ci.yml). The long jobs (the corpus
through lasR, reads from an S3 server, Miri, the fuzz targets) and one that
reads from a public server are in
[.github/workflows/nightly.yml](.github/workflows/nightly.yml), which runs every
night on `main`.

## Test data

Small fixtures are committed under `tests/data`; large ones and the benchmark
tiles are fetched into a data directory. See
[tests/data/README.md](tests/data/README.md).

```sh
python3 tools/fixtures/generate.py --check   # the synthetic fixtures
python3 tools/data/fetch.py                  # the large files, into data/
```

## License

GPL-3, see [LICENSE](LICENSE). lasr-rs is a port of lasR, which is distributed
under the same license. [THIRD_PARTY.md](THIRD_PARTY.md) lists what was
translated from other projects, and `lasr version --licenses` prints the
licenses of the libraries that a program holds.
