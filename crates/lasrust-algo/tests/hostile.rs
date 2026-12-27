//! Hostile texts for the parsers of filters and metrics, in bounded time:
//! texts cut and joined from the tokens of both by a deterministic loop, and
//! the seeds of the fuzz targets with bytes changed, through the bodies of
//! those targets (`fuzz/src/filter.rs`, QR-8), which also work out from each
//! text what a filter keeps and a metric gives, one point at a time.

// Miri isolates the tests from the file system.
#![cfg(not(miri))]

#[path = "../../../fuzz/src/budget.rs"]
mod budget;
#[path = "../../../fuzz/src/filter.rs"]
mod fuzz_filter;

use std::path::Path;

use budget::unmetered;

/// A deterministic sequence (splitmix64).
struct Random(u64);

impl Random {
    fn below(&mut self, n: usize) -> usize {
        self.0 = self.0.wrapping_add(0x9E37_79B9_7F4A_7C15);
        let mut z = self.0;
        z = (z ^ (z >> 30)).wrapping_mul(0xBF58_476D_1CE4_E5B9);
        z = (z ^ (z >> 27)).wrapping_mul(0x94D0_49BB_1331_11EB);
        ((z ^ (z >> 31)) % n as u64) as usize
    }

    fn of<'a>(&mut self, all: &[&'a str]) -> &'a str {
        all[self.below(all.len())]
    }
}

const ATTRIBUTES: [&str; 24] = [
    "Z",
    "z",
    "|z|",
    "i",
    "intensity",
    "class",
    "c",
    "r",
    "return_number",
    "n",
    "|ScanAngle|",
    "scan_angle",
    "a",
    "psid",
    "point_source_id",
    "t_x",
    "|t_x|",
    "foo",
    "w",
    "o",
    "Overlap_flag",
    "x",
    "Y",
    "Echo Width",
];
const NUMBERS: [&str; 14] = [
    "0", "1", "2", "3", "-1", "0.5", "2.5", "-4.5", "400", "1e3", "Inf", "-inf", "0.03", "7.5",
];
const OPERATORS: [&str; 10] = [
    "%between%",
    "%outside%",
    "%in%",
    "%out%",
    "==",
    "!=",
    ">=",
    "<=",
    ">",
    "<",
];
/// The flags, each with how many arguments it takes at least and at most.
const FLAGS: [(&str, usize, usize); 20] = [
    ("-keep_first", 0, 0),
    ("-keep_last", 0, 0),
    ("-keep_single", 0, 0),
    ("-keep_class", 1, 4),
    ("-drop_class", 1, 4),
    ("-keep_return", 1, 4),
    ("-drop_return", 1, 4),
    ("-keep_z", 2, 2),
    ("-drop_z_below", 1, 1),
    ("-drop_z_above", 1, 1),
    ("-drop_withheld", 0, 0),
    ("-drop_overlap", 0, 0),
    ("-keep_scan_angle", 2, 2),
    ("-keep_intensity", 2, 2),
    ("-keep_intensity_above", 1, 1),
    ("-keep_point_source", 1, 4),
    ("-drop_point_source", 1, 4),
    ("-keep_every_nth", 1, 1),
    ("-depth", 1, 1),
    ("-foo", 0, 0),
];
const FUNCTIONS: [&str; 16] = [
    "max", "min", "mean", "median", "sd", "cv", "sum", "count", "mode", "skew", "kurt", "p50",
    "p99.9", "above1", "p", "avg",
];

/// One condition, mostly right.
fn condition(r: &mut Random) -> String {
    let operator = r.of(&OPERATORS);
    let count = match operator {
        "%between%" | "%outside%" => 2,
        "%in%" | "%out%" => 1 + r.below(12),
        _ => 1,
    };
    let count = if r.below(20) == 0 { r.below(4) } else { count };
    let values: Vec<&str> = (0..count).map(|_| r.of(&NUMBERS)).collect();
    format!("{} {operator} {}", r.of(&ATTRIBUTES), values.join(" "))
}

/// A line of a filter.
fn line(r: &mut Random) -> String {
    match r.below(8) {
        0 => format!("head {}", r.below(200)),
        1..=3 => {
            let mut words = Vec::new();
            for _ in 0..=r.below(3) {
                let (flag, least, most) = FLAGS[r.below(FLAGS.len())];
                words.push(flag);
                // One too many now and then.
                let more = r.below(most - least + 1) + usize::from(r.below(30) == 0);
                for _ in 0..least + more {
                    // Whole numbers for most: `-keep_z` takes any.
                    let any = flag == "-keep_scan_angle" || r.below(4) == 0;
                    words.push(r.of(if any { &NUMBERS } else { &NUMBERS[..4] }));
                }
            }
            words.join(" ")
        }
        _ => condition(r),
    }
}

#[test]
fn filters_of_every_shape() {
    let mut r = Random(1);
    let mut read = 0;
    for _ in 0..6_000 {
        let lines: Vec<String> = (0..=r.below(3)).map(|_| line(&mut r)).collect();
        read += usize::from(fuzz_filter::filter(lines.join("\n").as_bytes(), unmetered));
    }
    // Both outcomes are tried often.
    assert!((2_000..5_000).contains(&read), "{read}");
}

#[test]
fn metrics_of_every_shape() {
    let mut r = Random(2);
    let mut read = 0;
    for _ in 0..6_000 {
        let names: Vec<String> = (0..=r.below(3))
            .map(|_| format!("{}_{}", r.of(&ATTRIBUTES), r.of(&FUNCTIONS)))
            .collect();
        read += usize::from(fuzz_filter::metrics(names.join("\n").as_bytes(), unmetered));
    }
    assert!((3_000..5_500).contains(&read), "{read}");
}

/// The seeds of the targets, whole, cut at every offset, and with bytes set
/// at random or taken from elsewhere in them.
#[test]
fn seeds_cut_and_changed() {
    let seeds = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../fuzz/seeds");
    let mut r = Random(3);
    let mut seen = 0;
    for entry in std::fs::read_dir(seeds).expect("the seeds") {
        let path = entry.expect("a directory entry").path();
        if path.extension().is_none_or(|e| e != "txt") {
            continue;
        }
        let seed = std::fs::read(&path).expect("a seed");
        seen += 1;
        let both = |data: &[u8]| {
            fuzz_filter::filter(data, unmetered);
            fuzz_filter::metrics(data, unmetered);
        };
        // Every seed but those named `refused` is taken by its target.
        let name = path.file_name().expect("a name").to_string_lossy();
        let is_taken = if name.contains("metric") {
            fuzz_filter::metrics(&seed, unmetered)
        } else {
            fuzz_filter::filter(&seed, unmetered)
        };
        assert_eq!(is_taken, !name.contains("refused"), "{name}");
        if seed.is_empty() || seed.len() > 1_000 {
            continue;
        }
        for end in 0..seed.len() {
            both(&seed[..end]);
        }
        for _ in 0..500 {
            let mut data = seed.clone();
            for _ in 0..=r.below(3) {
                let at = r.below(data.len());
                data[at] = if r.below(2) == 0 {
                    seed[r.below(seed.len())]
                } else {
                    r.below(128) as u8
                };
            }
            both(&data);
        }
    }
    assert_eq!(seen, 101);
}
