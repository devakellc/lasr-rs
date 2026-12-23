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

/// The most pages, and the most tiles, left out that are kept with their
/// location and reason (D147, D160): a hierarchy can name millions that are not
/// there.
pub const MAX_UNITS_NAMED: usize = 1000;

/// The units of a dataset that were left out so far (IO-17).
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct SkippedUnits {
    /// The first [`MAX_UNITS_NAMED`] pages and as many tiles, each once, in the
    /// order of their keys.
    pub named: Vec<SkippedUnit>,
    /// How many pages were left out beside those: a report that does not give
    /// this number and the next two says too little.
    pub other_pages: u64,
    /// How many tiles were, beside those.
    pub other_tiles: u64,
    /// The points that the hierarchy counts in these other tiles together.
    pub other_tile_points: u64,
}

impl SkippedUnits {
    /// How many units were left out.
    pub fn count(&self) -> u64 {
        self.named.len() as u64 + self.other_pages + self.other_tiles
    }

    /// Whether none was.
    pub fn is_empty(&self) -> bool {
        self.count() == 0
    }
}

/// The units of one kind that were left out: those of the lowest keys, whatever
/// the order they came in, how many others there are, and their points.
#[derive(Debug, Default)]
struct Skipped {
    named: BTreeMap<EptKey, SkippedUnit>,
    others: u64,
    points: u64,
}

impl Skipped {
    /// Takes a unit that was not taken before.
    fn insert(&mut self, unit: SkippedUnit) {
        self.named.insert(unit.key, unit);
        if self.named.len() > MAX_UNITS_NAMED
            && let Some((_, other)) = self.named.pop_last()
        {
            self.others += 1;
            self.points = self.points.saturating_add(other.points.unwrap_or(0));
        }
    }
}

#[derive(Debug, Default)]
pub(super) struct Ledger {
    warnings: Gathered,
    /// Whether the warning of coordinates that are rounded was given.
    rounded: bool,
    /// The tiles whose warnings were taken.
    examined: HashSet<EptKey>,
    skipped_pages: Skipped,
    skipped_tiles: Skipped,
    /// The keys of all the tiles left out, named or not: each is asked for once
    /// and counted once, whichever chunks need it.
    tiles_left_out: HashSet<EptKey>,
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

    /// Lists a unit left out, with a warning: a tile once, whatever reads it;
    /// a page is given once, since the hierarchy asks for none again.
    pub(super) fn skip(&mut self, unit: SkippedUnit) {
        if unit.unit == EptUnit::Tile && !self.tiles_left_out.insert(unit.key) {
            return;
        }
        self.warn(Warning {
            location: unit.location.clone(),
            kind: WarningKind::UnitSkipped {
                points: unit.points,
                reason: unit.reason.clone(),
            },
        });
        match unit.unit {
            EptUnit::Tile => self.skipped_tiles.insert(unit),
            EptUnit::Page => self.skipped_pages.insert(unit),
        }
    }

    /// Whether a tile was left out.
    pub(super) fn is_skipped(&self, tile: EptKey) -> bool {
        self.tiles_left_out.contains(&tile)
    }

    /// The units left out.
    pub(super) fn skipped(&self) -> SkippedUnits {
        let (pages, tiles) = (&self.skipped_pages, &self.skipped_tiles);
        let units = pages.named.values().chain(tiles.named.values());
        let mut named: Vec<_> = units.cloned().collect();
        named.sort_by_key(|unit| (unit.key, unit.unit));
        SkippedUnits {
            named,
            other_pages: pages.others,
            other_tiles: tiles.others,
            other_tile_points: tiles.points,
        }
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

    /// The pages and the tiles of the lowest keys are named, in whatever order
    /// they come, and the others counted, of the tiles with their points; a tile
    /// that is met again counts once, named or not.
    #[test]
    fn units_left_out_are_named_up_to_a_number() {
        let unit = |unit, x| SkippedUnit {
            location: Location::Local("unit".into()),
            unit,
            key: EptKey::new(11, x, 0, 0).unwrap(),
            points: (unit == EptUnit::Tile).then_some(u64::from(x)),
            reason: "gone".into(),
        };
        let most = MAX_UNITS_NAMED as u32;
        for (pages, tiles) in [(most, most), (most + 7, 2), (1, most + 3)] {
            let mut ledger = Ledger::default();
            for x in (0..pages).rev() {
                ledger.skip(unit(EptUnit::Page, x));
            }
            for _ in 0..2 {
                for x in (0..tiles).rev() {
                    ledger.skip(unit(EptUnit::Tile, x));
                }
            }
            let skipped = ledger.skipped();
            let others = |all: u32| u64::from(all.saturating_sub(most));
            assert_eq!(skipped.other_pages, others(pages));
            assert_eq!(skipped.other_tiles, others(tiles));
            let points = (most..tiles).map(u64::from).sum::<u64>();
            assert_eq!(skipped.other_tile_points, points);
            assert_eq!(skipped.count(), u64::from(pages + tiles));
            for (kind, all) in [(EptUnit::Page, pages), (EptUnit::Tile, tiles)] {
                let named = skipped.named.iter().filter(|u| u.unit == kind);
                let named: Vec<_> = named.map(|u| u.key.place()[0]).collect();
                assert_eq!(named, (0..all.min(most)).collect::<Vec<_>>());
            }
            assert!(skipped.named.is_sorted_by_key(|u| (u.key, u.unit)));
            let known = |x| ledger.is_skipped(EptKey::new(11, x, 0, 0).unwrap());
            assert!(known(0) && known(tiles - 1) && !known(tiles));
        }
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
