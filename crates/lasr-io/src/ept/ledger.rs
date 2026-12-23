//! What reading a dataset leaves behind besides points: the warnings, the
//! units left out (IO-17) and the bytes its tiles took (IO-42).

use std::collections::{BTreeMap, HashSet};

use super::hierarchy::{EptKey, EptNode};
use crate::location::Location;
use crate::warning::{Gathered, Warning, WarningKind};

/// The kind of a read unit of an EPT dataset.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub enum EptUnit {
    /// A hierarchy file, `ept-hierarchy/D-X-Y-Z.json`.
    Page,
    /// The tile of a node, `ept-data/D-X-Y-Z.laz`.
    Tile,
}

/// A unit that a hierarchy lists, that could not be read and was left out
/// (IO-17): what the run report lists (EN-49).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SkippedUnit {
    /// Where it is, printed without a query string (IO-4).
    pub location: Location,
    /// A page or a tile.
    pub unit: EptUnit,
    /// Its key.
    pub key: EptKey,
    /// The points the hierarchy counts in a tile; `None` for a page, for
    /// which its parent holds only −1.
    pub points: Option<u64>,
    /// Why it could not be read.
    pub reason: String,
}

#[derive(Debug, Default)]
pub(super) struct Ledger {
    warnings: Gathered,
    /// Whether the warning of coordinates that are rounded was given.
    rounded: bool,
    /// The tiles whose warnings were taken.
    examined: HashSet<EptKey>,
    skipped: BTreeMap<(EptKey, EptUnit), SkippedUnit>,
    /// The tiles that hold points outside their cubes, and whether they lie
    /// farther out than their own scale explains.
    outside: BTreeMap<EptKey, bool>,
    /// Whether a query left out nodes by their cubes.
    asked_part: bool,
    /// Per depth, the points and the bytes of the tiles opened.
    sizes: BTreeMap<u32, (u128, u128)>,
}

impl Ledger {
    /// Takes a warning: at most
    /// [`MAX_WARNINGS_PER_KIND`](crate::MAX_WARNINGS_PER_KIND) of a kind are
    /// kept over all the tiles, the others counted; and of coordinates that
    /// are rounded one, which is given once per source (DM-14).
    pub(super) fn warn(&mut self, warning: Warning) {
        if matches!(warning.kind, WarningKind::CoordinatesRounded { .. })
            && std::mem::replace(&mut self.rounded, true)
        {
            return;
        }
        self.warnings.push(warning);
    }

    /// Whether the warnings of a tile are to be taken: once.
    pub(super) fn examine(&mut self, key: EptKey) -> bool {
        self.examined.insert(key)
    }

    /// Notes that a tile holds points outside its cube, `misplaced` when its
    /// scale does not explain them. Gives whether that is an error: a query
    /// left out nodes, whose answer may be short.
    pub(super) fn found_outside(&mut self, key: EptKey, misplaced: bool) -> bool {
        *self.outside.entry(key).or_default() |= misplaced;
        misplaced && self.asked_part
    }

    /// Notes that a query left out nodes by their cubes. Gives the first tile
    /// known to be misplaced, for which that is an error. One lock guards this
    /// and [`found_outside`](Self::found_outside): of two threads, the one
    /// that comes second is told.
    pub(super) fn ask_part(&mut self) -> Option<EptKey> {
        self.asked_part = true;
        let mut outside = self.outside.iter();
        outside
            .find(|(_, misplaced)| **misplaced)
            .map(|(key, _)| *key)
    }

    /// The warnings kept, in the order they came, then for each kind that
    /// came more often how many more did, then those that count the tiles
    /// with points outside their cubes, of the dataset at `location`.
    pub(super) fn warnings(&self, location: &Location) -> Vec<Warning> {
        let kept = self.warnings.kept().iter().cloned();
        let mut warnings: Vec<_> = kept.chain(self.warnings.omitted()).collect();
        let misplaced = self.outside.values().filter(|&&m| m).count() as u64;
        let rounded = self.outside.len() as u64 - misplaced;
        for (tiles, kind) in [
            (
                misplaced,
                WarningKind::PointsOutsideTiles { tiles: misplaced },
            ),
            (rounded, WarningKind::CoarseTiles { tiles: rounded }),
        ] {
            if tiles > 0 {
                let location = location.clone();
                warnings.push(Warning { location, kind });
            }
        }
        warnings
    }

    /// Lists a unit left out, once, with a warning.
    pub(super) fn skip(&mut self, unit: SkippedUnit) {
        if self.is_skipped(unit.key, unit.unit) {
            return;
        }
        self.warn(Warning {
            location: unit.location.clone(),
            kind: WarningKind::UnitSkipped {
                points: unit.points,
                reason: unit.reason.clone(),
            },
        });
        self.skipped.insert((unit.key, unit.unit), unit);
    }

    pub(super) fn is_skipped(&self, key: EptKey, unit: EptUnit) -> bool {
        self.skipped.contains_key(&(key, unit))
    }

    /// The units left out, in the order of their keys.
    pub(super) fn skipped(&self) -> Vec<SkippedUnit> {
        self.skipped.values().cloned().collect()
    }

    /// Counts the size of a tile that was opened.
    pub(super) fn measure(&mut self, depth: u32, points: u64, bytes: u64) {
        if points > 0 {
            let (p, b) = self.sizes.entry(depth).or_default();
            *p += u128::from(points);
            *b += u128::from(bytes);
        }
    }

    /// The bytes of the tile of a node, estimated from the tiles opened so
    /// far at its depth, else at the nearest, the shallower of two that are
    /// equally near (IO-42).
    pub(super) fn estimate(&self, node: &EptNode) -> Option<u64> {
        let depth = node.key.depth();
        let (_, (points, bytes)) = self
            .sizes
            .iter()
            .min_by_key(|&(&d, _)| (d.abs_diff(depth), d))?;
        let estimate = (u128::from(node.points) * bytes).div_ceil(*points);
        Some(u64::try_from(estimate).unwrap_or(u64::MAX))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn node(depth: u32, points: u64) -> EptNode {
        EptNode {
            key: EptKey::new(depth, 0, 0, 0).unwrap(),
            points,
            of: 0,
            slack: None,
        }
    }

    #[test]
    fn bytes_are_estimated_from_the_nearest_depth() {
        let mut ledger = Ledger::default();
        assert_eq!(ledger.estimate(&node(0, 10)), None);
        // A tile without points says nothing of the bytes of a point.
        ledger.measure(3, 0, 1000);
        assert_eq!(ledger.estimate(&node(3, 10)), None);
        ledger.measure(2, 100, 1700);
        ledger.measure(6, 100, 500);
        ledger.measure(6, 300, 1900);
        assert_eq!(ledger.estimate(&node(2, 10)), Some(170));
        assert_eq!(ledger.estimate(&node(6, 10)), Some(60));
        assert_eq!(ledger.estimate(&node(0, 10)), Some(170));
        assert_eq!(ledger.estimate(&node(5, 10)), Some(60));
        // 2 and 6 are as near: the shallower.
        assert_eq!(ledger.estimate(&node(4, 10)), Some(170));
        assert_eq!(ledger.estimate(&node(2, u64::MAX)), Some(u64::MAX));
    }

    /// What was found of a tile stands when less is found later, by a read of
    /// other points of it.
    #[test]
    fn a_misplaced_tile_stays_so() {
        let [a, b] = [1, 2].map(|depth| node(depth, 1).key);
        for order in [[true, false], [false, true]] {
            let mut ledger = Ledger::default();
            assert!(!ledger.found_outside(a, false));
            assert_eq!(ledger.ask_part(), None);
            for misplaced in order {
                assert_eq!(ledger.found_outside(b, misplaced), misplaced);
            }
            assert_eq!(ledger.ask_part(), Some(b));
            let warnings = ledger.warnings(&Location::Local("ept.json".into()));
            let kinds: Vec<_> = warnings.into_iter().map(|w| w.kind).collect();
            assert_eq!(
                kinds,
                [
                    WarningKind::PointsOutsideTiles { tiles: 1 },
                    WarningKind::CoarseTiles { tiles: 1 },
                ]
            );
        }
    }

    #[test]
    fn warnings_are_bounded_per_kind() {
        let mut ledger = Ledger::default();
        let rounded = WarningKind::CoordinatesRounded {
            from: [[0; 2]; 3],
            to: [[0; 2]; 3],
        };
        for i in 0..10 {
            for kind in [
                WarningKind::TileCountDiffers { listed: i, held: 0 },
                rounded.clone(),
            ] {
                ledger.warn(Warning {
                    location: Location::Local("tile.laz".into()),
                    kind,
                });
            }
        }
        let names: Vec<_> = ledger
            .warnings(&Location::Local("ept.json".into()))
            .iter()
            .map(|w| w.kind.name())
            .collect();
        let differs = "TileCountDiffers";
        assert_eq!(
            names,
            [
                differs,
                "CoordinatesRounded",
                differs,
                differs,
                differs,
                "OmittedInCatalog"
            ]
        );
        assert_eq!(
            ledger
                .warnings(&Location::Local("ept.json".into()))
                .last()
                .unwrap()
                .kind,
            WarningKind::OmittedInCatalog {
                kind: differs,
                count: 6
            }
        );
    }
}
