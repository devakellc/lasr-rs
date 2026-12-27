//! The answer of a credential endpoint read from arbitrary bytes (IO-19).
//!
//! seeds: fuzz/seeds/s3_*.json
//! dictionary: dictionaries/s3.dict

#![no_main]

libfuzzer_sys::fuzz_target!(|data: &[u8]| {
    lasrust_fuzz::s3::credentials(data, lasrust_fuzz::meter::peak);
});
