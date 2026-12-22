//! The CRS from arbitrary bytes: a WKT string, a GeoTIFF key directory and
//! EPSG codes (DM-35, DM-36).
//!
//! seeds: tests/data/wkt/*.wkt fuzz/seeds/crs/*.keys fuzz/seeds/crs/long.wkt
//! dictionary: dictionaries/las.dict

#![no_main]

libfuzzer_sys::fuzz_target!(|data: &[u8]| {
    lasr_fuzz::crs::read(data, lasr_fuzz::meter::peak);
});
