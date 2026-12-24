//! The memory that building an index takes, against what it says beforehand
//! (EN-13, SX-5), as the system measures it. Each index is built in a process of
//! its own, this test again, since the allocator keeps what was freed before.

#![cfg(all(target_os = "linux", not(miri)))]

use std::fs;
use std::hint::black_box;
use std::process::Command;

use lasr_algo::index::{Groups, KdTree, Partition, Points};
use lasr_core::Scaling;

/// A line of `/proc/self/status`, in bytes.
fn status(name: &str) -> u64 {
    let text = fs::read_to_string("/proc/self/status").unwrap();
    let line = text.lines().find_map(|line| line.strip_prefix(name));
    let kib = line.unwrap().trim_start_matches(':').trim();
    kib.trim_end_matches(" kB").parse::<u64>().unwrap() * 1024
}

/// Builds something that says it takes `said` bytes at most.
fn check<T>(what: &str, said: u64, build: impl FnOnce() -> T) {
    // The highest number so far becomes the present one.
    fs::write("/proc/self/clear_refs", "5").unwrap();
    let before = status("VmRSS");
    let built = black_box(build());
    let taken = status("VmHWM").saturating_sub(before);
    drop(built);
    println!("{what}: {taken} bytes of {said}");
    // The system counts in batches for each processor, which can be some MiB off.
    let off = 5 << 20;
    assert!(taken < said + off, "{what}: {taken} of {said}");
    assert!(taken + off > said / 10 * 8, "{what}: {taken} of {said}");
}

const POINTS: usize = 500_000;
const CASES: [&str; 3] = ["tree", "partition", "groups"];
/// Which index a process builds; none for the one that starts the others.
const CASE: &str = "LASR_TEST_INDEX_MEMORY";

#[test]
fn building_takes_the_memory_that_it_says() {
    if let Ok(case) = std::env::var(CASE) {
        return measure(&case);
    }
    for case in CASES {
        let output = Command::new(std::env::current_exe().unwrap())
            .args(["--nocapture", "building_takes_the_memory_that_it_says"])
            .env(CASE, case)
            .output()
            .unwrap();
        let [out, error] = [output.stdout, output.stderr].map(|t| String::from_utf8(t).unwrap());
        assert!(output.status.success(), "{case}: {out}{error}");
        // It did measure.
        assert!(out.contains(" bytes of "), "{case}: {out}");
        println!("{out}");
    }
}

fn measure(case: &str) {
    let column = |factor: u32| -> Vec<i32> {
        let values = (0..POINTS as u32).map(|i| (i.wrapping_mul(factor) >> 8) as i32);
        values.collect()
    };
    let c = [2_654_435_769, 1_779_033_703, 3_144_134_277].map(column);
    let pool = rayon::ThreadPoolBuilder::new().num_threads(4);
    pool.build().unwrap().install(|| {
        // The threads are there before the measurement.
        rayon::broadcast(|_| ());
        let space = Points::new([&c[0], &c[1], &c[2]], [Scaling::IDENTITY; 3], None).unwrap();
        let plane = Points::new([&c[0], &c[1]], [Scaling::IDENTITY; 2], None).unwrap();
        // A key for each point, the most there can be.
        let spread = |i: usize| Some((i as u64).wrapping_mul(0x9E37_79B9_7F4A_7C15));
        match case {
            "tree" => check(case, KdTree::<3>::bytes(POINTS), || KdTree::new(&space)),
            "partition" => check(case, Partition::bytes_to_build(POINTS), || {
                Partition::new(&plane)
            }),
            "groups" => check(case, Groups::bytes_to_build(POINTS), || {
                Groups::new(POINTS, spread)
            }),
            _ => panic!("{case}"),
        }
    });
}
