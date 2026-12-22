//! The units and points of a LAZ file opened from arbitrary bytes: its
//! LASzip record, its chunk table, its chunks (IO-28 to IO-30).
//!
//! seeds: tests/data/**/*.laz tests/golden/laz/made/laszip-chunk30/*.laz tests/golden/laz/made/laszip-items/*.laz tests/golden/laz/made/laszip-variable/*.laz tests/golden/laz/made/empty/*.laz tests/golden/laz/made/pdal/*.laz fuzz/seeds/laz_*.laz
//! dictionary: dictionaries/laz.dict
//! max_len: 512

#![no_main]

libfuzzer_sys::fuzz_target!(|data: &[u8]| {
    lasr_fuzz::laz::read(data, lasr_fuzz::meter::peak);
});
