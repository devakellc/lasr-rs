//! The hierarchy of a COPC file opened from arbitrary bytes: its info record,
//! its pages, the nodes of queries, and the points of some (IO-32 to IO-36).
//!
//! seeds: tests/data/**/*.copc.laz tests/golden/copc/made/**/*.copc.laz fuzz/seeds/copc_*.laz
//! dictionary: dictionaries/copc.dict

#![no_main]

libfuzzer_sys::fuzz_target!(|data: &[u8]| {
    lasrust_fuzz::copc::read(data, lasrust_fuzz::meter::peak);
});
