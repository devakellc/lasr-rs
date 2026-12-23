//! The XML in which S3 says why it refuses a request, from arbitrary bytes
//! (IO-21).
//!
//! seeds: fuzz/seeds/s3_*.xml
//! dictionary: dictionaries/s3.dict

#![no_main]

libfuzzer_sys::fuzz_target!(|data: &[u8]| {
    lasr_fuzz::s3::refusal(data, lasr_fuzz::meter::peak);
});
