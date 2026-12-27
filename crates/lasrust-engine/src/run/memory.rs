//! How many units of a chunk are in work at once, and the memory that the chunk is
//! let in with (EN-24).

use std::collections::HashMap;

use crate::reads::{ChunkEstimate, Extent, Mode};

/// What a decompressor holds beside the points and the bytes, at most (IO-48).
const DECODER: u64 = 5 << 19;

/// The bytes that the lists of a window take for a unit, for each chunk that needs
/// it.
pub(super) const OF_UNIT: u64 = 256;

/// The points from which on a chunk says how wrong the estimate of a source is: the
/// share of a box says nothing of a few points, and few take no memory.
const MEASURED: f64 = 100_000.0;

/// How far the estimates of the points that chunks keep of a source, made by the
/// box that it declares or by the cubes of its nodes, fall short (EN-24): the worst
/// that a chunk found, for each source.
#[derive(Debug, Default)]
pub(super) struct Shortfalls(HashMap<(usize, bool), f64>);

/// The points that a chunk is estimated to keep of a source.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub(super) struct Kept {
    /// The place of the source in the catalog.
    pub(super) source: usize,
    pub(super) points: f64,
    /// The points that it decodes, of which it cannot keep more.
    pub(super) decoded: f64,
    /// Where the source says that its points are; `None` for one that cannot be opened.
    pub(super) extent: Option<Extent>,
    /// Whether the boxes of its pieces say so, which are its points' own: what was
    /// wrong with an estimate by the declared box says nothing of this one.
    pub(super) by_boxes: bool,
}

impl Shortfalls {
    /// A chunk with this estimate keeps `kept` points of the source at least.
    pub(super) fn found(&mut self, of: Kept, kept: f64) {
        if kept >= MEASURED && kept > of.points {
            let worst = self.0.entry((of.source, of.by_boxes)).or_insert(1.0);
            *worst = worst.max(kept / of.points.max(1.0));
        }
    }

    /// The points that a chunk with this estimate may keep.
    pub(super) fn corrected(&self, of: Kept) -> f64 {
        let worst = self.0.get(&(of.source, of.by_boxes)).copied();
        of.points * worst.unwrap_or(1.0)
    }
}

/// An estimate for a chunk that keeps `kept` points, no more than it decodes.
pub(super) fn keeping(mut estimate: ChunkEstimate, kept: f64) -> ChunkEstimate {
    let kept = kept.min(estimate.reads.decoded as f64);
    let before = estimate.reads.kept * estimate.per_point;
    // Saturates, below too.
    let memory = estimate.memory as f64 - before + kept * estimate.per_point;
    estimate.memory = memory.ceil() as u64;
    estimate.reads.kept = kept;
    estimate
}

/// The least memory that a run lets a chunk in with which reads so many units: with one
/// of them in work at a time, and what its decoder holds. A chunk for which there is less
/// is told as too large (EN-25), by the plan and by the run.
pub(crate) fn least(estimate: &ChunkEstimate, mode: Mode, units: usize) -> u64 {
    Admission::of(estimate, mode, units, 1, 0).estimate
}

/// What a chunk is let in with.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) struct Admission {
    /// The memory that it takes.
    pub(super) estimate: u64,
    /// The units that are in work at once.
    pub(super) most: usize,
    /// What of the estimate a chunk that is loaded has for them, and for something else
    /// once all are decoded.
    pub(super) for_units: u64,
}

impl Admission {
    /// That of a chunk that reads nothing.
    pub(super) const NONE: Self = Self {
        estimate: 0,
        most: 1,
        for_units: 0,
    };

    /// Of a chunk that reads `units`, when `batches` can be in work at once and
    /// chunks have so much memory: as many as fit, so that a chunk is not said to be
    /// too large for work that can wait, and one at least. A chunk that is too large
    /// whatever its work has units in work up to an eighth of the rest: it holds its
    /// points all the same, and one unit after the other would only take long.
    pub(super) fn of(
        estimate: &ChunkEstimate,
        mode: Mode,
        units: usize,
        batches: usize,
        memory: u64,
    ) -> Self {
        if units == 0 {
            return Self {
                estimate: estimate.memory,
                most: 1,
                for_units: 0,
            };
        }
        // A decoder makes records before the columns are made of them, and the
        // records are as long as the columns, or a little less.
        let records = estimate
            .decoding
            .saturating_sub(estimate.reads.largest_bytes);
        let (each, rest) = match mode {
            Mode::Streaming => (
                estimate.batch,
                estimate.memory.saturating_sub(estimate.batch),
            ),
            _ => (
                estimate.decoding,
                estimate.memory.saturating_sub(estimate.decoding),
            ),
        };
        let each = each.saturating_add(records).saturating_add(DECODER);
        let fit = if rest.saturating_add(each) > memory {
            rest / 8 / each
        } else {
            (memory - rest) / each
        };
        let most = usize::try_from(fit).unwrap_or(usize::MAX);
        let most = most.min(units).min(batches).max(1);
        let for_units = each.saturating_mul(most as u64);
        Self {
            estimate: rest.saturating_add(for_units),
            most,
            for_units,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::reads::Estimate;

    #[test]
    fn an_estimate_follows_what_was_found() {
        let of = |source, points| Kept {
            source,
            points,
            decoded: 1e9,
            extent: None,
            by_boxes: false,
        };
        let mut found = Shortfalls::default();
        // Few points, and fewer than were estimated.
        found.found(of(3, 10.0), 99_999.0);
        found.found(of(3, 300_000.0), 200_000.0);
        assert_eq!(found.corrected(of(3, 7.0)), 7.0);
        found.found(of(3, 50_000.0), 200_000.0);
        found.found(of(3, 100_000.0), 200_000.0);
        found.found(of(4, 0.0), 200_000.0);
        let corrected = [3, 4, 5].map(|source| found.corrected(of(source, 7.0)));
        assert_eq!(corrected, [28.0, 1_400_000.0, 7.0]);
        // By the boxes of its pieces it is another estimate.
        let by_boxes = Kept {
            by_boxes: true,
            ..of(3, 7.0)
        };
        assert_eq!(found.corrected(by_boxes), 7.0);

        let estimate = ChunkEstimate {
            reads: Estimate {
                kept: 100.0,
                decoded: 1000,
                ..Estimate::default()
            },
            memory: 5000,
            per_point: 30.0,
            ..ChunkEstimate::default()
        };
        let of = |kept| {
            let of = keeping(estimate, kept);
            (of.memory, of.reads.kept)
        };
        assert_eq!(of(100.0), (5000, 100.0));
        assert_eq!(of(200.0), (8000, 200.0));
        assert_eq!(of(50.0), (3500, 50.0));
        assert_eq!(of(1e9), (32_000, 1000.0));
    }

    #[test]
    fn as_many_units_as_fit_are_in_work() {
        const MIB: u64 = 1 << 20;
        let estimate = ChunkEstimate {
            reads: Estimate {
                largest_bytes: MIB,
                ..Estimate::default()
            },
            memory: 100 * MIB,
            decoding: 3 * MIB,
            batch: 10 * MIB,
            per_point: 0.0,
            laid: 0,
            gathered: 0,
        };
        let of = |mode, units, memory| {
            let admission = Admission::of(&estimate, mode, units, 9, memory * MIB);
            (admission.estimate, admission.most)
        };
        // 97 and 7.5 for each unit.
        let loaded = |most: u64| (97 * MIB + most * 15 * MIB / 2, most as usize);
        assert_eq!(of(Mode::Loaded, 50, 1000), loaded(9));
        assert_eq!(of(Mode::Loaded, 4, 1000), loaded(4));
        assert_eq!(of(Mode::Loaded, 50, 120), loaded(3));
        assert_eq!(of(Mode::Loaded, 50, 10), loaded(1));
        // Too large with one: up to an eighth of 97, or of 1,000, on top.
        assert_eq!(of(Mode::Loaded, 50, 104), loaded(1));
        let large = ChunkEstimate {
            memory: 1003 * MIB,
            ..estimate
        };
        let most = |memory| Admission::of(&large, Mode::Loaded, 50, 9, memory * MIB).most;
        assert_eq!([100, 1007, 1008, 1015, 1100].map(most), [9, 9, 1, 2, 9]);
        // 90 for the cells and 14.5 for each batch.
        let batches = |most: u64| (90 * MIB + most * 29 * MIB / 2, most as usize);
        assert_eq!(of(Mode::Streaming, 50, 1000), batches(9));
        assert_eq!(of(Mode::Streaming, 50, 120), batches(2));
        assert_eq!(of(Mode::Streaming, 0, 120), (100 * MIB, 1));
    }
}
