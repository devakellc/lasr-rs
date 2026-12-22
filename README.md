# lasr-rs

A rewrite of the [lasR](https://github.com/r-lidar/lasR) point cloud
processing engine in Rust.

Status: design stage. Nothing is usable yet.

## Documents

- [Specification](docs/spec.md): what is built, as numbered requirements.
- [Implementation plan](docs/plan.md): in which order, and how each step is
  checked.
- [Benchmarks](docs/benchmarks.md): the measurements of the plan, with the
  machine, the data and the commands. The programs of phase 0 that take them
  are in `spikes/`, outside the workspace.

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
[.github/workflows/ci.yml](.github/workflows/ci.yml). The long jobs (the
corpus through lasR, reads from an S3 server, Miri, the fuzz targets) are in
[.github/workflows/nightly.yml](.github/workflows/nightly.yml). It has no
schedule yet: it runs when it is started by hand.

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
