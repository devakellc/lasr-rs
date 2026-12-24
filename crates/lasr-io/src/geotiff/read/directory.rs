//! The header of a TIFF or BigTIFF file and the tags of its first directory.

use std::ops::Range;
use std::sync::Arc;

use crate::batch::{Batch, BatchRead, ReadKind};
use crate::error::Error;
use crate::location::Location;
use crate::source::ByteSource;
use crate::units::UnitBytes;

/// So much of the start of a file is read at once: the directory and its values
/// are most often there.
const HEAD: u64 = 16 << 10;
/// The most tags of a directory: as many as classic TIFF can count.
const MAX_TAGS: u64 = u16::MAX as u64;

/// A tag: the type and number of its values, and where they are in the file.
#[derive(Clone, Copy, Debug)]
pub(super) struct Entry {
    id: u16,
    pub(super) kind: u16,
    pub(super) count: u64,
    at: u64,
}

impl Entry {
    /// The bytes of a value; 0 for a type that TIFF does not have.
    fn size(&self) -> u64 {
        match self.kind {
            1 | 2 | 6 | 7 => 1,
            3 | 8 => 2,
            4 | 9 | 11 | 13 => 4,
            5 | 10 | 12 | 16 | 17 | 18 => 8,
            _ => 0,
        }
    }

    /// Whether its values are whole numbers without a sign.
    pub(super) fn is_integer(&self) -> bool {
        matches!(self.kind, 1 | 3 | 4 | 13 | 16 | 18)
    }
}

/// A file and its first directory.
pub(super) struct File {
    source: Arc<dyn ByteSource>,
    head: Vec<u8>,
    big_endian: bool,
    /// Sorted by their number, each once.
    entries: Vec<Entry>,
}

impl File {
    pub(super) fn open(source: Arc<dyn ByteSource>) -> Result<Self, Error> {
        let head = source.read_metadata(0..HEAD)?;
        let mut file = Self {
            source,
            head,
            big_endian: false,
            entries: Vec::new(),
        };
        let start = file.head.get(..4).unwrap_or(&file.head);
        file.big_endian = start.starts_with(b"MM");
        let version = match start {
            [b'I', b'I', low, high] | [b'M', b'M', high, low] => u16::from_le_bytes([*low, *high]),
            _ => 0,
        };
        let big = match version {
            42 => false,
            43 => true,
            _ => {
                return Err(file.unsupported(format!(
                    "it is no TIFF file: it starts with '{}'",
                    start.escape_ascii()
                )));
            }
        };
        // The bytes of the number of tags, and of an offset.
        let (few, word) = if big { (8, 8) } else { (2, 4) };
        let at = if big {
            let size = file.read(4, 4, "its header")?;
            let size = [file.number(&size[..2]), file.number(&size[2..])];
            if size != [8, 0] {
                return Err(file.invalid(format!(
                    "its header says that an offset is {} bytes long, not 8",
                    size[0]
                )));
            }
            file.number(&file.read(8, 8, "its header")?)
        } else {
            file.number(&file.read(4, 4, "its header")?)
        };
        if at == 0 {
            return Err(file.invalid("it has no directory".into()));
        }
        let count = file.number(&file.read(at, few, "its directory")?);
        if count > MAX_TAGS {
            return Err(file.invalid(format!(
                "its directory has {count} tags, more than {MAX_TAGS}"
            )));
        }
        let size = 4 + 2 * word;
        // The first read showed that `at + few` is in the file.
        let first = at + few;
        let bytes = file.read(first, count * size, "its directory")?;
        let mut entries: Vec<Entry> = bytes
            .chunks_exact(size as usize)
            .zip(0..)
            .map(|(bytes, i)| {
                let (value, word) = (4 + word as usize, word as usize);
                let mut entry = Entry {
                    id: file.number(&bytes[..2]) as u16,
                    kind: file.number(&bytes[2..4]) as u16,
                    count: file.number(&bytes[4..value]),
                    at: first + i * size + value as u64,
                };
                // What does not fit in the word lies where it says.
                if entry.count.saturating_mul(entry.size()) > word as u64 {
                    entry.at = file.number(&bytes[value..]);
                }
                entry
            })
            .collect();
        // Of two with one number the first counts, as in libtiff.
        entries.sort_by_key(|e| e.id);
        entries.dedup_by_key(|e| e.id);
        file.entries = entries;
        Ok(file)
    }

    pub(super) fn location(&self) -> &Location {
        self.source.location()
    }

    pub(super) const fn big_endian(&self) -> bool {
        self.big_endian
    }

    pub(super) fn max_unit_bytes(&self) -> u64 {
        self.source.max_unit_bytes()
    }

    pub(super) fn invalid(&self, reason: String) -> Error {
        Error::InvalidRaster {
            location: self.location().to_string(),
            reason,
        }
    }

    pub(super) fn unsupported(&self, reason: String) -> Error {
        Error::UnsupportedRaster {
            location: self.location().to_string(),
            reason,
        }
    }

    /// Bytes of the file, all of them.
    pub(super) fn read(&self, at: u64, len: u64, what: &str) -> Result<Vec<u8>, Error> {
        self.read_by(at, len, what, |range| self.source.read_metadata(range))
    }

    /// The bytes of strips and tiles, or some of them, `(place, length)` each, as
    /// they arrive, or the error of one that was not read, which ends it. All are
    /// asked for at once. Of those that are damaged, the error of the first is
    /// given, whatever arrived first.
    pub(super) fn read_blocks(
        &self,
        ranges: &[(u64, u64)],
        mut take: impl FnMut(usize, Result<UnitBytes, Error>) -> Result<(), Error>,
    ) -> Result<(), Error> {
        let what = "a strip or tile";
        if ranges.len() == 1 {
            for &(at, len) in ranges {
                let read = self.read_by(at, len, what, |range| self.source.read(range));
                take(0, read.map(UnitBytes::from))?;
            }
            return Ok(());
        }
        let (mut asked, mut reads) = (Vec::new(), Vec::new());
        let mut first: Option<(usize, Error)> = None;
        let mut failed = |i: usize, result: Result<(), Error>| {
            if let Err(e) = result
                && first.as_ref().is_none_or(|(at, _)| i < *at)
            {
                first = Some((i, e));
            }
        };
        for (i, &(at, len)) in ranges.iter().enumerate() {
            match at.checked_add(len) {
                Some(end) if end > self.head.len() as u64 => {
                    asked.push((i, at, len));
                    let source = self.source.clone();
                    reads.push(BatchRead::range(source, at..end, ReadKind::Points));
                }
                // In the start of the file, which is held, or nowhere.
                _ => {
                    let read = self.read_by(at, len, what, |_| Ok(Vec::new()));
                    failed(i, take(i, read.map(UnitBytes::from)));
                }
            }
        }
        let mut batch = Batch::new(reads);
        while let Some((n, read)) = batch.next_unit() {
            let (i, at, len) = asked[n];
            let read = match read {
                Ok(read) => self.whole(at, len, what, read.len()).map(|()| read),
                Err(e) => return take(i, Err(e)),
            };
            failed(i, take(i, read));
        }
        first.map_or(Ok(()), |(_, e)| Err(e))
    }

    fn read_by(
        &self,
        at: u64,
        len: u64,
        what: &str,
        read: impl Fn(Range<u64>) -> Result<Vec<u8>, Error>,
    ) -> Result<Vec<u8>, Error> {
        let Some(end) = at.checked_add(len) else {
            return Err(self.invalid(format!("{what} would lie at byte {at}")));
        };
        if end <= self.head.len() as u64 {
            return Ok(self.head[at as usize..end as usize].to_vec());
        }
        let bytes = read(at..end)?;
        self.whole(at, len, what, bytes.len())?;
        Ok(bytes)
    }

    /// Whether all `len` bytes at `at` were `read`.
    fn whole(&self, at: u64, len: u64, what: &str, read: usize) -> Result<(), Error> {
        if read as u64 != len {
            let end = at.saturating_add(len);
            return Err(self.invalid(match self.source.length() {
                Some(length) => {
                    format!("it ends at byte {length} within {what}, the bytes {at} to {end}")
                }
                None => format!("it ends within {what}, the bytes {at} to {end}"),
            }));
        }
        Ok(())
    }

    /// A number in the byte order of the file, of at most 8 bytes.
    fn number(&self, bytes: &[u8]) -> u64 {
        let add = |n: u64, &b: &u8| n << 8 | u64::from(b);
        if self.big_endian {
            bytes.iter().fold(0, add)
        } else {
            bytes.iter().rev().fold(0, add)
        }
    }

    pub(super) fn entry(&self, id: u16) -> Option<Entry> {
        let i = self.entries.binary_search_by_key(&id, |e| e.id).ok()?;
        Some(self.entries[i])
    }

    /// Some values of a tag. The caller sees to it that they are few and that
    /// the tag has them.
    pub(super) fn integers(&self, entry: &Entry, range: Range<u64>) -> Result<Vec<u64>, Error> {
        if !entry.is_integer() {
            return Err(self.invalid(format!(
                "its tag {} is of the type {}, not a whole number",
                entry.id, entry.kind
            )));
        }
        let size = entry.size();
        let bytes = self.values(entry, range)?;
        let values = bytes.chunks_exact(size as usize);
        Ok(values.map(|b| self.number(b)).collect())
    }

    fn values(&self, entry: &Entry, range: Range<u64>) -> Result<Vec<u8>, Error> {
        let size = entry.size();
        let at = range.start.checked_mul(size);
        let Some(at) = at.and_then(|n| entry.at.checked_add(n)) else {
            return Err(self.invalid(format!(
                "the values of its tag {} would lie at byte {}",
                entry.id, entry.at
            )));
        };
        let what = format!("the values of its tag {}", entry.id);
        self.read(at, (range.end - range.start) * size, &what)
    }

    /// The first value of a tag, when the file has it.
    pub(super) fn integer(&self, id: u16) -> Result<Option<u64>, Error> {
        let Some(entry) = self.entry(id) else {
            return Ok(None);
        };
        if entry.count == 0 {
            return Err(self.invalid(format!("its tag {id} is empty")));
        }
        Ok(self.integers(&entry, 0..1)?.first().copied())
    }

    /// The first `n` values of a tag of floating-point numbers, which has them.
    pub(super) fn doubles(&self, entry: &Entry, n: u64) -> Result<Vec<f64>, Error> {
        if !matches!(entry.kind, 11 | 12) {
            return Err(self.invalid(format!(
                "its tag {} is of the type {}, not a floating-point number",
                entry.id, entry.kind
            )));
        }
        let bytes = self.values(entry, 0..n)?;
        let values = bytes.chunks_exact(entry.size() as usize);
        Ok(values
            .map(|b| match self.number(b) {
                n if entry.kind == 11 => f64::from(f32::from_bits(n as u32)),
                n => f64::from_bits(n),
            })
            .collect())
    }

    /// The text of a tag up to its first NUL, of at most `most` bytes.
    pub(super) fn text(&self, entry: &Entry, most: u64) -> Result<Vec<u8>, Error> {
        if entry.size() != 1 || entry.count > most {
            return Err(self.invalid(format!(
                "its tag {} is no text of at most {most} bytes: it has {} values of the type {}",
                entry.id, entry.count, entry.kind
            )));
        }
        let mut text = self.values(entry, 0..entry.count)?;
        let end = text.iter().position(|&b| b == 0).unwrap_or(text.len());
        text.truncate(end);
        Ok(text)
    }
}
