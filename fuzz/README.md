# Fuzz targets

The fuzz targets of lasr-rs (QR-8), a package outside the workspace. The job
`fuzz` of [nightly.yml](../.github/workflows/nightly.yml) runs each of them
with [cargo-fuzz](https://github.com/rust-fuzz/cargo-fuzz) and libFuzzer on a
nightly toolchain, both pinned there.

| Path | What it holds |
|---|---|
| `fuzz_targets/` | One file per target, which names its seeds and dictionary and calls a body |
| `src/` | The bodies, also run by the tests of the crates they fuzz; the memory budgets and the allocator that counts them |
| `seeds/` | The seeds that no fixture gives, and the files that cost the most memory (`budget_*`), written by `seeds.py` |
| `targets.py` | The targets, their seeds and their libFuzzer options |
| `tests/` | The bodies over the fixtures and `seeds/` with the allocator that counts, on stable; and what LAS files with hostile headers take, which `src/headers.rs` makes |

`src/lib.rs` says how to add a target.

## Run a target

From the root of the repository, with a nightly toolchain and cargo-fuzz:

```sh
cargo +nightly fuzz run --debug-assertions las_open -- \
  -max_total_time=300 $(python3 fuzz/targets.py prepare las_open)
```

`prepare` empties `fuzz/corpus/<target>` and fills it with the seeds and with
the files of `fuzz/kept/<target>`, if there are any. The nightly job puts there
what the last run on `main` found; to do the same by hand:

```sh
gh run download <run> --name fuzz-corpus-las_open --dir fuzz/kept/las_open
```

## Run a finding again

A failed job keeps the input as the artifact `fuzz-<target>`: a file named
`crash-`, `oom-`, `timeout-` or `leak-` and the SHA-1 of its bytes. The log of
the step says what failed, with the stack. To run it again:

```sh
gh run download <run> --name fuzz-las_open --dir fuzz/artifacts/las_open
cargo test --manifest-path fuzz/Cargo.toml        # on stable
cargo +nightly fuzz run --debug-assertions las_open fuzz/artifacts/las_open/<file>
```

The tests run every file under `fuzz/artifacts` through every body and print
the name of the one that fails. They have no address sanitizer and no limit
of time, so an input that passes them needs the third line.
`cargo +nightly fuzz tmin` with the same arguments makes the input smaller.

A finding is fixed with a test that holds its input, made small, or with a
fixture or a file of `seeds.py` when it shows something the seeds lack.

"allocation out of proportion to the input" means that a call held more
memory than its budget in the module of the body. Raise the budget only when
the memory is needed and grows no faster than the input.
