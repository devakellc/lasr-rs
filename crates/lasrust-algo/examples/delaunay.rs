//! Times the triangulation (`lasrust_algo::delaunay`), with its memory against the
//! bound that it gives beforehand, and the search of places in it.
//!
//! ```text
//! delaunay KIND N [OUT]   KIND: spread, grid, strip, rows, sites, circle, line,
//!                         parabola, outlier, squares, lines, slanted, apart
//! delaunay IN [OUT]       pairs of i32, X and Y, little-endian
//! ```
//!
//! OUT takes the triangles as triples of u32, and OUT.xy the points of a KIND, for
//! a comparison with another program. Run it pinned to one CPU
//! (`taskset -c 5`, `RAYON_NUM_THREADS=1`) beside what it is compared with.

use std::time::Instant;

use lasrust_algo::delaunay::{Delaunay, Locator};
use lasrust_core::Scaling;

/// SplitMix64.
struct Random(u64);

impl Random {
    fn next(&mut self) -> u64 {
        self.0 = self.0.wrapping_add(0x9e37_79b9_7f4a_7c15);
        let mut z = self.0;
        z = (z ^ (z >> 30)).wrapping_mul(0xbf58_476d_1ce4_e5b9);
        z = (z ^ (z >> 27)).wrapping_mul(0x94d0_49bb_1331_11eb);
        z ^ (z >> 31)
    }

    fn unit(&mut self) -> f64 {
        (self.next() >> 11) as f64 / (1u64 << 53) as f64
    }
}

/// The most memory the process had resident, in MB, where Linux counts it.
fn peak() -> f64 {
    let status = std::fs::read_to_string("/proc/self/status").unwrap_or_default();
    let line = status.lines().find(|l| l.starts_with("VmHWM:"));
    let kib = line.and_then(|l| l.split_whitespace().nth(1)?.parse::<f64>().ok());
    kib.unwrap_or(f64::NAN) * 1024.0 / 1e6
}

/// `n` points, about one for each square metre, in steps of a centimetre.
fn generate(kind: &str, n: usize) -> (Vec<i32>, Vec<i32>) {
    let mut r = Random(42);
    let side = (n as f64).sqrt() * 100.0;
    let columns = (n as f64).sqrt() as usize;
    (0..n)
        .map(|i| {
            let (u, v) = (r.unit(), r.unit());
            let (x, y) = match kind {
                "spread" => (u * side, v * side),
                "grid" => ((i % columns) as f64 * 100.0, (i / columns) as f64 * 100.0),
                // A corridor a hundred times as long as wide.
                "strip" => (u * side * 10.0, v * side / 10.0),
                "rows" => (u * side * 10.0, (i % 50) as f64),
                // About four at each site.
                "sites" => (u * side / 200.0, v * side / 200.0),
                // Nearly every point is on the hull.
                "circle" => {
                    let turn = u * std::f64::consts::TAU;
                    (2e9 * turn.cos(), 2e9 * turn.sin())
                }
                // One straight side, and a point across.
                "line" if i == 0 => (-1e9, n as f64 / 2.0),
                "line" => (1e9, i as f64),
                "parabola" => {
                    let x = i as f64 - n as f64 / 2.0;
                    (x, x * x / n as f64 * 1000.0)
                }
                // Four squares, as far apart as 2.7 of their sides.
                "squares" => {
                    let [east, north] = [i % 2, i / 2 % 2].map(|k| k as f64 * 3.7 * side / 2.0);
                    (u * side / 2.0 + east, v * side / 2.0 + north)
                }
                // Two lines a side apart, along an axis or not.
                "lines" => (u * side, (i % 2) as f64 * side),
                "slanted" => (u * side, u * side + (i % 2) as f64 * side),
                // One point in a hundred in a square of its own, far away.
                "apart" if i % 100 == 0 => (u * side / 10.0, v * side / 10.0 + 3.0 * side),
                "apart" => (u * side, v * side),
                "outlier" if i == 0 => (side * 100.0, 0.0),
                "outlier" => (u * side, v * side),
                _ => panic!("see the head of the source"),
            };
            (x.floor() as i32, y.floor() as i32)
        })
        .unzip()
}

fn read(path: &str) -> (Vec<i32>, Vec<i32>) {
    let bytes = std::fs::read(path).unwrap();
    let pairs = bytes.as_chunks::<8>().0.iter();
    pairs
        .map(|b| {
            let of = |i: usize| i32::from_le_bytes(b[i..i + 4].try_into().unwrap());
            (of(0), of(4))
        })
        .unzip()
}

fn main() {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let args: Vec<&str> = args.iter().map(String::as_str).collect();
    let ((x, y), out) = match args[..] {
        [kind, n, ref out @ ..] if n.parse::<usize>().is_ok() => {
            let points = generate(kind, n.parse().unwrap());
            if let Some(out) = out.first() {
                let pairs = points.0.iter().zip(&points.1);
                let bytes = pairs.flat_map(|(x, y)| [x.to_le_bytes(), y.to_le_bytes()]);
                std::fs::write(format!("{out}.xy"), bytes.flatten().collect::<Vec<u8>>()).unwrap();
            }
            (points, out)
        }
        [input, ref out @ ..] => (read(input), out),
        [] => panic!("see the head of the source"),
    };
    let z = vec![0; x.len()];
    let scaling = [Scaling::new(0.01, 0.0).unwrap(); 3];
    let (before, start) = (peak(), Instant::now());
    let d = Delaunay::new([&x, &y, &z], scaling, None, &|| false).unwrap();
    let seconds = start.elapsed().as_secs_f64();
    println!(
        "{} points: {} triangles in {seconds:.3} s, {:.0} MB of {:.0}",
        x.len(),
        d.as_ref().map_or(0, Delaunay::len),
        peak() - before,
        Delaunay::memory(x.len() as u64) as f64 / 1e6,
    );
    let Some(d) = d else { return };
    if let Some(out) = out.first() {
        let points = (0..d.len() as u32).flat_map(|t| d.points(t));
        std::fs::write(out, points.flat_map(u32::to_le_bytes).collect::<Vec<u8>>()).unwrap();
    }

    let start = Instant::now();
    let locator = Locator::new(&d, &|| false).unwrap();
    let made = start.elapsed().as_secs_f64();
    // Every point as it comes, moved a little.
    println!(
        "locator in {made:.3} s, {:.0} MB",
        Locator::memory(x.len() as u64) as f64 / 1e6
    );
    let height = |p: u32| f64::from(x[p as usize]);
    let time = |name: &str, places: &mut dyn Iterator<Item = [f64; 2]>| {
        let mut cursor = locator.cursor();
        let (mut all, mut found) = (0, 0);
        let start = Instant::now();
        for [x, y] in places {
            let place = d.plane().place(x, y).unwrap();
            let position = cursor.find(place);
            all += 1;
            found += usize::from(d.interpolate(position, place, |_| true, height).is_some());
        }
        let each = start.elapsed().as_secs_f64() * 1e9 / f64::from(all);
        let steps = cursor.steps() as f64 / f64::from(all);
        println!(
            "{name}: {found} of {all} places have a value, in {each:.0} ns and {steps:.1} steps each"
        );
    };
    let points = x.iter().zip(&y);
    let mut moved = points.map(|(&x, &y)| [f64::from(x) * 0.01 + 0.003, f64::from(y) * 0.01]);
    time("beside the points", &mut moved);
    // The box of all points but a few, as a raster of 1000 by 1000 cells.
    let within = |of: &[i32]| {
        let mut of = of.to_vec();
        of.sort_unstable();
        [of[of.len() / 1000], of[of.len() - 1 - of.len() / 1000]].map(|v| f64::from(v) * 0.01)
    };
    let ([west, east], [south, north]) = (within(&x), within(&y));
    let cell = move |i: i32| {
        let part = |i: i32| (f64::from(i) + 0.5) / 1000.0;
        let x = west + part(i % 1000) * (east - west);
        [x, south + part(i / 1000) * (north - south)]
    };
    time("cells, row by row", &mut (0..1_000_000).map(cell));
    // A step without a divisor in common with the number of cells.
    let mixed = |i: i32| cell((i64::from(i) * 611_953 % 1_000_000) as i32);
    time("cells, mixed", &mut (0..1_000_000).map(mixed));
}
