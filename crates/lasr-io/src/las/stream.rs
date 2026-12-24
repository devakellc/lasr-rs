//! One pass over the points of a compressed unit (IO-29, D44): the
//! decompressor and its place in the bytes are kept from one batch of points
//! to the next, and the bytes are fetched a range at a time, each once, a few
//! ranges ahead of the points.
//!
//! What waits and what computes are apart, since no thread of the computation
//! pool waits for the network (EN-19): [`Stream::run`] decodes the bytes that
//! are there and says when it needs more, and [`Stream::fetch`] waits for
//! them. A failed fetch leaves the stream where it was: the next one asks
//! for the ranges that did not arrive and for no other.
//!
//! What a stream holds beside the points is at most [`AHEAD`] of bytes and the
//! decoder. The layers of a chunk of point formats 6 to 10 are the exception:
//! they lie one after the other in the file and are decoded side by side, so
//! that such a chunk is held whole while it is decoded, as long as it is at
//! most the bytes that a unit may take (EN-42).

use std::collections::VecDeque;
use std::io::{self, Read, Seek, SeekFrom};
use std::ops::Range;
use std::sync::Arc;

use ::laz::DecompressionSelection;

use super::laz::{
    BLOCK, Coding, Decompressor, Fault, Held, Laz, Records, Unit, misplaced_end, too_few,
    undecodable,
};
use crate::batch::{Batch, BatchRead, ReadKind};
use crate::error::Error;
use crate::source::ByteSource;

/// The bytes fetched at once from a remote file: large beside the cost of a
/// request, and small enough that a retry loses little (IO-9).
const REMOTE_READ: u64 = 4 << 20;
/// The bytes read at once from a file of this machine.
const LOCAL_READ: u64 = 1 << 20;
/// The most requests of a stream in flight at once. The first is alone, and
/// each that arrives lets two more start, so that a read of a few points asks
/// for little that it does not use.
const REQUESTS: usize = 4;
/// The most bytes that a stream holds or has asked for ahead of its points,
/// unless a layered chunk is longer.
pub(super) const AHEAD: u64 = REQUESTS as u64 * REMOTE_READ;

/// Bytes that arrive before more are needed for a point of `size` bytes that
/// is coded one after the other: more than any point takes. Every value costs
/// a symbol, of 2 bytes at most, for each byte that has a model of its own, and
/// for a number two symbols and up to 5 bytes of raw bits.
fn margin(size: usize) -> u64 {
    64 + 8 * size as u64
}

/// The bytes of a unit from its first to its last, given in order: those that
/// arrived and were not read, and the ranges asked for.
pub(super) struct Window {
    source: Arc<dyn ByteSource>,
    /// The bytes being read, from `at` on; the first is byte `base` of the
    /// file.
    front: Vec<u8>,
    at: usize,
    base: u64,
    /// The bytes after them, and how many they are.
    later: VecDeque<Vec<u8>>,
    behind: u64,
    /// The ranges after these, asked for or, once their read failed, to be
    /// asked for again.
    asked: VecDeque<(Range<u64>, Option<Batch>)>,
    /// The first byte not asked for, and the end of the unit.
    next: u64,
    end: u64,
    /// The bytes of a range, and the ranges asked for at once.
    read: u64,
    requests: usize,
    remote: bool,
    /// The error of a fetch that a decompressor made ([`Read::read`]).
    failed: Option<Error>,
}

impl Window {
    /// The bytes `bytes` of the file, of which none is asked for yet.
    fn new(source: Arc<dyn ByteSource>, bytes: Range<u64>) -> Self {
        let remote = source.location().is_remote();
        Self {
            source,
            front: Vec::new(),
            at: 0,
            base: bytes.start,
            later: VecDeque::new(),
            behind: 0,
            asked: VecDeque::new(),
            next: bytes.start,
            end: bytes.end.max(bytes.start),
            read: if remote { REMOTE_READ } else { LOCAL_READ },
            requests: 1,
            remote,
            failed: None,
        }
    }

    /// The byte of the file that is read next.
    fn position(&self) -> u64 {
        self.base + self.at as u64
    }

    /// The bytes from there to the end of the unit.
    fn remaining(&self) -> u64 {
        self.end - self.position()
    }

    /// The bytes that arrived and were not read.
    fn here(&self) -> u64 {
        (self.front.len() - self.at) as u64 + self.behind
    }

    /// Whether `bytes` can be read without waiting, or as many as are left.
    fn holds(&self, bytes: u64) -> bool {
        self.here() >= bytes.min(self.remaining())
    }

    /// Asks for the ranges that may be in flight while `need` bytes are waited
    /// for.
    fn ask(&mut self, need: u64) {
        let points = |range: &Range<u64>| {
            let source = Arc::clone(&self.source);
            Batch::new([BatchRead::range(source, range.clone(), ReadKind::Points)])
        };
        for (range, batch) in &mut self.asked {
            batch.get_or_insert_with(|| points(range));
        }
        let mut held = self.here() + self.asked.iter().map(|(r, _)| r.end - r.start).sum::<u64>();
        while self.next < self.end
            && self.asked.len() < self.requests
            && (held < need || held + self.read <= AHEAD)
        {
            let range = self.next..self.end.min(self.next + self.read);
            self.next = range.end;
            held += range.end - range.start;
            let batch = points(&range);
            self.asked.push_back((range, Some(batch)));
        }
    }

    /// Waits until `need` bytes are here, or as many as are left.
    fn fetch(&mut self, need: u64) -> Result<(), Error> {
        while !self.holds(need) {
            self.ask(need);
            let Some((range, batch)) = self.asked.front_mut() else {
                // Every byte is here: `holds` is true.
                return Ok(());
            };
            let range = range.clone();
            let read = batch.take().and_then(|mut batch| batch.next());
            let Some((_, bytes)) = read else {
                return Ok(());
            };
            let bytes = bytes?;
            if (bytes.len() as u64) < range.end - range.start {
                return Err(Error::InvalidLas {
                    location: self.source.location().to_string(),
                    offset: Some(range.start + bytes.len() as u64),
                    reason: format!(
                        "the file ends within the compressed points: bytes {} to {} were asked \
                         for, {} were read",
                        range.start,
                        range.end - 1,
                        bytes.len()
                    ),
                });
            }
            self.asked.pop_front();
            self.behind += bytes.len() as u64;
            self.later.push_back(bytes);
            if self.remote {
                self.requests = (2 * self.requests).min(REQUESTS);
            }
        }
        // What comes after, while these are decoded.
        self.ask(need);
        Ok(())
    }

    /// Goes to the bytes after those being read, once they were. Whether there
    /// are any here.
    fn turn(&mut self) -> bool {
        let Some(bytes) = self.later.pop_front() else {
            return false;
        };
        self.base += self.front.len() as u64;
        self.behind -= bytes.len() as u64;
        self.front = bytes;
        self.at = 0;
        true
    }

    /// The next `bytes` that are here, left to be read.
    fn peek(&self, bytes: usize) -> Vec<u8> {
        let front = &self.front[self.at..];
        let all = std::iter::once(front).chain(self.later.iter().map(|b| &b[..]));
        let mut out = Vec::with_capacity(bytes.min(self.here() as usize));
        for part in all {
            out.extend(&part[..part.len().min(bytes - out.len())]);
        }
        out
    }
}

impl Read for Window {
    /// The bytes that are here. When there are none and the unit has more they
    /// are waited for: a stream asks for the bytes of a point before it decodes
    /// it, so that this happens only if a point took more than [`margin`].
    fn read(&mut self, out: &mut [u8]) -> io::Result<usize> {
        while self.at == self.front.len() {
            if self.turn() {
                continue;
            }
            if out.is_empty() || self.remaining() == 0 {
                return Ok(0);
            }
            if let Err(error) = self.fetch(1) {
                self.failed = Some(error);
                return Err(io::Error::other("its bytes could not be read"));
            }
        }
        let front = &self.front[self.at..];
        let n = front.len().min(out.len());
        out[..n].copy_from_slice(&front[..n]);
        self.at += n;
        Ok(n)
    }

    /// Called for each byte that a decoder takes.
    #[inline]
    fn read_exact(&mut self, mut out: &mut [u8]) -> io::Result<()> {
        if let Some(bytes) = self.front.get(self.at..self.at + out.len()) {
            out.copy_from_slice(bytes);
            self.at += bytes.len();
            return Ok(());
        }
        while !out.is_empty() {
            match self.read(out)? {
                0 => return Err(io::ErrorKind::UnexpectedEof.into()),
                n => out = &mut out[n..],
            }
        }
        Ok(())
    }
}

impl Seek for Window {
    /// Forward from where it is, over a layer that is not decoded; `laz` seeks
    /// in no other way.
    fn seek(&mut self, to: SeekFrom) -> io::Result<u64> {
        let SeekFrom::Current(bytes @ 0..) = to else {
            return Err(io::ErrorKind::Unsupported.into());
        };
        let mut left = bytes as u64;
        if left > self.remaining() {
            return Err(io::ErrorKind::UnexpectedEof.into());
        }
        while left > 0 {
            let here = (self.front.len() - self.at) as u64;
            let n = here.min(left);
            self.at += n as usize;
            left -= n;
            if left > 0 && !self.turn() {
                // Not here yet: read, and dropped.
                self.read_exact(&mut [0])?;
                left -= 1;
            }
        }
        Ok(self.position())
    }
}

/// The chunk being decoded.
struct Chunk {
    decompressor: Decompressor<'static, Window>,
    /// The byte where it starts.
    start: u64,
    /// The points that are counted in it, how sure that is, and those that a
    /// layered chunk says it holds.
    count: u64,
    held: Held,
    stored: Option<u64>,
    /// The points decoded.
    done: u64,
}

enum State {
    /// Where a chunk starts, or where the last ended.
    Between(Window),
    Within(Chunk),
    /// After an error of the points: what follows cannot be decoded.
    Failed,
}

/// The points of a unit of a LAZ file, decoded once from the first on.
pub(super) struct Stream {
    laz: Laz,
    selection: DecompressionSelection,
    location: String,
    /// The most bytes of a layered chunk.
    max_bytes: u64,
    coding: Coding,
    /// The records of the unit, and the next to decode, from 0.
    count: u64,
    next: u64,
    /// The bytes that the next step needs.
    need: u64,
    state: State,
}

impl Stream {
    /// The points of `unit` of the file `source`, of which only the layers
    /// `selection` are decoded (IO-30). Nothing is read yet.
    pub(super) fn new(
        source: Arc<dyn ByteSource>,
        laz: &Laz,
        unit: &Unit,
        selection: DecompressionSelection,
        max_bytes: u64,
    ) -> Self {
        Self {
            laz: laz.clone(),
            selection,
            location: source.location().to_string(),
            max_bytes,
            coding: unit.coding(),
            count: unit.len(),
            next: 0,
            need: 0,
            state: State::Between(Window::new(source, unit.bytes())),
        }
    }

    /// The same of a unit whose `bytes` the caller holds.
    pub(super) fn of_bytes(mut self, bytes: Vec<u8>) -> Self {
        if let State::Between(window) = &mut self.state {
            window.next = window.end;
            window.front = bytes;
        }
        self
    }

    /// Decodes the records from where it is to the last of `wanted`, ranges
    /// numbered from 0 in the unit, sorted and disjoint, and appends these to
    /// those of `out`. Returns whether it came to the last: if not, it needs
    /// bytes that are not here, and goes on when it is called again, with the
    /// same ranges, after a [`fetch`](Self::fetch). It never waits.
    pub(super) fn run(&mut self, wanted: &[Range<u64>], out: &mut Records) -> Result<bool, Error> {
        let until = wanted.last().map_or(0, |r| r.end);
        while self.next < until {
            // An error leaves the stream failed.
            let (state, goes_on) = match std::mem::replace(&mut self.state, State::Failed) {
                State::Between(window) => self.start(window)?,
                State::Within(chunk) => self.decode(chunk, wanted, until, out)?,
                State::Failed => {
                    return Err(Error::InvalidLas {
                        location: self.location.clone(),
                        offset: None,
                        reason: "its points could not be decoded before".into(),
                    });
                }
            };
            self.state = state;
            if !goes_on {
                return Ok(false);
            }
        }
        Ok(true)
    }

    /// Waits for the bytes that [`run`](Self::run) needs to go on, and asks
    /// for some after them. After an error it can be called again: what
    /// arrived is not asked for twice.
    pub(super) fn fetch(&mut self) -> Result<(), Error> {
        let window = match &mut self.state {
            State::Between(window) => window,
            State::Within(chunk) => chunk.decompressor.get_mut(),
            State::Failed => return Ok(()),
        };
        window.fetch(self.need)
    }

    /// The same as [`run`](Self::run), waiting for what it needs.
    pub(super) fn run_waiting(
        &mut self,
        wanted: &[Range<u64>],
        out: &mut Records,
    ) -> Result<(), Error> {
        while !self.run(wanted, out)? {
            self.fetch()?;
        }
        Ok(())
    }

    /// The error of a fault of the chunk that starts at `start`.
    fn fault(&self, start: u64, fault: Fault) -> Error {
        broken(&self.location, start, fault)
    }

    /// The start of a chunk, once the bytes that tell of it are here, and for
    /// a layered one all its bytes.
    fn start(&mut self, window: Window) -> Result<(State, bool), Error> {
        let start = window.position();
        let left = usize::try_from(window.remaining()).unwrap_or(usize::MAX);
        let (count, held) = match self.coding {
            Coding::Chunk(held) => (self.count, held),
            Coding::Sequential(chunk) => {
                let count = (self.count - self.next).min(chunk);
                let last = self.next + count == self.count;
                let held = if last {
                    Held::AtMost(chunk)
                } else {
                    Held::Exactly(count)
                };
                (count, held)
            }
        };
        let location = &self.location;
        let fault = |fault| broken(location, start, fault);
        self.laz.check_first(left).map_err(fault)?;
        let layered = self.laz.is_layered();
        let head = if layered {
            self.laz.layered_head()
        } else {
            // The first point raw, and the first bytes of the decoder.
            self.laz.record_size() + 4
        };
        self.need = head as u64;
        if !window.holds(self.need) {
            return Ok((State::Between(window), false));
        }
        let mut stored = None;
        if layered {
            let bytes = window.peek(head);
            stored = Some(self.laz.stored_count(&bytes, held).map_err(fault)?);
            let past = || Fault::at(left, "a chunk runs past the end of the point data".into());
            if bytes.len() < head {
                return Err(fault(past()));
            }
            let length = self.laz.layered_length(&bytes);
            let end = usize::try_from(length).unwrap_or(usize::MAX);
            match self.coding {
                Coding::Chunk(_) if end != left => return Err(fault(misplaced_end(end, left))),
                Coding::Sequential(_) if end > left => return Err(fault(past())),
                _ => {}
            }
            if length > self.max_bytes {
                return Err(Error::UnitTooLarge {
                    location: self.location.clone(),
                    unit: format!("the chunk of {count} points"),
                    bytes: start..start + length,
                    most: self.max_bytes,
                });
            }
            self.need = length;
            if !window.holds(length) {
                return Ok((State::Between(window), false));
            }
        }
        let decompressor = (self.laz.decompressor(window, self.selection))
            .map_err(|e| self.fault(start, Fault::at(0, e)))?;
        let chunk = Chunk {
            decompressor,
            start,
            count,
            held,
            stored,
            done: 0,
        };
        Ok((State::Within(chunk), true))
    }

    /// The next points of a chunk, as many as go in a block and as the bytes
    /// that are here are sure to hold.
    fn decode(
        &mut self,
        mut chunk: Chunk,
        wanted: &[Range<u64>],
        until: u64,
        out: &mut Records,
    ) -> Result<(State, bool), Error> {
        let size = self.laz.record_size();
        if let Some(stored) = chunk.stored
            && chunk.done == stored
        {
            return Err(self.fault(chunk.start, too_few(size, stored, chunk.count)));
        }
        // Those of the range that holds the next record, or those before it.
        let range = wanted.get(wanted.partition_point(|r| r.end <= self.next));
        let (skipped, to) = match range {
            Some(r) if self.next < r.start => (true, r.start),
            Some(r) => (false, r.end),
            None => (true, until),
        };
        let most = (to - self.next)
            .min(chunk.stored.unwrap_or(chunk.count).min(chunk.count) - chunk.done)
            .min((BLOCK / size).max(1) as u64);
        let window = chunk.decompressor.get();
        let sure = if chunk.stored.is_some() || window.holds(u64::MAX) {
            // The layers were read with the first point.
            most
        } else if chunk.done == 0 {
            1
        } else {
            window.here() / margin(size)
        };
        if sure == 0 {
            self.need = margin(size);
            return Ok((State::Within(chunk), false));
        }
        let n = most.min(sure);
        for record in out.room(n as usize * size, skipped).chunks_exact_mut(size) {
            if let Err(error) = chunk.decompressor.decompress_next(record) {
                let window = chunk.decompressor.get_mut();
                if let Some(error) = window.failed.take() {
                    return Err(error);
                }
                let at = (window.position() - chunk.start) as usize;
                return Err(self.fault(chunk.start, undecodable(at, chunk.done + 1, &error)));
            }
            chunk.done += 1;
        }
        self.next += n;
        if chunk.done < chunk.count {
            return Ok((State::Within(chunk), true));
        }
        // The count of the header may end within the chunk (D42).
        let whole = chunk.held == Held::Exactly(chunk.count);
        let start = chunk.start;
        let window = chunk.decompressor.box_into_inner();
        if let (Coding::Chunk(_), true) = (self.coding, whole)
            && window.remaining() > 0
        {
            let end = (window.position() - start) as usize;
            let length = (window.end - start) as usize;
            return Err(self.fault(start, misplaced_end(end, length)));
        }
        Ok((State::Between(window), true))
    }
}

/// The error of a fault of the chunk that starts at byte `start` of a file.
fn broken(location: &str, start: u64, fault: Fault) -> Error {
    Error::InvalidLas {
        location: location.to_owned(),
        offset: Some(start + fault.at as u64),
        reason: fault.reason,
    }
}

#[cfg(test)]
mod tests {
    use super::super::PointFormat;
    use super::*;
    use crate::location::Location;
    use crate::memory::MemorySource;

    /// The most bytes that a point takes, of bytes that make the decoder do
    /// what is rarest: no more than [`margin`], or a decode would wait.
    #[test]
    fn no_point_takes_more_than_its_margin() {
        let mut state = 0x9E37_79B9_7F4A_7C15u64;
        let mut random = move || {
            state ^= state << 13;
            state ^= state >> 7;
            state ^= state << 17;
            (state >> 24) as u8
        };
        let mut most = 0.0f64;
        for (format, extra) in [
            (0, 0),
            (1, 0),
            (2, 0),
            (3, 0),
            (4, 0),
            (5, 0),
            (3, 7),
            (0, 300),
        ] {
            let vlr = ::laz::LazVlrBuilder::default()
                .with_point_format(format, extra)
                .unwrap()
                .build();
            let mut record = Vec::new();
            vlr.write_to(&mut record).unwrap();
            let point = PointFormat::new(format).unwrap();
            let laz = Laz::from_record(&record, point, point.size() + extra).unwrap();
            let size = laz.record_size();
            for fill in [None, Some(0), Some(0x80)] {
                let bytes: Vec<u8> = (0..200 << 10)
                    .map(|_| fill.unwrap_or_else(&mut random))
                    .collect();
                let length = bytes.len() as u64;
                let source = MemorySource::new(Location::Local("x".into()), bytes);
                let window = Window::new(Arc::new(source), 0..length);
                let mut d = laz
                    .decompressor(window, DecompressionSelection::all())
                    .unwrap();
                let mut record = vec![0; size];
                // Bytes that no compressor writes are refused, sooner or later.
                if d.decompress_next(&mut record).is_err() {
                    continue;
                }
                let mut at = d.get().position();
                for _ in 0..2_000 {
                    if d.get().remaining() < margin(size) || d.decompress_next(&mut record).is_err()
                    {
                        break;
                    }
                    let taken = d.get().position() - at;
                    at += taken;
                    most = most.max(taken as f64 / margin(size) as f64);
                    assert!(taken <= margin(size), "format {format}: {taken}");
                }
            }
        }
        // The measure measures something.
        assert!(most > 0.05, "{most}");
        println!("at most {most} of the margin");
    }
}
