//! A shared credentials or config file of AWS read from arbitrary bytes, as
//! either of the two (IO-19).
//!
//! seeds: fuzz/seeds/s3_*.aws
//! dictionary: dictionaries/s3.dict

#![no_main]

libfuzzer_sys::fuzz_target!(|data: &[u8]| {
    lasrust_fuzz::s3::shared_file(data, lasrust_fuzz::meter::peak);
});
