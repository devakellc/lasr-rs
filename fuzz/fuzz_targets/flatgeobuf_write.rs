//! A layer and features made of arbitrary bytes, written as a FlatGeobuf file in
//! pieces, and read back with a reader of its own, also through the index (IO-70).
//!
//! seeds: tests/golden/flatgeobuf/*.fgb

#![no_main]

libfuzzer_sys::fuzz_target!(|data: &[u8]| {
    lasrust_fuzz::flatgeobuf::write(data, lasrust_fuzz::meter::peak);
});
