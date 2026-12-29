//! A layer and features made of arbitrary bytes, written as a GeoPackage file in
//! pieces, and read back with a reader of its own (IO-72).
//!
//! seeds: tests/golden/geopackage/*.gpkg

#![no_main]

libfuzzer_sys::fuzz_target!(|data: &[u8]| {
    lasrust_fuzz::geopackage::write(data, lasrust_fuzz::meter::peak);
});
