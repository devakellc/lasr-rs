//! The intervals selected for the regions of `tests/golden/lax`, computed by
//! LASlib in the reference image (`tools/reference/lax.py`).

use std::ops::Range;

use lasrust_core::grid::BoundingBox;
use lasrust_io::las::{LaxIndex, Region};

use super::bytes;

/// A line of a table.
pub struct Asked {
    /// Whether lasR asks for such a region; else its edges are exactly on
    /// cell lines.
    pub as_lasr: bool,
    pub region: Region,
    /// The points LASlib reads in the region, when they were counted, and
    /// its intervals; `None` when the region lies outside the header's box.
    pub answer: Option<(Option<u64>, Vec<Range<u64>>)>,
}

/// A table: the facts of the header, and the regions.
pub struct Table {
    pub points: u64,
    pub bounds: [f64; 4],
    pub asked: Vec<Asked>,
}

pub fn table(name: &str) -> Table {
    let text = String::from_utf8(bytes(&format!("tests/golden/lax/{name}.txt"))).unwrap();
    let mut lines = text.lines().filter(|l| !l.starts_with('#'));
    let numbers =
        |words: &[&str]| -> Vec<f64> { words.iter().map(|w| w.parse().unwrap()).collect() };
    let facts: Vec<&str> = lines.next().unwrap().split(' ').collect();
    assert_eq!(facts[0], "F");
    let asked = lines
        .map(|line| {
            let words: Vec<&str> = line.split(' ').collect();
            let (region, rest) = match words[1] {
                "R" => {
                    let v = numbers(&words[2..6]);
                    let b = BoundingBox::new(v[0], v[1], v[2], v[3]).unwrap();
                    (Region::Rectangle(b), &words[6..])
                }
                "C" => {
                    let v = numbers(&words[2..5]);
                    let [x, y, radius] = [v[0], v[1], v[2]];
                    (Region::Circle { x, y, radius }, &words[5..])
                }
                other => panic!("{other}"),
            };
            let answer = (rest[0] != "outside").then(|| {
                let intervals: Vec<Range<u64>> = rest[2..]
                    .iter()
                    .map(|w| {
                        let (first, last) = w.split_once('-').unwrap();
                        first.parse().unwrap()..last.parse::<u64>().unwrap() + 1
                    })
                    .collect();
                assert_eq!(intervals.len(), rest[1].parse::<usize>().unwrap());
                (rest[0].parse().ok(), intervals)
            });
            Asked {
                as_lasr: words[0] == "lasr",
                region,
                answer,
            }
        })
        .collect();
    Table {
        points: facts[1].parse().unwrap(),
        bounds: numbers(&facts[2..6]).try_into().unwrap(),
        asked,
    }
}

/// The tables, with the index each was made with.
pub const TABLES: [(&str, &str); 13] = [
    ("Example", "tests/data/lasr/Example.lax"),
    ("Megaplot", "tests/data/lasr/Megaplot.lax"),
    ("MixedConifer", "tests/data/lasr/MixedConifer.lax"),
    ("Topography", "tests/data/lasr/Topography.lax"),
    ("bcts_1", "tests/data/lasr/bcts/bcts_1.lax"),
    ("bcts_2", "tests/data/lasr/bcts/bcts_2.lax"),
    ("bcts_3", "tests/data/lasr/bcts/bcts_3.lax"),
    ("bcts_4", "tests/data/lasr/bcts/bcts_4.lax"),
    (
        "header_bounds_stale",
        "tests/golden/lax/header_bounds_stale.lax",
    ),
    (
        "USGS_LPC_CA_NorthCoastRanges_B23_502378",
        "tests/golden/lax/USGS_LPC_CA_NorthCoastRanges_B23_502378.lax",
    ),
    (
        "USGS_LPC_CA_NorthCoastRanges_B23_502379",
        "tests/golden/lax/USGS_LPC_CA_NorthCoastRanges_B23_502379.lax",
    ),
    (
        "USGS_LPC_CA_NorthCoastRanges_B23_503378",
        "tests/golden/lax/USGS_LPC_CA_NorthCoastRanges_B23_503378.lax",
    ),
    (
        "USGS_LPC_CA_NorthCoastRanges_B23_503379",
        "tests/golden/lax/USGS_LPC_CA_NorthCoastRanges_B23_503379.lax",
    ),
];

/// Whether every record of `a` is one of `b`, both sorted and disjoint, the
/// intervals of `b` that touch joined.
fn within(a: &[Range<u64>], b: &[Range<u64>]) -> bool {
    let mut joined: Vec<Range<u64>> = Vec::new();
    for r in b {
        match joined.last_mut() {
            Some(last) if last.end == r.start => last.end = r.end,
            _ => joined.push(r.clone()),
        }
    }
    a.iter()
        .all(|a| joined.iter().any(|b| b.start <= a.start && a.end <= b.end))
}

/// Every region that lasR asks for gives the intervals LASlib selects, in
/// its order: the boxes and circles of the `bcts` and benchmark tiles that
/// the plan names, and those of lasR's other fixtures.
///
/// A box whose edges are exactly on cell lines, which lasR never asks for
/// because it grows its boxes, gives what LASlib selects and the cells east
/// and north of its edges, whose west and south edges it holds (V85): no
/// more than LASlib selects for the same box grown by lasR's epsilon.
#[test]
fn the_intervals_are_those_laslib_selects() {
    let (mut equal, mut outside, mut larger, mut circles) = (0, 0, 0, 0);
    for (name, index) in TABLES {
        let table = table(name);
        let index = LaxIndex::parse(&bytes(index)).unwrap_or_else(|e| panic!("{name}: {e}"));
        index
            .check(table.points, table.bounds)
            .unwrap_or_else(|e| panic!("{name}: {e}"));
        let mut grown: &[Range<u64>] = &[];
        for asked in &table.asked {
            let Some((_, expected)) = &asked.answer else {
                outside += 1;
                continue;
            };
            let candidates = index.candidates(&asked.region);
            let actual = candidates.intervals();
            if asked.as_lasr {
                assert_eq!(actual, expected, "{name}: {:?}", asked.region);
                equal += 1;
                circles += usize::from(matches!(asked.region, Region::Circle { .. }));
                grown = expected;
            } else {
                assert!(within(expected, actual), "{name}: {:?}", asked.region);
                assert!(within(actual, grown), "{name}: {:?}", asked.region);
                larger += usize::from(actual != expected);
            }
        }
    }
    assert_eq!((equal, circles, outside), (793, 195, 26));
    // The edges matter: LASlib leaves records out for some of these boxes.
    assert!(larger > 40, "{larger}");
}
