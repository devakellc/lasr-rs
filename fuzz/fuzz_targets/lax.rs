//! A `.lax` index parsed from arbitrary bytes, checked against files, and
//! asked for the records of regions (IO-48).
//!
//! seeds: tests/data/lasr/**/*.lax tests/golden/lax/*.lax fuzz/seeds/form_*.lax
//! dictionary: dictionaries/lax.dict

#![no_main]

libfuzzer_sys::fuzz_target!(|data: &[u8]| {
    lasr_fuzz::lax::index(data, lasr_fuzz::meter::peak);
});
