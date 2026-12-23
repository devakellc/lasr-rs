//! The texts of a filter, one a line, parsed as those of the reader and of
//! another stage, and evaluated on a few points (FX-1 to FX-9, FX-16).
//!
//! seeds: fuzz/seeds/filter_*.txt fuzz/seeds/budget_filter_*.txt
//! dictionary: dictionaries/filter.dict

#![no_main]

libfuzzer_sys::fuzz_target!(|data: &[u8]| {
    lasr_fuzz::filter::filter(data, lasr_fuzz::meter::peak);
});
