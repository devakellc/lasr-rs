//! The points of one read unit of a LAZ file in batches, in one pass over its
//! bytes (D44, IO-29): how the engine reads a file without a usable chunk
//! table, which is one unit, with the memory of a batch (EN-27).

use std::fmt;
use std::ops::Range;
use std::sync::Arc;

use lasrust_core::cloud::PointCloud;

use super::file::{LasFile, Selected};
use super::lax::{CandidateRead, Candidates};
use super::laz::{Records, Unit};
use super::stream::Stream;
use crate::error::Error;

/// A batch of a [`UnitCursor`].
#[derive(Debug)]
pub struct UnitBatch {
    /// The records of its points in the file, sorted and disjoint: one range
    /// when the whole unit is read.
    pub records: Vec<Range<u64>>,
    /// Their points, one range after the other.
    pub points: PointCloud,
}

/// What [`UnitCursor::decode`] comes to.
#[derive(Debug)]
pub enum Decoded {
    /// The next batch.
    Batch(Box<UnitBatch>),
    /// It needs bytes that did not arrive yet: [`UnitCursor::fetch`] waits for
    /// them.
    NeedsBytes,
    /// Every batch was given.
    End,
}

/// The points of a read unit of a LAZ file ([`Unit`]), or those of its records
/// that an index gave ([`CandidateRead`]), in batches of as many points as are
/// asked for, the last with fewer. It decodes the unit once, from its first
/// point to the last one asked for, and fetches its bytes once, in ranges of at
/// most 4 MiB: reading a file without a usable chunk table
/// ([`Unit::is_sequential`]) in batches costs one pass, where each
/// [`LasFile::read`] of a range starts at its first point.
///
/// The batches follow from the count of the unit, the records asked for and
/// the size of a batch alone, and hold the points that [`LasFile::read`]
/// gives (EN-40).
///
/// It holds the records and the columns of one batch, the decoder, and at most
/// 16 MiB of compressed bytes, received or asked for. Of point formats 6 to 10
/// it holds the compressed chunk that it decodes, whole, of
/// [`LasFile::with_max_unit_bytes`] at most.
///
/// [`next_batch`](Self::next_batch) may wait for the network, which a thread of
/// the computation pool never does (EN-19): such a thread calls
/// [`decode`](Self::decode), which never waits, and one that may wait calls
/// [`fetch`](Self::fetch) when that asks for it.
///
/// An error of [`fetch`](Self::fetch) leaves the cursor where it was: called
/// again, it asks for what did not arrive, and for nothing twice. Each range in
/// flight gives its own error, so that after an outage it may fail up to four
/// times, once for each, before the cursor goes on; no point is lost or given
/// twice. After any other error the cursor gives only errors.
pub struct UnitCursor {
    file: Arc<LasFile>,
    selected: Arc<Selected>,
    candidates: Option<Arc<Candidates>>,
    stream: Stream,
    /// The first record of the unit, from which a stream counts.
    first: u64,
    /// The records not in a batch yet, the next range last.
    left: Vec<Range<u64>>,
    /// The points of a batch.
    size: u64,
    /// The records of the batch being decoded, counted from the first of the
    /// unit; none between two batches.
    batch: Vec<Range<u64>>,
    records: Records,
    failed: bool,
}

impl UnitCursor {
    /// The points of `unit`, one of the [`units`](LasFile::units) of `file`,
    /// with the attributes `selected`, in batches of `size` points, at least 1.
    /// Nothing is read yet.
    ///
    /// # Errors
    ///
    /// A selection prepared for another file; an uncompressed file, any range
    /// of whose records is read on its own.
    pub fn new(
        file: Arc<LasFile>,
        unit: &Unit,
        selected: Arc<Selected>,
        size: u64,
    ) -> Result<Self, Error> {
        let records = vec![unit.records()];
        Self::over(file, unit, records, selected, None, size)
    }

    /// The points of the records of `read`, one of the
    /// [`candidate_reads`](LasFile::candidate_reads) that `candidates` gave,
    /// as [`new`](Self::new) gives those of a unit. Each batch is checked
    /// against the index ([`check_candidates`](LasFile::check_candidates)) as
    /// it comes, before it is given.
    ///
    /// # Errors
    ///
    /// Those of [`new`](Self::new); a read of another file.
    pub fn of_candidates(
        file: Arc<LasFile>,
        read: &CandidateRead,
        candidates: Arc<Candidates>,
        selected: Arc<Selected>,
        size: u64,
    ) -> Result<Self, Error> {
        file.check_read(read)?;
        let records = read.records().to_vec();
        Self::over(file, read.unit(), records, selected, Some(candidates), size)
    }

    fn over(
        file: Arc<LasFile>,
        unit: &Unit,
        mut left: Vec<Range<u64>>,
        selected: Arc<Selected>,
        candidates: Option<Arc<Candidates>>,
        size: u64,
    ) -> Result<Self, Error> {
        file.check(&selected)?;
        let stream = file.stream(unit, &selected)?;
        left.retain(|r| r.start < r.end);
        left.reverse();
        Ok(Self {
            file,
            selected,
            candidates,
            stream,
            first: unit.records().start,
            left,
            size: size.max(1),
            batch: Vec::new(),
            records: Records::default(),
            failed: false,
        })
    }

    /// The next batch, `None` after the last. It waits for the bytes it needs.
    ///
    /// # Errors
    ///
    /// Those of [`fetch`](Self::fetch) and [`decode`](Self::decode).
    pub fn next_batch(&mut self) -> Result<Option<UnitBatch>, Error> {
        loop {
            match self.decode()? {
                Decoded::Batch(batch) => return Ok(Some(*batch)),
                Decoded::NeedsBytes => self.fetch()?,
                Decoded::End => return Ok(None),
            }
        }
    }

    /// Waits for the bytes that [`decode`](Self::decode) needs, reading them
    /// on this thread for a local file, and asks for those after them.
    ///
    /// # Errors
    ///
    /// Those of the source, after its retries (IO-9), which
    /// [`Error::concerns_run`] judges as those of any read; a file that ends
    /// before its points do.
    pub fn fetch(&mut self) -> Result<(), Error> {
        self.stream.fetch()
    }

    /// Decodes the next batch from the bytes that are there, on this thread,
    /// without waiting.
    ///
    /// # Errors
    ///
    /// Points that cannot be decoded; a layered chunk longer than may be held
    /// ([`LasFile::with_max_unit_bytes`]); a coordinate that does not fit the
    /// scale and offset it is read into; a point that does not lie where the
    /// index says ([`Error::IndexMismatch`]).
    pub fn decode(&mut self) -> Result<Decoded, Error> {
        if self.failed {
            let reason = "a batch of its points could not be read before";
            return Err(self.file.invalid(None, reason.into()));
        }
        if self.batch.is_empty() && !self.cut() {
            return Ok(Decoded::End);
        }
        // Until it went well.
        self.failed = true;
        if !self.stream.run(&self.batch, &mut self.records)? {
            self.failed = false;
            return Ok(Decoded::NeedsBytes);
        }
        let points = self.file.columns(&self.records.kept, &self.selected)?;
        let records: Vec<Range<u64>> = std::mem::take(&mut self.batch)
            .into_iter()
            .map(|r| r.start + self.first..r.end + self.first)
            .collect();
        if let Some(candidates) = &self.candidates {
            self.file.check_candidates(&records, &points, candidates)?;
        }
        self.failed = false;
        Ok(Decoded::Batch(Box::new(UnitBatch { records, points })))
    }

    /// Cuts the next batch from the records that are left. Whether there is
    /// one.
    fn cut(&mut self) -> bool {
        let mut room = self.size;
        while let Some(range) = self.left.last_mut()
            && room > 0
        {
            let end = range.end.min(range.start.saturating_add(room));
            room -= end - range.start;
            self.batch.push(range.start - self.first..end - self.first);
            range.start = end;
            if range.start == range.end {
                self.left.pop();
            }
        }
        let count = usize::try_from(self.size - room).unwrap_or(usize::MAX);
        let record = usize::from(self.file.record_length());
        // Not allocated: the count may lie.
        self.records.clear(count.saturating_mul(record));
        !self.batch.is_empty()
    }
}

impl fmt::Debug for UnitCursor {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("UnitCursor")
            .field("location", self.file.location())
            .field("size", &self.size)
            .field("failed", &self.failed)
            .finish_non_exhaustive()
    }
}
