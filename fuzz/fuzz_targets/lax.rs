//! A `.lax` index parsed from arbitrary bytes, checked against files, and
//! asked for the records of regions (IO-48). The two longest indexes of the
//! benchmark tiles are not seeds: the parser does nothing more in them, and
//! what libFuzzer makes of them takes most of its time.
//!
//! seeds: tests/data/lasr/**/*.lax tests/golden/lax/*_50337?.lax fuzz/seeds/form_*.lax
//! dictionary: dictionaries/lax.dict

#![no_main]

libfuzzer_sys::fuzz_target!(|data: &[u8]| {
    lasrust_fuzz::lax::index(data, lasrust_fuzz::meter::peak);
});
