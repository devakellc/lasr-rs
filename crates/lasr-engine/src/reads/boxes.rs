//! Where the points of the pieces of a plain file lie, learned while they are
//! decoded (IO-49).

use std::ops::Range;
use std::sync::OnceLock;

use lasr_core::{PointCloud, Scaling};
use lasr_io::las::Region;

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

    /// Whether a region may hold a point of the box, whose coordinates have
    /// these scales and offsets. Whenever [`Region::contains`] holds for a point
    /// of it this does too: a coordinate grows with the stored number, however
    /// it is rounded, and the nearest place of the box is no farther than the
    /// point.
    fn may_touch(&self, region: &Region, scaling: [Scaling; 2]) -> bool {
        if self.points == 0 {
            return false;
        }
        let along = |axis: usize| {
            let ends = [self.edges[axis], self.edges[axis + 2]];
            let [a, b] = ends.map(|v| scaling[axis].coordinate(v));
            // A scale can be negative.
            [a.min(b), a.max(b)]
        };
        let [[west, east], [south, north]] = [along(0), along(1)];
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
    /// The records of each piece, of which none is empty, and its box.
    pieces: Vec<(Range<u64>, OnceLock<StoredBox>)>,
}

impl PieceBoxes {
    /// Those of a file with these pieces, in file order, and these scales and
    /// offsets of X and Y.
    pub(super) fn new(scaling: [Scaling; 2], pieces: impl IntoIterator<Item = Range<u64>>) -> Self {
        let pieces = pieces.into_iter().map(|p| (p, OnceLock::new())).collect();
        Self { scaling, pieces }
    }

    /// The place of the piece of these records.
    fn find(&self, records: &Range<u64>) -> Option<usize> {
        let at = self
            .pieces
            .partition_point(|(p, _)| p.start < records.start);
        self.pieces
            .get(at)
            .filter(|(p, _)| p == records)
            .map(|_| at)
    }

    /// Keeps the box of the piece of these records, once all of its points went
    /// into it. One of fewer points, of a piece decoded up to some record, or of
    /// other records than those of a piece, says nothing of the piece and is not
    /// kept.
    pub fn learn(&self, records: &Range<u64>, found: StoredBox) {
        if found.points == records.end.saturating_sub(records.start)
            && let Some(at) = self.find(records)
        {
            // Another chunk may have decoded it too, and found the same.
            let _ = self.pieces[at].1.set(found);
        }
    }

    /// Whether the piece of these records may hold a point of a region, `None`
    /// for everywhere: it may as long as its box is not known.
    pub fn may_hold(&self, records: &Range<u64>, region: Option<&Region>) -> bool {
        let known = self.find(records).and_then(|at| self.pieces[at].1.get());
        match (known, region) {
            (Some(found), Some(region)) => found.may_touch(region, self.scaling),
            _ => true,
        }
    }

    /// How many boxes are known.
    pub fn known(&self) -> usize {
        let known = |(_, found): &&(_, OnceLock<StoredBox>)| found.get().is_some();
        self.pieces.iter().filter(known).count()
    }
}

#[cfg(test)]
mod tests {
    use lasr_core::BoundingBox;

    use super::*;

    #[test]
    fn a_box_is_kept_once_it_has_every_point() {
        let scaling = [Scaling::new(-0.5, 10.0), Scaling::new(0.01, 0.0)].map(Result::unwrap);
        let boxes = PieceBoxes::new(scaling, [0..3, 3..5]);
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
