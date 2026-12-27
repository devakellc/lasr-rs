//! Times `classify_with_ptd` (`lasrust_algo::ptd`), with its memory against the
//! bound that it gives beforehand.
//!
//! ```text
//! ptd IN DISTANCE ANGLE RES SPACING [OUT]
//! ptd IN DISTANCE ANGLE RES SPACING ring LENGTH
//! ptd IN DISTANCE ANGLE RES SPACING chunks SIDE BUFFER
//! ```
//!
//! IN has the scale and the offset of X, Y and Z, six `f64`, and then X, Y and Z of
//! each point as `i32`, all little-endian. OUT takes a byte for each point: 2 for
//! ground, 7 for an outlier and 1 for the rest. The longest time between two asks
//! whether to stop is printed too. `tools/reference/ptd_cases.cpp`
//! reads and writes the same with lasR's code. `ring` puts the points around the cloud
//! so far away, where 30 is the default. `chunks` classifies squares of that side one by
//! one, each with the points up to BUFFER around it, and counts the points whose class
//! is not that of the whole.

use std::sync::Mutex;
use std::time::{Duration, Instant};

use lasrust_algo::ptd::{Parameters, classify, memory};
use lasrust_core::{BoundingBox, Scaling};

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
    let word = numbers.get(4).map_or("", String::as_str);
    let parameters = Parameters {
        buffer: if word == "ring" { of(5) } else { 30.0 },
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
    let mut all = vec![1; x.len()];
    for (points, class) in [(classes.ground, 2), (classes.outliers, 7)] {
        for p in points {
            all[p as usize] = class;
        }
    }
    match word {
        "" | "ring" => {}
        "chunks" => chunks(&columns, scaling, &parameters, &all, [of(5), of(6)]),
        out => std::fs::write(out, all).expect("the output"),
    }
}

/// Prints how the classes change when the cloud is cut.
fn chunks(
    columns: &[Vec<i32>; 3],
    scaling: [Scaling; 3],
    parameters: &Parameters,
    whole: &[u8],
    [side, buffer]: [f64; 2],
) {
    let at = |axis: usize, p: usize| scaling[axis].coordinate(columns[axis][p]);
    let cell = |p: usize| [0, 1].map(|axis| (at(axis, p) / side).floor() as i64);
    let mut cells: Vec<_> = (0..whole.len()).map(cell).collect();
    cells.sort_unstable();
    cells.dedup();
    let mut cut = vec![0; whole.len()];
    for &core in &cells {
        let near = |p: usize| {
            [0, 1].into_iter().all(|axis| {
                let from = core[axis] as f64 * side;
                (from - buffer..=from + side + buffer).contains(&at(axis, p))
            })
        };
        let points: Vec<usize> = (0..whole.len()).filter(|&p| near(p)).collect();
        let of = |column: &Vec<i32>| points.iter().map(|&p| column[p]).collect::<Vec<_>>();
        let [x, y, z] = columns.each_ref().map(of);
        let classes = classify([&x, &y, &z], scaling, None, parameters, &|| false);
        let classes = classes.expect("classes");
        let mut found = vec![1; points.len()];
        for (points, class) in [(classes.ground, 2), (classes.outliers, 7)] {
            for p in points {
                found[p as usize] = class;
            }
        }
        for (&p, class) in points.iter().zip(found) {
            if cell(p) == core {
                cut[p] = class;
            }
        }
    }
    let differ = |by: fn(u8) -> bool| {
        let points = whole.iter().zip(&cut);
        points.filter(|&(&a, &b)| by(a) != by(b)).count()
    };
    println!(
        "{} chunks of {side} with {buffer}: in one only {} ground or outliers, {} outliers",
        cells.len(),
        differ(|class| class != 1),
        differ(|class| class == 7),
    );
}
