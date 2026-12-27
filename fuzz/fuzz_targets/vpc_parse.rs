//! A virtual point cloud (`.vpc`) parsed from arbitrary bytes, its features
//! compared with a tree of the same text (IO-46).
//!
//! seeds: tests/data/**/*.vpc fuzz/seeds/vpc_*.vpc
//! dictionary: dictionaries/vpc.dict

#![no_main]

libfuzzer_sys::fuzz_target!(|data: &[u8]| {
    lasrust_fuzz::vpc::parse(data, lasrust_fuzz::meter::peak);
});
