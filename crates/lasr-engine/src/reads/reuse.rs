//! The strips and tiles of a raster file that chunks without rows, by file or by query,
//! ask for again (EN-23, D350).

use std::collections::HashMap;
use std::ops::Range;

/// The rows and the columns of the strips or tiles that a chunk reads.
pub(super) type Read = [Range<u32>; 2];

/// Past so many, all chunks added up, they are not looked at one by one.
const MOST: u64 = 1 << 24;

/// How many strips or tiles are to be kept so that hardly any is unpacked again, when
/// chunks read these in their order and the ones not used for longest go first: of ten
/// that there are, one at most is unpacked a second time. `None` when they are too many
/// to tell.
///
/// Between two chunks that read the same one, all count that these two and those between
/// them read: some of them run side by side.
pub(super) fn needed(chunks: &[Read]) -> Option<u64> {
    let count = |[rows, cols]: &Read| rows.len() as u64 * cols.len() as u64;
    if chunks.iter().map(count).try_fold(0, u64::checked_add)? > MOST {
        return None;
    }
    // The last chunk that read each, and how many each chunk was the last to read.
    let mut last: HashMap<(u32, u32), usize> = HashMap::new();
    let mut of_last = vec![0_u64; chunks.len()];
    // How many are kept when each of so many is there still.
    let mut again: Vec<(u64, u64)> = Vec::new();
    for (now, [rows, cols]) in chunks.iter().enumerate() {
        // How many this one reads that each earlier one was the last to read.
        let mut before: HashMap<usize, u64> = HashMap::new();
        for row in rows.clone() {
            for col in cols.clone() {
                of_last[now] += 1;
                if let Some(chunk) = last.insert((row, col), now) {
                    of_last[chunk] -= 1;
                    *before.entry(chunk).or_default() += 1;
                }
            }
        }
        let mut before: Vec<(usize, u64)> = before.into_iter().collect();
        before.sort_unstable();
        let (mut from, mut kept) = (chunks.len().min(now + 1), 0);
        for (chunk, blocks) in before.into_iter().rev() {
            kept += of_last[chunk..from].iter().sum::<u64>();
            // Those that both read count in the later one now.
            again.push((kept, blocks));
            from = chunk;
        }
    }
    again.sort_unstable();
    let mut left = last.len() as u64 / 10;
    while let Some((kept, blocks)) = again.pop() {
        if blocks > left {
            return Some(kept);
        }
        left -= blocks;
    }
    Some(0)
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Files of 10 by 10 tiles, 8 in a row and 6 rows, that share their outer tiles.
    fn files(is_by_row: bool) -> Vec<Read> {
        let of = |row: u32, col: u32| [row * 9..row * 9 + 10, col * 9..col * 9 + 10];
        match is_by_row {
            true => (0..6).flat_map(|r| (0..8).map(move |c| of(r, c))).collect(),
            false => (0..8).flat_map(|c| (0..6).map(move |r| of(r, c))).collect(),
        }
    }

    /// The strips of the same files, one across all.
    fn strips(is_by_row: bool) -> Vec<Read> {
        let all = files(is_by_row).into_iter();
        all.map(|[rows, _]| [rows, 0..1]).collect()
    }

    /// How many are unpacked with room for so many, by keeping them.
    fn unpacked(chunks: &[Read], most: usize) -> usize {
        let (mut kept, mut count) = (Vec::new(), 0);
        for [rows, cols] in chunks {
            for block in rows.clone().flat_map(|r| cols.clone().map(move |c| (r, c))) {
                match kept.iter().position(|of| *of == block) {
                    Some(at) => {
                        kept.remove(at);
                    }
                    None => count += 1,
                }
                kept.push(block);
                if kept.len() > most {
                    kept.remove(0);
                }
            }
        }
        count
    }

    #[test]
    fn hardly_any_is_unpacked_again_with_what_is_needed() {
        for chunks in [files(true), files(false), strips(true), strips(false)] {
            let needed = needed(&chunks).unwrap() as usize;
            let all = unpacked(&chunks, usize::MAX);
            let with = unpacked(&chunks, needed);
            assert!(with <= all + all / 10, "{with} of {all} with {needed}");
        }
        // One row of files meets the same strips, those of a column all.
        assert_eq!(needed(&strips(true)), Some(10));
        assert_eq!(needed(&strips(false)), Some(55));
        // With less they are unpacked for every file.
        assert!(unpacked(&strips(true), 9) > 400);
        assert!(unpacked(&strips(false), 50) > 400);
    }

    #[test]
    fn chunks_that_share_little_need_nothing() {
        assert_eq!(needed(&[]), Some(0));
        assert_eq!(needed(&[[0..20, 0..20], [0..20, 20..40]]), Some(0));
        // A tenth of all is shared: 40 of 760.
        assert_eq!(needed(&[[0..20, 0..20], [0..20, 18..38]]), Some(0));
        assert_eq!(needed(&[[0..20, 0..20], [0..20, 10..30]]), Some(600));
        // The same again, after others.
        let far = [[0..4, 0..5], [10..13, 0..5], [0..4, 0..5]];
        assert_eq!(needed(&far), Some(35));
        assert_eq!(needed(&[[0..5000, 0..5000], [0..1, 0..1]]), None);
    }
}
