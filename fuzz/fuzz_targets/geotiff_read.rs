//! A GeoTIFF file opened from arbitrary bytes, and windows of it read (IO-59);
//! or, when it starts as XML, the file beside one that may hold its CRS.
//!
//! seeds: tests/golden/geotiff_read/*.tif tests/golden/geotiff/*.tif fuzz/seeds/budget_*.tif tests/golden/geotiff/*.aux.xml
//! dictionary: dictionaries/geotiff.dict

#![no_main]

libfuzzer_sys::fuzz_target!(|data: &[u8]| {
    if data.starts_with(b"<") {
        lasrust_fuzz::geotiff::beside(data, lasrust_fuzz::meter::peak);
    } else {
        lasrust_fuzz::geotiff::read(data, lasrust_fuzz::meter::peak);
    }
});
