//! The points of a LAS file opened from arbitrary bytes: read whole, by
//! ranges and with selections of attributes (IO-22 to IO-24, DM-2 to DM-4).
//!
//! seeds: tests/data/**/*.las fuzz/seeds/*_64k.las
//! dictionary: dictionaries/las.dict

#![no_main]

libfuzzer_sys::fuzz_target!(|data: &[u8]| {
    lasrust_fuzz::las::read(data, lasrust_fuzz::meter::peak);
});
