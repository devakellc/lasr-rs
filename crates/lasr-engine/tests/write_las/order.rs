//! IO-67 on a whole tile: its points as they are, by GPS time and shuffled, with little
//! memory and with much, give the same COPC file. Each run is one of a process of its own,
//! since the peak of the memory is that of the process.

use std::collections::BTreeMap;
use std::path::Path;
use std::process::Command;
use std::time::Instant;

use serde_json::json;

use super::copc::{sum, sum_of};
use super::copc_check::check;
use super::engine::{On, on_engine};
use super::made;

const RUN: &str = "LASR_RS_COPC_ORDER_RUN";
const NAME: &str = "order::large_fixtures_benchmark_the_order_of_the_points_does_not_count";
/// What a run may take beyond its budget, a part of it, as in `memory`.
const BEYOND: f64 = 0.15;

/// The points, the threads and the budget in MiB. They take 1.3 GiB as records.
const RUNS: [(&str, usize, u64); 5] = [
    ("as they are", 8, 1024),
    ("by GPS time", 8, 1024),
    ("shuffled", 8, 1024),
    ("shuffled", 2, 300),
    ("as they are", 8, 16384),
];

/// The records of a LAS file of format 6, and their length.
fn records(las: &[u8]) -> (usize, usize) {
    let start = u32::from_le_bytes(las[96..100].try_into().unwrap()) as usize;
    let length = usize::from(u16::from_le_bytes([las[105], las[106]]));
    assert_eq!((las[104], (las.len() - start) % length), (6, 0));
    (start, length)
}

/// Writes the file of `las` with its records in the order of a key.
fn sorted(las: &[u8], to: &Path, key: impl Fn(u32, &[u8]) -> u64) {
    let (start, length) = records(las);
    let of = |i: u32| &las[start + i as usize * length..][..length];
    let points = ((las.len() - start) / length) as u32;
    let mut order: Vec<(u64, u32)> = (0..points).map(|i| (key(i, of(i)), i)).collect();
    order.sort_unstable();
    let mut out = Vec::with_capacity(las.len());
    out.extend_from_slice(&las[..start]);
    order
        .iter()
        .for_each(|&(_, i)| out.extend_from_slice(of(i)));
    std::fs::write(to, out).unwrap();
}

#[test]
#[ignore = "needs the data directory LASR_RS_DATA"]
fn large_fixtures_benchmark_the_order_of_the_points_does_not_count() {
    if let Ok(run) = std::env::var(RUN) {
        let run: Vec<&str> = run.split('|').collect();
        return one(
            run[0],
            run[1],
            run[2].parse().unwrap(),
            run[3].parse().unwrap(),
        );
    }
    let data = std::env::var("LASR_RS_DATA").expect("LASR_RS_DATA");
    let tile = format!("{data}/benchmark/USGS_LPC_CA_NorthCoastRanges_B23_503379.laz");
    let dir = made::directory();
    let at = |name: &str| dir.0.join(name);
    let document = json!({"pipeline": [
        {"algoname": "build_catalog", "files": [tile]},
        {"algoname": "reader"},
        {"algoname": "write_las", "output": at("as they are.las"), "version": 4, "pdrf": 6},
    ]});
    let on = On {
        threads: 8,
        ..On::default()
    };
    assert_eq!(on_engine(&document, on).unwrap().ended.message, None);
    let las = std::fs::read(at("as they are.las")).unwrap();
    sorted(&las, &at("by GPS time.las"), |_, record| {
        // Times from 0 on have the order of their bits.
        u64::from_le_bytes(record[22..30].try_into().unwrap())
    });
    sorted(&las, &at("shuffled.las"), |i, _| {
        (u64::from(i) + 1)
            .wrapping_mul(0x9e37_79b9_7f4a_7c15)
            .rotate_left(29)
    });
    let (start, length) = records(&las);
    let expected = sum(&las[start..], length);
    assert!(expected.0 > 40_000_000);
    drop(las);

    let mut first = None;
    for (points, threads, budget) in RUNS {
        let out = at("a.copc.laz");
        // So that no run is compared with the file of the one before it.
        let _ = std::fs::remove_file(&out);
        let run = [
            at(&format!("{points}.las")).display().to_string(),
            out.display().to_string(),
            threads.to_string(),
            budget.to_string(),
        ];
        let status = Command::new(std::env::current_exe().unwrap())
            .args(["--exact", NAME, "--include-ignored", "--nocapture"])
            .env(RUN, run.join("|"))
            .status();
        let run = format!("{points}, {threads} threads, {budget} MiB");
        assert!(status.unwrap().success(), "{run}");
        let file = std::fs::read(&out).unwrap();
        println!("{run}: {} bytes", file.len());
        assert!(*first.get_or_insert_with(|| file.clone()) == file, "{run}");
    }
    let report = check(&first.unwrap()).holds();
    assert_eq!(sum_of(&report), expected);
    let mut depths: BTreeMap<i32, (usize, usize)> = BTreeMap::new();
    for (key, records) in &report.records {
        let depth = depths.entry(key[0]).or_default();
        depth.0 += 1;
        depth.1 += records.len() / length;
    }
    println!("nodes and points of each depth: {depths:?}");
}

/// A run, and that it stayed in its memory.
fn one(file: &str, out: &str, threads: usize, budget: u64) {
    let document = json!({"pipeline": [
        {"algoname": "build_catalog", "files": [file]},
        {"algoname": "reader"},
        {"algoname": "write_las", "output": out},
    ]});
    let budget = budget << 20;
    let on = On {
        threads,
        budget,
        ..On::default()
    };
    let start = Instant::now();
    let gave = on_engine(&document, on).unwrap();
    assert_eq!((gave.ended.message, gave.ended.failed.len()), (None, 0));
    let took = start.elapsed();
    println!("{took:.1?}, warnings {:?}", gave.warnings);
    // Not every system tells the peak.
    if let Some(memory) = lasr_engine::platform::process_memory() {
        println!("peak: {} MiB", memory.peak >> 20);
        let most = budget as f64 * (1.0 + BEYOND);
        assert!(memory.peak as f64 <= most, "{} of {budget}", memory.peak);
    }
    // With less than is asked for (IO-66) a run says that it had too little, also when it
    // stays in the budget: it counts the most that encoding can take. That it does shows that
    // these are still the words that must not come otherwise.
    let little = |warning: &String| warning.contains("more than there was");
    let is_enough = budget >= 1 << 30;
    let said = gave.warnings.iter().any(little);
    assert_eq!(said, !is_enough, "{:?}", gave.warnings);
}
