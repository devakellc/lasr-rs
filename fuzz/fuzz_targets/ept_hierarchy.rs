//! The hierarchy files of an EPT dataset read from arbitrary bytes, and the
//! nodes selected in them (IO-39).
//!
//! seeds: tests/data/**/ept-hierarchy/*.json fuzz/seeds/ept/pages.json fuzz/seeds/ept/nodes.json
//! dictionary: dictionaries/ept.dict

#![no_main]

libfuzzer_sys::fuzz_target!(|data: &[u8]| {
    lasrust_fuzz::ept::hierarchy(data, lasrust_fuzz::meter::peak);
});
