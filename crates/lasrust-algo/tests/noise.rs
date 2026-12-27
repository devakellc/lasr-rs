//! `classify_with_sor` and `classify_with_ipf` (FX-23, FX-24) against loops over
//! all pairs of points, and against the points that lasR's stages classify
//! (`tests/golden/noise`, made by `tools/reference/noise.py`).

// Miri isolates the tests from the file system.
#![cfg(not(miri))]

use std::fs;
use std::path::{Path, PathBuf};
use std::sync::LazyLock;

use lasrust_algo::index::Points;
use lasrust_algo::ipf::BadRadius;
use lasrust_algo::{Mask, ipf, sor};
use lasrust_core::Scaling;
use rayon::{ThreadPool, ThreadPoolBuilder};

/// A deterministic sequence (SplitMix64).
struct Random(u64);

impl Random {
    fn below(&mut self, n: u64) -> u64 {
        self.0 = self.0.wrapping_add(0x9E37_79B9_7F4A_7C15);
        let mut z = self.0;
        z = (z ^ (z >> 30)).wrapping_mul(0xBF58_476D_1CE4_E5B9);
        z = (z ^ (z >> 27)).wrapping_mul(0x94D0_49BB_1331_11EB);
        (z ^ (z >> 31)) % n
    }

    fn around(&mut self, top: i32) -> i32 {
        self.below(2 * top as u64 + 1) as i32 - top
    }
}

struct Cloud {
    stored: [Vec<i32>; 3],
    scalings: [Scaling; 3],
}

impl Cloud {
    fn new(points: &[[i32; 3]], scale: f64, offset: [f64; 3]) -> Self {
        Self {
            stored: [0, 1, 2].map(|axis| points.iter().map(|p| p[axis]).collect()),
            scalings: offset.map(|offset| Scaling::new(scale, offset).unwrap()),
        }
    }

    fn len(&self) -> usize {
        self.stored[0].len()
    }

    fn points<'a>(&'a self, mask: Option<&'a Mask>) -> Points<'a, 3> {
        let columns = [0, 1, 2].map(|axis| &*self.stored[axis]);
        Points::new(columns, self.scalings, mask).unwrap()
    }

    /// The square of a distance in steps, exact for what the tests hold.
    fn squared(&self, a: usize, b: usize) -> i128 {
        let along = self
            .stored
            .iter()
            .map(|c| i128::from(c[a]) - i128::from(c[b]));
        along.map(|d| d * d).sum()
    }
}

static POOLS: LazyLock<[ThreadPool; 3]> = LazyLock::new(|| {
    [1, 2, 8].map(|threads| {
        let pool = ThreadPoolBuilder::new().num_threads(threads);
        pool.build().unwrap()
    })
});

/// Runs a kernel with 1, 2 and 8 threads, which must agree.
fn on_threads<T: PartialEq + Send + std::fmt::Debug>(run: impl Fn() -> T + Sync) -> T {
    let [one, two, eight] = [0, 1, 2].map(|pool| POOLS[pool].install(&run));
    assert!(one == two && two == eight, "it depends on the threads");
    one
}

/// Small clouds of every kind.
fn clouds() -> Vec<(&'static str, Cloud)> {
    let mut r = Random(3);
    let mut some = |n: usize, top: i32| -> Vec<[i32; 3]> {
        (0..n).map(|_| [0; 3].map(|_| r.around(top))).collect()
    };
    let near = |points: &[[i32; 3]]| Cloud::new(points, 0.01, [0.0; 3]);
    let mut strays = some(150, 80);
    strays.extend(some(12, 3000));
    strays.extend([[9000; 3]; 3]);
    let mut ends = some(100, 50);
    ends.extend([[i32::MIN; 3], [i32::MAX; 3]]);
    vec![
        ("none", near(&[])),
        ("one", near(&[[7, 8, 9]])),
        ("two", near(&[[7, 8, 9], [7, 8, 19]])),
        ("one place", near(&[[5; 3]; 60])),
        ("a lattice, some points twice", near(&some(200, 3))),
        ("strays", near(&strays)),
        (
            "strays far away",
            Cloud::new(&strays, 0.001, [1e7, -9e6, 1e3]),
        ),
        (
            "a line",
            near(&(0..100).map(|i| [i * i, 0, 0]).collect::<Vec<_>>()),
        ),
        ("from end to end", near(&ends)),
    ]
}

/// Every point, some and none.
fn masks(n: usize) -> [Mask; 3] {
    [
        Mask::all(n),
        Mask::from_fn(n, |i| i % 5 < 3),
        Mask::from_fn(n, |_| false),
    ]
}

/// The squares of the distances of each point of a mask to all others of it, the
/// nearest first; nothing for the other points.
fn all_pairs(cloud: &Cloud, mask: &Mask) -> Vec<Vec<f64>> {
    let mut all = vec![Vec::new(); cloud.len()];
    for point in mask.iter() {
        let others = mask.iter().filter(|&other| other != point);
        all[point] = others.map(|j| cloud.squared(point, j) as f64).collect();
        all[point].sort_unstable_by(f64::total_cmp);
    }
    all
}

/// The mean distance to the `k` nearest others, of which there are `squares`.
fn mean(squares: &[f64], k: usize, scale: f64) -> Option<f64> {
    let nearest = &squares[..squares.len().min(k)];
    let sum: f64 = nearest.iter().map(|s| s.sqrt()).sum();
    (!nearest.is_empty()).then(|| sum / nearest.len() as f64 * scale)
}

#[test]
fn sor_finds_what_a_loop_over_all_pairs_finds() {
    // How often some are found, and not all.
    let mut parted = 0;
    for (name, cloud) in clouds() {
        for mask in masks(cloud.len()) {
            let scale = cloud.scalings[0].scale();
            let pairs = all_pairs(&cloud, &mask);
            for k in [1, 8, 59, cloud.len(), usize::MAX] {
                let means: Vec<_> = pairs
                    .iter()
                    .map(|squares| mean(squares, k, scale))
                    .collect();
                let values: Vec<f64> = means.iter().flatten().copied().collect();
                let n = values.len() as f64;
                let middle = values.iter().sum::<f64>() / n;
                let squares: f64 = values.iter().map(|v| (v - middle) * (v - middle)).sum();
                let deviation = (squares / (n - 1.0)).sqrt();
                // A search for all points takes long.
                let several = if k < 10 { 3 } else { 1 };
                for m in [0.5, -0.5, 2.75].into_iter().take(several) {
                    let found = on_threads(|| sor::outliers(&cloud.points(Some(&mask)), k, m));
                    assert_eq!(found.len(), cloud.len());
                    let above = middle + m * deviation;
                    for (point, mean) in means.iter().enumerate() {
                        let mean = mean.unwrap_or(f64::NAN);
                        // Where rounding decides, either is right.
                        if (mean - above).abs() > 1e-12 * above.abs() || mean.is_nan() {
                            let want = mean > above;
                            assert_eq!(found.contains(point), want, "{name}, {k}, {m}: {point}");
                        }
                    }
                    parted += usize::from(found.count() > 0 && found.count() < mask.count());
                }
            }
        }
        // Without a mask all points count.
        let all = Mask::all(cloud.len());
        let [with, without] =
            [Some(&all), None].map(|mask| sor::outliers(&cloud.points(mask), 8, 1.0));
        assert_eq!(with, without);
        // Means that are all the same: none is above the others.
        if ["two", "one place"].contains(&name) {
            assert_eq!(sor::outliers(&cloud.points(None), 8, 0.0).count(), 0);
        }
        assert_eq!(sor::outliers(&cloud.points(None), 0, -9.0).count(), 0);
        assert_eq!(sor::outliers(&cloud.points(None), 8, f64::NAN).count(), 0);
    }
    assert!(parted > 60, "{parted}");
}

#[test]
fn ipf_finds_what_a_loop_over_all_pairs_finds() {
    let mut parted = 0;
    for (name, cloud) in clouds() {
        let scale = cloud.scalings[0].scale();
        for mask in masks(cloud.len()) {
            let pairs = all_pairs(&cloud, &mask);
            // In steps: at 1 to 5 points of the lattice are at the radius itself.
            for steps in [0.5, 1.0, 2.0, 3.0, 5.0, 7.5, 100.0, 5000.0, 1e10] {
                let near = |squares: &Vec<f64>| squares.partition_point(|&s| s < steps * steps);
                let within: Vec<usize> = pairs.iter().map(near).collect();
                for n in [0, 2, 6, usize::MAX] {
                    let points = cloud.points(Some(&mask));
                    let found = on_threads(|| ipf::isolated(&points, steps * scale, n).unwrap());
                    let want = Mask::from_fn(cloud.len(), |i| mask.contains(i) && within[i] <= n);
                    assert!(found == want, "{name}, {steps} steps, {n}");
                    parted += usize::from(found.count() > 0 && found.count() < mask.count());
                }
            }
        }
        // A radius with only what is at the same place, and one with everything.
        let twins = |i: usize| {
            (0..cloud.len())
                .filter(|&j| cloud.squared(i, j) == 0)
                .count()
        };
        let found = ipf::isolated(&cloud.points(None), 1e-300, 0).unwrap();
        assert!(
            found == Mask::from_fn(cloud.len(), |i| twins(i) == 1),
            "{name}"
        );
        let found = ipf::isolated(&cloud.points(None), f64::INFINITY, 0).unwrap();
        assert_eq!(found.count(), usize::from(cloud.len() == 1), "{name}");
        for radius in [0.0, -1.0, f64::NEG_INFINITY] {
            let refused = ipf::isolated(&cloud.points(None), radius, 1);
            assert_eq!(refused, Err(BadRadius(radius)));
        }
        assert!(ipf::isolated(&cloud.points(None), f64::NAN, 1).is_err());
    }
    assert!(parted > 60, "{parted}");
}

fn repository(parts: &[&str]) -> PathBuf {
    let mut path = Path::new(env!("CARGO_MANIFEST_DIR")).join("..").join("..");
    path.extend(parts);
    path
}

/// The points of a mask in hexadecimal: the point i is bit i % 4 of the digit
/// i / 4.
fn from_hex(text: &str, len: usize) -> Mask {
    assert_eq!(text.len(), len.div_ceil(4));
    let digits: Vec<u32> = text.chars().map(|c| c.to_digit(16).unwrap()).collect();
    Mask::from_fn(len, |i| digits[i / 4] >> (i % 4) & 1 == 1)
}

/// The points of an uncompressed LAS file and their classes, of formats 0 to 5.
fn read_las(path: &Path) -> (Cloud, Vec<u8>) {
    let bytes = fs::read(path).unwrap_or_else(|e| panic!("{}: {e}", path.display()));
    let u32_at = |at: usize| u32::from_le_bytes(bytes[at..at + 4].try_into().unwrap());
    let f64_at = |at: usize| f64::from_le_bytes(bytes[at..at + 8].try_into().unwrap());
    assert!(bytes[104] < 6);
    let size = usize::from(u16::from_le_bytes([bytes[105], bytes[106]]));
    let records: Vec<usize> = (0..u32_at(107) as usize)
        .map(|i| u32_at(96) as usize + i * size)
        .collect();
    let scalings = [0, 8, 16].map(|a| Scaling::new(f64_at(131 + a), f64_at(155 + a)).unwrap());
    let column = |field| records.iter().map(|r| u32_at(r + field) as i32).collect();
    let stored = [0, 4, 8].map(column);
    let classes = records.iter().map(|r| bytes[r + 15] & 31).collect();
    (Cloud { stored, scalings }, classes)
}

/// Compares with the results of a file of `tests/golden/noise`, and returns their
/// number.
fn compare(name: &str, cloud: &Cloud, classes: &[u8]) -> usize {
    let path = repository(&["tests", "golden", "noise", name]);
    let text = fs::read_to_string(&path).unwrap_or_else(|e| panic!("{}: {e}", path.display()));
    let mut results = 0;
    for line in text.lines().filter(|line| !line.starts_with('#')) {
        let mut parts = line.split(' ');
        let mut next = || parts.next().unwrap();
        let (stage, a, b, class) = (next(), next(), next(), next());
        // Of all points, or of those of a class alone.
        let mask = Mask::from_fn(cloud.len(), |i| {
            class == "all" || class.parse() == Ok(classes[i])
        });
        let points = cloud.points(Some(&mask));
        let found = match stage {
            "sor" => sor::outliers(&points, a.parse().unwrap(), b.parse().unwrap()),
            "ipf" => ipf::isolated(&points, a.parse().unwrap(), b.parse().unwrap()).unwrap(),
            _ => panic!("{line}"),
        };
        // lasR had only the points that count.
        let want = from_hex(next(), mask.count());
        let mut read = mask.iter().enumerate();
        assert!(
            read.all(|(k, i)| want.contains(k) == found.contains(i)),
            "{name}, {line:.40}"
        );
        assert!(
            found.count() > 0 && found.count() < mask.count(),
            "{line:.40}"
        );
        results += 1;
    }
    results
}

#[test]
fn small_fixtures_have_the_classes_of_lasr() {
    let mut results = 0;
    for name in ["west", "window", "extra_byte"] {
        let path = match name {
            "west" => &["tests", "data", "synthetic", "edges", "tiles", "west.las"][..],
            "window" => &["tests", "data", "synthetic", "edges", "window.las"],
            _ => &["tests", "data", "lasr", "extra_byte.las"],
        };
        let (cloud, classes) = read_las(&repository(path));
        results += compare(&format!("{name}.txt"), &cloud, &classes);
    }
    assert!(results > 10, "{results}");
}

/// One at the threshold might differ, by rounding: none does.
#[test]
#[ignore = "needs lasR's large fixtures in LASRUST_DATA"]
fn large_fixtures_have_the_classes_of_lasr() {
    let data = PathBuf::from(std::env::var_os("LASRUST_DATA").expect("LASRUST_DATA"));
    for name in ["Topography", "MixedConifer"] {
        let (cloud, classes) = read_las(&data.join("lasr").join(format!("{name}.las")));
        let results = compare(&format!("{name}.txt"), &cloud, &classes);
        assert!(results > 5, "{results}");
    }
}
