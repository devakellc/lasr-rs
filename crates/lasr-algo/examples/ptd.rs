//! Times `classify_with_ptd` (`lasr_algo::ptd`), with its memory against the
//! bound that it gives beforehand.
//!
//! ```text
//! ptd IN DISTANCE ANGLE RES SPACING [OUT]
//! ```
//!
//! IN has the scale and the offset of X, Y and Z, six `f64`, and then X, Y and Z of
//! each point as `i32`, all little-endian. OUT takes a byte for each point: 2 for
//! ground, 7 for an outlier and 1 for the rest. The longest time between two asks
//! whether to stop is printed too. `tools/reference/ptd_cases.cpp`
//! reads and writes the same with lasR's code.

use std::sync::Mutex;
use std::time::{Duration, Instant};

use lasr_algo::ptd::{Parameters, classify, memory};
use lasr_core::{BoundingBox, Scaling};

/// The most memory the process had resident, in MB, where Linux counts it.
fn peak() -> f64 {
    let status = std::fs::read_to_string("/proc/self/status").unwrap_or_default();
    let line = status.lines().find(|l| l.starts_with("VmHWM:"));
    let kib = line.and_then(|l| l.split_whitespace().nth(1)?.parse::<f64>().ok());
    kib.unwrap_or(f64::NAN) * 1024.0 / 1e6
}

fn main() {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let [input, numbers @ ..] = &args[..] else {
        panic!("see the head of the source")
    };
    let of = |k: usize| numbers[k].parse::<f64>().expect("a number");
    let parameters = Parameters {
        distance: of(0),
        angle: of(1),
        res: of(2),
        spacing: of(3),
        ..Parameters::default()
    };
    let bytes = std::fs::read(input).expect("the input");
    let (head, points) = bytes.split_at(48);
    let head: Vec<f64> = head
        .as_chunks::<8>()
        .0
        .iter()
        .map(|&b| f64::from_le_bytes(b))
        .collect();
    let scaling = [0, 1, 2].map(|k| Scaling::new(head[k], head[k + 3]).expect("a scale"));
    let columns = [0, 1, 2].map(|k| -> Vec<i32> {
        let points = points.as_chunks::<12>().0.iter();
        points
            .map(|p| i32::from_le_bytes(p[4 * k..4 * k + 4].try_into().expect("four bytes")))
            .collect()
    });
    let [x, y, z] = &columns;
    drop(bytes);
    let ends = |k: usize| {
        let of = |v: Option<&i32>| scaling[k].coordinate(*v.expect("a point"));
        (of(columns[k].iter().min()), of(columns[k].iter().max()))
    };
    let ((xmin, xmax), (ymin, ymax)) = (ends(0), ends(1));
    let bounds = BoundingBox::new(xmin, ymin, xmax, ymax).expect("a box");
    let (before, start) = (peak(), Instant::now());
    let asked = Mutex::new((start, Duration::ZERO));
    let stop = || {
        let mut asked = asked.lock().expect("no panic");
        *asked = (Instant::now(), asked.1.max(asked.0.elapsed()));
        false
    };
    let classes = classify([x, y, z], scaling, None, &parameters, &stop).expect("classes");
    println!(
        "{} points: {} ground, {} outliers in {:.3} s, {:.0} MB of {:.0}, {:.0} ms unasked",
        x.len(),
        classes.ground.len(),
        classes.outliers.len(),
        start.elapsed().as_secs_f64(),
        peak() - before,
        memory(x.len() as u64, &bounds, &parameters) as f64 / 1e6,
        asked.lock().expect("no panic").1.as_secs_f64() * 1e3,
    );
    if let Some(out) = numbers.get(4) {
        let mut all = vec![1; x.len()];
        for (points, class) in [(classes.ground, 2), (classes.outliers, 7)] {
            for p in points {
                all[p as usize] = class;
            }
        }
        std::fs::write(out, all).expect("the output");
    }
}
