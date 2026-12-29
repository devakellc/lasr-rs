//! The bodies of the fuzz targets of lasrust (QR-8). A target in
//! `fuzz_targets/` calls a plain function of a module here, and nothing
//! else, so that the same function runs on stable too: the tests of the
//! crate whose parser it fuzzes include its module with `#[path]` and call
//! it over a deterministic loop of mutations of the fixtures (for the LAS
//! reader, `crates/lasrust-io/tests/las/hostile.rs`; for the `.lax`
//! index, `crates/lasrust-io/tests/lax/hostile.rs`; for S3 access,
//! `crates/lasrust-io/tests/s3/hostile.rs`; for virtual point clouds,
//! `crates/lasrust-io/tests/catalog/hostile.rs`; for the CRS,
//! `crates/lasrust-core/tests/crs_hostile.rs`; for GeoTIFF files,
//! `crates/lasrust-io/tests/geotiff/hostile.rs`; for the writer of GeoJSON files,
//! `crates/lasrust-io/tests/geojson/hostile.rs`, and for that of FlatGeobuf files,
//! `crates/lasrust-io/tests/flatgeobuf/hostile.rs`, of GeoPackage files,
//! `crates/lasrust-io/tests/geopackage/hostile.rs`; for filters and metrics,
//! `crates/lasrust-algo/tests/hostile.rs`; for the JSON of
//! pipelines, `crates/lasrust-engine/tests/pipeline/hostile.rs`).
//!
//! A module of bodies uses only the public interface of the crates it
//! fuzzes and, of this package, the module `budget`, which those tests
//! include too, so that it compiles in both places. Each body takes the
//! bytes of one input and what counts its allocations, and returns a summary
//! that the tests may count; it panics when the property of its target
//! fails. It wraps every call of the product in a `Budget`, measured on the
//! inputs that cost the most: libFuzzer's own limits are absolute and see
//! nothing that is only out of proportion to a small input.
//!
//! `headers` is no module of bodies: it makes the headers of LAS files that
//! cost the most memory, for `tests/headers.rs` and the tests of `lasrust-io`.
//! Nor is `vectors`, which makes the features for the writers of vectors.
//!
//! To add a target: a module here (or a function in one), a file
//! `fuzz_targets/<name>.rs` that calls it, whose first lines name its seeds
//! and its dictionary (see `targets.py`), and its line in the `bin` list of
//! `Cargo.toml`. The nightly job runs every target of that list.

#![forbid(unsafe_code)]

pub mod budget;
pub mod copc;
pub mod crs;
pub mod ept;
pub mod filter;
pub mod flatgeobuf;
pub mod geojson;
pub mod geopackage;
pub mod geotiff;
pub mod headers;
pub mod las;
pub mod lax;
pub mod laz;
pub mod meter;
pub mod pipeline;
pub mod s3;
mod vectors;
pub mod vpc;
