//! A GeoTIFF file opened from arbitrary bytes, and windows of it read (IO-59).
//!
//! seeds: tests/golden/geotiff_read/*.tif tests/golden/geotiff/*.tif fuzz/seeds/budget_*.tif
//! dictionary: dictionaries/geotiff.dict

#![no_main]

libfuzzer_sys::fuzz_target!(|data: &[u8]| {
    lasr_fuzz::geotiff::read(data, lasr_fuzz::meter::peak);
});
