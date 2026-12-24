//! Makes the index of a `.lax` file (IO-71).
//!
//! Ported from lasR and LASzip at the reference commit `c16f7aa9` (see the
//! module above): the size of the cells from `LASio::write_lax`, the tree from
//! `LASquadtree::setup`, the intervals from `LASinterval::add`, and what is
//! joined at the end from `LASindex::complete`. An index holds the cells and
//! intervals that lasR writes for the same file, in the order of the cells,
//! where lasR has that of a hash table. Two things differ:
//!
//! - of gaps of one length, lasR closes those first that its hash table gives
//!   first, and this module those of the first cells;
//! - a file whose points are in no order in space has nearly as many intervals
//!   as points. Beyond [`MOST_INTERVALS`] the smallest gaps are closed at once,
//!   which bounds the memory, where lasR closes them at the end.

use std::collections::BTreeMap;
use std::collections::hash_map::{Entry, HashMap};

use super::quadtree::{MAX_LEVELS, Quadtree};
use super::{Interval, LaxFault, LaxIndex, THRESHOLD, fault};

/// Cells of fewer points together are joined into the one above them
/// (`minimum_points` of `LASio::write_lax`).
const MINIMUM_POINTS: u64 = 100_000;

/// The intervals that an index has for each of its cells, at most
/// (`maximum_intervals`).
const INTERVALS_PER_CELL: usize = 20;

/// The most intervals that are held while the points are read.
const MOST_INTERVALS: usize = 2_000_000;

/// The points and the intervals of a cell, in order.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
struct Held {
    points: u64,
    intervals: Vec<Interval>,
}

impl Held {
    /// Adds an interval that starts after all others, or among the last: it is
    /// joined to that when fewer than [`THRESHOLD`] records lie between them.
    fn push(&mut self, (first, last): Interval) {
        match self.intervals.last_mut() {
            Some(before) if first <= before.1.saturating_add(THRESHOLD) => {
                before.1 = before.1.max(last);
            }
            _ => self.intervals.push((first, last)),
        }
    }
}

/// Makes the index of one file: [`part`](Self::part) for each run of its records,
/// on any thread, [`add`](Self::add) for the parts in their order, and
/// [`finish`](Self::finish).
#[derive(Debug)]
pub struct LaxBuilder {
    tree: Quadtree,
    /// `[xmin, ymin, xmax, ymax]` of the header.
    bounds: [f64; 4],
    cells: HashMap<u32, Held>,
    /// The number of intervals in `cells`.
    held: usize,
    most: usize,
    /// The record that comes next.
    next: u64,
}

/// The cells of the index of a file, for who counts its points while a [`LaxBuilder`]
/// takes the parts that are done.
#[derive(Clone, Debug)]
pub struct LaxCells(Quadtree);

/// The cells of some records that follow each other.
#[derive(Debug)]
pub struct LaxPart {
    first: u64,
    end: u64,
    cells: HashMap<u32, Held>,
}

impl LaxCells {
    /// The cells of the records from `first` on, whose X and Y `points` gives.
    pub fn part(&self, first: u64, points: impl IntoIterator<Item = (f64, f64)>) -> LaxPart {
        let mut cells: HashMap<u32, Held> = HashMap::new();
        let mut record = first;
        // Points that follow each other often lie in one cell.
        let mut run: Option<(u32, Interval)> = None;
        let mut put = |(cell, interval): (u32, Interval)| {
            let held = cells.entry(cell).or_default();
            held.points += interval.1 - interval.0 + 1;
            held.push(interval);
        };
        for (x, y) in points {
            let cell = self.0.cell(x, y);
            match &mut run {
                Some((of, interval)) if *of == cell => interval.1 = record,
                _ => {
                    if let Some(ended) = run.replace((cell, (record, record))) {
                        put(ended);
                    }
                }
            }
            record += 1;
        }
        if let Some(ended) = run {
            put(ended);
        }
        LaxPart {
            first,
            end: record,
            cells,
        }
    }
}

impl LaxBuilder {
    /// For a file whose header declares the box `[xmin, ymin, xmax, ymax]`. The
    /// cells are 10 wide in a box below 1,000, 100 in one below 10,000 and so on.
    ///
    /// # Errors
    ///
    /// A box that is not one, or so far from 0 that no tree of 32-bit edges
    /// covers it.
    pub fn new(bounds: [f64; 4]) -> Result<Self, LaxFault> {
        let [xmin, ymin, xmax, ymax] = bounds;
        if !bounds.iter().all(|v| v.is_finite()) || xmin > xmax || ymin > ymax {
            return fault(format!(
                "the header of the file declares the box {xmin} to {xmax} and {ymin} to {ymax}"
            ));
        }
        let largest = (xmax - xmin).max(ymax - ymin) as f32;
        let mut size = 10.0_f32;
        while size < 100_000.0 && largest >= 100.0 * size {
            size *= 10.0;
        }
        // LASlib stops at 100,000, whose numbers of cells overflow in a box that no
        // CRS has.
        let tree = loop {
            if let Some(tree) = tree(bounds, size) {
                break tree;
            }
            size *= 10.0;
            if !size.is_finite() {
                return fault("the box of the header is too far from 0 for 32-bit edges");
            }
        };
        Ok(Self {
            tree,
            bounds,
            cells: HashMap::new(),
            held: 0,
            most: MOST_INTERVALS,
            next: 0,
        })
    }

    /// Its cells.
    pub fn cells(&self) -> LaxCells {
        LaxCells(self.tree.clone())
    }

    /// [`LaxCells::part`] of its cells.
    pub fn part(&self, first: u64, points: impl IntoIterator<Item = (f64, f64)>) -> LaxPart {
        self.cells().part(first, points)
    }

    /// Adds the part that follows those added before.
    ///
    /// # Errors
    ///
    /// Another part, which is a defect of the caller.
    pub fn add(&mut self, part: LaxPart) -> Result<(), LaxFault> {
        if part.first != self.next {
            return fault(format!(
                "the records from {} on were given where those from {} on follow",
                part.first, self.next
            ));
        }
        self.next = part.end;
        for (cell, new) in part.cells {
            match self.cells.entry(cell) {
                Entry::Vacant(none) => {
                    self.held += new.intervals.len();
                    none.insert(new);
                }
                Entry::Occupied(mut own) => {
                    let own = own.get_mut();
                    let before = own.intervals.len();
                    own.points += new.points;
                    new.intervals.into_iter().for_each(|i| own.push(i));
                    self.held += own.intervals.len() - before;
                }
            }
        }
        if self.held > self.most {
            let mut cells: Vec<_> = self.cells.iter_mut().collect();
            cells.sort_unstable_by_key(|(cell, _)| **cell);
            close_gaps(cells.into_iter().map(|(_, held)| held), self.most / 2);
            self.held = self.cells.values().map(|held| held.intervals.len()).sum();
        }
        Ok(())
    }

    /// The bytes of the `.lax` file, which [`LaxIndex::parse`] reads and
    /// [`LaxIndex::check`] finds to fit the file.
    ///
    /// # Errors
    ///
    /// An index that does not fit: a defect of this module.
    pub fn finish(self) -> Result<Vec<u8>, LaxFault> {
        let mut cells: BTreeMap<u32, Held> = self.cells.into_iter().collect();
        join_cells(&mut cells, self.tree.levels());
        let gaps = cells.len() * (INTERVALS_PER_CELL - 1);
        close_gaps(cells.values_mut(), gaps);

        let is_wide = self.next > 1 << 32;
        let mut out = Vec::new();
        out.extend(b"LASX\0\0\0\0LASS\0\0\0\0LASQ\0\0\0\0");
        for number in [self.tree.levels(), 0, 0] {
            out.extend(number.to_le_bytes());
        }
        let [xmin, ymin, xmax, ymax] = self.tree.root();
        for edge in [xmin, xmax, ymin, ymax] {
            out.extend(edge.to_le_bytes());
        }
        out.extend(b"LASV");
        out.extend(u32::from(is_wide).to_le_bytes());
        out.extend((cells.len() as u32).to_le_bytes());
        for (cell, held) in &cells {
            out.extend(cell.to_le_bytes());
            out.extend((held.intervals.len() as u32).to_le_bytes());
            let ends = held
                .intervals
                .iter()
                .flat_map(|&(first, last)| [first, last]);
            for number in std::iter::once(held.points).chain(ends) {
                if is_wide {
                    out.extend(number.to_le_bytes());
                } else {
                    // Below 2^32, as every record is.
                    out.extend((number as u32).to_le_bytes());
                }
            }
        }
        LaxIndex::parse(&out)?.check(self.next, self.bounds)?;
        Ok(out)
    }
}

/// The tree over a box with cells of this size (`LASquadtree::setup`), in the
/// numbers of 32 bits that it has there; `None` when it does not cover the box,
/// whose edges are then too coarse for the size, or has too many levels.
fn tree(bounds: [f64; 4], size: f32) -> Option<Quadtree> {
    let width = f64::from(size);
    if bounds
        .iter()
        .any(|v| (v / width).abs() >= f64::from(i32::MAX - 1))
    {
        return None;
    }
    let low = |v: f64| size * ((v / width) as i32 - i32::from(v < 0.0)) as f32;
    let high = |v: f64| size * ((v / width) as i32 + i32::from(v >= 0.0)) as f32;
    let [mut xmin, mut ymin] = [low(bounds[0]), low(bounds[1])];
    let [mut xmax, mut ymax] = [high(bounds[2]), high(bounds[3])];
    let cells = |low: f32, high: f32| ((high - low) / size + 0.5) as u32;
    let (across, up) = (cells(xmin, xmax), cells(ymin, ymax));
    let most = across.max(up);
    if across == 0 || up == 0 || most > 1 << MAX_LEVELS {
        return None;
    }
    // As many as halve the larger side down to one cell.
    let levels = u32::BITS - (most - 1).leading_zeros();
    let grow = |low: &mut f32, high: &mut f32, cells: u32| {
        let more = (1 << levels) - cells;
        *low -= (more - more / 2) as f32 * size;
        *high += (more / 2) as f32 * size;
    };
    grow(&mut xmin, &mut xmax, across);
    grow(&mut ymin, &mut ymax, up);
    let tree = Quadtree::new(levels, [xmin, ymin, xmax, ymax]);
    tree.fits(bounds).ok()?;
    Some(tree)
}

/// Joins four cells of one above them that all hold points, fewer than
/// [`MINIMUM_POINTS`] together, and does so again with what this gives
/// (`LASindex::complete`).
fn join_cells(cells: &mut BTreeMap<u32, Held>, levels: u32) {
    let mut last: Vec<u32> = cells.keys().copied().collect();
    for level in (1..=levels).rev() {
        let mut joined = Vec::new();
        // Sorted, so that the four follow each other.
        for four in last.chunk_by(|a, b| Quadtree::above(*a, level) == Quadtree::above(*b, level)) {
            let points: u64 = four.iter().map(|cell| cells[cell].points).sum();
            if four.len() < 4 || points >= MINIMUM_POINTS {
                continue;
            }
            let of_all = four.iter().filter_map(|cell| cells.remove(cell));
            let mut intervals: Vec<Interval> = of_all.flat_map(|held| held.intervals).collect();
            intervals.sort_unstable();
            let mut held = Held {
                points,
                intervals: Vec::new(),
            };
            intervals.into_iter().for_each(|i| held.push(i));
            let above = Quadtree::above(four[0], level);
            cells.insert(above, held);
            joined.push(above);
        }
        if joined.is_empty() {
            return;
        }
        last = joined;
    }
}

/// Joins intervals of a cell over the smallest gaps between them, until so many
/// gaps are left in all cells (`LASinterval::merge_intervals`). Of gaps of one
/// length the first are closed.
fn close_gaps<'a>(cells: impl Iterator<Item = &'a mut Held>, left: usize) {
    let cells: Vec<&mut Held> = cells.collect();
    let gap = |pair: &[Interval]| pair[1].0 - pair[0].1;
    let all = cells.iter().flat_map(|held| held.intervals.windows(2));
    let mut gaps: Vec<u64> = all.map(gap).collect();
    let Some(close) = gaps.len().checked_sub(left).filter(|&close| close > 0) else {
        return;
    };
    // The longest gap that is closed, and how many of its length are.
    let longest = *gaps.select_nth_unstable(close - 1).1;
    let shorter = gaps.iter().filter(|&&gap| gap < longest).count();
    let mut of_longest = close - shorter;
    drop(gaps);
    for held in cells {
        held.intervals.dedup_by(|next, before| {
            let gap = next.0 - before.1;
            let is_closed = gap < longest || (gap == longest && of_longest > 0);
            if is_closed {
                of_longest -= usize::from(gap == longest);
                before.1 = next.1;
            }
            is_closed
        });
        // What a list of a file in no order had is not kept for the next one.
        if held.intervals.capacity() > 2 * held.intervals.len() {
            held.intervals.shrink_to_fit();
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn held(intervals: &[Interval]) -> Held {
        Held {
            points: 0,
            intervals: intervals.to_vec(),
        }
    }

    #[test]
    fn the_smallest_gaps_are_closed_first() {
        let mut cells = [
            held(&[(0, 1), (2001, 2001), (5000, 5001), (7001, 7002)]),
            held(&[(10, 10), (2010, 2020), (4010, 4020)]),
        ];
        // The gaps are 2000, 2999, 2000 and 2000, 1990: three are closed.
        close_gaps(cells.iter_mut(), 2);
        assert_eq!(cells[0].intervals, [(0, 2001), (5000, 7002)]);
        assert_eq!(cells[1].intervals, [(10, 10), (2010, 4020)]);
    }

    /// However many intervals a file has, no more are held, and the index holds
    /// every record of a cell.
    #[test]
    fn a_file_in_no_order_is_bounded() {
        let mut builder = LaxBuilder::new([0.0, 0.0, 900.0, 900.0]).unwrap();
        builder.most = 1000;
        let mut state = 1u64;
        let mut random = || {
            state = state
                .wrapping_mul(6_364_136_223_846_793_005)
                .wrapping_add(1);
            (state >> 40) as f64 / (1u64 << 24) as f64 * 900.0
        };
        let points: Vec<(f64, f64)> = (0..60_000).map(|_| (random(), random())).collect();
        for (i, some) in points.chunks(5_000).enumerate() {
            let part = builder.part(i as u64 * 5_000, some.iter().copied());
            builder.add(part).unwrap();
            // Each cell keeps one.
            assert!(builder.held <= 1000 + builder.cells.len());
        }
        let tree = builder.tree;
        let index = LaxIndex::parse(&builder.finish().unwrap()).unwrap();
        for (record, &(x, y)) in points.iter().enumerate() {
            let place = tree.place(tree.cell(x, y));
            let own = index.places.iter().position(|p| p.covers(place)).unwrap();
            let own = &index.intervals[index.cells[own].intervals.clone()];
            let record = record as u64;
            assert!(own.iter().any(|i| i.0 <= record && record <= i.1));
        }
    }

    #[test]
    fn parts_follow_each_other() {
        let mut builder = LaxBuilder::new([0.0; 4]).unwrap();
        let second = builder.part(1, [(0.0, 0.0)]);
        assert!(builder.add(second).is_err());
    }

    #[test]
    fn boxes_that_have_no_tree() {
        for bounds in [
            [f64::NAN, 0.0, 1.0, 1.0],
            [1.0, 0.0, 0.0, 1.0],
            [0.0, 0.0, f64::INFINITY, 1.0],
            [f64::MAX / 2.0, 0.0, f64::MAX, 1.0],
        ] {
            assert!(LaxBuilder::new(bounds).is_err(), "{bounds:?}");
        }
        // LASlib's numbers of cells overflow here.
        for bounds in [
            [-1e12, -1e12, 1e12, 1e12],
            [1e10, 1e10, 1e10 + 1.0, 1e10 + 1.0],
            [-1e30, 0.0, 1e30, 1.0],
        ] {
            let mut builder = LaxBuilder::new(bounds).unwrap();
            let part = builder.part(0, [(bounds[0], bounds[1]), (bounds[2], bounds[3])]);
            builder.add(part).unwrap();
            builder.finish().unwrap();
        }
    }
}
