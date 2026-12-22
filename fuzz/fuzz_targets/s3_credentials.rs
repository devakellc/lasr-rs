//! The answer of a credential endpoint read from arbitrary bytes (IO-19).
//!
//! seeds: fuzz/seeds/s3_*.json
//! dictionary: dictionaries/s3.dict

#![no_main]

libfuzzer_sys::fuzz_target!(|data: &[u8]| {
    lasr_fuzz::s3::credentials(data, lasr_fuzz::meter::peak);
});
