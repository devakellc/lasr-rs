//! The pieces that a plain file is read in: its LAZ chunks, small ones taken
//! together in a file of very many (IO-29), or a million records at a time.

use std::ops::Range;
use std::sync::Arc;

use lasrust_io::Error;
use lasrust_io::las::{LasFile, MAX_READ, Unit};

/// The most chunks of a LAZ file that are each a piece of their own: 819 million
/// points in chunks of the usual 50,000. Of a file of more, neighbours are taken
/// together, so that no list grows with what a chunk table of a few kilobytes
/// can count (EN-42).
pub const MAX_PIECES: usize = 16_384;

/// The points up to which neighbouring chunks are taken together: those of a
/// usual chunk, or more when the file would still have more than [`MAX_PIECES`].
const LEAST_POINTS: u64 = 50_000;

/// The bytes beyond which no further chunk is added to a piece.
const MOST_BYTES: u64 = 64 << 20;

/// A piece of a plain file, read and decoded as one.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct FilePiece {
    records: Range<u64>,
    bytes: Range<u64>,
    /// Its units among those of the file; none of an uncompressed file.
    units: Range<usize>,
    is_sequential: bool,
}

impl FilePiece {
    /// The records, numbered from 0 in file order.
    pub fn records(&self) -> Range<u64> {
        self.records.clone()
    }

    /// Its bytes in the file.
    pub fn bytes(&self) -> Range<u64> {
        self.bytes.clone()
    }

    /// Whether it is a whole LAZ file read one chunk after the other, to be read
    /// through a [`UnitCursor`](lasrust_io::las::UnitCursor) of its one unit
    /// (IO-29).
    pub fn is_sequential(&self) -> bool {
        self.is_sequential
    }

    /// The chunks of the file that it is made of, which
    /// [`LasFile::decode_units`] decodes from [`bytes`](Self::bytes); none of an
    /// uncompressed file, whose records are read as they are.
    ///
    /// # Errors
    ///
    /// Those of [`LasFile::units`], which listed them before.
    pub fn units<'f>(&self, file: &'f LasFile) -> Result<&'f [Unit], Error> {
        let all = file.units()?.unwrap_or_default();
        Ok(all.get(self.units.clone()).unwrap_or_default())
    }

    /// Whether it is made of several chunks.
    pub(super) fn is_several(&self) -> bool {
        self.units.len() > 1
    }

    /// The number of its points.
    pub(super) fn points(&self) -> u64 {
        self.records.end.saturating_sub(self.records.start)
    }

    /// A piece of one unit; `at` is its place among those of the file.
    fn of(unit: &Unit, at: usize) -> Self {
        Self {
            records: unit.records(),
            bytes: unit.bytes(),
            units: at..at + 1,
            is_sequential: unit.is_sequential(),
        }
    }

    /// The records of a unit of an uncompressed file.
    pub(super) fn of_records(unit: &Unit) -> Self {
        Self {
            units: 0..0,
            ..Self::of(unit, 0)
        }
    }
}

/// The pieces of a file, in file order, none of them empty. They depend on the
/// file alone (EN-40).
pub(super) fn pieces(file: &LasFile) -> Result<Arc<[FilePiece]>, Error> {
    let Some(units) = file.units()? else {
        let count = file.point_count();
        let start = u64::from(file.header().offset_to_point_data());
        let length = u64::from(file.record_length());
        // Within the file, which was checked to hold its records.
        let at = move |record: u64| start.saturating_add(record.saturating_mul(length));
        let all = (0..count.div_ceil(MAX_READ)).map(move |i| {
            let records = i * MAX_READ..count.min((i + 1) * MAX_READ);
            let bytes = at(records.start)..at(records.end);
            FilePiece::of_records(&Unit::chunk(records, bytes))
        });
        return Ok(all.collect());
    };
    Ok(together(units, MAX_PIECES))
}

/// The units that hold points, as they are when there are at most `most`, else
/// neighbours together.
fn together(units: &[Unit], most: usize) -> Arc<[FilePiece]> {
    let filled = || units.iter().enumerate().filter(|(_, u)| !u.is_empty());
    if filled().take(most + 1).count() <= most {
        return filled().map(|(at, unit)| FilePiece::of(unit, at)).collect();
    }
    let points: u64 = units.iter().map(Unit::len).fold(0, u64::saturating_add);
    let least = LEAST_POINTS.max(points.div_ceil(most.max(1) as u64));
    let mut all: Vec<FilePiece> = Vec::new();
    for (at, unit) in filled() {
        let bytes = unit.bytes();
        match all.last_mut() {
            Some(last)
                if last.points() < least
                    && bytes.end.saturating_sub(last.bytes.start) <= MOST_BYTES =>
            {
                last.records.end = unit.records().end;
                last.bytes.end = bytes.end;
                last.units.end = at + 1;
            }
            _ => all.push(FilePiece::of(unit, at)),
        }
    }
    all.into()
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Chunks of so many points and bytes, one after the other.
    fn chunks(all: impl IntoIterator<Item = (u64, u64)>) -> Vec<Unit> {
        let (mut record, mut byte) = (0, 100);
        let next = |(points, bytes)| {
            let unit = Unit::chunk(record..record + points, byte..byte + bytes);
            (record, byte) = (record + points, byte + bytes);
            unit
        };
        all.into_iter().map(next).collect()
    }

    fn check(units: &[Unit], most: usize) -> Arc<[FilePiece]> {
        let pieces = together(units, most);
        let (mut record, mut at) = (0, 0);
        for piece in &*pieces {
            assert_eq!(piece.records.start, record);
            let of = &units[piece.units.clone()];
            assert!(units[at..piece.units.start].iter().all(Unit::is_empty));
            assert_eq!(of[0].records().start, record);
            assert_eq!(of[0].bytes().start, piece.bytes.start);
            let last = of.last().unwrap();
            assert_eq!(last.records().end, piece.records.end);
            assert_eq!(last.bytes().end, piece.bytes.end);
            (record, at) = (piece.records.end, piece.units.end);
        }
        assert!(units[at..].iter().all(Unit::is_empty));
        pieces
    }

    #[test]
    fn small_chunks_of_a_long_list_are_taken_together() {
        // As many as may stay as they are.
        let few = chunks((0..10).map(|i| (i, 40)));
        assert_eq!(check(&few, 9).len(), 9);
        // Many of one point: 50,000 of each.
        let many = chunks((0..120_000).map(|_| (1, 28)));
        assert_eq!(check(&many, 1000).len(), 3);
        // Large ones: no more than may be.
        let large = chunks((0..1000).map(|i| (60_000 + i % 7, 1000)));
        let pieces = check(&large, 100);
        assert!((80..=100).contains(&pieces.len()), "{}", pieces.len());
        // Long ones of few points are not held together.
        let long = chunks((0..100).map(|_| (1, 40 << 20)));
        assert_eq!(check(&long, 10).len(), 100);
        assert!(check(&chunks([(0, 9), (0, 9)]), 1).is_empty());
    }
}
