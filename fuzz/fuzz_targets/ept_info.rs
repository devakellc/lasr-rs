//! An `ept.json` read from arbitrary bytes, and the CRS it gives (IO-37,
//! DM-35).
//!
//! seeds: tests/data/**/ept.json fuzz/seeds/ept/info_*.json
//! dictionary: dictionaries/ept.dict

#![no_main]

libfuzzer_sys::fuzz_target!(|data: &[u8]| {
    lasrust_fuzz::ept::info(data, lasrust_fuzz::meter::peak);
});
