//! Names of metrics, one a line, parsed and evaluated on a few points (FX-10
//! to FX-12).
//!
//! seeds: fuzz/seeds/metric_*.txt fuzz/seeds/budget_metric_*.txt
//! dictionary: dictionaries/metric.dict

#![no_main]

libfuzzer_sys::fuzz_target!(|data: &[u8]| {
    lasr_fuzz::filter::metrics(data, lasr_fuzz::meter::peak);
});
