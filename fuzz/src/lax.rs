//! The body of the fuzz target of the `.lax` index (QR-8, IO-48): an index
//! parsed from arbitrary bytes, checked against files it may be that of, and
//! asked for the records of regions.
//!
//! The property is that nothing panics, hangs or allocates out of
//! proportion to the input, and that what the index gives holds together,
//! against a reader of the cells written here, which shares nothing with
//! the product: an index that is accepted ends where its counts say; a region of the
//! whole plane gives every record of every interval and none that is far
//! from one; a point in the box of a cell, computed here from its number,
//! gives the intervals of that cell and no other; the intervals of any region
//! are sorted and disjoint; those of a
//! region hold those of a region within it; and an index that fits a file
//! gives every record of the file and no other.
//!
//! It is the body of the target `lax` of the fuzz package, and it is
//! compiled into the tests of `lasr-io` on stable as well
//! (`crates/lasr-io/tests/lax/hostile.rs`), which run it over a deterministic
//! loop of mutations of the fixtures. It uses nothing but the public
//! interface of `lasr-io` and `lasr-core`, and `budget.rs`.

use std::ops::Range;

use lasr_core::grid::BoundingBox;
use lasr_io::las::{Candidates, LaxFault, LaxIndex, Region, THRESHOLD};

use super::budget::{Budget, Meter};

// The budgets of memory, per byte of input, over the most that was measured
// on files made to cost the most, of cells and intervals in every number
// around the powers of two at which lists grow (`fuzz/seeds.py` keeps the
// worst; docs/spec.md, appendix C).

/// Of parsing an index, checking it and printing why it is refused. The most
/// measured is 14: cells without interval, 12 bytes each, kept in 40 while
/// their list grows, and then in lists of their own.
const PARSE: Budget = Budget {
    per_byte: 20,
    fixed: 64 << 10,
};

/// Of the records of a region. The most measured is 12: intervals of 8
/// bytes, each kept in 16, with its two ends in 32 to be checked, and joined
/// into a list that holds 48 for each while it grows.
const CANDIDATES: Budget = Budget {
    per_byte: 16,
    fixed: 64 << 10,
};

/// Parses `data` as a `.lax` file and does everything a caller can do with
/// the index. Returns whether it is one.
pub fn index(data: &[u8], meter: Meter) -> bool {
    let size = data.len();
    let index = match PARSE.run(meter, "parsing", size, || LaxIndex::parse(data)) {
        Ok(index) => index,
        Err(fault) => {
            say(&fault, size, meter);
            return false;
        }
    };
    let (edges, cells) = cells(data).expect("the cells of an index that is accepted");
    let held: Held = cells.iter().flat_map(|c| c.1.iter().copied()).collect();
    let ask = |region: &Region| {
        let given = CANDIDATES.run(meter, "the records of a region", size, || {
            index.candidates(region)
        });
        in_order(&given, region);
        given
    };

    // The whole plane: what the file holds.
    let far = 1e300;
    let plane = ask(&rectangle(-far, -far, far, far));
    for &(first, last) in &held {
        assert!(
            within(&(first..last + 1), plane.intervals()),
            "the records {first} to {last} are not given"
        );
    }
    // What is given and not held lies between intervals that were joined.
    let held = joined(held);
    let holes = held
        .windows(2)
        .filter(|w| w[1].start - w[0].end < THRESHOLD);
    let most: u64 = holes.map(|w| w[1].start - w[0].end).sum();
    let least: u64 = held.iter().map(|r| r.end - r.start).sum();
    assert!(
        (least..=least + most).contains(&plane.records()),
        "{} records are given of {least} held",
        plane.records()
    );

    // A point in a cell: the choice of cells. Up to 8 cells, the first and
    // the last of the file among them.
    let step = cells.len().div_ceil(7).max(1);
    for (number, intervals) in cells.iter().step_by(step).chain(cells.last()) {
        let Some((x, y)) = inside(*number, edges) else {
            continue;
        };
        let expected = joined(intervals.iter().copied());
        for region in [rectangle(x, y, x, y), Region::Circle { x, y, radius: 0.0 }] {
            let given = ask(&region);
            let given = joined(given.intervals().iter().map(|r| (r.start, r.end - 1)));
            assert!(
                given == expected,
                "a point in the cell {number} gives {given:?}, and the cell holds {expected:?}"
            );
        }
    }

    // Regions of the tree, each within the one before it: its square, a
    // disc in it, a square in the disc, a point.
    let [xmin, xmax, ymin, ymax] = edges.map(f64::from);
    let (x, y) = (xmin + (xmax - xmin) * 0.4, ymin + (ymax - ymin) * 0.45);
    let radius = (xmax - xmin).min(ymax - ymin) * 0.3;
    let half = radius * 0.5;
    let regions = [
        rectangle(xmin, ymin, xmax, ymax),
        Region::Circle { x, y, radius },
        rectangle(x - half, y - half, x + half, y + half),
        rectangle(x, y, x, y),
    ];
    let mut outer = plane.intervals().to_vec();
    for region in &regions {
        let inner = ask(region).intervals().to_vec();
        for r in &inner {
            assert!(within(r, &outer), "{r:?} of {region:?} is new");
        }
        outer = inner;
    }
    // Regions that hold no point.
    for (x, radius) in [(f64::NAN, 1.0), (x, f64::NAN), (x, -1.0)] {
        ask(&Region::Circle { x, y, radius });
    }

    // Files it may be that of: of as many points as its cells count, or as
    // its intervals reach, in the square of the tree and in another box.
    let end = held.last().map_or(0, |r| r.end);
    let inside = [xmin, ymin, xmax, ymax];
    for points in [0, end, end.saturating_add(1), u64::MAX] {
        for bounds in [inside, [f64::NAN; 4], [xmin - 1e9, ymin, xmax, ymax + 1e9]] {
            match PARSE.run(meter, "checking", size, || index.check(points, bounds)) {
                Ok(()) => {
                    let all = joined(plane.intervals().iter().map(|r| (r.start, r.end - 1)));
                    let whole: Vec<_> = (points > 0).then_some(0..points).into_iter().collect();
                    assert_eq!(all, whole, "an index that fits {points} points");
                }
                Err(fault) => say(&fault, size, meter),
            }
        }
    }
    true
}

fn rectangle(xmin: f64, ymin: f64, xmax: f64, ymax: f64) -> Region {
    Region::Rectangle(BoundingBox::new(xmin, ymin, xmax, ymax).expect("a box in order"))
}

/// A fault says something.
fn say(fault: &LaxFault, size: usize, meter: Meter) {
    PARSE.run(meter, "the message of a fault", size, || {
        assert!(!fault.to_string().is_empty());
    });
}

/// The intervals of a region are sorted, disjoint and not empty.
fn in_order(given: &Candidates, region: &Region) {
    let intervals = given.intervals();
    assert!(
        intervals.iter().all(|r| r.start < r.end)
            && intervals.windows(2).all(|w| w[0].end <= w[1].start),
        "{region:?}: {intervals:?}"
    );
}

/// Whether `r` lies in one of these intervals, sorted and disjoint, or in
/// several that touch.
fn within(r: &Range<u64>, intervals: &[Range<u64>]) -> bool {
    let mut next = r.start;
    let from = intervals.partition_point(|i| i.end <= r.start);
    for i in &intervals[from..] {
        if i.start > next || next >= r.end {
            break;
        }
        next = i.end;
    }
    next >= r.end
}

/// Intervals, both ends included, sorted and joined where they touch.
fn joined(intervals: impl IntoIterator<Item = (u64, u64)>) -> Vec<Range<u64>> {
    let mut sorted: Vec<(u64, u64)> = intervals.into_iter().collect();
    sorted.sort_unstable();
    let mut out: Vec<Range<u64>> = Vec::new();
    for (first, last) in sorted {
        match out.last_mut() {
            Some(r) if first <= r.end => r.end = r.end.max(last + 1),
            _ => out.push(first..last + 1),
        }
    }
    out
}

/// Intervals of records, both ends included, as a file holds them.
type Held = Vec<(u64, u64)>;

/// The number of each cell of a file, and its intervals.
type Cells = Vec<(u32, Held)>;

/// The middle of the cell `number` of a tree of these edges, `[xmin, xmax,
/// ymin, ymax]`: levels are numbered one after the other, and in a level the
/// quarters of a cell follow each other, west to east, then the north. `None`
/// when the cell is thinner than two `f32`s, and has no middle.
fn inside(number: u32, edges: [f32; 4]) -> Option<(f64, f64)> {
    let (mut place, mut level) = (number, 0);
    while place >= 4u32.pow(level) {
        place -= 4u32.pow(level);
        level += 1;
    }
    let [mut west, mut east, mut south, mut north] = edges;
    for up in (0..level).rev() {
        let quarter = place / 4u32.pow(up) % 4;
        let (x, y) = ((west + east) / 2.0, (south + north) / 2.0);
        *(if quarter % 2 == 0 {
            &mut east
        } else {
            &mut west
        }) = x;
        *(if quarter < 2 { &mut north } else { &mut south }) = y;
    }
    let middle =
        |low: f32, high: f32| (low < high).then(|| f64::midpoint(f64::from(low), f64::from(high)));
    middle(west, east).zip(middle(south, north))
}

/// The edges of the tree, `[xmin, xmax, ymin, ymax]`, and the number and the
/// intervals of every cell of a `.lax` file; `None` when it ends before its counts say.
fn cells(data: &[u8]) -> Option<([f32; 4], Cells)> {
    // The oldest files have neither the signature of the tree nor its
    // version.
    let tree = if data.get(16..20)? == b"LASQ" { 24 } else { 16 };
    let mut rest = data.get(tree + 12..)?;
    let mut word = || {
        let (bytes, after) = rest.split_first_chunk()?;
        rest = after;
        Some(u32::from_le_bytes(*bytes))
    };
    let edges = [word()?, word()?, word()?, word()?].map(f32::from_bits);
    let _signature = word()?;
    let wide = word()? > 0;
    let count = word()?;
    let mut number = |wide: bool| {
        let low = u64::from(word()?);
        Some(if wide {
            low | u64::from(word()?) << 32
        } else {
            low
        })
    };
    let mut cells = Vec::new();
    for _ in 0..count {
        let (cell, held) = (number(false)? as u32, number(false)?);
        let _points = number(wide)?;
        let mut intervals = Held::new();
        for _ in 0..held {
            intervals.push((number(wide)?, number(wide)?));
        }
        cells.push((cell, intervals));
    }
    Some((edges, cells))
}
