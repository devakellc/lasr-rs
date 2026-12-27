//! Merging the ranges of one object into fewer requests (IO-10).

use std::ops::Range;

/// One request made of merged ranges: the range asked for, and the ranges
/// it serves, by their index in the list given.
#[derive(Debug, PartialEq, Eq)]
pub(crate) struct Merged {
    pub(crate) range: Range<u64>,
    pub(crate) parts: Vec<usize>,
}

/// Merges ranges of one object, none of them empty (IO-10). Taken by their
/// start, a range joins the request before it when the gap between them is
/// at most `gap` bytes and the request then spans at most `max` bytes;
/// ranges that overlap or repeat one another have no gap. A range longer
/// than `max` is a request of its own. Requests come in the order of their
/// first byte, and the parts of each in the order of their start.
pub(crate) fn merge(ranges: &[Range<u64>], gap: u64, max: u64) -> Vec<Merged> {
    let mut order: Vec<usize> = (0..ranges.len()).collect();
    order.sort_by_key(|&i| (ranges[i].start, ranges[i].end));
    let mut merged: Vec<Merged> = Vec::new();
    for i in order {
        let range = &ranges[i];
        debug_assert!(range.start < range.end, "an empty range is not merged");
        if let Some(last) = merged.last_mut() {
            let gap_before = range.start.saturating_sub(last.range.end);
            let end = last.range.end.max(range.end);
            if gap_before <= gap && end - last.range.start <= max {
                last.range.end = end;
                last.parts.push(i);
                continue;
            }
        }
        merged.push(Merged {
            range: range.clone(),
            parts: vec![i],
        });
    }
    merged
}

#[cfg(test)]
mod tests {
    use super::*;

    const KIB: u64 = 1 << 10;
    const MIB: u64 = 1 << 20;
    const GAP: u64 = 64 * KIB;
    const MAX: u64 = 8 * MIB;

    fn requests(ranges: &[Range<u64>]) -> Vec<(Range<u64>, Vec<usize>)> {
        merge(ranges, GAP, MAX)
            .into_iter()
            .map(|m| (m.range, m.parts))
            .collect()
    }

    /// A gap of exactly 64 KiB merges; one byte more does not.
    #[test]
    fn the_gap_limit() {
        assert_eq!(
            requests(&[0..100, 100 + GAP..200 + GAP]),
            [(0..200 + GAP, vec![0, 1])]
        );
        assert_eq!(
            requests(&[0..100, 101 + GAP..200 + GAP]),
            [(0..100, vec![0]), (101 + GAP..200 + GAP, vec![1])]
        );
        // Adjacent ranges have no gap.
        assert_eq!(requests(&[0..10, 10..20]), [(0..20, vec![0, 1])]);
    }

    /// A request of exactly 8 MiB merges; one byte more does not.
    #[test]
    fn the_size_limit() {
        let half = 4 * MIB;
        assert_eq!(requests(&[0..half, half..MAX]), [(0..MAX, vec![0, 1])]);
        assert_eq!(
            requests(&[0..half, half..MAX + 1]),
            [(0..half, vec![0]), (half..MAX + 1, vec![1])]
        );
        // A range larger than the limit is asked for alone, and the ranges
        // after it start a request of their own.
        assert_eq!(
            requests(&[0..MAX + 10, MAX + 10..MAX + 20]),
            [(0..MAX + 10, vec![0]), (MAX + 10..MAX + 20, vec![1])]
        );
    }

    /// Ranges given out of order are taken by their start; the parts keep
    /// their indices.
    #[test]
    fn ranges_out_of_order() {
        assert_eq!(
            requests(&[5000..6000, 0..1000, 2000..3000]),
            [(0..6000, vec![1, 2, 0])]
        );
    }

    /// Overlapping and repeated ranges merge into the span that covers them.
    #[test]
    fn ranges_that_overlap_or_repeat() {
        assert_eq!(
            requests(&[0..1000, 500..1500, 500..1500, 1200..1300]),
            [(0..1500, vec![0, 1, 2, 3])]
        );
        // A range inside another does not stretch the request.
        assert_eq!(requests(&[0..1000, 10..20]), [(0..1000, vec![0, 1])]);
    }

    /// Ranges far apart are requests of their own; a range between joins
    /// the one before when it can, else starts the next.
    #[test]
    fn groups_follow_the_start() {
        let far = 10 * MIB;
        assert_eq!(
            requests(&[0..10, far..far + 10, 20..30, far + 20..far + 30]),
            [(0..30, vec![0, 2]), (far..far + 30, vec![1, 3])]
        );
    }

    /// The settings move the limits.
    #[test]
    fn the_limits_are_settings() {
        let merged = merge(&[0..10, 20..30, 40..50], 10, 30);
        let ranges: Vec<_> = merged.iter().map(|m| m.range.clone()).collect();
        assert_eq!(ranges, [0..30, 40..50]);
        let none = merge(&[0..10, 11..20], 0, MAX);
        assert_eq!(none.len(), 2);
    }
}
