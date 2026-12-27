//! The first units of a source beside the box that it declares (D240). The points
//! that chunks keep of a source are estimated by that box (EN-13), and a box that is
//! too wide makes the estimates too low, for all chunks alike: whoever starts before
//! that is known adds to the excess.
//!
//! So a chunk counts, for the question of whether another runs beside it, with what it
//! may come to keep: all points that it decodes, until the first units of its
//! sources were decoded, and from then on the points of the box that those units speak
//! of. The more units there are, the better they tell it.

use std::collections::{HashMap, HashSet};
use std::sync::{Mutex, MutexGuard, PoisonError};

use super::memory::Kept;
use crate::reads::{Edges, Extent, UnitId};

/// How many units of a plain file say where its points lie: from their order alone
/// no fewer tell a file whose units each lie everywhere from one that is sorted.
const FIRST: usize = 8;

/// What was seen of a source.
#[derive(Debug)]
struct Units {
    /// Those that were decoded, each with the first record of its batch: several chunks
    /// may decode one.
    batches: HashSet<(UnitId, u64)>,
    points: u64,
    /// The sum of the areas of their boxes, and the box around all.
    areas: f64,
    around: Edges,
}

impl Default for Units {
    fn default() -> Self {
        Self {
            batches: HashSet::new(),
            points: 0,
            areas: 0.0,
            around: [f64::MAX, f64::MAX, f64::MIN, f64::MIN],
        }
    }
}

fn area([west, south, east, north]: Edges) -> f64 {
    (east - west).max(0.0) * (north - south).max(0.0)
}

impl Units {
    /// Whether there are enough of them to say something.
    fn is_enough(&self, of: &Extent) -> bool {
        let first = if of.is_octree { 1 } else { FIRST };
        self.batches.len() >= first || self.points >= of.points
    }

    /// How many times as many points as by the declared box a region holds.
    fn denser(&self, of: &Extent) -> f64 {
        let around = area(self.around);
        // The root of an octree has points everywhere, and so has each unit of a file
        // in no order. Otherwise the other units lie beside these: if they had as
        // many points for their area, all would take as much more of it.
        let is_everywhere = self.areas >= around / 2.0 * self.batches.len() as f64;
        let takes = if of.is_octree || is_everywhere {
            around
        } else {
            around * (of.points as f64 / self.points.max(1) as f64)
        };
        // Of two boxes without an area nothing is known: the greater of one and of what
        // is no number is one.
        (area(of.declared) / takes).max(1.0)
    }
}

/// What the units decoded so far say of the boxes of their sources.
#[derive(Debug, Default)]
pub(super) struct First(Mutex<HashMap<usize, Units>>);

impl First {
    fn all(&self) -> MutexGuard<'_, HashMap<usize, Units>> {
        self.0.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// A batch of a source was decoded, with so many points in this box. Whether it
    /// is the one that makes them enough.
    pub(super) fn saw(
        &self,
        source: usize,
        of: &Extent,
        batch: (UnitId, u64),
        points: u64,
        held: Edges,
    ) -> bool {
        if points == 0 {
            return false;
        }
        let mut all = self.all();
        let units = all.entry(source).or_default();
        let was_enough = units.is_enough(of);
        if !units.batches.insert(batch) {
            return false;
        }
        units.points += points;
        units.areas += area(held);
        for axis in 0..2 {
            units.around[axis] = units.around[axis].min(held[axis]);
            units.around[axis + 2] = units.around[axis + 2].max(held[axis + 2]);
        }
        !was_enough && units.is_enough(of)
    }

    /// The points that a chunk may come to keep of its sources, each `estimated` with
    /// what is known otherwise.
    pub(super) fn at_most(&self, all: &[Kept], estimated: impl Fn(&Kept) -> f64) -> f64 {
        let known = self.all();
        let of = |kept: &Kept| {
            let estimated = estimated(kept);
            let Some(of) = kept.extent.as_ref().filter(|_| !kept.by_boxes) else {
                return estimated;
            };
            if estimated >= kept.decoded {
                return estimated;
            }
            let units = known.get(&kept.source).filter(|units| units.is_enough(of));
            let most = units.map_or(kept.decoded, |units| kept.points * units.denser(of));
            // The least of a number and of what is none is the number.
            most.min(kept.decoded).max(estimated)
        };
        all.iter().map(of).sum()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const DECLARED: Extent = Extent {
        declared: [0.0, 0.0, 100.0, 100.0],
        points: 10_000,
        is_octree: false,
    };

    fn kept() -> Kept {
        Kept {
            source: 3,
            points: 50.0,
            decoded: 9_000.0,
            extent: Some(DECLARED),
            by_boxes: false,
        }
    }

    fn id(n: u64) -> (UnitId, u64) {
        (UnitId::Records(n, n + 1), n)
    }

    /// What 100 units of 100 points say, one after the other, by their boxes.
    fn told(of: &Extent, unit: impl Fn(u64) -> Edges) -> Vec<f64> {
        let first = First::default();
        let told = (0..100).map(|n| {
            let is_told = first.saw(3, of, id(n), 100, unit(n));
            assert_eq!(is_told, n == if of.is_octree { 0 } else { 7 });
            assert!(
                !first.saw(3, of, id(n), 100, unit(n)),
                "the same unit again"
            );
            let kept = Kept {
                extent: Some(*of),
                ..kept()
            };
            first.at_most(&[kept], |_| 50.0)
        });
        told.collect()
    }

    #[test]
    fn units_speak_of_the_box() {
        // Cells of 10, row after row, over as much of the declared box as `side`.
        let sorted = |side: f64| {
            move |n: u64| {
                let [x, y] = [(n % 10) as f64, (n / 10) as f64].map(|v| v * side / 10.0);
                [x, y, x + side / 10.0, y + side / 10.0]
            }
        };
        let right = told(&DECLARED, sorted(100.0));
        assert_eq!(right[..7], [9_000.0; 7], "all that it decodes");
        assert!(right[7..].iter().all(|&most| (most - 50.0).abs() < 1e-9));
        let wide = told(&DECLARED, sorted(20.0));
        assert_eq!(wide[..7], [9_000.0; 7]);
        assert!((wide[7] - 50.0 * 25.0).abs() < 1e-6, "{wide:?}");
        assert!((wide[99] - 50.0 * 25.0).abs() < 1e-6);
        assert!(
            wide[7..].iter().all(|&most| most >= 50.0 * 12.0),
            "{wide:?}"
        );
        // Units that lie everywhere.
        let mixed = told(&DECLARED, |_| [0.0, 0.0, 20.0, 20.0]);
        assert_eq!(mixed[7..], [50.0 * 25.0; 93]);
        assert_eq!(told(&DECLARED, |_| DECLARED.declared)[7..], [50.0; 93]);
        let octree = Extent {
            is_octree: true,
            ..DECLARED
        };
        // The root and then nodes that lie in it, a hundredth of it each.
        let nodes = |n: u64| match n {
            0 => [0.0, 0.0, 50.0, 100.0],
            _ => [0.0, n as f64, 5.0, n as f64 + 1.0],
        };
        assert_eq!(told(&octree, nodes)[..], [100.0; 100]);
    }

    #[test]
    fn what_says_nothing_is_not_told() {
        let first = First::default();
        let most = |kept: &Kept, estimated: f64| first.at_most(&[*kept], |_| estimated);
        // Nothing was decoded, or no point.
        assert_eq!(most(&kept(), 50.0), 9_000.0);
        assert!(!first.saw(3, &DECLARED, id(0), 0, DECLARED.declared));
        assert_eq!(most(&kept(), 50.0), 9_000.0);
        // The boxes of its pieces are its points' own.
        let by_boxes = Kept {
            by_boxes: true,
            ..kept()
        };
        assert_eq!(most(&by_boxes, 60.0), 60.0);
        // All of the points in a few units, at one place: all that is decoded.
        assert!(first.saw(3, &DECLARED, id(0), 10_000, [5.0, 5.0, 5.0, 5.0]));
        assert_eq!(most(&kept(), 50.0), 9_000.0);
        let none = Kept {
            points: 0.0,
            ..kept()
        };
        assert_eq!(most(&none, 0.0), 9_000.0);
        // A box without an area says nothing.
        let line = Extent {
            declared: [0.0, 0.0, 100.0, 0.0],
            ..DECLARED
        };
        assert!(!first.saw(4, &line, id(0), 0, line.declared));
        assert!(first.saw(4, &line, id(0), 10_000, [5.0, 0.0, 9.0, 0.0]));
        let of = Kept {
            source: 4,
            extent: Some(line),
            ..kept()
        };
        assert_eq!(most(&of, 50.0), 50.0);
        // Nor do units without one, of such a box.
        let of_points = |edge: f64| [edge, 0.0, edge, 0.0];
        assert!(first.saw(5, &line, id(0), 10_000, of_points(5.0)));
        let of_line = Kept { source: 5, ..of };
        assert_eq!(most(&of_line, 40.0), 50.0);
        // The sources of a chunk together, one of which cannot be opened.
        let unknown = Kept {
            extent: None,
            ..kept()
        };
        let all = [of, unknown, kept()];
        assert_eq!(first.at_most(&all, |kept| kept.points), 9_100.0);
    }
}
