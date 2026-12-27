//! What the process takes, as the system tells it, beside the budget of a run that
//! writes (EN-24, EN-28). Each run is one of a process of its own, since the peak is
//! that of the process.

use std::process::Command;
use std::time::Instant;

use serde_json::json;

use super::engine::{On, on_engine};
use super::made;

const CASE: &str = "LASRUST_WRITE_MEMORY_CASE";
/// What a run may take beyond its budget, a part of it.
const BEYOND: f64 = 0.15;

/// The threads, whether the chunks are loaded, their size, the output, and the
/// budget in MiB.
const CASES: [(usize, bool, f64, &str, u64); 14] = [
    (1, false, 0.0, "all.las", 512),
    (1, true, 100.0, "all.laz", 512),
    (32, false, 0.0, "all.laz", 2048),
    (32, false, 100.0, "*.las", 2048),
    (32, true, 100.0, "all.las", 2048),
    (32, true, 100.0, "all.laz", 2048),
    (32, true, 100.0, "*.laz", 2048),
    (32, true, 100.0, "*.laz", 16384),
    (1, false, 0.0, "all.copc.laz", 512),
    (32, false, 0.0, "all.copc.laz", 2048),
    (32, true, 100.0, "all.copc.laz", 2048),
    (32, true, 100.0, "*.copc.laz", 2048),
    (2, false, 0.0, "all.copc.laz", 300),
    (2, false, 0.0, "all.copc.laz", 16384),
];

/// Those of [`CASES`] with a COPC file of one node, which holds all 45 million points,
/// and whether the run says that its memory was too little.
const ONE_NODE: [(usize, bool); 2] = [(12, true), (13, false)];

#[test]
#[ignore = "needs the data directory LASRUST_DATA"]
fn large_fixtures_benchmark_a_run_that_writes_stays_in_its_budget() {
    if let Ok(case) = std::env::var(CASE) {
        return one(case.parse().unwrap());
    }
    // Not every system tells the peak.
    if lasrust_engine::platform::process_memory().is_none() {
        return;
    }
    for case in 0..CASES.len() {
        let name = "memory::large_fixtures_benchmark_a_run_that_writes_stays_in_its_budget";
        let status = Command::new(std::env::current_exe().unwrap())
            .args(["--exact", name, "--include-ignored", "--nocapture"])
            .env(CASE, case.to_string())
            .status();
        assert!(status.unwrap().success(), "case {case}");
    }
}

fn one(case: usize) {
    let data = std::env::var("LASRUST_DATA").expect("LASRUST_DATA");
    let file = format!("{data}/benchmark/USGS_LPC_CA_NorthCoastRanges_B23_502378.laz");
    let (threads, loaded, chunk, output, budget) = CASES[case];
    let budget = budget << 20;
    // The directory for temporary files can be in memory.
    let out = made::directory();
    let mut write = json!({"algoname": "write_las", "output": out.0.join(output)});
    let one_node = ONE_NODE.iter().find(|(of, _)| *of == case);
    if one_node.is_some() {
        write["max_depth"] = json!(0);
    }
    let document = json!({"pipeline": [
        {"algoname": "build_catalog", "files": [file], "chunk": chunk},
        {"algoname": "reader"},
        write,
    ]});
    let on = On {
        threads,
        loaded,
        budget,
        ..On::default()
    };
    let start = Instant::now();
    let gave = on_engine(&document, on).unwrap();
    assert_eq!((gave.ended.message, gave.ended.failed.len()), (None, 0));
    let peak = lasrust_engine::platform::process_memory().unwrap().peak;
    println!(
        "case {case}: {:?}, {} files, {} MiB in {:.1?}, warnings {:?}",
        CASES[case],
        gave.files[0].len(),
        peak >> 20,
        start.elapsed(),
        gave.warnings,
    );
    // The chunks have a part of the budget, also beside a COPC file of the run.
    let alone = |warning: &String| warning.contains("0 bytes for chunks");
    assert!(!gave.warnings.iter().any(alone), "{:?}", gave.warnings);
    let said = |warning: &String| warning.contains("of memory more than there was");
    let said = gave.warnings.iter().any(said);
    assert_eq!(said, one_node.is_some_and(|(_, said)| *said));
    let within = peak as f64 <= budget as f64 * (1.0 + BEYOND);
    assert!(within || said, "{peak} of {budget}");
}
