//! The JSON document of a pipeline read from arbitrary bytes, its stages
//! compared with a tree of the same text (EN-4 to EN-8, EN-50).
//!
//! seeds: tests/corpus/*_*.json tests/corpus/handwritten/*.json fuzz/seeds/*.pipeline
//! dictionary: dictionaries/pipeline.dict

#![no_main]

libfuzzer_sys::fuzz_target!(|data: &[u8]| {
    lasrust_fuzz::pipeline::read(data, lasrust_fuzz::meter::peak);
});
