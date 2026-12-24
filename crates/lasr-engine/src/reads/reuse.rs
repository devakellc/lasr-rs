//! The strips and tiles of a raster file that chunks ask for again (EN-23, D350).

use std::collections::{HashMap, VecDeque};
use std::ops::Range;

/// The rows and the columns of the strips or tiles that a chunk reads.
pub(super) type Read = [Range<u32>; 2];

/// Past so many, all chunks added up, they are not looked at one by one.
const MOST: u64 = 1 << 22;

/// How many strips or tiles are to be kept so that hardly any is unpacked again, when
/// so many chunks at once read these, started in their order, and the ones not used for
/// longest go first: of ten that there are, one at most is unpacked a second time.
/// `None` when they are too many to tell.
///
/// Between two chunks that read the same one, all count that these two and those between
/// them read, and those that can run beside the two: as many before the first and after
/// the second as run at once beside one. A chunk that takes far longer than those beside
/// it can come to more.
pub(super) fn needed(chunks: &[Read], at_once: usize) -> Option<u64> {
    let count = |[rows, cols]: &Read| rows.len() as u64 * cols.len() as u64;
    if chunks.iter().map(count).try_fold(0, u64::checked_add)? > MOST {
        return None;
    }
    let beside = at_once.saturating_sub(1).min(chunks.len());
    // The last chunk that read each, and how many each chunk was the last to read.
    let mut last: HashMap<(u32, u32), usize> = HashMap::new();
    let mut of_last = vec![0_u64; chunks.len()];
    // How many are kept when each of so many is there still.
    let mut again: Vec<(u64, u64)> = Vec::new();
    // Of the chunks beside which later ones run: how many each reads that each earlier one
    // was the last to read.
    let mut waiting: VecDeque<Vec<(usize, u64)>> = VecDeque::new();
    for now in 0..chunks.len() + beside {
        if let Some([rows, cols]) = chunks.get(now) {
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
            waiting.push_back(before);
        }
        if now < beside {
            continue;
        }
        // That which many ran after.
        let (mut from, mut kept) = (chunks.len().min(now + 1), 0);
        for (chunk, blocks) in waiting.pop_front().into_iter().flatten().rev() {
            let first = chunk.saturating_sub(beside);
            // Those that several read count in the last one now.
            kept += of_last[first..from].iter().sum::<u64>();
            again.push((kept, blocks));
            from = first;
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
    use std::sync::{Arc, Barrier, Mutex};

    use lasr_io::geotiff::GeoTiff;
    use lasr_io::{ByteSource, Error, Location, MemorySource};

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

    /// How many are unpacked with room for so many, by keeping them, when so many chunks at
    /// once each read one after the other, in an order without a rule.
    fn unpacked(chunks: &[Read], at_once: usize, most: usize) -> usize {
        let (mut kept, mut count) = (Vec::new(), 0);
        let mut chunks = chunks.iter().map(|[rows, cols]| {
            let cols = cols.clone();
            rows.clone()
                .flat_map(move |r| cols.clone().map(move |c| (r, c)))
        });
        let mut running: Vec<_> = chunks.by_ref().take(at_once).collect();
        let mut number = 1_u64;
        while !running.is_empty() {
            number = number
                .wrapping_mul(6_364_136_223_846_793_005)
                .wrapping_add(1);
            let one = (number >> 33) as usize % running.len();
            let Some(block) = running[one].next() else {
                match chunks.next() {
                    Some(next) => running[one] = next,
                    None => drop(running.swap_remove(one)),
                }
                continue;
            };
            {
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
            for at_once in [1, 8, 16] {
                let needed = needed(&chunks, at_once).unwrap() as usize;
                let all = unpacked(&chunks, 1, usize::MAX);
                let with = unpacked(&chunks, at_once, needed);
                assert!(with <= all + all / 10, "{with} of {all} with {needed}");
            }
        }
        // One row of files meets the same strips, those of a column all.
        assert_eq!(needed(&strips(true), 1), Some(10));
        assert_eq!(needed(&strips(false), 1), Some(55));
        // With less they are unpacked for every file.
        assert!(unpacked(&strips(true), 1, 9) > 400);
        assert!(unpacked(&strips(false), 1, 50) > 400);
        // Eight at once are of two rows, and what does for one after the other does not.
        assert!(needed(&strips(true), 8) >= Some(19));
        assert!(unpacked(&strips(true), 8, 10) > 65);
        let alone = needed(&files(false), 1).unwrap() as usize;
        let all = unpacked(&files(false), 1, usize::MAX);
        assert!(unpacked(&files(false), 8, alone) > all + all / 10);
    }

    /// The side of a tile of [`tiff`].
    const SIDE: u32 = 16;

    /// A TIFF of so many rows and columns of tiles of zeros, in the format of Deflate, and
    /// where the first tile lies.
    fn tiff([down, across]: [u32; 2]) -> (Vec<u8>, u64) {
        let of_cells = (SIDE * SIDE * 4) as u16;
        let mut tile = vec![0x78, 0x01, 1];
        tile.extend([of_cells, !of_cells].map(u16::to_le_bytes).as_flattened());
        tile.extend(vec![0; usize::from(of_cells)]);
        tile.extend((u32::from(of_cells) << 16 | 1).to_be_bytes());
        let (count, bytes) = (down * across, tile.len() as u32);
        let place_at = 8 + 2 + 12 * 13 + 4;
        let offsets_at = place_at + 9 * 8;
        let tiles_at = offsets_at + 8 * count;
        let (short, long, double) = (3_u16, 4_u16, 12_u16);
        let tags = [
            (256_u16, long, 1, across * SIDE),
            (257, long, 1, down * SIDE),
            (258, short, 1, 32),
            (259, short, 1, 8),
            (262, short, 1, 1),
            (277, short, 1, 1),
            (322, long, 1, SIDE),
            (323, long, 1, SIDE),
            (324, long, count, offsets_at),
            (325, long, count, offsets_at + 4 * count),
            (339, short, 1, 3),
            (33550, double, 3, place_at),
            (33922, double, 6, place_at + 24),
        ];
        let mut file = b"II\x2a\0\x08\0\0\0".to_vec();
        file.extend((tags.len() as u16).to_le_bytes());
        for (tag, kind, count, value) in tags {
            file.extend([tag, kind].map(u16::to_le_bytes).as_flattened());
            file.extend([count, value].map(u32::to_le_bytes).as_flattened());
        }
        file.extend([0; 4]);
        let place = [1.0_f64, 1.0, 0.0, 0.0, 0.0, 0.0, 0.0, 0.0, 0.0];
        file.extend(place.map(f64::to_le_bytes).as_flattened());
        (0..count).for_each(|at| file.extend((tiles_at + at * bytes).to_le_bytes()));
        (0..count).for_each(|_| file.extend(bytes.to_le_bytes()));
        (0..count).for_each(|_| file.extend(&tile));
        (file, tiles_at.into())
    }

    /// Keeps where the tiles lie that are read, which begin at a place.
    #[derive(Debug)]
    struct Asked(MemorySource, u64, Mutex<Vec<u64>>);

    impl ByteSource for Asked {
        fn location(&self) -> &Location {
            self.0.location()
        }
        fn length(&self) -> Option<u64> {
            self.0.length()
        }
        fn read(&self, range: Range<u64>) -> Result<Vec<u8>, Error> {
            if range.start >= self.1 {
                self.2.lock().unwrap().push(range.start);
            }
            self.0.read(range)
        }
        fn read_all(&self, most: u64) -> Result<Vec<u8>, Error> {
            self.0.read_all(most)
        }
        fn read_metadata(&self, range: Range<u64>) -> Result<Vec<u8>, Error> {
            self.0.read_metadata(range)
        }
    }

    /// The store of a file with what is needed, and eight chunks at once that read it.
    #[test]
    fn chunks_at_once_have_the_store_that_they_need() {
        for chunks in [files(true), files(false)] {
            let (file, tiles_at) = tiff([55, 73]);
            let memory = MemorySource::new(Location::Local("a.tif".into()), file);
            let source = Arc::new(Asked(memory, tiles_at, Mutex::default()));
            let tiff = GeoTiff::open(source.clone()).unwrap();
            let needed = needed(&chunks, 8).unwrap();
            assert!(needed < 55 * 73, "{needed}");
            let of_one = tiff.store_for(1, 1);
            let tiff = tiff.with_store(needed * of_one);
            assert_eq!(tiff.store_memory(), needed * of_one);
            for eight in chunks.chunks(8) {
                let barrier = Barrier::new(eight.len());
                std::thread::scope(|scope| {
                    for chunk in eight {
                        let (tiff, barrier) = (&tiff, &barrier);
                        scope.spawn(move || {
                            let [rows, cols] = chunk;
                            let of = |blocks: &Range<u32>| blocks.start * SIDE..blocks.end * SIDE;
                            let mut cells = vec![7.0; 100 * (SIDE * SIDE) as usize];
                            barrier.wait();
                            tiff.read(1, of(rows), of(cols), &mut cells).unwrap();
                            assert!(cells.iter().all(|cell| *cell == 0.0));
                        });
                    }
                });
            }
            let mut asked = source.2.lock().unwrap().clone();
            let read = asked.len();
            asked.sort_unstable();
            asked.dedup();
            assert_eq!(asked.len(), 55 * 73);
            assert!(read <= asked.len() + asked.len() / 10, "{read}");
        }
    }

    #[test]
    fn chunks_that_share_little_need_nothing() {
        assert_eq!(needed(&[], 8), Some(0));
        assert_eq!(needed(&[[0..20, 0..20], [0..20, 20..40]], 1), Some(0));
        // A tenth of all is shared: 40 of 760.
        assert_eq!(needed(&[[0..20, 0..20], [0..20, 18..38]], 1), Some(0));
        assert_eq!(needed(&[[0..20, 0..20], [0..20, 10..30]], 1), Some(600));
        // The same again, after others.
        let far = [[0..4, 0..5], [10..13, 0..5], [0..4, 0..5]];
        assert_eq!(needed(&far, 1), Some(35));
        assert_eq!(needed(&[[0..5000, 0..5000], [0..1, 0..1]], 1), None);
    }
}
