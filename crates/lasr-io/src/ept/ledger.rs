//! What reading a dataset leaves behind besides points: the warnings, the
//! units left out (IO-17) and the bytes its tiles took (IO-42).

use std::collections::{BTreeMap, HashMap};

use super::hierarchy::{EptKey, EptNode};
use crate::location::Location;
use crate::warning::{MAX_WARNINGS_PER_KIND, Warning, WarningKind};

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
    warnings: Vec<Warning>,
    /// Per kind, in the order of their names, the warnings that came.
    counts: BTreeMap<&'static str, u64>,
    skipped: BTreeMap<(EptKey, EptUnit), SkippedUnit>,
    /// Per depth, the points and the bytes of the tiles opened.
    sizes: BTreeMap<u32, (u128, u128)>,
}

impl Ledger {
    /// Keeps a warning, at most [`MAX_WARNINGS_PER_KIND`] of a kind over all
    /// the tiles, or one for coordinates that are rounded: that one is given
    /// once per source (DM-14).
    pub(super) fn warn(&mut self, warning: Warning) {
        if let WarningKind::Omitted { kind, count } = warning.kind {
            *self.counts.entry(kind).or_default() += count;
            return;
        }
        // A tile that several chunks need is opened for each.
        if self.warnings.contains(&warning) {
            return;
        }
        let most = match warning.kind {
            WarningKind::CoordinatesRounded { .. } => 1,
            _ => MAX_WARNINGS_PER_KIND as u64,
        };
        let came = self.counts.entry(warning.kind.name()).or_default();
        *came += 1;
        if *came <= most {
            self.warnings.push(warning);
        }
    }

    /// The warnings kept, in the order they came, then for each kind that
    /// came more often how many more did.
    pub(super) fn warnings(&self, dataset: &Location) -> Vec<Warning> {
        let mut kept: HashMap<&'static str, u64> = HashMap::new();
        for warning in &self.warnings {
            *kept.entry(warning.kind.name()).or_default() += 1;
        }
        let rounded = "CoordinatesRounded";
        let omitted = self.counts.iter().filter_map(|(&kind, came)| {
            let count = came - kept.get(kind).copied().unwrap_or(0);
            (count > 0 && kind != rounded).then(|| Warning {
                location: dataset.clone(),
                kind: WarningKind::Omitted { kind, count },
            })
        });
        self.warnings.iter().cloned().chain(omitted).collect()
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

    #[test]
    fn warnings_are_bounded_per_kind() {
        let dataset = Location::Local("ept.json".into());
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
            .warnings(&dataset)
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
                "Omitted"
            ]
        );
        assert_eq!(
            ledger.warnings(&dataset).last().unwrap().kind,
            WarningKind::Omitted {
                kind: differs,
                count: 6
            }
        );
    }
}
