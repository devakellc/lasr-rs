# lasr-rs

A rewrite of the [lasR](https://github.com/r-lidar/lasR) point cloud
processing engine in Rust.

Status: phase 1 of the plan is done, and phase 2a, the engine, is under way.
`lasr info` prints the headers of LAS, LAZ and COPC files, virtual point clouds
and EPT datasets, on this machine, over HTTP or on S3, and of the files of local
directories. A file or a directory that is missing or cannot be read is named on
standard error and does not hide the others; the exit status is then 1.
`lasr plan` prints what a pipeline would read, and how, with estimates, and
`lasr run` runs one of the stages that are built so far: the reader with its
queries and flags, those that filter points or stop (`filter`, `stop_if`), that
change attributes or the CRS (`edit_attribute`, `add_attribute`,
`remove_attribute`, `keep_attributes`, `add_rgb`, `remove_rgb`, `set_crs`), that
thin, classify or order points (`filter_grid`, `sampling_voxel`,
`sampling_pixel`, `sampling_poisson`, `classify_with_ivf`, `sort`), that find
noise (`classify_with_sor`, `classify_with_ipf`), that move points by a matrix
(`load_matrix` and `transform_with` it), and `summarise`, `rasterize`, `info`,
`nothing` and `write_las`. A raster is a GeoTIFF, one for the run or one for each
chunk, and an output that ends in `.vrt` is a VRT that shows those of the chunks
as one. The VRT and its files get their names when the run ends; a run that is
killed at that moment can leave new files and no VRT. A pipeline with another
stage is refused before anything is read.

```sh
lasr info tiles/ --json
lasr info s3://bucket/tiles.vpc
lasr plan pipeline.json --memory 16G
lasr run pipeline.json --memory 16G > result.json
lasr version
```

A pipeline is a JSON file, as lasR writes it:

```json
{"processing": {"ncores": 8}, "pipeline": [
  {"algoname": "build_catalog", "files": ["tiles/"], "chunk": 500, "buffer": 0},
  {"algoname": "reader"},
  {"algoname": "summarise", "filter": ["Classification == 2"]}]}
```

`write_las` writes LAS or LAZ, by the extension: one file for each chunk when
the name has a `*`, which the name of the chunk replaces, and otherwise one for
the run. This cuts two files of the repository into chunks of 50 m, and writes a
LAZ file of each chunk that has points beside noise. `clipped/` is made:

```sh
cat > clip.json <<'END'
{"pipeline": [
  {"algoname": "build_catalog", "files": ["tests/data/synthetic/edges/tiles/"],
   "chunk": 50},
  {"algoname": "reader"},
  {"algoname": "write_las", "filter": ["Classification != 7"],
   "output": "clipped/*.laz"}]}
END
lasr run clip.json
```

The result goes to standard output, or to the file of `--result`; progress,
warnings and errors go to standard error. The exit status is 0 when all went
well, 1 when the run or a chunk failed, 2 when the pipeline is refused, and 130,
143 or 129 after a signal. `lasr help` lists the options. `--memory` is what a
run plans with, not a limit that holds: the process can take more, up to a third
more of 1 GiB in what was measured.

## Documents

- [Specification](docs/spec.md): what is built, as numbered requirements.
- [Implementation plan](docs/plan.md): in which order, and how each step is
  checked.
- [Benchmarks](docs/benchmarks.md): the measurements of the plan, with the
  machine, the data and the commands. The programs of phase 0 that take them
  are in `spikes/`, outside the workspace; the readers are measured by
  `tools/bench/readers.sh`.

## Building

The Rust toolchain is pinned in [rust-toolchain.toml](rust-toolchain.toml);
rustup installs it on first use, or with `rustup toolchain install` run in
the repository. No system library is needed.

```sh
cargo build --release          # the binary is target/release/lasr
cargo test --workspace
cargo test --workspace --no-default-features   # without network access
cargo fmt --all --check
cargo clippy --workspace --all-targets -- -D warnings
cargo deny check               # needs cargo-deny 0.22
```

Continuous integration runs these on Linux, macOS and Windows; see
[.github/workflows/ci.yml](.github/workflows/ci.yml). The long jobs (the corpus
through lasR, reads from an S3 server, Miri, the fuzz targets) and one that
reads from a public server are in
[.github/workflows/nightly.yml](.github/workflows/nightly.yml), which runs
every night on `main`.

## Test data

Small fixtures are committed under `tests/data`; large ones and the
benchmark tiles are fetched into a data directory. See
[tests/data/README.md](tests/data/README.md).

```sh
python3 tools/fixtures/generate.py --check   # the synthetic fixtures
python3 tools/data/fetch.py                  # the large files, into data/
```

## License

GPL-3, see [LICENSE](LICENSE). lasr-rs is a port of lasR, which is distributed
under the same license.
