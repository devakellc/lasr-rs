//! Where the points of the pieces of a plain file lie, learned while they are
//! decoded (IO-49).

use std::ops::Range;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, OnceLock};

use lasrust_core::{PointCloud, Scaling};
use lasrust_io::las::Region;

use super::pieces::FilePiece;
use super::share::{Edges, edges};
use crate::plan::Boxes;

/// The least and the greatest stored X and Y of points, in the scale and offset
/// of their file, and their number.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct StoredBox {
    points: u64,
    /// The least X and Y, then the greatest.
    edges: [i32; 4],
}

impl Default for StoredBox {
    /// That of no point.
    fn default() -> Self {
        Self {
            points: 0,
            edges: [i32::MAX, i32::MAX, i32::MIN, i32::MIN],
        }
    }
}

impl StoredBox {
    /// Adds points, given by their stored X and Y as the file has them: before
    /// any conversion (DM-14, D136).
    pub fn add(&mut self, x: &[i32], y: &[i32]) {
        for (axis, values) in [x, y].into_iter().enumerate() {
            let [mut low, mut high] = [self.edges[axis], self.edges[axis + 2]];
            for &v in values {
                low = low.min(v);
                high = high.max(v);
            }
            (self.edges[axis], self.edges[axis + 2]) = (low, high);
        }
        self.points += x.len().min(y.len()) as u64;
    }

    /// The box of the points of a batch read in the scale of its file.
    pub fn of(batch: &PointCloud) -> Self {
        let mut found = Self::default();
        found.add(batch.x(), batch.y());
        found
    }

    /// Adds the points of another box of the same file.
    pub fn join(&mut self, other: &Self) {
        self.points += other.points;
        for axis in 0..2 {
            self.edges[axis] = self.edges[axis].min(other.edges[axis]);
            self.edges[axis + 2] = self.edges[axis + 2].max(other.edges[axis + 2]);
        }
    }

    /// Its edges, in these scales and offsets: west, south, east, north. Of no
    /// point they mean nothing.
    pub(crate) fn edges(&self, scaling: [Scaling; 2]) -> Edges {
        let along = |axis: usize| {
            let ends = [self.edges[axis], self.edges[axis + 2]];
            let [a, b] = ends.map(|v| scaling[axis].coordinate(v));
            // A scale can be negative.
            [a.min(b), a.max(b)]
        };
        let [[west, east], [south, north]] = [along(0), along(1)];
        [west, south, east, north]
    }

    /// Whether a region may hold a point of the box, whose coordinates have
    /// these scales and offsets. Whenever [`Region::contains`] holds for a point
    /// of it this does too: a coordinate grows with the stored number, however
    /// it is rounded, and the nearest place of the box is no farther than the
    /// point.
    pub(crate) fn may_touch(&self, region: &Region, scaling: [Scaling; 2]) -> bool {
        if self.points == 0 {
            return false;
        }
        let [west, south, east, north] = self.edges(scaling);
        match region {
            Region::Rectangle(b) => {
                b.xmin() <= east && west <= b.xmax() && b.ymin() <= north && south <= b.ymax()
            }
            Region::Circle { x, y, .. } => {
                region.contains(x.max(west).min(east), y.max(south).min(north))
            }
        }
    }
}

/// The boxes of the pieces of one plain file, each kept for the run once a
/// chunk decoded the piece whole. Any number of threads learn and ask at once.
///
/// What is known changes with the order in which chunks run, and with it which
/// pieces a later chunk decodes, but not the points it gets: a piece that is
/// passed over has none in the region.
#[derive(Debug)]
pub struct PieceBoxes {
    scaling: [Scaling; 2],
    pieces: Arc<[FilePiece]>,
    /// The box of each.
    boxes: Vec<OnceLock<StoredBox>>,
    /// How many are not known.
    left: AtomicUsize,
    /// Which of them touch a rectangle, once all are known: a run can ask for a
    /// million chunks.
    index: OnceLock<Boxes>,
}

impl PieceBoxes {
    /// Those of a file with these pieces and these scales and offsets of X and Y.
    pub(super) fn new(scaling: [Scaling; 2], pieces: Arc<[FilePiece]>) -> Self {
        Self {
            scaling,
            boxes: pieces.iter().map(|_| OnceLock::new()).collect(),
            left: AtomicUsize::new(pieces.len()),
            pieces,
            index: OnceLock::new(),
        }
    }

    /// The piece of these records, and its place.
    pub(super) fn find(&self, records: &Range<u64>) -> Option<(usize, &FilePiece)> {
        let start = |piece: &FilePiece| piece.records().start;
        let at = self.pieces.partition_point(|p| start(p) < records.start);
        let found = self.pieces.get(at).filter(|p| p.records() == *records);
        found.map(|piece| (at, piece))
    }

    /// Keeps the box of the piece of these records, once all of its points went
    /// into it. One of fewer points, of a piece decoded up to some record, or of
    /// other records than those of a piece, says nothing of the piece and is not
    /// kept.
    pub fn learn(&self, records: &Range<u64>, found: StoredBox) {
        if found.points == records.end.saturating_sub(records.start)
            && let Some((at, _)) = self.find(records)
            // Another chunk may have decoded it too, and found the same.
            && self.boxes[at].set(found).is_ok()
            && self.left.fetch_sub(1, Ordering::AcqRel) == 1
        {
            let all = self.boxes.iter().filter_map(OnceLock::get);
            let index = Boxes::new(all.map(|found| found.edges(self.scaling)));
            let _ = self.index.set(index);
        }
    }

    /// Whether the box of the piece of these records is learned.
    pub(crate) fn is_known(&self, records: &Range<u64>) -> bool {
        let found = self.find(records);
        found.is_some_and(|(at, _)| self.boxes[at].get().is_some())
    }

    /// Whether a box of points of this file, whose own is not learned yet, may hold a
    /// point of a region, `None` for everywhere.
    pub(crate) fn may_touch(&self, held: &StoredBox, region: Option<&Region>) -> bool {
        region.is_none_or(|region| held.may_touch(region, self.scaling))
    }

    /// Whether the piece of these records may hold a point of a region, `None`
    /// for everywhere: it may as long as its box is not known.
    pub fn may_hold(&self, records: &Range<u64>, region: Option<&Region>) -> bool {
        self.find(records)
            .is_none_or(|(at, _)| self.may_hold_at(at, region))
    }

    pub(super) fn may_hold_at(&self, at: usize, region: Option<&Region>) -> bool {
        match (self.boxes[at].get(), region) {
            (Some(found), Some(region)) => found.may_touch(region, self.scaling),
            _ => true,
        }
    }

    /// The pieces that may hold a point of a region, in file order.
    pub(super) fn holding<'s>(
        &'s self,
        region: Option<&'s Region>,
    ) -> impl Iterator<Item = (usize, &'s FilePiece)> {
        let near = match (region, self.index.get()) {
            (Some(region), Some(index)) => Some(index.all(around(region))),
            _ => None,
        };
        let all = if near.is_some() { 0 } else { self.pieces.len() };
        let near = near.unwrap_or_default().into_iter().map(|at| at as usize);
        near.chain(0..all)
            .filter(move |&at| self.may_hold_at(at, region))
            .map(|at| (at, &self.pieces[at]))
    }

    /// The box of a piece; `None` until all are known.
    pub(super) fn known_box(&self, at: usize) -> Option<Edges> {
        self.index.get()?;
        Some(self.boxes[at].get()?.edges(self.scaling))
    }

    /// How many boxes are known.
    pub fn known(&self) -> usize {
        self.pieces.len() - self.left.load(Ordering::Acquire)
    }
}

/// A rectangle around a region, a little wider than a disc.
fn around(region: &Region) -> Edges {
    match *region {
        Region::Rectangle(b) => edges(&b),
        Region::Circle { x, y, radius } => {
            // The sums are rounded.
            let by = radius + (radius + x.abs().max(y.abs())) * 1e-12;
            [x - by, y - by, x + by, y + by]
        }
    }
}

#[cfg(test)]
mod tests {
    use lasrust_core::BoundingBox;
    use lasrust_io::las::Unit;

    use super::*;

    fn listed(records: &[Range<u64>]) -> Arc<[FilePiece]> {
        let unit = |r: &Range<u64>| FilePiece::of_records(&Unit::chunk(r.clone(), r.clone()));
        records.iter().map(unit).collect()
    }

    /// A point on the edge of a disc, whose west end the rounding puts beside it.
    #[test]
    fn a_point_on_the_edge_of_a_disc_is_looked_up() {
        let scaling = [Scaling::new(0.01, 0.0), Scaling::new(0.01, 0.0)].map(Result::unwrap);
        let boxes = PieceBoxes::new(scaling, listed(&[0..1, 1..2]));
        for (i, x) in [(0, 514), (1, 90_000)] {
            let mut found = StoredBox::default();
            found.add(&[x], &[500]);
            boxes.learn(&(i..i + 1), found);
        }
        let (x, y, radius) = (20.0, 5.0, 14.86);
        let disc = Region::Circle { x, y, radius };
        assert!(x - radius > 5.14 && disc.contains(5.14, 5.0));
        let held: Vec<usize> = boxes.holding(Some(&disc)).map(|(at, _)| at).collect();
        assert_eq!(held, [0]);
    }

    /// With the last box the pieces of a region are looked up, and are those that
    /// a test of each gives.
    #[test]
    fn known_boxes_are_looked_up() {
        let scaling = [Scaling::new(0.01, 5.0), Scaling::new(-0.01, 0.0)].map(Result::unwrap);
        let records: Vec<Range<u64>> = (0..700).map(|i| i..i + 1).collect();
        let boxes = PieceBoxes::new(scaling, listed(&records));
        for i in 0..700u64 {
            assert!(boxes.index.get().is_none());
            let mut found = StoredBox::default();
            let at = [i * 37 % 1000, i * 101 % 1000].map(|v| v as i32);
            found.add(&[at[0]], &[at[1]]);
            // Twice counts once.
            boxes.learn(&(i..i + 1), found);
            boxes.learn(&(i..i + 1), found);
        }
        assert_eq!(boxes.known(), 700);
        assert!(boxes.index.get().is_some());
        let mut held = 0;
        for i in 0..100 {
            let (x, y, radius) = (5.0 + f64::from(i) * 0.1, -0.1 * f64::from(i % 37), 0.4);
            let area = BoundingBox::new(x, y, x + 1.0, y + 0.7).unwrap();
            for region in [Region::Rectangle(area), Region::Circle { x, y, radius }] {
                let one = |at: &usize| boxes.may_hold_at(*at, Some(&region));
                let each: Vec<usize> = (0..700).filter(one).collect();
                let looked: Vec<usize> = boxes.holding(Some(&region)).map(|(at, _)| at).collect();
                assert_eq!(looked, each);
                held += each.len();
            }
        }
        assert!(held > 100, "{held}");
        assert_eq!(boxes.holding(None).count(), 700);
    }

    #[test]
    fn a_box_is_kept_once_it_has_every_point() {
        let scaling = [Scaling::new(-0.5, 10.0), Scaling::new(0.01, 0.0)].map(Result::unwrap);
        let boxes = PieceBoxes::new(scaling, listed(&[0..3, 3..5]));
        let near =
            |x: f64, y: f64| Region::Rectangle(BoundingBox::new(x, y, x + 1.0, y + 1.0).unwrap());
        let mut found = StoredBox::default();
        found.add(&[2, 4], &[100, 300]);
        boxes.learn(&(0..3), found);
        assert_eq!(boxes.known(), 0);
        found.add(&[3], &[250]);
        boxes.learn(&(0..2), found);
        boxes.learn(&(3..5), found);
        assert_eq!(boxes.known(), 0);
        boxes.learn(&(0..3), found);
        assert_eq!(boxes.known(), 1);
        // X from 8 to 9, Y from 1 to 3.
        for (x, y, holds) in [
            (9.0, 3.0, true),
            (7.0, 0.0, true),
            (9.1, 3.0, false),
            (6.9, 2.0, false),
            (8.0, 3.1, false),
        ] {
            assert_eq!(boxes.may_hold(&(0..3), Some(&near(x, y))), holds, "{x} {y}");
            assert!(boxes.may_hold(&(3..5), Some(&near(x, y))));
        }
        let disc = |radius| Region::Circle {
            x: 12.0,
            y: 7.0,
            radius,
        };
        assert!(boxes.may_hold(&(0..3), Some(&disc(5.0))));
        assert!(!boxes.may_hold(&(0..3), Some(&disc(4.999))));
        assert!(boxes.may_hold(&(0..3), None));
    }
}
