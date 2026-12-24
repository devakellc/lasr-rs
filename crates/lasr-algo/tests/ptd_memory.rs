//! That `classify_with_ptd` takes no more than `ptd::memory` says (AL-10, EN-13), as the
//! system measures it, in a process of its own as the other tests of memory. That no
//! list grows beyond the room that was counted, which the system need not show, is an
//! assertion in `ptd` itself.

#![cfg(all(target_os = "linux", not(miri)))]

use std::fs;

use lasr_algo::ptd::{Parameters, classify, memory};
use lasr_core::Scaling;

/// A line of `/proc/self/status`, in bytes.
fn status(name: &str) -> u64 {
    let text = fs::read_to_string("/proc/self/status").unwrap();
    let line = text.lines().find_map(|line| line.strip_prefix(name));
    let kib = line.unwrap().trim_start_matches(':').trim();
    kib.trim_end_matches(" kB").parse::<u64>().unwrap() * 1024
}

/// Points on a slope with a little noise, 0.5 m apart, each alone in its cell.
fn cloud(side: i32) -> [Vec<i32>; 3] {
    let mut seed = 0x9E37_79B9_u32;
    let mut noise = |most: u32| {
        seed ^= seed << 13;
        seed ^= seed >> 17;
        seed ^= seed << 5;
        (seed % most) as i32
    };
    let mut columns = [const { Vec::new() }; 3];
    for p in 0..side * side {
        let (x, y) = (p % side * 50 + noise(20), p / side * 50 + noise(20));
        for (column, v) in columns.iter_mut().zip([x, y, x / 10 + noise(30)]) {
            column.push(v);
        }
    }
    columns
}

#[test]
fn it_takes_no_more_than_it_says() {
    // Without optimization there is time for a few points alone.
    let side = if cfg!(debug_assertions) { 100 } else { 700 };
    let columns = cloud(side);
    // Nearly every point becomes a vertex, and every point is a seed.
    let parameters = Parameters {
        distance: 100.0,
        angle: 90.0,
        res: 0.3,
        spacing: 0.2,
        ..Parameters::default()
    };
    let [x, y, z] = &columns;
    let scaling = [Scaling::new(0.01, 0.0).unwrap(); 3];
    // The threads are there before the measurement.
    rayon::broadcast(|_| ());
    // The highest number so far becomes the present one.
    fs::write("/proc/self/clear_refs", "5").unwrap();
    let before = status("VmRSS");
    let classes = classify([x, y, z], scaling, None, &parameters).unwrap();
    let taken = status("VmHWM").saturating_sub(before);
    let vertices = classes.ground.len() + classes.outliers.len();
    assert!(vertices * 10 > x.len() * 9, "{vertices} of {}", x.len());
    let said = memory(x.len() as u64);
    println!("{taken} bytes of {said}");
    // The system counts in batches for each processor, which can be some MiB off.
    let off = 5 << 20;
    assert!(taken < said + off, "{taken} of {said}");
    assert!(taken + off > said / 2, "{taken} of {said}");
}
