//! A layer and features made of arbitrary bytes, written as a GeoJSON file in
//! pieces, and read back with a JSON parser (IO-62).
//!
//! seeds: tests/golden/geojson/*.geojson

#![no_main]

libfuzzer_sys::fuzz_target!(|data: &[u8]| {
    lasr_fuzz::geojson::write(data, lasr_fuzz::meter::peak);
});
