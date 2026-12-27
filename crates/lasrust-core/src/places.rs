//! The coordinates that decide on the cell of a point (DM-16, DM-29, D136).

use std::ops::Range;

use crate::attribute::Scaling;
use crate::flags::REMOVED;

/// The X and Y of points as their sources give them.
///
/// The points of a chunk are converted to the scale and offset of the chunk
/// (DM-14), which moves those of other sources by up to half a step. Their cells
/// go by the coordinates before (DM-29), which are the same whatever chunk reads
/// a point. A cloud holds them
/// ([`source_places`](crate::PointCloud::source_places)) when its points are to be
/// put in cells and a source of its chunk has other numbers than the chunk.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct SourcePlaces {
    x: Vec<i32>,
    y: Vec<i32>,
    /// The scales and offsets of the points up to an index, not included, from
    /// that of the entry before.
    runs: Vec<(usize, [Scaling; 2])>,
}

impl SourcePlaces {
    /// What it keeps of each point, for the estimate of a chunk (EN-13).
    pub const BYTES: usize = 2 * size_of::<i32>();

    /// Those of points of one source, by the X and Y that it stores in this scale
    /// and offset: those of the file, and of a dataset of EPT, not of a tile that
    /// has its own (DM-16).
    ///
    /// # Panics
    ///
    /// When there is not one X for each Y.
    pub fn new(x: Vec<i32>, y: Vec<i32>, source: [Scaling; 2]) -> Self {
        assert_eq!(x.len(), y.len(), "a point has an X and a Y");
        let mut places = Self {
            x,
            y,
            runs: Vec::new(),
        };
        places.run_to(places.len(), source);
        places
    }

    /// The number of points.
    pub fn len(&self) -> usize {
        self.x.len()
    }

    /// Whether they are of no point.
    pub fn is_empty(&self) -> bool {
        self.x.is_empty()
    }

    /// Those of all these points, one part after the other.
    pub fn joined(parts: &[Self]) -> Self {
        let count = parts.iter().map(Self::len).sum();
        let mut all = Self {
            x: Vec::with_capacity(count),
            y: Vec::with_capacity(count),
            runs: Vec::new(),
        };
        parts.iter().for_each(|part| all.append(part));
        all
    }

    /// Puts those of other points behind these.
    pub fn append(&mut self, other: &Self) {
        let before = self.len();
        self.x.extend_from_slice(&other.x);
        self.y.extend_from_slice(&other.y);
        for &(end, scaling) in &other.runs {
            self.run_to(before + end, scaling);
        }
    }

    /// Asks for room for so many more points, as [`Column::reserve`](crate::Column::reserve).
    pub fn reserve(&mut self, more: usize) {
        for column in [&mut self.x, &mut self.y] {
            let _ = column.try_reserve_exact(more);
        }
    }

    /// Gives back the room that no point takes.
    pub fn shrink_to_fit(&mut self) {
        self.x.shrink_to_fit();
        self.y.shrink_to_fit();
    }

    /// Takes out the points that these flags mark as removed.
    ///
    /// # Panics
    ///
    /// When the flags are not of as many points.
    pub fn retain(&mut self, flags: &[u8]) {
        assert_eq!(flags.len(), self.len(), "the flags of other points");
        let (mut start, mut left) = (0, 0);
        for (end, scaling) in std::mem::take(&mut self.runs) {
            for (point, flags) in (start..end).zip(&flags[start..end]) {
                if flags & REMOVED == 0 {
                    self.x[left] = self.x[point];
                    self.y[left] = self.y[point];
                    left += 1;
                }
            }
            self.run_to(left, scaling);
            start = end;
        }
        for column in [&mut self.x, &mut self.y] {
            column.truncate(left);
            column.shrink_to_fit();
        }
    }

    /// Puts them into another order: the point at `order[i]` comes to place `i`. Each
    /// change of source along it costs a scale and an offset.
    ///
    /// # Panics
    ///
    /// When the order is not of as many points, or names one that is not there.
    pub fn reorder(&mut self, order: &[u32]) {
        assert_eq!(order.len(), self.len(), "the order of other points");
        let before = std::mem::take(self);
        let gather = |from: &[i32]| order.iter().map(|&point| from[point as usize]).collect();
        self.x = gather(&before.x);
        self.y = gather(&before.y);
        let mut run = 0;
        for (place, &point) in order.iter().enumerate() {
            let point = point as usize;
            let holds = |run: usize| {
                let start = if run > 0 { before.runs[run - 1].0 } else { 0 };
                (start..before.runs[run].0).contains(&point)
            };
            if !holds(run) {
                run = before.runs.partition_point(|&(end, _)| end <= point);
            }
            self.run_to(place + 1, before.runs[run].1);
        }
    }

    /// Calls `each` with the index and the coordinates of these points, in their
    /// order.
    ///
    /// # Panics
    ///
    /// When there are no such points.
    #[inline]
    pub fn for_each(&self, points: Range<usize>, mut each: impl FnMut(usize, f64, f64)) {
        assert!(points.end <= self.len(), "points beyond the cloud");
        let mut from = points.start;
        let first = self.runs.partition_point(|&(end, _)| end <= from);
        for &(end, scaling) in &self.runs[first..] {
            let to = end.min(points.end);
            if from >= to {
                break;
            }
            each_of(
                from,
                &self.x[from..to],
                &self.y[from..to],
                scaling,
                &mut each,
            );
            from = to;
        }
    }

    /// The points up to `end` that no run holds yet have this scaling.
    fn run_to(&mut self, end: usize, scaling: [Scaling; 2]) {
        match self.runs.last_mut() {
            Some((last, _)) if *last == end => {}
            None if end == 0 => {}
            Some((last, same)) if *same == scaling => *last = end,
            _ => self.runs.push((end, scaling)),
        }
    }
}

/// Calls `each` with the index and the coordinates of points in one scale and
/// offset, whose first index is `from`.
#[inline]
pub(crate) fn each_of(
    from: usize,
    x: &[i32],
    y: &[i32],
    [sx, sy]: [Scaling; 2],
    each: &mut impl FnMut(usize, f64, f64),
) {
    for (i, (&x, &y)) in x.iter().zip(y).enumerate() {
        each(from + i, sx.coordinate(x), sy.coordinate(y));
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn scaling(scale: f64) -> [Scaling; 2] {
        [Scaling::new(scale, 0.0).unwrap(); 2]
    }

    fn of(stored: &[i32], scale: f64) -> SourcePlaces {
        SourcePlaces::new(stored.to_vec(), stored.to_vec(), scaling(scale))
    }

    fn within(places: &SourcePlaces, points: Range<usize>) -> Vec<f64> {
        let mut found = Vec::new();
        places.for_each(points.clone(), |i, x, y| {
            assert_eq!((i, x), (points.start + found.len(), y));
            found.push(x);
        });
        found
    }

    #[test]
    fn they_go_along_with_the_points() {
        let parts = [
            of(&[], 0.01),
            of(&[1, 2], 0.25),
            of(&[96, 97], 0.01),
            of(&[99], 0.01),
            of(&[4], 0.25),
        ];
        let mut places = SourcePlaces::joined(&parts);
        let all = [0.25, 0.5, 0.96, 0.97, 0.99, 1.0];
        assert_eq!(places.runs.len(), 3);
        for start in 0..=6 {
            for end in start..=6 {
                assert_eq!(within(&places, start..end), all[start..end]);
            }
        }
        let mut turned = places.clone();
        turned.reorder(&[5, 1, 0, 4, 2, 3]);
        assert_eq!(within(&turned, 0..6), [1.0, 0.5, 0.25, 0.99, 0.96, 0.97]);
        assert_eq!(turned.runs.len(), 2);
        turned.reorder(&[2, 1, 4, 5, 3, 0]);
        assert!(turned == places);
        // The first run goes whole, and one point of the second.
        places.retain(&[REMOVED, REMOVED, REMOVED, 0, 0, 0]);
        assert_eq!(within(&places, 0..3), all[3..]);
        places.retain(&[REMOVED; 3]);
        assert!(places.is_empty() && places == SourcePlaces::default());
    }
}
