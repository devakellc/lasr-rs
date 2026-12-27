//! A LAS or LAZ file opened from arbitrary bytes: its header, records,
//! extended records, CRS, header fields for a writer and warnings (IO-24).
//!
//! seeds: tests/data/**/*.las tests/data/**/*.laz fuzz/seeds/*_64k.las
//! dictionary: dictionaries/las.dict

#![no_main]

libfuzzer_sys::fuzz_target!(|data: &[u8]| {
    lasrust_fuzz::las::open(data, lasrust_fuzz::meter::peak);
});
