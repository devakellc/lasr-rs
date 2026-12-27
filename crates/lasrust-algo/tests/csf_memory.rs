//! What the cloth of `classify_with_csf` makes the process hold (EN-13, EN-23): no more
//! than `csf::memory` says before anything is read. As in the tests of the writers, the
//! most memory that a process had resident (`VmHWM`), here of one for each cloth, since
//! an allocator keeps what it has got.

#![cfg(all(target_os = "linux", not(miri)))]

use std::num::NonZeroUsize;

use lasrust_algo::csf::{Parameters, classify, memory};
use lasrust_core::BoundingBox;

fn peak() -> u64 {
    let status = std::fs::read_to_string("/proc/self/status").unwrap();
    let line = status.lines().find(|l| l.starts_with("VmHWM:")).unwrap();
    let kib: u64 = line.split_whitespace().nth(1).unwrap().parse().unwrap();
    kib << 10
}

/// Two far points, between which nearly every particle searches for its height, and a
/// cloud of fewer points than particles, with many holes (and `slope_smooth`).
const CASES: [(usize, bool); 3] = [(0, false), (300_000, false), (300_000, true)];

const NAME: &str = "a_cloth_holds_what_is_said_before";
const CASE: &str = "LASRUST_CLOTH";

#[test]
fn a_cloth_holds_what_is_said_before() {
    if let Ok(case) = std::env::var(CASE) {
        let (points, smooth) = case.split_once(' ').unwrap();
        return measure(points.parse().unwrap(), smooth == "true");
    }
    for (points, smooth) in CASES {
        let program = std::env::current_exe().unwrap();
        let mut of = std::process::Command::new(program);
        of.args(["--exact", NAME, "--nocapture"]);
        let done = of.env(CASE, format!("{points} {smooth}")).output().unwrap();
        let [printed, error] =
            [done.stdout, done.stderr].map(|text| String::from_utf8(text).unwrap());
        assert!(done.status.success(), "{error}");
        let told = printed.lines().find(|line| line.contains("a particle"));
        println!("{}", told.expect("a cloth was measured"));
    }
}

fn measure(points: usize, slope_smooth: bool) {
    // 495,616 particles.
    let side = 350.0;
    let mut seed = 0x9E37_79B9_7F4A_7C15u64;
    let mut unit = || {
        seed ^= seed << 13;
        seed ^= seed >> 7;
        seed ^= seed << 17;
        (seed >> 11) as f64 / (1u64 << 53) as f64
    };
    let mut columns = [vec![0.0, side], vec![0.0, side], vec![0.0, 1.0]];
    for _ in 0..points {
        for (column, most) in columns.iter_mut().zip([side, side, 5.0]) {
            column.push(unit() * most);
        }
    }
    let [x, y, z] = &columns;
    let parameters = Parameters {
        iterations: 1,
        slope_smooth,
        ..Parameters::default()
    };
    let bounds = BoundingBox::new(0.0, 0.0, side, side).unwrap();
    let said = memory(&bounds, &parameters) + x.len() as u64;
    let before = peak();
    let ground = classify(x, y, z, &parameters, NonZeroUsize::MAX, &|| false)
        .unwrap()
        .points;
    let grown = peak() - before;
    assert_eq!(ground.len(), x.len());
    println!(
        "{} points, slope_smooth {slope_smooth}: {grown} bytes of {said}, {:.1} a particle",
        x.len(),
        grown as f64 / 495_616.0
    );
    // The stacks of the threads and the allocator take a little more.
    assert!(grown < said + (1 << 20), "{grown} bytes, not {said}");
    assert!(grown > said / 4 * 3, "{grown} of {said}: is it measured?");
}
