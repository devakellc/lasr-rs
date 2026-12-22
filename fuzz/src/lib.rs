//! The bodies of the fuzz targets of lasr-rs (QR-8). A target in
//! `fuzz_targets/` calls a plain function of a module here, and nothing
//! else, so that the same function runs on stable too: the tests of the
//! crate whose parser it fuzzes include its module with `#[path]` and call
//! it over a deterministic loop of mutations of the fixtures (for the LAS
//! reader, `crates/lasr-io/tests/las/hostile.rs`).
//!
//! A module of bodies uses only the public interface of the crates it
//! fuzzes and nothing of this package, so that it compiles in both places.
//! Each body takes the bytes of one input and returns a summary that the
//! tests may count; it panics when the property of its target fails.
//!
//! To add a target: a module here (or a function in one), a file
//! `fuzz_targets/<name>.rs` that calls it, whose first lines name its seeds
//! and its dictionary (see `targets.py`), and its line in the `bin` list of
//! `Cargo.toml`. The nightly job runs every target of that list.

#![forbid(unsafe_code)]

pub mod las;
