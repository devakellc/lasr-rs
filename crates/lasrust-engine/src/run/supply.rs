//! The units of a chunk, given one after the other in reading order, to be decoded
//! by jobs. It runs on the coordinator of the chunk, which waits for the network
//! and for other chunks (EN-19); what a cursor decodes it hands to the pool.

use std::collections::VecDeque;
use std::ops::Range;
use std::sync::Arc;

use lasrust_io::ept::{EptDataset, EptNode, FetchedTile};
use lasrust_io::las::{Decoded, Unit, UnitCursor};
use lasrust_io::{Batch, BatchRead, ChunkUnits, UnitBytes};

use super::damage;
use super::decode::Source;
use super::seen::Glance;
use super::shared::{Claim, Part, Turn};
use super::window::{self, WindowRun};
use super::{Run, RunSettings, error_of};
use crate::reads::{FilePiece, Plain, ReadUnit, Reader, UnitId};
use crate::runner::{self, Error};

/// What a job gets.
pub(super) struct Item<'w> {
    /// The source, by its place among those of the chunk.
    pub(super) source: usize,
    pub(super) id: UnitId,
    /// The first record of the batch, or the place of the node or tile.
    pub(super) first: u64,
    pub(super) work: Work<'w>,
    pub(super) claim: Option<Arc<Claim<'w>>>,
    /// Whether it lies behind all that the chunk needs of the unit, and is decoded
    /// for others alone ([`damage`]).
    pub(super) is_for_others: bool,
}

/// What there is to do for a batch.
pub(super) enum Work<'w> {
    /// To decode a unit of the window.
    Bytes(usize, UnitBytes),
    /// To decode these records of an uncompressed file.
    Records(Unit, UnitBytes),
    /// To open and decode a tile.
    Tile(FetchedTile<'w>),
    /// Points that a cursor decoded.
    Points(Vec<Range<u64>>, lasrust_core::PointCloud),
    /// Points that another chunk decoded.
    Ready(Part),
    /// Nothing, as another chunk saw: none of the points is for this one.
    Beside(Glance),
    /// Nothing: it could not be read. The error stands in the order of the batches,
    /// so that it is told only when the ones before it are sound (EN-43).
    Failed(Error),
}

/// A piece that is read in several batches.
struct Serial<'w> {
    source: usize,
    id: UnitId,
    /// The records after which the chunk itself needs nothing.
    end: u64,
    /// The first record of the next batch.
    next: u64,
    claim: Option<Arc<Claim<'w>>>,
    from: From,
}

enum From {
    Cursor(Box<UnitCursor>),
    /// The records of an uncompressed file that are left, and how many of them a
    /// batch has.
    Records(Range<u64>, u64),
}

/// The units of a chunk that runs.
pub(super) struct Supply<'w, 'r, 'c, S> {
    run: &'w Run<'r, 'c, S>,
    window: &'w WindowRun,
    runner: &'w runner::Chunk<'w>,
    sources: &'w [Option<Source<'w, 'c>>],
    /// The units to come, by their index in the window.
    units: VecDeque<usize>,
    /// How many units of the source that is read came before, for an octree.
    before: (usize, u64),
    arrivals: Option<ChunkUnits>,
    serial: Option<Serial<'w>>,
    ready: VecDeque<Item<'w>>,
}

impl<'w, 'r, 'c, S> Supply<'w, 'r, 'c, S> {
    pub(super) fn new(
        run: &'w Run<'r, 'c, S>,
        window: &'w WindowRun,
        runner: &'w runner::Chunk<'w>,
        sources: &'w [Option<Source<'w, 'c>>],
        units: &[usize],
    ) -> Self {
        let is_ahead = |&unit: &usize| window.number(unit).is_some();
        // Asked for even when all are local: it is what gives them up.
        let arrivals = units.iter().any(is_ahead);
        Self {
            run,
            window,
            runner,
            sources,
            units: units.iter().copied().collect(),
            before: (usize::MAX, 0),
            arrivals: arrivals.then(|| window.arrivals(runner.place())),
            serial: None,
            ready: VecDeque::new(),
        }
    }

    pub(super) fn window(&self) -> &'w WindowRun {
        self.window
    }

    /// The next batch; `None` after the last. The error is that of a run that ends.
    pub(super) fn next(&mut self) -> Result<Option<Item<'w>>, Error> {
        loop {
            if let Some(item) = self.ready.pop_front() {
                return Ok(Some(item));
            }
            if let Some(serial) = self.serial.take() {
                let (source, id) = (serial.source, serial.id);
                let is_for_others = serial.next >= serial.end;
                let others = serial.claim.as_ref().map(|claim| claim.others());
                if is_for_others && others.is_none_or(|others| others.is_empty()) {
                    // The index has no candidate after, for nobody who waits.
                    continue;
                }
                let made = self.step(serial);
                match damage::of_batch(is_for_others, made).map(Option::flatten) {
                    Ok(Some(item)) => return Ok(Some(item)),
                    Ok(None) => continue,
                    Err(Error::Stopped) => return Err(Error::Stopped),
                    Err(error) => return Ok(Some(Item::failed(source, id, error))),
                }
            }
            let Some(unit) = self.units.pop_front() else {
                return Ok(None);
            };
            let of = self.window.unit(unit);
            let place = self.sources.iter().flatten();
            let source = place.into_iter().find(|s| s.index == of.source);
            let Some(source) = source else {
                return Err(Error::Misused("a unit of no source of its chunk"));
            };
            if self.before.0 != source.ordinal {
                self.before = (source.ordinal, 0);
            }
            // The records of a plain file tell its batches apart.
            let nth = match of.unit {
                ReadUnit::Piece(_) => 0,
                _ => self.before.1,
            };
            self.before.1 += 1;
            match self.unit(unit, source, nth) {
                Ok(Some(item)) => return Ok(Some(item)),
                Ok(None) => {}
                Err(Error::Stopped) => return Err(Error::Stopped),
                Err(error) => {
                    let id = of.unit.id();
                    return Ok(Some(Item::failed(source.ordinal, id, error)));
                }
            }
        }
    }

    /// Begins with a unit: its item, or `None` when it has none or several.
    fn unit(
        &mut self,
        unit: usize,
        source: &'w Source<'w, 'c>,
        nth: u64,
    ) -> Result<Option<Item<'w>>, Error> {
        let of = self.window.unit(unit);
        let (id, open) = (of.unit.id(), &*source.open);
        let item = |first, work, claim| {
            Some(Item {
                source: source.ordinal,
                id,
                first,
                work,
                claim,
                is_for_others: false,
            })
        };
        let place = self.runner.place();
        if !self.run.plan.may_hold(of, place).map_err(error_of)? {
            self.pass_over(unit);
            return Ok(None);
        }
        let claim = match self.turn(unit, source)? {
            Turn::Ready(parts) => {
                self.pass_over(unit);
                for part in parts {
                    // Of a node or a tile, whose records count from 0, there is one.
                    let first = nth.saturating_add(part.first);
                    self.ready.extend(item(first, Work::Ready(part), None));
                }
                return Ok(None);
            }
            Turn::Claimed(claim) => Some(Arc::new(claim)),
            Turn::Alone => None,
        };
        // While it waited, another may have seen where the points of the piece lie.
        if let Reader::Plain(plain) = open.reader()
            && let Some(glance) = self.run.seen.of(source.index, id)
            && let Some(own) = self.window.other(self.run.plan, place)
            && !plain
                .boxes()
                .may_touch(&glance.held, own.chunk.region(source.index).as_ref())
        {
            drop(claim);
            self.pass_over(unit);
            return Ok(item(0, Work::Beside(glance), None));
        }
        if !self.run.plan.may_hold(of, place).map_err(error_of)? {
            drop(claim);
            self.pass_over(unit);
            return Ok(None);
        }
        if let (Reader::Plain(plain), ReadUnit::Piece(piece)) = (open.reader(), &of.unit)
            && window::is_serial(plain.file(), piece, self.run.settings.record_bytes)
        {
            if self.window.is_read_again(unit) {
                lasrust_io::count_refetched(plain.file().source());
            }
            self.serial = Some(serial(source, plain, piece, id, claim, self.run.settings)?);
            return Ok(None);
        }
        let (first, work) = match (open.reader(), &of.unit) {
            (Reader::Plain(_), ReadUnit::Piece(piece)) => {
                let bytes = self.bytes(unit, source)?;
                (piece.records().start, Some(Work::Bytes(unit, bytes)))
            }
            (Reader::Copc(_), ReadUnit::Node(_)) => {
                let bytes = self.bytes(unit, source)?;
                (nth, Some(Work::Bytes(unit, bytes)))
            }
            (Reader::Ept(dataset), ReadUnit::Tile(node)) => {
                let tile = self.tile(unit, source, dataset, node)?;
                (nth, tile.map(Work::Tile))
            }
            _ => return Err(Error::Misused("a unit of another kind of source")),
        };
        if let Some(claim) = &claim {
            claim.has_bytes();
            claim.is_all();
            // A tile that is left out has no batch, for nobody.
            if work.is_some() {
                claim.gives();
            }
        }
        Ok(work.and_then(|work| item(first, work, claim)))
    }

    /// Whose turn it is to decode a piece.
    fn turn(&self, unit: usize, source: &Source<'_, '_>) -> Result<Turn<'w>, Error> {
        if !self.window.is_shared(unit) {
            return Ok(Turn::Alone);
        }
        let (run, window) = (self.run, self.window);
        let decides = |place: usize| {
            let chunk = window.other(run.plan, place).map(|other| &other.chunk);
            chunk.map(|chunk| run.kind(run.plan.decides(chunk)))
        };
        let place = self.runner.place();
        let own = decides(place);
        let goes_with = |other: usize| {
            let reads = window.other(run.plan, other).map(|o| o.chunk.sources());
            // The attributes read follow from those of the source that decides the
            // schema and from its own.
            own.is_some()
                && decides(other) == own
                && reads.is_some_and(|all| all.iter().any(|s| s.index == source.index))
        };
        let check = || self.runner.check();
        window.shared.ask(unit, place, goes_with, check)
    }

    /// The bytes of a unit will not be used, nor its points asked for.
    fn pass_over(&mut self, unit: usize) {
        let place = self.runner.place();
        if self.window.is_shared(unit) {
            self.window.shared.leave(unit, place);
        }
        if let Some((number, arrivals)) = self.window.number(unit).zip(self.arrivals.as_mut()) {
            arrivals.give_up(number);
        }
    }

    /// The bytes of a unit that is fetched ahead; `None` for another.
    fn arrived(&mut self, unit: usize) -> Option<Result<UnitBytes, lasrust_io::Error>> {
        let number = self.window.number(unit)?;
        self.arrivals.as_mut()?.unit(number)
    }

    fn read(&self, read: BatchRead) -> Result<UnitBytes, lasrust_io::Error> {
        let mut batch = Batch::at(self.runner.place() as u64, [read]);
        match batch.next_unit() {
            Some((_, bytes)) => bytes,
            // A batch of one read gives it.
            None => Ok(Vec::new().into()),
        }
    }

    fn bytes(&mut self, unit: usize, source: &Source<'_, '_>) -> Result<UnitBytes, Error> {
        self.runner.check()?;
        if let Some(bytes) = self.arrived(unit) {
            return Ok(bytes?);
        }
        let read = window::read_of(
            self.run.plan,
            &source.open,
            &self.window.unit(unit).unit,
            self.run.settings.record_bytes,
        )?;
        let read = read.ok_or(Error::Misused("a unit without bytes"))?;
        Ok(self.read(read)?)
    }

    /// A tile; `None` when it is left out (IO-17).
    fn tile(
        &mut self,
        unit: usize,
        source: &'w Source<'w, 'c>,
        dataset: &'w EptDataset,
        node: &EptNode,
    ) -> Result<Option<FetchedTile<'w>>, Error> {
        self.runner.check()?;
        let read = match self.arrived(unit) {
            Some(bytes) => Some(bytes),
            // One that could not be opened gives its error again here.
            None => {
                let found = window::read_of(self.run.plan, &source.open, &ReadUnit::Tile(*node), 0);
                match found {
                    Ok(read) => read.map(|read| self.read(read)),
                    Err(error) => Some(Err(error)),
                }
            }
        };
        Ok(dataset.fetched(self.run.plan.sources(), node, read)?)
    }

    /// The next batch of a piece that has several. It stays current until its end.
    fn step(&mut self, mut serial: Serial<'w>) -> Result<Option<Item<'w>>, Error> {
        let source = self.sources.get(serial.source).and_then(Option::as_ref);
        let source = source.ok_or(Error::Misused("a unit of no source of its chunk"))?;
        let is_for_others = serial.next >= serial.end;
        let (first, work) = match &mut serial.from {
            From::Cursor(cursor) => loop {
                match self.runner.compute(|| cursor.decode())?? {
                    Decoded::Batch(batch) => {
                        let first = batch.records.first().map_or(0, |r| r.start);
                        serial.next = batch.records.last().map_or(first, |r| r.end);
                        break (first, Work::Points(batch.records, batch.points));
                    }
                    Decoded::NeedsBytes => {
                        self.runner.check()?;
                        cursor.fetch()?;
                    }
                    Decoded::End => {
                        if let Some(claim) = &serial.claim {
                            claim.is_all();
                        }
                        return Ok(None);
                    }
                }
            },
            From::Records(left, size) => {
                if left.is_empty() {
                    if let Some(claim) = &serial.claim {
                        claim.is_all();
                    }
                    return Ok(None);
                }
                let records = left.start..left.end.min(left.start.saturating_add(*size));
                left.start = records.end;
                serial.next = records.end;
                let Reader::Plain(plain) = source.open.reader() else {
                    return Err(Error::Misused("records of another kind of source"));
                };
                let file = plain.file();
                let start = u64::from(file.header().offset_to_point_data());
                let length = u64::from(file.record_length());
                let at = |record: u64| start.saturating_add(record.saturating_mul(length));
                let bytes = at(records.start)..at(records.end);
                let read = BatchRead::range(
                    Arc::clone(file.source()),
                    bytes.clone(),
                    lasrust_io::ReadKind::Points,
                );
                self.runner.check()?;
                let read = self.read(read)?;
                (
                    records.start,
                    Work::Records(Unit::chunk(records, bytes), read),
                )
            }
        };
        if let Some(claim) = &serial.claim {
            claim.gives();
        }
        let item = Item {
            source: serial.source,
            id: serial.id,
            first,
            work,
            claim: serial.claim.clone(),
            is_for_others,
        };
        self.serial = Some(serial);
        Ok(Some(item))
    }
}

impl Item<'_> {
    fn failed(source: usize, id: UnitId, error: Error) -> Self {
        Self {
            source,
            id,
            first: 0,
            work: Work::Failed(error),
            claim: None,
            is_for_others: false,
        }
    }
}

/// Begins with a piece that is read in several batches. They are cut the same way
/// whoever decodes them and for whom, candidates of an index or not, since the
/// number of a batch follows from its first record.
fn serial<'w>(
    source: &Source<'_, '_>,
    plain: &Plain,
    piece: &FilePiece,
    id: UnitId,
    claim: Option<Arc<Claim<'w>>>,
    settings: RunSettings,
) -> Result<Serial<'w>, Error> {
    let file = plain.file();
    let from = if file.is_compressed() {
        let selected = source.selected.clone();
        let selected = selected.ok_or(Error::Misused("a file without a selection"))?;
        let own = Unit::chunk(piece.records(), piece.bytes());
        let unit = piece.units(file)?.first().unwrap_or(&own);
        let cursor = UnitCursor::new(Arc::clone(file), unit, selected, settings.cursor_points)?;
        From::Cursor(Box::new(cursor))
    } else {
        let size = settings.record_bytes / u64::from(file.record_length()).max(1);
        From::Records(piece.records(), size.max(1))
    };
    let intervals = source.indexed.as_ref().map(|i| i.candidates.intervals());
    let last = intervals.and_then(<[_]>::last).map(|last| last.end);
    Ok(Serial {
        source: source.ordinal,
        id,
        // An index without a candidate in the file gives the chunk no unit of it.
        end: last.unwrap_or(u64::MAX),
        next: piece.records().start,
        claim,
        from,
    })
}
